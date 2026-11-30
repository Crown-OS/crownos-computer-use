//! Secret spans replaced in a text.

use crownos_redact::{Finding, SECRET_PLACEHOLDER};

/// `text` with each of `findings` (byte ranges in it, in order) replaced by
/// `<secret:NAME>` when the vault knows the value, else by the placeholder.
pub(crate) fn replace_findings<'a>(
    text: &str,
    findings: impl IntoIterator<Item = &'a Finding>,
) -> String {
    let mut redacted = String::with_capacity(text.len());
    let mut copied = 0;
    for finding in findings {
        let (Some(before), true) = (
            text.get(copied..finding.start),
            finding.end >= finding.start,
        ) else {
            continue;
        };
        redacted.push_str(before);
        match &finding.name {
            Some(name) => {
                redacted.push_str("<secret:");
                redacted.push_str(name.as_str());
                redacted.push('>');
            }
            None => redacted.push_str(SECRET_PLACEHOLDER),
        }
        copied = finding.end.min(text.len());
    }
    redacted.push_str(text.get(copied..).unwrap_or_default());
    redacted
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(start: usize, end: usize) -> Finding {
        Finding {
            text_index: 0,
            start,
            end,
            name: None,
        }
    }

    #[test]
    fn only_the_spans_are_replaced() {
        let text = "OPENAI_API_KEY=sk-proj-abc and more";
        let start = text.find("sk-").unwrap_or_default();
        let end = start + "sk-proj-abc".len();
        assert_eq!(
            replace_findings(text, &[finding(start, end)]),
            format!("OPENAI_API_KEY={SECRET_PLACEHOLDER} and more")
        );
        assert_eq!(replace_findings("plain", &[]), "plain");
    }
}
