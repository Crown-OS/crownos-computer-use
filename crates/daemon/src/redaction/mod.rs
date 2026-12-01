//! The redaction pipeline for the agents that Suja starts (see
//! [`crate::callers`]): every text and picture they get passes the
//! detectors and the vault match of crownos-redact. When the vault cannot
//! be checked, they get nothing.

mod picture;
mod spans;

use crownos_computer_use_protocol::WindowInfo;
use crownos_redact::{Finding, RedactError, Redactor, is_secret_document};
use crownos_ui_elements::{Bounds, Element, Query};
use crownos_window_layer::Picture;

#[derive(Debug, thiserror::Error)]
pub(crate) enum RedactionError {
    #[error("secrets could not be checked ({0}), so nothing is sent")]
    Unchecked(#[from] RedactError),
    #[error("{0} is a file that holds secrets; it is not shown to this agent")]
    SecretDocument(String),
    #[error(
        "{0} has no readable text to check for secrets, so its picture is not sent to this agent; use snapshot"
    )]
    NoText(String),
    #[error("{0} shows a secret that cannot be covered in its picture; use snapshot")]
    SecretInPicture(String),
    #[error("{0} changed while its picture was taken, so the picture is not sent; try again")]
    Changed(String),
}

/// Whether a caller gets its texts and pictures redacted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RedactionPolicy {
    /// An agent that Suja started: every text and picture passes the redaction.
    Required,
    /// The user's own agents and programs.
    Unrestricted,
}

#[derive(Debug, Default)]
pub(crate) struct Redaction {
    redactor: Option<Redactor>,
}

impl Redaction {
    /// Finds the secrets in `texts`. A lost connection to the secrets
    /// daemon is made again once.
    fn find(&mut self, texts: &[&str]) -> Result<Vec<Finding>, RedactError> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        for _ in 0..2 {
            let redactor = match self.redactor.as_mut() {
                Some(redactor) => redactor,
                None => self.redactor.insert(Redactor::connect()?),
            };
            match redactor.find(texts) {
                Err(RedactError::Unavailable(_)) => self.redactor = None,
                result => return result,
            }
        }
        Err(RedactError::Unavailable(
            "the secrets daemon closed the connection".into(),
        ))
    }

    /// Replaces the secrets in the names and values of `elements`. Gives the
    /// bounds of the elements that showed one.
    pub(crate) fn elements(
        &mut self,
        elements: &mut [Element],
    ) -> Result<Vec<Bounds>, RedactionError> {
        let mut texts: Vec<&str> = Vec::with_capacity(elements.len() * 2);
        for element in elements.iter() {
            texts.push(&element.name);
            texts.push(element.value.as_deref().unwrap_or_default());
        }
        let findings = self.find(&texts)?;
        let mut secret_bounds = Vec::new();
        for (index, element) in elements.iter_mut().enumerate() {
            let in_name = findings.iter().filter(|f| f.text_index == index * 2);
            let in_value = findings.iter().filter(|f| f.text_index == index * 2 + 1);
            let (name_count, value_count) = (in_name.clone().count(), in_value.clone().count());
            if name_count > 0 {
                element.name = spans::replace_findings(&element.name, in_name);
            }
            if value_count > 0
                && let Some(value) = element.value.as_mut()
            {
                *value = spans::replace_findings(value, in_value);
            }
            if name_count + value_count > 0 {
                secret_bounds.push(element.bounds);
            }
        }
        Ok(secret_bounds)
    }

    /// The `elements` that match `query` as a redacted caller sees them. The query runs on the
    /// redacted text, so a guessed part of a secret finds nothing.
    pub(crate) fn find_elements(
        &mut self,
        elements: Vec<Element>,
        query: &Query,
    ) -> Result<Vec<Element>, RedactionError> {
        matching_after(elements, query, |elements| {
            self.elements(elements).map(|_| ())
        })
    }

    /// Replaces the secrets in the titles of `windows`.
    pub(crate) fn titles(&mut self, windows: &mut [WindowInfo]) -> Result<(), RedactionError> {
        let texts: Vec<&str> = windows.iter().map(|window| window.title.as_str()).collect();
        let findings = self.find(&texts)?;
        for (index, window) in windows.iter_mut().enumerate() {
            let mut in_title = findings.iter().filter(|f| f.text_index == index).peekable();
            if in_title.peek().is_some() {
                window.title = spans::replace_findings(&window.title, in_title);
            }
        }
        Ok(())
    }

    /// Refuses a window whose title names a file that holds secrets.
    pub(crate) fn check_window(window: &WindowInfo) -> Result<(), RedactionError> {
        if is_secret_document(&window.title) {
            return Err(RedactionError::SecretDocument(window.identifier.clone()));
        }
        Ok(())
    }

    /// A picture can be checked only for a window that is not a secret file
    /// and has some text.
    fn check_readable(window: &WindowInfo, elements: &[Element]) -> Result<(), RedactionError> {
        Self::check_window(window)?;
        let has_text = elements.iter().any(|element| {
            !element.name.trim().is_empty()
                || element
                    .value
                    .as_deref()
                    .is_some_and(|value| !value.trim().is_empty())
        });
        if has_text {
            Ok(())
        } else {
            Err(RedactionError::NoText(window.identifier.clone()))
        }
    }

    /// Fills the secrets of a compositor window in its `picture`, found in
    /// its `elements`. A window with no text cannot be checked, so its
    /// picture is refused.
    pub(crate) fn picture(
        &mut self,
        window: &WindowInfo,
        mut elements: Vec<Element>,
        picture: &mut Picture,
    ) -> Result<(), RedactionError> {
        Self::check_readable(window, &elements)?;
        let secret_bounds = self.elements(&mut elements)?;
        Self::check_coverable(window, &secret_bounds)?;
        picture::fill(picture, &secret_bounds, window.bounds.width)?;
        Ok(())
    }

    /// A secret can be covered only where its element has a place in the window.
    fn check_coverable(
        window: &WindowInfo,
        secret_bounds: &[Bounds],
    ) -> Result<(), RedactionError> {
        if secret_bounds.iter().any(Bounds::is_empty) {
            return Err(RedactionError::SecretInPicture(window.identifier.clone()));
        }
        Ok(())
    }

    /// The elements that were checked for secrets describe the picture only when the window
    /// shows the same elements after the picture was taken.
    pub(crate) fn check_unchanged(
        window: &WindowInfo,
        checked: &[Element],
        after_capture: &[Element],
    ) -> Result<(), RedactionError> {
        let same = checked.len() == after_capture.len()
            && checked
                .iter()
                .zip(after_capture)
                .all(|(before, after)| same_content(before, after));
        if same {
            Ok(())
        } else {
            Err(RedactionError::Changed(window.identifier.clone()))
        }
    }

    /// A browser tab's picture is sent only when its page shows no secret:
    /// its scale to the page is not known, so a box cannot be placed.
    pub(crate) fn browser_picture(
        &mut self,
        window: &WindowInfo,
        mut elements: Vec<Element>,
    ) -> Result<(), RedactionError> {
        Self::check_readable(window, &elements)?;
        if self.elements(&mut elements)?.is_empty() {
            Ok(())
        } else {
            Err(RedactionError::SecretInPicture(window.identifier.clone()))
        }
    }
}

/// The `elements` that match `query` after `redact` replaced their secrets.
fn matching_after<E>(
    mut elements: Vec<Element>,
    query: &Query,
    redact: impl FnOnce(&mut [Element]) -> Result<(), E>,
) -> Result<Vec<Element>, E> {
    redact(&mut elements)?;
    elements.retain(|element| query.matches(element));
    Ok(elements)
}

/// What an element shows: its role, its text and its place. The references and the source ids
/// of two reads differ.
fn same_content(before: &Element, after: &Element) -> bool {
    before.role == after.role
        && before.name == after.name
        && before.value == after.value
        && before.bounds == after.bounds
        && before.secure == after.secure
}

#[cfg(test)]
mod tests {
    use crownos_computer_use_protocol::WindowState;
    use crownos_ui_elements::{ElementRef, Source};

    use super::*;

    fn window() -> WindowInfo {
        WindowInfo {
            identifier: "w1".to_owned(),
            app_id: "kitty".to_owned(),
            title: "notes".to_owned(),
            pid: 0,
            bounds: Bounds::new(0, 0, 100, 100),
            output: String::new(),
            workspace: String::new(),
            state: WindowState::default(),
            browser_tab: false,
        }
    }

    fn element(name: &str, value: Option<&str>, bounds: Bounds) -> Element {
        Element {
            reference: "@s1:e1"
                .parse::<ElementRef>()
                .unwrap_or_else(|_| unreachable!()),
            role: "text".to_owned(),
            name: name.to_owned(),
            value: value.map(str::to_owned),
            bounds,
            actions: Vec::new(),
            secure: false,
            source: Source::Atspi,
            source_id: "1".to_owned(),
            depth: 0,
        }
    }

    #[test]
    fn a_query_finds_only_what_the_redacted_text_shows() {
        let elements = vec![
            element("Password", Some("hunter2"), Bounds::default()),
            element("Save", None, Bounds::default()),
        ];
        let hide_the_secret = |elements: &mut [Element]| {
            for element in elements {
                if element.value.as_deref() == Some("hunter2") {
                    element.value = Some("<secret>".to_owned());
                }
            }
            Ok::<(), RedactionError>(())
        };
        let query = |text: &str| Query {
            role: None,
            name: None,
            text: Some(text.to_owned()),
        };
        let guessed = matching_after(elements.clone(), &query("hunt"), hide_the_secret);
        assert!(guessed.is_ok_and(|found| found.is_empty()));
        let named = matching_after(elements, &query("pass"), hide_the_secret);
        assert_eq!(
            named
                .ok()
                .and_then(|found| found.first().and_then(|element| element.value.clone())),
            Some("<secret>".to_owned())
        );
    }

    #[test]
    fn blank_names_and_blank_values_are_no_text_to_check() {
        let blank = [
            element(" ", Some(""), Bounds::default()),
            element("", Some("  "), Bounds::default()),
        ];
        assert!(matches!(
            Redaction::check_readable(&window(), &blank),
            Err(RedactionError::NoText(_))
        ));
        let with_value = [element("", Some("hello"), Bounds::default())];
        assert!(Redaction::check_readable(&window(), &with_value).is_ok());
    }

    #[test]
    fn a_secret_without_a_place_in_the_window_refuses_the_picture() {
        let placed = [Bounds::new(1, 1, 5, 2)];
        assert!(Redaction::check_coverable(&window(), &placed).is_ok());
        let unplaced = [Bounds::new(1, 1, 5, 2), Bounds::default()];
        assert!(matches!(
            Redaction::check_coverable(&window(), &unplaced),
            Err(RedactionError::SecretInPicture(_))
        ));
    }

    #[test]
    fn a_window_that_changed_after_the_check_refuses_the_picture() {
        let checked = [element("token", None, Bounds::new(0, 0, 10, 2))];
        let mut later = checked.clone();
        later[0].source_id = "2".to_owned();
        assert!(Redaction::check_unchanged(&window(), &checked, &later).is_ok());
        later[0].value = Some("sk_live_new".to_owned());
        assert!(matches!(
            Redaction::check_unchanged(&window(), &checked, &later),
            Err(RedactionError::Changed(_))
        ));
        assert!(Redaction::check_unchanged(&window(), &checked, &[]).is_err());
    }
}
