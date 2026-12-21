//! The daemon's state and what each request does to it.

use std::collections::HashMap;
use std::io::Write as _;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use crate::util::keyboard;
use crownos_computer_use_protocol::{
    ActOutcome, CURSOR_OUT_OF_REACH, Screenshot, WindowInfo, WindowState,
};
use crownos_config::system::{self, BrowserEngine};
use crownos_ipc::PeerId;
use crownos_ui_elements::{
    Action, Bounds, Element, Query, Snapshot, SnapshotStore, Source, WindowHandle,
};
use crownos_ui_sources::atspi::AtspiSource;
use crownos_ui_sources::cdp::{Browser, Tab, default_profile_dir};
use crownos_ui_sources::crownui::{CrownUiApps, CrownUiSource};
use crownos_ui_sources::{ActResult, SourceError};
use crownos_window_layer::{BTN_LEFT, BTN_RIGHT, Capabilities, Compositor, InputEvent, InputFrame};

use crate::agent_workspaces::SHARED_AGENT_WORKSPACE;
use crate::agents::Agents;
use crate::browser_choice::chosen_browser;
use crate::callers::Callers;
use crate::redaction::{Redaction, RedactionError, RedactionPolicy};
use crate::resolve::{BROWSER_PREFIX, Route, route};
use crate::typed_fields::{ReadAccess, TypedFields};
use crate::util::browser_window::BrowserIdentity;
use crate::workspace_state::Hold;

pub(crate) const AUDIT: &str = "crownos::audit::computer_use";

/// The cursor colour of an agent that names none, on a compositor that gives none.
const DEFAULT_AGENT_COLOR: u32 = 0x24_83_ff;
/// How long `open_url` waits for the new browser window to map.
const NEW_WINDOW_WAIT: Duration = Duration::from_secs(3);
const NEW_WINDOW_POLL: Duration = Duration::from_millis(50);

#[derive(Debug, thiserror::Error)]
pub(crate) enum DaemonError {
    #[error("say hello first")]
    NoHello,
    #[error("the target belongs to another workspace. Choose a window on your own workspace")]
    OtherWorkspace,
    #[error(
        "the browser tab opened but its workspace could not be confirmed. Inspect list_windows before continuing"
    )]
    PlacementUnknown,
    #[error(transparent)]
    AlreadyIntroduced(#[from] crate::agents::AlreadyIntroduced),
    #[error("{}", .0.message())]
    Held(Hold),
    #[error("no window is called {0}")]
    NoSuchWindow(String),
    #[error("{0}")]
    Route(#[from] crate::resolve::RouteError),
    #[error(transparent)]
    Source(#[from] SourceError),
    #[error(transparent)]
    Compositor(#[from] crownos_window_layer::WaylandError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Resolve(#[from] crownos_ui_elements::ResolveError),
    #[error(
        "{0} shows a field that a secret was typed into; it can be read again after the page navigates or the field is gone"
    )]
    Sensitive(String),
    #[error(transparent)]
    Redaction(#[from] RedactionError),
}

struct RunningBrowser {
    choice: system::Browser,
    handle: Browser,
}

pub(crate) struct Daemon {
    pub(crate) compositor: Compositor,
    pub(crate) capabilities: Capabilities,
    pub(crate) agents: Agents,
    pub(crate) snapshots: SnapshotStore,
    crownui: CrownUiApps,
    crownui_sources: HashMap<String, CrownUiSource>,
    atspi: Option<AtspiSource>,
    browser: Option<RunningBrowser>,
    /// The compositor window that `open_url` made for each browser tab, by target id.
    tab_windows: HashMap<String, String>,
    pub(crate) typed_fields: TypedFields,
    pub(crate) callers: Callers,
    redaction: Redaction,
}

impl Daemon {
    pub(crate) fn new(compositor: Compositor, capabilities: Capabilities) -> Self {
        Self {
            compositor,
            capabilities,
            agents: Agents::default(),
            snapshots: SnapshotStore::default(),
            crownui: CrownUiApps::default(),
            crownui_sources: HashMap::new(),
            atspi: None,
            browser: None,
            tab_windows: HashMap::new(),
            typed_fields: TypedFields::default(),
            callers: Callers::default(),
            redaction: Redaction::default(),
        }
    }

    /// Registers the caller. The agent gets no workspace and no cursor until it needs them.
    ///
    /// # Errors
    ///
    /// Refuses a second hello on one connection, which would end the user's pause or stop.
    pub(crate) fn hello(
        &mut self,
        peer: PeerId,
        name: String,
        color: u32,
        agent_pid: u32,
    ) -> Result<u32, DaemonError> {
        let color = if color == 0 {
            DEFAULT_AGENT_COLOR
        } else {
            color
        };
        let agent = name.clone();
        let id = self.agents.register(peer, name, color, agent_pid)?;
        tracing::info!(target: AUDIT, %agent, agent_pid, "agent connected");
        Ok(id)
    }

    /// Destroys the agent's cursor. The compositor keeps its workspace as finished.
    pub(crate) fn goodbye(&mut self, peer: PeerId) {
        if let Some(agent) = self.agents.remove(peer) {
            if let Some(cursor) = agent.cursor.live() {
                let _ = self.compositor.destroy_cursor(cursor);
            }
            if let Some(workspace) = agent.workspace.id() {
                let _ = self.compositor.destroy_agent_workspace(workspace);
            }
            tracing::info!(target: AUDIT, agent = %agent.name, "agent disconnected");
        }
    }

    pub(crate) fn forget_departed(&mut self, is_connected: impl Fn(PeerId) -> bool) {
        let departed: Vec<PeerId> = self
            .agents
            .peers()
            .filter(|&peer| !is_connected(peer))
            .collect();
        for peer in departed {
            self.goodbye(peer);
        }
    }

    pub(crate) async fn list_windows(&mut self) -> Result<Vec<WindowInfo>, DaemonError> {
        let mut windows = self.compositor.windows()?;
        if let Some(browser) = &self.browser {
            let app_id = browser.choice.app_id();
            for tab in browser.handle.tabs().await? {
                let mut info = tab_window(tab, app_id);
                self.place_tab(&mut info, &windows);
                windows.push(info);
            }
        }
        Ok(windows)
    }

    fn place_tab(&self, tab: &mut WindowInfo, windows: &[WindowInfo]) {
        if let Some(id) = self.toplevel_of(&tab.identifier)
            && let Some(window) = windows
                .iter()
                .find(|w| w.identifier == id && !w.browser_tab)
        {
            tab.output.clone_from(&window.output);
            tab.workspace.clone_from(&window.workspace);
            tab.state = window.state;
            tab.bounds = window.bounds;
        }
    }

    /// The windows as callers of `policy` see them: for a redacted caller, secrets in titles
    /// replaced.
    pub(crate) async fn windows_for(
        &mut self,
        policy: RedactionPolicy,
    ) -> Result<Vec<WindowInfo>, DaemonError> {
        let mut windows = self.list_windows().await?;
        if policy == RedactionPolicy::Required {
            self.redaction.titles(&mut windows)?;
        }
        Ok(windows)
    }

    pub(crate) async fn window(&mut self, identifier: &str) -> Result<WindowInfo, DaemonError> {
        let windows = if identifier.starts_with(BROWSER_PREFIX) {
            self.list_windows().await?
        } else {
            self.compositor.windows()?
        };
        windows
            .into_iter()
            .find(|window| window.identifier == identifier)
            .ok_or_else(|| DaemonError::NoSuchWindow(identifier.to_owned()))
    }

    pub(crate) async fn snapshot(
        &mut self,
        identifier: &str,
        interactive_only: bool,
        policy: RedactionPolicy,
    ) -> Result<Snapshot, DaemonError> {
        self.refresh_typed_fields().await;
        if self.typed_fields.element_access(identifier) == ReadAccess::Refused {
            return Err(DaemonError::Sensitive(identifier.to_owned()));
        }
        let window = self.window(identifier).await?;
        if policy == RedactionPolicy::Required {
            Redaction::check_window(&window)?;
        }
        let (source, mut elements) = self.elements_of(&window).await?;
        self.typed_fields.hide_values(identifier, &mut elements);
        let snapshot = self
            .snapshots
            .take(WindowHandle(identifier.to_owned()), source, elements);
        let mut snapshot = if interactive_only {
            snapshot.interactive()
        } else {
            snapshot.clone()
        };
        if policy == RedactionPolicy::Required {
            self.redaction.elements(&mut snapshot.elements)?;
        }
        Ok(snapshot)
    }

    /// Searches the stored snapshot, whose typed fields are already hidden. For redacted
    /// callers the search runs on the elements with their secrets replaced.
    pub(crate) fn find(
        &mut self,
        identifier: &str,
        query: &Query,
        policy: RedactionPolicy,
    ) -> Result<Vec<Element>, DaemonError> {
        if self.typed_fields.element_access(identifier) == ReadAccess::Refused {
            return Err(DaemonError::Sensitive(identifier.to_owned()));
        }
        let Some(snapshot) = self.snapshots.current(&WindowHandle(identifier.to_owned())) else {
            return Ok(Vec::new());
        };
        if policy == RedactionPolicy::Required {
            let elements = snapshot.elements.clone();
            return Ok(self.redaction.find_elements(elements, query)?);
        }
        Ok(snapshot.find(query).into_iter().cloned().collect())
    }

    pub(crate) async fn act(
        &mut self,
        peer: PeerId,
        reference: &str,
        action: &Action,
    ) -> Result<ActOutcome, DaemonError> {
        let agent_name = self.agents.name(peer).to_owned();
        let Some(agent) = self.agents.get_mut(peer) else {
            return Err(DaemonError::NoHello);
        };
        if !agent.limiter.allow() {
            return Ok(ActOutcome::RateLimited);
        }
        let reference = match reference.parse::<crownos_ui_elements::ElementRef>() {
            Ok(reference) => reference,
            Err(error) => return Ok(ActOutcome::Failed(error.to_string())),
        };
        if let Err(outcome) = agent.check_ref(reference) {
            return Ok(outcome);
        }
        let (snapshot, element) = match self.snapshots.resolve(reference) {
            Ok(found) => found,
            Err(crownos_ui_elements::ResolveError::Stale(_, newer)) => {
                return Ok(ActOutcome::Stale(format!("@s{newer}")));
            }
            Err(error) => return Ok(ActOutcome::Failed(error.to_string())),
        };
        let guidance = matches!(action, Action::Highlight | Action::ClearHighlight);
        if element.secure && action.types() {
            tracing::warn!(target: AUDIT, agent = %agent_name, %reference, "refused to type into a secure element");
            return Ok(ActOutcome::Secure);
        }
        let element = element.clone();
        let identifier = snapshot.window.0.clone();
        tracing::info!(target: AUDIT, agent = %agent_name, window = %identifier, %reference, role = %element.role, name = %element.name, action = action.name(), "act");
        let window = self.window(&identifier).await?;
        let private = self.check_target(peer, &identifier)?;
        let background = matches!(
            action,
            Action::BackgroundActivate | Action::BackgroundType { .. }
        );
        if background && (!private || element.secure || element.source == Source::Ocr) {
            return Ok(ActOutcome::Failed(
                "Use an unprotected control on your own private workspace for background actions."
                    .into(),
            ));
        }
        if let Some(hold) = self.hold_now(peer)? {
            return Ok(hold.outcome());
        }
        if guidance && element.source != Source::Browser {
            let Some(id) = self.agents.get(peer).and_then(|agent| agent.workspace.id()) else {
                return Ok(ActOutcome::Failed(
                    "Begin a task before requesting guidance.".into(),
                ));
            };
            let bounds = if matches!(action, Action::ClearHighlight) {
                Bounds::default()
            } else if private
                || !window.state.activated
                || element.bounds.is_empty()
                || element.secure
            {
                return Ok(ActOutcome::Failed("Use a focused, visible control with known bounds. Explain its position without changing focus.".into()));
            } else {
                element.bounds
            };
            self.compositor.highlight(id, &identifier, bounds)?;
            return Ok(ActOutcome::Done);
        }
        if matches!(action, Action::BackgroundType { .. })
            && (element.value.as_deref().is_some_and(|v| !v.is_empty())
                || (element.source == Source::CrownUi && element.value.is_none()))
        {
            return Ok(ActOutcome::Failed(
                "Generated typing requires a known empty field.".into(),
            ));
        }
        self.acting_on(peer, &identifier);
        let result = match self.perform(&window, &element, action).await {
            Ok(result) => result,
            Err(SourceError::Unsupported(_)) if !guidance && !background => fallback(&element),
            Err(error) => return Ok(ActOutcome::Failed(error.to_string())),
        };
        if let ActResult::NeedsPointer { x, y } = result {
            if background || guidance || element.bounds.is_empty() {
                return Ok(ActOutcome::Failed(
                    "No semantic action or reliable pointer target. Read the control again.".into(),
                ));
            }
            let frames = match pointer_frames(&window, action, x, y) {
                Ok(frames) => frames,
                Err(message) => return Ok(ActOutcome::Failed(message.into())),
            };
            if self.capabilities.agent_cursor && !window.state.agent_workspace {
                return Ok(ActOutcome::Failed(CURSOR_OUT_OF_REACH.to_owned()));
            }
            if let Some(hold) = self.hold_now(peer)? {
                return Ok(hold.outcome());
            }
            let cursor = match self.pointer_of(peer) {
                Ok(cursor) => cursor,
                Err(outcome) => return Ok(outcome),
            };
            for frame in frames {
                self.compositor.inject(frame, cursor)?;
            }
        }
        Ok(ActOutcome::Done)
    }

    pub(crate) async fn perform(
        &mut self,
        window: &WindowInfo,
        element: &Element,
        action: &Action,
    ) -> Result<ActResult, SourceError> {
        match element.source {
            Source::Browser => {
                let target = window
                    .identifier
                    .strip_prefix(BROWSER_PREFIX)
                    .unwrap_or_default()
                    .to_owned();
                self.browser().await?.act(&target, element, action).await
            }
            Source::CrownUi => match self.crownui_sources.get_mut(&window.identifier) {
                Some(source) => source.act(element, action).await,
                None => Err(SourceError::Gone),
            },
            Source::Atspi => match &mut self.atspi {
                Some(atspi) => atspi.act_in(&window.identifier, element, action).await,
                None => Err(SourceError::Gone),
            },
            Source::Ocr => Ok(fallback(element)),
        }
    }

    async fn elements_of(
        &mut self,
        window: &WindowInfo,
    ) -> Result<(Source, Vec<Element>), DaemonError> {
        let crownui = self.crownui.clone();
        match route(window, |pid| crownui.endpoint_for_pid(pid).is_some())? {
            Route::Browser { target } => {
                let elements = self.browser().await?.elements(&target).await?;
                Ok((Source::Browser, elements))
            }
            Route::CrownUi { pid } => {
                let endpoint = crownui.endpoint_for_pid(pid).ok_or(SourceError::Gone)?;
                let token = std::env::var("CROWNMCP_TOKEN").ok();
                let stale = self
                    .crownui_sources
                    .get(&window.identifier)
                    .is_some_and(CrownUiSource::is_closed);
                if stale || !self.crownui_sources.contains_key(&window.identifier) {
                    let source = CrownUiSource::connect(&endpoint, token.as_deref()).await?;
                    self.crownui_sources
                        .insert(window.identifier.clone(), source);
                }
                let source = self
                    .crownui_sources
                    .get_mut(&window.identifier)
                    .ok_or(SourceError::Gone)?;
                Ok((Source::CrownUi, source.elements().await?))
            }
            Route::Atspi { pid } => {
                if self.atspi.is_none() {
                    self.atspi = Some(AtspiSource::connect().await?);
                }
                let atspi = self.atspi.as_mut().ok_or(SourceError::Gone)?;
                let multiple = self
                    .compositor
                    .windows()?
                    .iter()
                    .filter(|candidate| candidate.pid == window.pid)
                    .count()
                    > 1;
                Ok((
                    Source::Atspi,
                    atspi
                        .window_elements(pid, &window.identifier, &window.title, multiple)
                        .await?,
                ))
            }
        }
    }

    async fn running_browser(&mut self) -> Result<&RunningBrowser, SourceError> {
        if self
            .browser
            .as_mut()
            .is_none_or(|browser| !browser.handle.is_alive())
        {
            let choice = chosen_browser();
            if choice.engine() == BrowserEngine::Gecko {
                return Err(SourceError::BrowserUnsupported(choice.name()));
            }
            let profile_dir = default_profile_dir().join(choice.id());
            let handle = Browser::launch(Path::new(choice.executable()), &profile_dir, &[]).await?;
            self.browser = Some(RunningBrowser { choice, handle });
        }
        self.browser.as_ref().ok_or(SourceError::Gone)
    }

    /// The URL of an agent browser tab, or `None` when the tab is gone.
    pub(crate) async fn browser_tab_url(
        &mut self,
        target_id: &str,
    ) -> Result<Option<String>, DaemonError> {
        let tabs = self.browser().await?.tabs().await?;
        Ok(tabs
            .into_iter()
            .find(|tab| tab.target_id == target_id)
            .map(|tab| tab.url))
    }

    /// The running agent browser as its windows show it.
    pub(crate) fn browser_identity(&self) -> Option<BrowserIdentity<'static>> {
        let browser = self.browser.as_ref()?;
        Some(BrowserIdentity {
            app_id: browser.choice.app_id(),
            name: browser.choice.name(),
            pid: browser
                .handle
                .pid()
                .and_then(|pid| i32::try_from(pid).ok())?,
        })
    }

    /// Forgets the typed browser fields whose page navigated. A field that leaves the document
    /// stays: a page can put a new node with the same text in its place.
    async fn refresh_typed_fields(&mut self) {
        let fields = self.typed_fields.fields().to_vec();
        let mut gone = Vec::new();
        for field in fields {
            let Some(target_id) = field.view.strip_prefix(BROWSER_PREFIX) else {
                continue;
            };
            let current = self.main_frame_loader_id(target_id).await;
            if !field.is_live_in(current.as_deref()) {
                gone.push(field);
            }
        }
        self.typed_fields.retain(|field| !gone.contains(field));
    }

    /// The tab's current document, or `None` when the browser or the tab is gone.
    async fn main_frame_loader_id(&mut self, target_id: &str) -> Option<String> {
        let running = self.browser.as_mut()?;
        if !running.handle.is_alive() {
            return None;
        }
        running.handle.main_frame_loader_id(target_id).await.ok()
    }

    pub(crate) async fn browser(&mut self) -> Result<&Browser, SourceError> {
        Ok(&self.running_browser().await?.handle)
    }

    /// Opens the tab in a new browser window and moves that window to the caller's workspace.
    pub(crate) async fn open_url(
        &mut self,
        peer: PeerId,
        url: &str,
        policy: RedactionPolicy,
    ) -> Result<WindowInfo, DaemonError> {
        let workspace = self.own_workspace(peer)?;
        if workspace.is_some() && !self.capabilities.window_control {
            return Err(crownos_window_layer::WaylandError::Missing("window control").into());
        }
        self.running_browser().await?;
        let before = self.browser_toplevels()?;
        let browser = self.running_browser().await?;
        let app_id = browser.choice.app_id();
        let tab = browser.handle.open_in_new_window(url).await?;
        tracing::info!(target: AUDIT, agent = %self.agents.name(peer), target = %tab.target_id, workspace = ?workspace, "open url");
        if let Some(workspace) = workspace {
            self.move_new_browser_window(peer, &before, &tab.target_id, &workspace)
                .await?;
        }
        let mut window = tab_window(tab, app_id);
        self.place_tab(&mut window, &self.compositor.windows()?);
        if policy == RedactionPolicy::Required {
            self.redaction.titles(std::slice::from_mut(&mut window))?;
        }
        Ok(window)
    }

    /// The compositor windows of the agent browser.
    fn browser_toplevels(&self) -> Result<Vec<String>, DaemonError> {
        let Some(browser) = self.browser_identity() else {
            return Ok(Vec::new());
        };
        Ok(self
            .compositor
            .windows()?
            .into_iter()
            .filter(|window| !window.browser_tab && window.pid == browser.pid)
            .map(|window| window.identifier)
            .collect())
    }

    async fn move_new_browser_window(
        &mut self,
        peer: PeerId,
        before: &[String],
        target_id: &str,
        workspace: &str,
    ) -> Result<(), DaemonError> {
        let deadline = Instant::now() + NEW_WINDOW_WAIT;
        let opened = loop {
            let opened: Vec<String> = self
                .browser_toplevels()?
                .into_iter()
                .filter(|window| !before.contains(window))
                .collect();
            if !opened.is_empty() || Instant::now() >= deadline {
                break opened;
            }
            tokio::time::sleep(NEW_WINDOW_POLL).await;
        };
        let [window] = opened.as_slice() else {
            return Err(DaemonError::PlacementUnknown);
        };
        if let Some(hold) = self.hold_now(peer)? {
            return Err(match hold {
                Hold::Stopped => DaemonError::Held(hold),
                Hold::Paused => DaemonError::PlacementUnknown,
            });
        }
        self.compositor.move_to_workspace(window, workspace)?;
        loop {
            if self.compositor.windows()?.iter().any(|candidate| {
                candidate.identifier == *window
                    && candidate.state.agent_workspace
                    && crate::workspace_target::same_workspace(
                        Some(workspace),
                        &candidate.output,
                        &candidate.workspace,
                    )
            }) {
                self.tab_windows
                    .insert(target_id.to_owned(), window.clone());
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(DaemonError::PlacementUnknown);
            }
            tokio::time::sleep(NEW_WINDOW_POLL).await;
        }
    }

    /// The compositor window of `identifier`: the window itself, or for a browser tab the
    /// window that `open_url` made for it.
    pub(crate) fn toplevel_of<'identifier>(
        &'identifier self,
        identifier: &'identifier str,
    ) -> Option<&'identifier str> {
        match identifier.strip_prefix(BROWSER_PREFIX) {
            Some(target_id) => self.tab_windows.get(target_id).map(String::as_str),
            None => Some(identifier),
        }
    }

    pub(crate) async fn screenshot(
        &mut self,
        identifier: &str,
        sink: OwnedFd,
        policy: RedactionPolicy,
    ) -> Result<Screenshot, DaemonError> {
        self.refresh_typed_fields().await;
        if self.typed_fields.picture_access(identifier) == ReadAccess::Refused {
            return Err(DaemonError::Sensitive(identifier.to_owned()));
        }
        let checked = if policy == RedactionPolicy::Required {
            let window = self.window(identifier).await?;
            let (_, elements) = self.elements_of(&window).await?;
            Some((window, elements))
        } else {
            None
        };
        let (png, width, height) = match identifier.strip_prefix(BROWSER_PREFIX) {
            Some(target) => {
                let png = self.browser().await?.screenshot(target).await?;
                if let Some((window, elements)) = checked {
                    self.check_unchanged_after_capture(&window, &elements)
                        .await?;
                    self.redaction.browser_picture(&window, elements)?;
                }
                let (width, height) = png_size(&png);
                (png, width, height)
            }
            None => {
                let mut picture = self.compositor.screenshot(identifier)?;
                if let Some((window, elements)) = checked {
                    self.check_unchanged_after_capture(&window, &elements)
                        .await?;
                    self.redaction.picture(&window, elements, &mut picture)?;
                }
                (picture.to_png()?, picture.width, picture.height)
            }
        };
        let mut file = std::fs::File::from(sink);
        file.write_all(&png)?;
        Ok(Screenshot {
            width,
            height,
            png_bytes: u64::try_from(png.len()).unwrap_or(u64::MAX),
        })
    }

    /// The elements that are checked for secrets must describe the picture: they are read
    /// before the picture is taken and again after it, and a change refuses the picture.
    async fn check_unchanged_after_capture(
        &mut self,
        window: &WindowInfo,
        checked: &[Element],
    ) -> Result<(), DaemonError> {
        let (_, after_capture) = self.elements_of(window).await?;
        Redaction::check_unchanged(window, checked, &after_capture)?;
        Ok(())
    }

    pub(crate) async fn focus(
        &mut self,
        peer: PeerId,
        identifier: &str,
    ) -> Result<(), DaemonError> {
        self.check_target(peer, identifier)?;
        self.acting_on(peer, identifier);
        if let Some(target) = identifier.strip_prefix(BROWSER_PREFIX) {
            let target = target.to_owned();
            self.browser().await?.bring_to_front(&target).await?;
            return Ok(());
        }
        Ok(self.compositor.focus(identifier)?)
    }

    pub(crate) async fn close(
        &mut self,
        peer: PeerId,
        identifier: &str,
    ) -> Result<(), DaemonError> {
        self.check_target(peer, identifier)?;
        self.acting_on(peer, identifier);
        if let Some(target) = identifier.strip_prefix(BROWSER_PREFIX) {
            let target = target.to_owned();
            self.browser().await?.close_tab(&target).await?;
            self.snapshots.forget(&WindowHandle(identifier.to_owned()));
            self.tab_windows.remove(&target);
            return Ok(());
        }
        Ok(self.compositor.close(identifier)?)
    }

    pub(crate) fn forget(&mut self, identifier: &str) {
        self.snapshots.forget(&WindowHandle(identifier.to_owned()));
        self.typed_fields.forget_window(identifier);
        self.crownui_sources.remove(identifier);
        if let Some(atspi) = &mut self.atspi {
            atspi.forget(identifier);
        }
    }

    pub(crate) fn make_visible(&self, peer: PeerId, identifier: &str) -> Result<(), DaemonError> {
        self.check_target(peer, identifier)?;
        let window = self.toplevel_of(identifier).unwrap_or(identifier);
        Ok(self.compositor.make_visible(window)?)
    }

    /// Moves the window to the caller's workspace, or to the shared agent output of an older
    /// compositor.
    pub(crate) fn make_hidden(
        &mut self,
        peer: PeerId,
        identifier: &str,
    ) -> Result<(), DaemonError> {
        self.check_target(peer, identifier)?;
        let workspace = self.own_workspace(peer)?;
        let window = self.toplevel_of(identifier).unwrap_or(identifier);
        match workspace {
            Some(workspace) => self.compositor.move_to_workspace(window, &workspace)?,
            None => self.compositor.make_hidden(window)?,
        }
        self.snapshots.forget(&WindowHandle(identifier.to_owned()));
        Ok(())
    }

    /// Starts the program. With `headless` it opens on the caller's workspace.
    pub(crate) fn launch(
        &mut self,
        peer: PeerId,
        command: &[String],
        headless: bool,
    ) -> Result<u32, DaemonError> {
        let (program, arguments) = command
            .split_first()
            .ok_or_else(|| std::io::Error::other("an empty command"))?;
        let workspace = if headless {
            Some(
                self.own_workspace(peer)?
                    .unwrap_or_else(|| SHARED_AGENT_WORKSPACE.to_owned()),
            )
        } else {
            None
        };
        let mut child = tokio::process::Command::new(program);
        child
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(workspace) = &workspace {
            child.env("WORKSPACE", workspace);
        }
        let mut child = child.spawn()?;
        let pid = child
            .id()
            .ok_or_else(|| std::io::Error::other("missing process id"))?;
        tokio::spawn(async move {
            if let Err(error) = child.wait().await {
                tracing::warn!(pid, %error, "could not wait for launched program");
            }
        });
        tracing::info!(target: AUDIT, agent = %self.agents.name(peer), %program, workspace = ?workspace, pid, "launched");
        Ok(pid)
    }
}

/// What the daemon does itself when the source cannot: press or type at the element.
const fn fallback(element: &Element) -> ActResult {
    let (x, y) = element.bounds.center();
    ActResult::NeedsPointer { x, y }
}

/// Injected frames for `action` at window point `(x, y)`: the window's placement turns it into
/// a point on its output.
fn pointer_frames(
    window: &WindowInfo,
    action: &Action,
    x: i32,
    y: i32,
) -> Result<Vec<InputFrame>, &'static str> {
    let output = (!window.output.is_empty()).then(|| window.output.clone());
    let point = (
        f64::from(window.bounds.x + x),
        f64::from(window.bounds.y + y),
    );
    let click = |button| InputFrame::click_at(output.as_deref(), point.0, point.1, button);
    let move_to = InputFrame {
        events: vec![InputEvent::PointerTo {
            output: output.clone(),
            x: point.0,
            y: point.1,
        }],
        time_ms: 0,
    };
    Ok(match action {
        Action::Click | Action::Focus => vec![click(BTN_LEFT)],
        Action::DoubleClick => vec![click(BTN_LEFT), click(BTN_LEFT)],
        Action::Hover => vec![move_to],
        Action::BackgroundActivate | Action::BackgroundType { .. } => {
            return Err("Background input requires a semantic control");
        }
        Action::Highlight | Action::ClearHighlight => {
            return Err("Only browser elements support highlights");
        }
        Action::Scroll { dx, dy } => vec![
            move_to,
            InputFrame {
                events: vec![
                    InputEvent::Scroll {
                        vertical: true,
                        value: *dy,
                    },
                    InputEvent::Scroll {
                        vertical: false,
                        value: *dx,
                    },
                ],
                time_ms: 0,
            },
        ],
        Action::TypeText { text } => vec![
            click(BTN_LEFT),
            InputFrame {
                events: keyboard::text_events(text).ok_or(
                    "The fallback keyboard cannot type this text exactly. No keys were sent.",
                )?,
                time_ms: 0,
            },
        ],
        Action::SetValue { .. } => {
            return Err(
                "This control cannot replace a value directly. Check the field and use a supported edit.",
            );
        }
        Action::PressKey { keybind } => vec![InputFrame {
            events: keyboard::chord_events(keybind)
                .ok_or("Unsupported key combination. No keys were sent.")?,
            time_ms: 0,
        }],
    })
}

fn tab_window(tab: Tab, app_id: &str) -> WindowInfo {
    WindowInfo {
        identifier: format!("{BROWSER_PREFIX}{}", tab.target_id),
        app_id: app_id.to_owned(),
        title: if tab.title.is_empty() {
            tab.url
        } else {
            tab.title
        },
        pid: 0,
        bounds: Bounds::default(),
        output: String::new(),
        workspace: String::new(),
        state: WindowState::default(),
        browser_tab: true,
    }
}

/// Width and height from a PNG's IHDR chunk; zero when it is not a PNG.
fn png_size(png: &[u8]) -> (u32, u32) {
    let number = |offset: usize| {
        png.get(offset..offset + 4)
            .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
            .map(u32::from_be_bytes)
            .unwrap_or_default()
    };
    (number(16), number(20))
}

#[allow(
    dead_code,
    reason = "kept for the right-button fallback agents will ask for"
)]
const _: u32 = BTN_RIGHT;
