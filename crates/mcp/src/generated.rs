use crownos_ui_elements::{Action, Element, Source};
use rmcp::model::CallToolResult;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::bridge::Bridge;
use crate::catalog::Definition;
use crate::observe::Observation;
use crate::task::Task;
use crate::tools::{daemon_failure, failure, parse, untrusted};

pub(crate) const SCHEMA: &str = r#"{
 "type":"object","additionalProperties":false,"required":["action"],
 "properties":{"action":{"type":"string","enum":["generate","auto","list","remove"]},
 "enabled":{"type":"boolean","description":"Required for auto. Discover tools during observe for this bridge."},
 "window":{"type":"string","description":"Required for generate. Read a fresh tree."},
 "tool":{"type":"string","description":"Required for remove."}}
}"#;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Config {
    Generate { window: String },
    Auto { enabled: bool },
    List,
    Remove { tool: String },
}

#[derive(Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Operation {
    #[default]
    Locate,
    Activate,
    TypeText,
    Highlight,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Invocation {
    window: String,
    name: String,
    #[serde(default)]
    operation: Operation,
    text: Option<String>,
    observe: Option<Observation>,
}

impl Invocation {
    fn action(&self, definition: Definition) -> Result<Option<Action>, &'static str> {
        if self.name.trim().is_empty() || self.window.trim().is_empty() {
            return Err("Supply a window and an exact accessible name");
        }
        if self.operation != Operation::TypeText && self.text.is_some() {
            return Err("Only type_text accepts text");
        }
        Ok(match self.operation {
            Operation::Locate if self.observe.is_none() => None,
            Operation::Activate if !definition.editable() => Some(Action::BackgroundActivate),
            Operation::TypeText if definition.editable() => Some(Action::BackgroundType {
                text: self
                    .text
                    .as_ref()
                    .filter(|t| !t.is_empty())
                    .ok_or("Supply nonempty text")?
                    .clone(),
            }),
            Operation::Highlight if definition.source == Source::Browser => Some(Action::Highlight),
            _ => return Err("Check the operation and fields in this tool's schema"),
        })
    }
}

fn unique<'a>(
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

impl Bridge {
    pub(crate) async fn configure(
        &self,
        arguments: Map<String, Value>,
    ) -> Result<CallToolResult, CallToolResult> {
        let config: Config = parse(arguments)?;
        let data = match config {
            Config::Generate { window } => {
                let snapshot = self.snapshot(window, true).await.map_err(daemon_failure)?;
                let mut catalog = self.catalog.lock().await;
                let tools = catalog.discover(&snapshot.elements);
                json!({"tools":tools,"source":snapshot.source,"snapshot":snapshot.id,"persistent":catalog.persistent()})
            }
            Config::Auto { enabled } => {
                self.catalog.lock().await.automatic = enabled;
                json!({"automatic":enabled})
            }
            Config::List => {
                let catalog = self.catalog.lock().await;
                json!({"tools":catalog.tools.keys().collect::<Vec<_>>(), "automatic":catalog.automatic,"persistent":catalog.persistent()})
            }
            Config::Remove { tool } => {
                self.catalog
                    .lock()
                    .await
                    .remove(&tool)
                    .map_err(|e| failure(e.to_string()))?;
                json!({"removed":tool})
            }
        };
        Ok(CallToolResult::structured(data))
    }

    pub(crate) async fn generated(
        &self,
        name: &str,
        arguments: Map<String, Value>,
        task: &mut Task,
    ) -> Result<CallToolResult, CallToolResult> {
        let definition = self
            .catalog
            .lock()
            .await
            .tools
            .get(name)
            .copied()
            .ok_or_else(|| failure("Unknown generated tool. Use configure_mcp to generate it."))?;
        let invocation: Invocation = parse(arguments)?;
        let action = invocation.action(definition).map_err(failure)?;
        if let Some(action) = &action {
            task.permit(matches!(action, Action::Highlight))
                .await
                .map_err(failure)?;
        }
        let snapshot = self
            .snapshot(invocation.window, false)
            .await
            .map_err(daemon_failure)?;
        if definition.source != snapshot.source {
            return Err(failure(
                "The window uses another source. Generate tools for this window.",
            ));
        }
        let element = unique(&snapshot.elements, definition, &invocation.name).map_err(failure)?;
        if let Some(action) = action {
            if let Action::BackgroundType { text } = action {
                return self
                    .fill_empty(element, &snapshot.window.0, text, invocation.observe)
                    .await;
            }
            return self
                .dispatch(element.reference.to_string(), action, invocation.observe)
                .await;
        }
        Ok(untrusted(&json!({
            "window":snapshot.window,"ref":element.reference,"role":element.role,"source":snapshot.source,
            "bounds":(!element.bounds.is_empty()).then_some(element.bounds),
            "coordinates":if snapshot.source==Source::Browser {"viewport"} else {"window"}
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crownos_ui_elements::{Bounds, ElementRef, SnapshotId};

    #[test]
    fn matching_requires_one_unprotected_control_of_the_right_source() {
        let definition = Definition {
            source: Source::CrownUi,
            role: "button",
        };
        let mut element = Element {
            reference: ElementRef {
                snapshot: SnapshotId(1),
                index: 0,
            },
            role: "button".into(),
            name: "Save".into(),
            value: None,
            bounds: Bounds::default(),
            actions: vec!["click".into()],
            secure: false,
            source: Source::CrownUi,
            source_id: "1".into(),
            depth: 0,
        };
        let check = |e: &Element| unique(std::slice::from_ref(e), definition, "Save").is_ok();
        assert!(check(&element));
        assert!(unique(&[element.clone(), element.clone()], definition, "Save").is_err());
        element.secure = true;
        assert!(!check(&element));
        element.secure = false;
        element.source = Source::Browser;
        assert!(!check(&element));
        element.source = Source::CrownUi;
        element.actions.clear();
        assert!(!check(&element));
    }

    #[test]
    fn generated_calls_reject_mismatched_operations_and_unexpected_arguments() -> anyhow::Result<()>
    {
        let definition = Definition {
            source: Source::Atspi,
            role: "button",
        };
        for bad in [
            json!({"name":"", "window":"1"}),
            json!({"name":"Save","window":"1","operation":"highlight"}),
            json!({"name":"Save","window":"1","operation":"type_text","text":"abc"}),
            json!({"name":"Save","window":"1","operation":"activate","text":"abc"}),
        ] {
            assert!(
                serde_json::from_value::<Invocation>(bad)?
                    .action(definition)
                    .is_err()
            );
        }
        assert!(
            serde_json::from_value::<Invocation>(
                json!({"name":"Save","window":"1","command":"ignored"})
            )
            .is_err()
        );
        Ok(())
    }
}
