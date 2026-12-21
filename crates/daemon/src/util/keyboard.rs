use crownos_window_layer::{InputEvent, util::keymap};

const KEY_LEFTCTRL: u32 = 29;
const KEY_LEFTALT: u32 = 56;
const KEY_LEFTSHIFT: u32 = 42;
const KEY_LEFTMETA: u32 = 125;

pub(crate) fn text_events(text: &str) -> Option<Vec<InputEvent>> {
    (!text.is_empty() && text.chars().all(|c| keymap::key_for(c).is_some()))
        .then(|| keymap::type_text(text))
}

pub(crate) fn chord_events(keybind: &str) -> Option<Vec<InputEvent>> {
    let mut modifiers = Vec::new();
    let mut parts = keybind.split('+').map(str::trim);
    let key = parts.next_back()?.to_ascii_lowercase();
    for part in parts {
        let modifier = match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => KEY_LEFTCTRL,
            "alt" => KEY_LEFTALT,
            "shift" => KEY_LEFTSHIFT,
            "super" | "meta" => KEY_LEFTMETA,
            _ => return None,
        };
        if modifiers.contains(&modifier) {
            return None;
        }
        modifiers.push(modifier);
    }
    let key = match key.as_str() {
        "enter" | "return" => 28,
        "tab" => 15,
        "escape" | "esc" => 1,
        "backspace" => 14,
        "delete" => 111,
        "up" => 103,
        "down" => 108,
        "left" => 105,
        "right" => 106,
        "home" => 102,
        "end" => 107,
        "pageup" => 104,
        "pagedown" => 109,
        "space" => 57,
        other if other.len() == 1 => {
            let (code, shift) = keymap::key_for(other.chars().next()?)?;
            if shift && !modifiers.contains(&KEY_LEFTSHIFT) {
                modifiers.push(KEY_LEFTSHIFT);
            }
            code
        }
        _ => return None,
    };
    let press = |code| InputEvent::Key {
        code,
        pressed: true,
    };
    let release = |code| InputEvent::Key {
        code,
        pressed: false,
    };
    let mut events: Vec<InputEvent> = modifiers.iter().map(|code| press(*code)).collect();
    events.push(press(key));
    events.push(release(key));
    events.extend(modifiers.iter().rev().map(|code| release(*code)));
    Some(events)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_the_whole_input_when_any_part_is_invalid() {
        for text in ["", "café", "ab🙂cd"] {
            assert!(text_events(text).is_none());
        }
        for chord in ["Ctrl+Unknown", "Ctrl+", "A+B", "Ctrl+Control+A", "Shift"] {
            assert!(chord_events(chord).is_none());
        }
        assert_eq!(text_events("Ab").map(|events| events.len()), Some(6));
        assert_eq!(
            chord_events("Ctrl+Shift+A").map(|events| events.len()),
            Some(6)
        );
        assert_eq!(chord_events("?").map(|events| events.len()), Some(4));
    }
}
