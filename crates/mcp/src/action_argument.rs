//! The `act` tool's `action` argument: `{"action": "click"}`, `{"action": "type_text", "text": ...}`.

use crownos_ui_elements::Action;
use serde::Deserialize;

/// Reads the internally tagged JSON form into [`Action`]. The compiler makes sure that each
/// variant here agrees with [`Action`].
#[derive(Deserialize)]
#[serde(remote = "Action", tag = "action", rename_all = "snake_case")]
pub(crate) enum ActionArgument {
    Click,
    DoubleClick,
    Hover,
    Focus,
    TypeText {
        text: String,
    },
    PressKey {
        keybind: String,
    },
    Scroll {
        dx: f64,
        dy: f64,
    },
    SetValue {
        value: String,
    },
    Highlight,
    ClearHighlight,
    #[serde(skip)]
    BackgroundActivate,
    #[serde(skip)]
    BackgroundType {
        text: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[derive(Deserialize)]
    struct Argument(#[serde(with = "ActionArgument")] Action);

    fn read(value: serde_json::Value) -> Result<Action, serde_json::Error> {
        serde_json::from_value::<Argument>(value).map(|Argument(action)| action)
    }

    #[test]
    fn reads_the_documented_tool_arguments() -> Result<(), serde_json::Error> {
        assert_eq!(read(json!({ "action": "click" }))?, Action::Click);
        assert_eq!(
            read(json!({ "action": "type_text", "text": "hi" }))?,
            Action::TypeText {
                text: "hi".to_owned()
            }
        );
        assert_eq!(
            read(json!({ "action": "scroll", "dx": 0, "dy": 120 }))?,
            Action::Scroll { dx: 0.0, dy: 120.0 }
        );
        assert!(read(json!("click")).is_err());
        Ok(())
    }
}
