use crownos_ipc::PeerId;

use crate::daemon::{Daemon, DaemonError};

impl Daemon {
    /// Window control reports a shell workspace ID and the agent output name separately.
    pub(crate) fn check_target(&self, peer: PeerId, identifier: &str) -> Result<bool, DaemonError> {
        if !self.capabilities.agent_workspace {
            return Ok(false);
        }
        let Some(toplevel) = self.toplevel_of(identifier) else {
            return Err(DaemonError::NoSuchWindow(identifier.to_owned()));
        };
        let window = self
            .compositor
            .windows()?
            .into_iter()
            .find(|window| window.identifier == toplevel)
            .ok_or_else(|| DaemonError::NoSuchWindow(toplevel.to_owned()))?;
        if window.state.agent_workspace {
            let workspace = self
                .agents
                .get(peer)
                .and_then(|agent| agent.workspace.live());
            if !same_workspace(
                workspace.map(|w| w.identifier.as_str()),
                &window.output,
                &window.workspace,
            ) {
                return Err(DaemonError::OtherWorkspace);
            }
        }
        Ok(window.state.agent_workspace)
    }
}

pub(crate) fn same_workspace(owner: Option<&str>, output: &str, placement: &str) -> bool {
    let Some(owner) = owner else { return false };
    if output.starts_with("AGENT-") {
        return output.eq_ignore_ascii_case(owner);
    }
    owner == placement
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_outputs_take_precedence_over_shell_workspace_ids() {
        assert!(same_workspace(
            Some("agent-1"),
            "AGENT-1",
            "crownos-workspace-3"
        ));
        assert!(!same_workspace(Some("agent-1"), "AGENT-2", "agent-1"));
        assert!(!same_workspace(None, "AGENT-1", "agent-1"));
        assert!(!same_workspace(
            Some("agent-1"),
            "HEADLESS-1",
            "crownos-workspace-2"
        ));
        assert!(same_workspace(Some("agent-1"), "", "agent-1"));
    }
}
