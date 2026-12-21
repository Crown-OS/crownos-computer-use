//! Every other toolkit through AT-SPI: GTK, Qt, Electron and Chromium publish their accessible
//! trees on the a11y bus, with window-relative extents and the actions screen readers run.

use std::collections::{HashMap, VecDeque};

use atspi::connection::{read_session_accessibility, set_session_accessibility};
use atspi::proxy::accessible::{AccessibleProxy, ObjectRefExt};
use atspi::proxy::action::ActionProxy;
use atspi::proxy::component::ComponentProxy;
use atspi::proxy::editable_text::EditableTextProxy;
use atspi::proxy::text::TextProxy;
use atspi::{AccessibilityConnection, CoordType, Interface, ObjectRefOwned, Role, State};
use crownos_ui_elements::{Action, Bounds, Element, ElementRef, SnapshotId, Source};
use zbus::names::BusName;
use zbus::proxy::CacheProperties;

use crate::ActResult;
use crate::error::SourceError;
use crate::util::role::snake_case;

const REGISTRY: &str = "org.a11y.atspi.Registry";
const ROOT: &str = "/org/a11y/atspi/accessible/root";
/// Past this a tree is a document, not a UI, and OCR or the DOM serve better.
const NODE_BUDGET: usize = 4_000;
const MAX_DEPTH: u8 = 40;
const CLICK_ACTIONS: &[&str] = &["click", "press", "activate", "jump", "toggle", "do_default"];
/// The roles whose text the snapshot reads as the value, so an agent can see what a field holds.
const TEXT_FIELD_ROLES: &[&str] = &[
    "entry",
    "text_box",
    "text",
    "editbar",
    "combo_box",
    "spin_button",
];
/// The most characters of a field's text that a snapshot keeps.
const VALUE_CHARS: i32 = 2_000;

/// Keep an object map per window so a read in another window preserves current refs.
pub struct AtspiSource {
    connection: AccessibilityConnection,
    objects: HashMap<String, HashMap<String, ObjectRefOwned>>,
}

impl std::fmt::Debug for AtspiSource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AtspiSource")
            .field("objects", &self.objects.len())
            .finish_non_exhaustive()
    }
}

impl AtspiSource {
    /// Connects to the a11y bus, switching accessibility on for the session if it was off so
    /// toolkits start publishing.
    ///
    /// # Errors
    ///
    /// Fails without an a11y bus.
    pub async fn connect() -> Result<Self, SourceError> {
        if !read_session_accessibility().await.unwrap_or(false) {
            set_session_accessibility(true).await?;
        }
        Ok(Self {
            connection: AccessibilityConnection::new().await?,
            objects: HashMap::new(),
        })
    }

    /// The shown accessibles of the application running as `pid`, breadth first with depth.
    ///
    /// # Errors
    ///
    /// Fails when no application on the bus belongs to `pid`.
    pub async fn elements(&mut self, pid: u32) -> Result<Vec<Element>, SourceError> {
        self.window_elements(pid, "", "", false).await
    }

    /// Read a single accessible top level and preserve the object maps for other windows.
    ///
    /// # Errors
    ///
    /// Returns an error when a window cannot be distinguished from its siblings.
    pub async fn window_elements(
        &mut self,
        pid: u32,
        window: &str,
        title: &str,
        multiple: bool,
    ) -> Result<Vec<Element>, SourceError> {
        self.forget(window);
        let connection = self.connection.connection();
        let root = AccessibleProxy::builder(connection)
            .destination(REGISTRY)?
            .path(ROOT)?
            .cache_properties(CacheProperties::No)
            .build()
            .await?;
        let dbus = zbus::fdo::DBusProxy::new(connection).await?;
        let mut application = None;
        for child in root.get_children().await? {
            let Some(name) = child.name().cloned() else {
                continue;
            };
            let owner = dbus
                .get_connection_unix_process_id(BusName::from(name))
                .await
                .ok();
            if owner == Some(pid) {
                application = Some(child);
                break;
            }
        }
        let application = application.ok_or_else(|| {
            SourceError::Atspi(format!("no accessible application belongs to pid {pid}"))
        })?;
        let root = if window.is_empty() {
            application
        } else {
            let children = application
                .as_accessible_proxy(connection)
                .await?
                .get_children()
                .await?;
            let mut titles = Vec::with_capacity(children.len());
            for child in &children {
                titles.push(child.as_accessible_proxy(connection).await?.name().await?);
            }
            let index = select_window(&titles, title, multiple).ok_or_else(|| SourceError::Atspi(
                "Cannot identify one accessible window. Check its title and close duplicate windows.".into()
            ))?;
            children.into_iter().nth(index).ok_or(SourceError::Gone)?
        };
        let mut objects = HashMap::new();
        let mut elements = Vec::new();
        let mut queue = VecDeque::from([(root, u8::from(!window.is_empty()))]);
        while let Some((object, depth)) = queue.pop_front() {
            if elements.len() >= NODE_BUDGET {
                break;
            }
            let Ok(proxy) = object.as_accessible_proxy(connection).await else {
                continue;
            };
            let state = proxy.get_state().await.unwrap_or_default();
            if depth > 1 && !state.contains(State::Showing) {
                continue;
            }
            let interfaces = proxy.get_interfaces().await.unwrap_or_default();
            let role = snake_case(&proxy.get_role_name().await.unwrap_or_default());
            let bounds = if interfaces.contains(Interface::Component) {
                self.extents(&object).await
            } else {
                Bounds::default()
            };
            let enabled = state.contains(State::Visible)
                && state.contains(State::Showing)
                && state.contains(State::Sensitive);
            let mut actions = if enabled && interfaces.contains(Interface::Action) {
                self.action_names(&object).await
            } else {
                Vec::new()
            };
            // GTK can report "text box" for a password entry. The numeric role distinguishes it.
            let secure = role == "password_text"
                || ((interfaces.contains(Interface::EditableText)
                    || TEXT_FIELD_ROLES.contains(&role.as_str()))
                    && proxy.get_role().await? == Role::PasswordText);
            if enabled
                && !secure
                && !state.contains(State::ReadOnly)
                && interfaces.contains(Interface::EditableText)
                && state.contains(State::Editable)
            {
                actions.push("type_text".to_owned());
            }
            let value = if !secure
                && interfaces.contains(Interface::Text)
                && TEXT_FIELD_ROLES.contains(&role.as_str())
            {
                self.text(&object).await
            } else {
                None
            };
            let source_id = source_id(&object);
            elements.push(Element {
                reference: ElementRef {
                    snapshot: SnapshotId(0),
                    index: 0,
                },
                role: if secure { "password_text".into() } else { role },
                name: proxy.name().await.unwrap_or_default(),
                value,
                bounds,
                actions,
                secure,
                source: Source::Atspi,
                source_id: source_id.clone(),
                depth,
            });
            objects.insert(source_id, object.clone());
            if depth < MAX_DEPTH {
                for child in proxy.get_children().await.unwrap_or_default() {
                    queue.push_back((child, depth + 1));
                }
            }
        }
        self.objects.insert(window.to_owned(), objects);
        Ok(elements)
    }

    pub fn forget(&mut self, window: &str) {
        self.objects.remove(window);
    }

    /// # Errors
    ///
    /// Fails when the element is gone or the toolkit refuses.
    pub async fn act(
        &mut self,
        element: &Element,
        action: &Action,
    ) -> Result<ActResult, SourceError> {
        self.act_in("", element, action).await
    }

    /// # Errors
    ///
    /// Fails if the object left this window or the application refuses the operation.
    pub async fn act_in(
        &mut self,
        window: &str,
        element: &Element,
        action: &Action,
    ) -> Result<ActResult, SourceError> {
        let object = self
            .objects
            .get(window)
            .and_then(|objects| objects.get(&element.source_id))
            .cloned()
            .ok_or(SourceError::Gone)?;
        if matches!(
            action,
            Action::BackgroundActivate | Action::BackgroundType { .. }
        ) {
            let proxy = object
                .as_accessible_proxy(self.connection.connection())
                .await?;
            let state = proxy.get_state().await?;
            if !state.contains(State::Showing)
                || !state.contains(State::Visible)
                || !state.contains(State::Sensitive)
                || proxy.get_role().await? == Role::PasswordText
                || (action.types()
                    && (!state.contains(State::Editable) || state.contains(State::ReadOnly)))
            {
                return Err(SourceError::Unsupported("edit or activate"));
            }
        }
        let (x, y) = element.bounds.center();
        match action {
            Action::BackgroundActivate => {
                if self.do_action(&object, CLICK_ACTIONS).await? {
                    Ok(ActResult::Done)
                } else {
                    Err(SourceError::Unsupported("activate"))
                }
            }
            Action::BackgroundType { text } => {
                let length = i32::try_from(text.chars().count())
                    .map_err(|_| SourceError::Unsupported("insert text in"))?;
                let position = self
                    .proxy::<TextProxy<'_>>(&object)
                    .await?
                    .character_count()
                    .await?;
                if position != 0 {
                    return Err(SourceError::Unsupported("insert into a nonempty field in"));
                }
                if self
                    .editable(&object)
                    .await?
                    .insert_text(0, text, length)
                    .await?
                {
                    Ok(ActResult::Done)
                } else {
                    Err(SourceError::Unsupported("insert text in"))
                }
            }
            Action::Click => {
                if self.do_action(&object, CLICK_ACTIONS).await? {
                    return Ok(ActResult::Done);
                }
                Ok(ActResult::NeedsPointer { x, y })
            }
            Action::Focus => {
                self.component(&object).await?.grab_focus().await?;
                Ok(ActResult::Done)
            }
            Action::TypeText { text } => {
                let editable = self.editable(&object).await?;
                if let Ok(component) = self.component(&object).await {
                    let _ = component.grab_focus().await;
                }
                let length = i32::try_from(text.chars().count()).unwrap_or(i32::MAX);
                editable.insert_text(i32::MAX, text, length).await?;
                Ok(ActResult::Done)
            }
            Action::SetValue { value } => {
                self.editable(&object)
                    .await?
                    .set_text_contents(value)
                    .await?;
                Ok(ActResult::Done)
            }
            Action::DoubleClick | Action::Hover | Action::Scroll { .. } => {
                Ok(ActResult::NeedsPointer { x, y })
            }
            Action::Highlight | Action::ClearHighlight => {
                Err(SourceError::Unsupported("highlight"))
            }
            Action::PressKey { .. } => Err(SourceError::Unsupported("press a key on")),
        }
    }

    async fn extents(&self, object: &ObjectRefOwned) -> Bounds {
        match self.component(object).await {
            Ok(component) => component
                .get_extents(CoordType::Window)
                .await
                .map(|(x, y, width, height)| Bounds::new(x, y, width, height))
                .unwrap_or_default(),
            Err(_) => Bounds::default(),
        }
    }

    async fn action_names(&self, object: &ObjectRefOwned) -> Vec<String> {
        match self.proxy::<ActionProxy<'_>>(object).await {
            Ok(proxy) => names_of_actions(&proxy).await.unwrap_or_default(),
            Err(_) => Vec::new(),
        }
    }

    /// The text of a field, at most `VALUE_CHARS` characters.
    async fn text(&self, object: &ObjectRefOwned) -> Option<String> {
        let proxy = self.proxy::<TextProxy<'_>>(object).await.ok()?;
        proxy.get_text(0, VALUE_CHARS).await.ok()
    }

    async fn do_action(
        &self,
        object: &ObjectRefOwned,
        wanted: &[&str],
    ) -> Result<bool, SourceError> {
        let proxy = self.proxy::<ActionProxy<'_>>(object).await?;
        let names = names_of_actions(&proxy).await?;
        let index = names
            .iter()
            .position(|name| wanted.contains(&name.as_str()));
        match index {
            Some(index) => Ok(proxy
                .do_action(i32::try_from(index).unwrap_or(i32::MAX))
                .await?),
            None => Ok(false),
        }
    }

    async fn component(&self, object: &ObjectRefOwned) -> Result<ComponentProxy<'_>, SourceError> {
        self.proxy(object).await
    }

    /// The element's text, or `Unsupported` when the toolkit gives no editable text, so that
    /// the daemon types through the agent's cursor.
    async fn editable(
        &self,
        object: &ObjectRefOwned,
    ) -> Result<EditableTextProxy<'_>, SourceError> {
        let accessible: AccessibleProxy<'_> = self.proxy(object).await?;
        if !accessible
            .get_interfaces()
            .await?
            .contains(Interface::EditableText)
        {
            return Err(SourceError::Unsupported("type into"));
        }
        self.proxy(object).await
    }

    async fn proxy<'a, P>(&'a self, object: &ObjectRefOwned) -> Result<P, SourceError>
    where
        P: zbus::proxy::Defaults + From<zbus::Proxy<'a>>,
    {
        let name = object.name().cloned().ok_or(SourceError::Gone)?;
        let proxy = zbus::proxy::Builder::<'a, P>::new(self.connection.connection())
            .destination(BusName::from(name))?
            .path(object.path().clone())?
            .cache_properties(CacheProperties::No)
            .build()
            .await?;
        Ok(proxy)
    }
}

/// The names of the element's actions. Chromium lists them empty and gives each by its index.
async fn names_of_actions(proxy: &ActionProxy<'_>) -> zbus::Result<Vec<String>> {
    let actions = proxy.get_actions().await?;
    let mut names = Vec::with_capacity(actions.len());
    for (index, action) in actions.into_iter().enumerate() {
        let name = if action.name.is_empty() {
            let index = i32::try_from(index).unwrap_or(i32::MAX);
            proxy.get_name(index).await.unwrap_or_default()
        } else {
            action.name
        };
        names.push(snake_case(&name));
    }
    Ok(names)
}

fn source_id(object: &ObjectRefOwned) -> String {
    format!(
        "{}{}",
        object.name_as_str().unwrap_or_default(),
        object.path_as_str()
    )
}

fn select_window(titles: &[String], title: &str, multiple: bool) -> Option<usize> {
    if !multiple && titles.len() == 1 {
        return Some(0);
    }
    let mut matches = titles
        .iter()
        .enumerate()
        .filter(|(_, candidate)| !title.is_empty() && *candidate == title);
    let (index, _) = matches.next()?;
    matches.next().is_none().then_some(index)
}

#[cfg(test)]
mod tests {
    use super::{CLICK_ACTIONS, snake_case};

    #[test]
    fn window_selection_refuses_ambiguous_or_missing_titles() {
        let titles = ["A".to_owned(), "B".to_owned(), "B".to_owned()];
        assert_eq!(super::select_window(&titles, "A", true), Some(0));
        assert_eq!(super::select_window(&titles, "B", true), None);
        assert_eq!(super::select_window(&titles, "", false), None);
        assert_eq!(super::select_window(&["A".into()], "B", true), None);
        assert_eq!(super::select_window(&["A".into()], "", false), Some(0));
        assert_eq!(super::select_window(&[], "B", false), None);
    }

    #[test]
    fn chromium_s_default_action_is_a_click() {
        assert!(CLICK_ACTIONS.contains(&snake_case("doDefault").as_str()));
    }
}
