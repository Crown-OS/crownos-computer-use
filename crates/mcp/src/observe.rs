use std::time::Duration;

use crownos_ui_elements::{Query, Snapshot};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::{Instant, sleep};

use crate::bridge::Bridge;

pub(crate) const SCHEMA: &str = r#"{
    "type":"object","additionalProperties":false,"required":["window"],
    "properties":{
        "window":{"type":"string","minLength":1},
        "role":{"type":"string","minLength":1,"description":"Exact snake_case role"},
        "name":{"type":"string","minLength":1,"description":"Exact accessible name, ASCII case insensitive"},
        "text":{"type":"string","minLength":1,"description":"Substring of name or value, ignoring case"},
        "interactive_only":{"type":"boolean","default":false},
        "include_bounds":{"type":"boolean","default":false,"description":"Include native window or browser viewport bounds. Missing geometry is null."},
        "limit":{"type":"integer","minimum":1,"maximum":100,"default":40},
        "wait_ms":{"type":"integer","minimum":0,"maximum":5000,"default":0,"description":"With a filter, retry reads until a match. Never repeats an action."}
    }
}"#;

#[derive(Deserialize)]
#[serde(try_from = "Arguments")]
pub(crate) struct Observation {
    window: String,
    query: Query,
    interactive_only: bool,
    include_bounds: bool,
    limit: usize,
    wait: Duration,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    window: String,
    role: Option<String>,
    name: Option<String>,
    text: Option<String>,
    #[serde(default)]
    interactive_only: bool,
    #[serde(default)]
    include_bounds: bool,
    limit: Option<usize>,
    #[serde(default)]
    wait_ms: u64,
}

impl TryFrom<Arguments> for Observation {
    type Error = &'static str;

    fn try_from(args: Arguments) -> Result<Self, Self::Error> {
        let limit = args.limit.unwrap_or(40);
        if !(1..=100).contains(&limit) || args.wait_ms > 5000 {
            return Err("use limit 1..100 and wait_ms 0..5000");
        }
        let filters = [&args.role, &args.name, &args.text];
        if args.window.trim().is_empty()
            || filters
                .iter()
                .any(|s| s.as_ref().is_some_and(|s| s.trim().is_empty()))
        {
            return Err("window and filters must be nonempty");
        }
        if args.wait_ms > 0 && filters.iter().all(|s| s.is_none()) {
            return Err("give role, name or text to wait for");
        }
        Ok(Self {
            window: args.window,
            query: Query {
                role: args.role,
                name: args.name,
                text: args.text,
            },
            interactive_only: args.interactive_only,
            include_bounds: args.include_bounds,
            limit,
            wait: Duration::from_millis(args.wait_ms),
        })
    }
}

impl Observation {
    pub(crate) async fn read(&self, bridge: &Bridge) -> Result<Value, crownos_ipc::Error> {
        self.read_from(bridge, None).await
    }

    /// An insertion already reads the field back. Use that fresh tree for the first check.
    pub(crate) async fn read_from(
        &self,
        bridge: &Bridge,
        readback: Option<Snapshot>,
    ) -> Result<Value, crownos_ipc::Error> {
        let started = Instant::now();
        let mut delay = Duration::from_millis(60);
        let mut initial = readback.filter(|tree| tree.window.0 == self.window);
        loop {
            let snapshot = match initial.take() {
                Some(mut tree) => {
                    if self.interactive_only {
                        tree.elements
                            .retain(crownos_ui_elements::Element::is_interactive);
                    }
                    tree
                }
                None => {
                    bridge
                        .snapshot(self.window.clone(), self.interactive_only)
                        .await?
                }
            };
            let matches = snapshot.find(&self.query);
            let remaining = self.wait.saturating_sub(started.elapsed());
            if !matches.is_empty() || remaining.is_zero() {
                let mut result = self.result(&snapshot, &matches, started.elapsed());
                let mut catalog = bridge.catalog.lock().await;
                if catalog.automatic
                    && let Some(fields) = result.as_object_mut()
                {
                    fields.insert("tools".into(), json!(catalog.discover(&snapshot.elements)));
                    fields.insert("persistent".into(), json!(catalog.persistent()));
                }
                return Ok(result);
            }
            sleep(delay.min(remaining)).await;
            delay = (delay * 2).min(Duration::from_millis(500));
        }
    }

    fn result(
        &self,
        snapshot: &Snapshot,
        matches: &[&crownos_ui_elements::Element],
        elapsed: Duration,
    ) -> Value {
        let elements: Vec<_> = matches
            .iter()
            .take(self.limit)
            .map(|element| {
                let mut item = json!({
                    "ref": element.reference, "role": element.role, "name": element.name,
                    "actions": element.actions,
                });
                if let Some(fields) = item.as_object_mut() {
                    if self.include_bounds {
                        fields.insert(
                            "bounds".into(),
                            json!((!element.bounds.is_empty()).then_some(element.bounds)),
                        );
                    }
                    if element.secure {
                        fields.insert("secure".into(), json!(true));
                    } else if let Some(value) = &element.value {
                        fields.insert("value".into(), json!(value));
                    }
                }
                item
            })
            .collect();
        json!({
            "window": snapshot.window, "snapshot": snapshot.id, "source": snapshot.source,
            "matches": matches.len(), "truncated": matches.len() > self.limit,
            "timed_out": !self.wait.is_zero() && matches.is_empty(),
            "elapsed_ms": elapsed.as_millis(), "elements": elements
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crownos_ui_elements::{Bounds, Element, ElementRef, SnapshotId, Source, WindowHandle};

    #[test]
    fn rejects_bad_checks_before_an_action() {
        for bad in [
            json!({"window":" "}),
            json!({"window":"1","wait_ms":1}),
            json!({"window":"1","role":"button","wait_ms":5001}),
            json!({"window":"1","text":" "}),
            json!({"window":"1","limit":0}),
            json!({"window":"1","limit":101}),
            json!({"window":"1","typo":"Save"}),
        ] {
            assert!(serde_json::from_value::<Observation>(bad).is_err());
        }
    }

    #[test]
    fn limits_results_without_renumbering_or_exposing_secrets() -> anyhow::Result<()> {
        let check: Observation =
            serde_json::from_value(json!({"window":"1","name":"SAVE","limit":1,"wait_ms":50}))?;
        let snapshot = Snapshot {
            id: SnapshotId(7),
            window: WindowHandle("1".into()),
            source: Source::CrownUi,
            elements: (2..4)
                .map(|index| Element {
                    reference: ElementRef {
                        snapshot: SnapshotId(7),
                        index,
                    },
                    role: "button".into(),
                    name: "Save".into(),
                    value: Some("hidden".into()),
                    bounds: Bounds::default(),
                    actions: vec!["click".into()],
                    secure: true,
                    source: Source::CrownUi,
                    source_id: "internal".into(),
                    depth: 0,
                })
                .collect(),
        };
        let secret_search = Query {
            text: Some("hidden".to_owned()),
            ..Query::default()
        };
        assert!(snapshot.find(&secret_search).is_empty());
        let matches = snapshot.find(&check.query);
        let value = check.result(&snapshot, &matches, Duration::ZERO);
        assert_eq!(value.get("matches"), Some(&json!(2)));
        assert_eq!(value.get("truncated"), Some(&json!(true)));
        assert_eq!(
            value.get("elements"),
            Some(
                &json!([{"ref":"@s7:e2","role":"button","name":"Save","actions":["click"],"secure":true}])
            )
        );
        assert_eq!(
            check.result(&snapshot, &[], check.wait).get("timed_out"),
            Some(&json!(true))
        );
        Ok(())
    }
}
