//! Only fixed role and source pairs can become tools. No UI text enters the tool catalog.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::PathBuf;

use crownos_ui_elements::{Element, Source};
use rmcp::model::Tool;
use serde_json::{Map, Value, json};

const CONTROLS: &[&str] = &[
    "button",
    "push_button",
    "toggle_button",
    "link",
    "checkbox",
    "check_box",
    "radio",
    "radio_button",
    "switch",
    "tab",
    "menu_item",
    "menuitem",
    "option",
    "list_item",
];
const FIELDS: &[&str] = &[
    "textbox",
    "text_box",
    "entry",
    "text_field",
    "searchbox",
    "text",
];
const SOURCES: &[(Source, &str)] = &[
    (Source::CrownUi, "crownui"),
    (Source::Atspi, "atspi"),
    (Source::Browser, "browser"),
];

#[derive(Debug, Clone, Copy)]
pub(crate) struct Definition {
    pub(crate) source: Source,
    pub(crate) role: &'static str,
}

impl Definition {
    fn all() -> impl Iterator<Item = (String, Self)> {
        SOURCES.iter().flat_map(|&(source, prefix)| {
            CONTROLS
                .iter()
                .chain(FIELDS)
                .map(move |&role| (format!("ui_{prefix}_{role}"), Self { source, role }))
        })
    }

    pub(crate) fn editable(self) -> bool {
        FIELDS.contains(&self.role)
    }

    pub(crate) fn supports(self, element: &Element) -> bool {
        if element.secure
            || element.source != self.source
            || element.role != self.role
            || element.name.trim().is_empty()
            || element.source_id.is_empty()
        {
            return false;
        }
        if self.editable() {
            return element.actions.iter().any(|action| action == "type_text");
        }
        element.actions.iter().any(|action| {
            matches!(
                action.as_str(),
                "click" | "press" | "activate" | "jump" | "toggle" | "do_default"
            )
        })
    }

    pub(crate) fn tool(self, name: String) -> Tool {
        let mut operations = vec![
            "locate",
            if self.editable() {
                "type_text"
            } else {
                "activate"
            },
        ];
        if self.source == Source::Browser {
            operations.push("highlight");
        }
        let mut properties = Map::from_iter([
            ("window".into(), json!({"type":"string","minLength":1})),
            (
                "name".into(),
                json!({"type":"string","minLength":1,"description":"Exact accessible label in this window"}),
            ),
            (
                "operation".into(),
                json!({"type":"string","enum":operations,"default":"locate"}),
            ),
        ]);
        if self.editable() {
            properties.insert("text".into(),json!({"type":"string","minLength":1,"description":"Only for type_text in an empty field. Never supply a secret."}));
        }
        properties.insert("observe".into(), json!({
            "type":"object","required":["window"],
            "description":"Same input as observe. Supply window, optional role, name, text and wait_ms."
        }));
        let schema = Map::from_iter([
            ("type".into(), json!("object")),
            ("properties".into(), Value::Object(properties)),
            ("required".into(), json!(["window", "name"])),
            ("additionalProperties".into(), json!(false)),
        ]);
        Tool::new(
            name,
            format!(
                "Find one enabled {}. Edits require your private workspace. Verify with observe.",
                self.role
            ),
            schema,
        )
    }
}

#[derive(Default)]
pub(crate) struct Catalog {
    directory: Option<PathBuf>,
    pub(crate) tools: BTreeMap<String, Definition>,
    pub(crate) changed: bool,
    pub(crate) automatic: bool,
}

impl Catalog {
    pub(crate) fn load(agent: &str) -> Self {
        if agent.is_empty() || agent.len() > 100 {
            return Self::default();
        }
        let mut namespace = String::new();
        for byte in agent.bytes() {
            let _ = write!(namespace, "{byte:02x}");
        }
        let root = std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")));
        let mut catalog = Self {
            directory: root
                .filter(|path| path.is_absolute())
                .map(|r| r.join("crownos/computer-use/tools-v2").join(namespace)),
            ..Self::default()
        };
        catalog.refresh();
        catalog.changed = false;
        catalog
    }

    pub(crate) const fn persistent(&self) -> bool {
        self.directory.is_some()
    }

    /// Reconcile other bridges on the next catalog request without a polling task.
    pub(crate) fn refresh(&mut self) {
        let Some(directory) = &self.directory else {
            return;
        };
        let markers: BTreeSet<_> = match fs::read_dir(directory) {
            Ok(entries) => entries
                .flatten()
                .filter(|e| e.metadata().is_ok_and(|m| m.is_file() && m.len() == 0))
                .filter_map(|e| e.file_name().into_string().ok())
                .collect(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => BTreeSet::new(),
            Err(_) => {
                self.directory = None;
                return;
            }
        };
        let tools: BTreeMap<_, _> = Definition::all()
            .filter(|(name, _)| markers.contains(name))
            .collect();
        self.changed |= self.tools.keys().ne(tools.keys());
        self.tools = tools;
    }

    fn persist(&self, name: &str) -> io::Result<()> {
        let Some(directory) = &self.directory else {
            return Ok(());
        };
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)?;
        let path = directory.join(name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(_) => Ok(()),
            Err(error)
                if error.kind() == io::ErrorKind::AlreadyExists
                    && fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() == 0) =>
            {
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) fn discover(&mut self, elements: &[Element]) -> Vec<String> {
        self.refresh();
        let mut available = Vec::new();
        for (name, definition) in
            Definition::all().filter(|(_, def)| elements.iter().any(|e| def.supports(e)))
        {
            if !self.tools.contains_key(&name) {
                if self.persist(&name).is_err() {
                    self.directory = None;
                }
                self.tools.insert(name.clone(), definition);
                self.changed = true;
            }
            available.push(name);
        }
        available
    }

    pub(crate) fn remove(&mut self, name: &str) -> io::Result<()> {
        if !self.tools.contains_key(name) {
            return Err(io::Error::other("Unknown generated tool"));
        }
        if let Some(directory) = &self.directory
            && let Err(error) = fs::remove_file(directory.join(name))
            && error.kind() != io::ErrorKind::NotFound
        {
            return Err(error);
        }
        self.tools.remove(name);
        self.changed = true;
        Ok(())
    }
}
