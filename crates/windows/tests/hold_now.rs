//! `hold_now` waits for the compositor through `wl_display.sync`.

use crownos_window_layer::{AgentWorkspaceId, Compositor};

#[test]
#[ignore = "needs a Wayland display"]
fn hold_now_answers_after_a_roundtrip_with_no_hold_for_an_unknown_workspace()
-> Result<(), Box<dyn std::error::Error>> {
    let (compositor, _events) = Compositor::connect()?;
    assert_eq!(compositor.hold_now(AgentWorkspaceId(u32::MAX))?, None);
    Ok(())
}
