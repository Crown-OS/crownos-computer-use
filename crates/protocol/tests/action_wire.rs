use crownos_computer_use_protocol::computer_use::act;
use crownos_ipc::postcard;
use crownos_ui_elements::Action;

#[test]
fn every_action_crosses_the_daemon_socket() -> Result<(), postcard::Error> {
    let actions = [
        Action::Click,
        Action::DoubleClick,
        Action::Hover,
        Action::Highlight,
        Action::ClearHighlight,
        Action::BackgroundActivate,
        Action::BackgroundType {
            text: "test".into(),
        },
        Action::Focus,
        Action::TypeText {
            text: "hello".to_owned(),
        },
        Action::PressKey {
            keybind: "Ctrl+A".to_owned(),
        },
        Action::Scroll { dx: 0.0, dy: 120.0 },
        Action::SetValue {
            value: "world".to_owned(),
        },
    ];
    for action in actions {
        let request = act {
            reference: "@s1:e1".to_owned(),
            action: action.clone(),
        };
        let decoded: act = postcard::from_bytes(&postcard::to_stdvec(&request)?)?;
        assert_eq!(decoded.action, action);
    }
    Ok(())
}
