//! Only fixed role and source pairs can become tools. No UI text enters the tool catalog.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::PathBuf;

use crate::{Element, Source};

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
pub struct Definition {
    pub source: Source,
    pub role: &'static str,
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

    pub fn editable(self) -> bool {
        FIELDS.contains(&self.role)
    }

    pub fn supports(self, element: &Element) -> bool {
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
}

/// # Errors
///
/// Fails if the label does not select exactly one eligible control.
pub fn unique<'a>(
    elements: &'a [Element],
    definition: Definition,
    name: &str,
) -> Result<&'a Element, &'static str> {
    let mut matches = elements
        .iter()
        .filter(|e| e.name == name && definition.supports(e));
    let element = matches
        .next()
        .ok_or("No matching enabled, unprotected control. Read the window again.")?;
    if matches.next().is_some() {
        return Err("Ambiguous label. Inspect snapshot and choose a specific ref.");
    }
    Ok(element)
}

#[derive(Debug, Default)]
pub struct Catalog {
    directory: Option<PathBuf>,
    pub tools: BTreeMap<String, Definition>,
    pub changed: bool,
    pub automatic: bool,
}

impl Catalog {
    /// A standalone profile has no mutable disk catalog.
    pub fn single(name: &str) -> Option<Self> {
        let entry = Definition::all().find(|(candidate, _)| candidate == name)?;
        Some(Self {
            tools: BTreeMap::from([entry]),
            ..Self::default()
        })
    }

    pub fn load(agent: &str) -> Self {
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

    pub const fn persistent(&self) -> bool {
        self.directory.is_some()
    }

    /// Reconcile other bridges on the next catalog request without a polling task.
    pub fn refresh(&mut self) {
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

    pub fn discover(&mut self, elements: &[Element]) -> Vec<String> {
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

    /// # Errors
    ///
    /// Fails for an unknown tool or when its persistent marker cannot be removed.
    pub fn remove(&mut self, name: &str) -> io::Result<()> {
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
