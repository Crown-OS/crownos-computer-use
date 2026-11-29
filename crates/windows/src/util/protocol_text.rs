//! Text for the agent protocols. The compositor ends the whole connection with a protocol error
//! when a name or a tag is empty, longer than 32 bytes or holds a control character, so the
//! daemon makes each text safe before it sends it.

use std::borrow::Cow;

/// The byte limit of a name or a tag in the agent protocols.
pub const MAX_BYTES: usize = 32;

/// `text` without control characters, cut at a character boundary to `MAX_BYTES`, or
/// `fallback` when nothing is left.
pub fn protocol_text<'text>(text: &'text str, fallback: &'text str) -> Cow<'text, str> {
    let trimmed = text.trim();
    let clean: Cow<'text, str> = if trimmed.chars().any(char::is_control) {
        let printable: String = trimmed
            .chars()
            .filter(|character| !character.is_control())
            .collect();
        Cow::Owned(printable.trim().to_owned())
    } else {
        Cow::Borrowed(trimmed)
    };
    if clean.is_empty() {
        return Cow::Borrowed(fallback);
    }
    if clean.len() <= MAX_BYTES {
        return clean;
    }
    let end = (0..=MAX_BYTES)
        .rev()
        .find(|&index| clean.is_char_boundary(index))
        .unwrap_or_default();
    Cow::Owned(clean.get(..end).unwrap_or_default().trim_end().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_clean_text_is_borrowed() {
        assert!(matches!(
            protocol_text("Edit website text", "Agent"),
            Cow::Borrowed("Edit website text")
        ));
    }

    #[test]
    fn control_characters_go_and_empty_text_takes_the_fallback() {
        assert_eq!(protocol_text("Book\ntrain", "Agent"), "Booktrain");
        assert_eq!(protocol_text(" \t\n", "Agent"), "Agent");
        assert_eq!(protocol_text("", "Agent"), "Agent");
    }

    #[test]
    fn long_text_is_cut_at_a_character_boundary() {
        let long = "é".repeat(40);
        let cut = protocol_text(&long, "Agent");
        assert!(cut.len() <= MAX_BYTES);
        assert_eq!(cut.chars().count(), MAX_BYTES / 2);
    }
}
