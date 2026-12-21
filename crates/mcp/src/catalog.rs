use crownos_ui_elements::Source;
pub(crate) use crownos_ui_elements::catalog::{Catalog, Definition};
use rmcp::model::Tool;
use serde_json::{Map, Value, json};

pub(crate) fn tool(definition: Definition, name: String) -> Tool {
    let mut operations = vec![
        "locate",
        if definition.editable() {
            "type_text"
        } else {
            "activate"
        },
    ];
    if definition.source == Source::Browser {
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
    if definition.editable() {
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
            definition.role
        ),
        schema,
    )
}
