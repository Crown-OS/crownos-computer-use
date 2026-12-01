//! The name that the user sees on the agent's cursor and workspace, made from the name that the
//! MCP client gives at `initialize`.

pub(crate) const FALLBACK_AGENT_NAME: &str = "Agent";

/// `claude-code` is "Claude", `codex-mcp-client` is "Codex", `gemini-cli` is "Gemini". An
/// unknown client is its own name with a capital letter.
pub(crate) fn display_name(client_name: &str) -> String {
    let name = client_name.trim();
    let lowercase = name.to_lowercase();
    let known = if is_family(&lowercase, "claude") {
        Some("Claude")
    } else if is_family(&lowercase, "codex") {
        Some("Codex")
    } else if is_family(&lowercase, "gemini") {
        Some("Gemini")
    } else if is_family(&lowercase, "opencode") {
        Some("opencode")
    } else {
        None
    };
    known.map_or_else(|| capitalised(name), str::to_owned)
}

/// `name` is `family` or `family` followed by a separator, as in `claude-code`.
fn is_family(name: &str, family: &str) -> bool {
    name.strip_prefix(family)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['-', '_', ' ']))
}

fn capitalised(name: &str) -> String {
    let mut characters = name.chars();
    characters.next().map_or_else(
        || FALLBACK_AGENT_NAME.to_owned(),
        |first| first.to_uppercase().chain(characters).collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_agents_have_their_own_names() {
        assert_eq!(display_name("claude-code"), "Claude");
        assert_eq!(display_name("claude"), "Claude");
        assert_eq!(display_name("codex"), "Codex");
        assert_eq!(display_name("codex-mcp-client"), "Codex");
        assert_eq!(display_name("gemini-cli-mcp-client"), "Gemini");
        assert_eq!(display_name("Gemini"), "Gemini");
        assert_eq!(display_name("opencode"), "opencode");
    }

    #[test]
    fn other_clients_keep_their_name_with_a_capital() {
        assert_eq!(display_name("cursor"), "Cursor");
        assert_eq!(display_name("claudette"), "Claudette");
        assert_eq!(display_name("codexter"), "Codexter");
        assert_eq!(display_name("geminix"), "Geminix");
        assert_eq!(display_name(" zed "), "Zed");
    }

    #[test]
    fn no_name_is_agent() {
        assert_eq!(display_name(""), "Agent");
        assert_eq!(display_name("   "), "Agent");
    }
}
