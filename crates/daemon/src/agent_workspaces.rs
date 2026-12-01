//! Each agent's own workspace and cursor: made at the agent's first task, or at the first
//! request that puts something there, and paused, resumed or stopped by the user.

use crownos_computer_use_protocol::{
    ActOutcome, PAUSED_MESSAGE, PauseState, STOPPED_MESSAGE, error_code,
};
use crownos_ipc::{PeerId, RemoteError};
use crownos_window_layer::{
    AgentWorkspaceId, CursorId, RevokeReason, WorkspaceChange, WorkspaceHold,
};

use crate::daemon::{AUDIT, Daemon, DaemonError};
use crate::workspace_state::{CursorState, Hold};

/// The `WORKSPACE` value of the one shared agent output, for a compositor without agent
/// workspaces.
pub(crate) const SHARED_AGENT_WORKSPACE: &str = "headless";

const CURSOR_REVOKED_MESSAGE: &str = "The user took your cursor away, so this task is stopped. Tell the user what you finished and what is left.";

impl Hold {
    pub(crate) const fn message(self) -> &'static str {
        match self {
            Self::Paused => PAUSED_MESSAGE,
            Self::Stopped => STOPPED_MESSAGE,
        }
    }

    pub(crate) fn outcome(self) -> ActOutcome {
        match self {
            Self::Paused => ActOutcome::Paused,
            Self::Stopped => ActOutcome::Stopped(STOPPED_MESSAGE.to_owned()),
        }
    }

    pub(crate) fn remote_error(self) -> RemoteError {
        let code = match self {
            Self::Paused => error_code::PAUSED,
            Self::Stopped => error_code::STOPPED,
        };
        RemoteError::new(code, self.message())
    }
}

impl Daemon {
    /// Why the caller's requests are not done now, if they are not.
    pub(crate) fn hold(&self, peer: PeerId) -> Option<Hold> {
        self.agents.get(peer)?.workspace.hold()
    }

    /// The caller's hold as the compositor has it at this moment, also when the daemon has
    /// not handled the user's takeover yet. Asked before input that the compositor cannot stop,
    /// such as browser or accessibility actions.
    ///
    /// # Errors
    ///
    /// Fails without an answer from the compositor.
    pub(crate) fn hold_now(&self, peer: PeerId) -> Result<Option<Hold>, DaemonError> {
        if let Some(hold) = self.hold(peer) {
            return Ok(Some(hold));
        }
        let Some(workspace) = self.agents.get(peer).and_then(|agent| agent.workspace.id()) else {
            return Ok(None);
        };
        Ok(self.compositor.hold_now(workspace)?.map(|hold| match hold {
            WorkspaceHold::Paused => Hold::Paused,
            WorkspaceHold::Stopped => Hold::Stopped,
        }))
    }

    /// # Errors
    ///
    /// Fails while the user holds the caller.
    pub(crate) fn check_hold(&self, peer: PeerId) -> Result<(), DaemonError> {
        self.hold(peer)
            .map_or(Ok(()), |hold| Err(DaemonError::Held(hold)))
    }

    /// Whether the agent with this process may go on.
    pub(crate) fn pause_state(&mut self, agent_pid: u32) -> PauseState {
        self.agents.pause_state(agent_pid)
    }

    /// Tags the caller's workspace with `title`, made if it has none. A task after a stop
    /// starts again in a new workspace. Empty when the compositor has no agent workspaces.
    pub(crate) fn begin_task(
        &mut self,
        peer: PeerId,
        title: String,
    ) -> Result<String, DaemonError> {
        let agent = self.agents.get_mut(peer).ok_or(DaemonError::NoHello)?;
        if let Some(hold @ Hold::Paused) = agent.workspace.hold() {
            return Err(DaemonError::Held(hold));
        }
        agent.workspace.begin_task();
        agent.stop_reported = false;
        if agent.cursor == CursorState::Revoked {
            agent.cursor = CursorState::None;
        }
        tracing::info!(target: AUDIT, agent = %agent.name, task = %title, "task begins");
        let live = agent
            .workspace
            .live()
            .map(|workspace| (workspace.id, workspace.identifier.clone()));
        agent.task = Some(title);
        match live {
            Some((id, identifier)) => {
                self.compositor
                    .set_task(id, agent.task.as_deref().unwrap_or_default())?;
                Ok(identifier)
            }
            None => Ok(self.own_workspace(peer)?.unwrap_or_default()),
        }
    }

    /// The task is complete. The workspace stays with its windows.
    pub(crate) fn end_task(&mut self, peer: PeerId) -> Result<(), DaemonError> {
        let agent = self.agents.get_mut(peer).ok_or(DaemonError::NoHello)?;
        tracing::info!(target: AUDIT, agent = %agent.name, task = ?agent.task, "task ends");
        agent.task = None;
        if let Some(id) = agent.workspace.id() {
            self.compositor.finish_task(id)?;
        }
        Ok(())
    }

    /// The identifier of the caller's own workspace, made at its first use. `None` when the
    /// compositor has no agent workspaces.
    pub(crate) fn own_workspace(&mut self, peer: PeerId) -> Result<Option<String>, DaemonError> {
        let agent = self.agents.get_mut(peer).ok_or(DaemonError::NoHello)?;
        if let Some(hold @ Hold::Stopped) = agent.workspace.hold() {
            return Err(DaemonError::Held(hold));
        }
        if let Some(workspace) = agent.workspace.live() {
            return Ok(Some(workspace.identifier.clone()));
        }
        if !self.capabilities.agent_workspace {
            return Ok(None);
        }
        let task = agent.task.as_deref().unwrap_or(&agent.name);
        let workspace = self
            .compositor
            .create_agent_workspace(&agent.name, task, agent.agent_pid)
            .inspect_err(|error| {
                tracing::warn!(target: AUDIT, agent = %agent.name, %error, "no agent workspace");
            })?;
        tracing::info!(
            target: AUDIT,
            agent = %agent.name,
            workspace = %workspace.identifier,
            color = %format_args!("#{:06x}", workspace.color),
            task,
            "agent workspace made"
        );
        let identifier = workspace.identifier.clone();
        agent.color = workspace.color;
        agent.workspace.made(workspace);
        Ok(Some(identifier))
    }

    /// As `own_workspace`, but when the compositor cannot make the workspace the answer is
    /// `None`, so that the request uses the shared agent output.
    pub(crate) fn own_workspace_or_shared(
        &mut self,
        peer: PeerId,
    ) -> Result<Option<String>, DaemonError> {
        match self.own_workspace(peer) {
            Err(DaemonError::Compositor(_)) => Ok(None),
            other => other,
        }
    }

    /// `agent_workspace`: the caller's own workspace, or the shared one of an older compositor.
    pub(crate) fn agent_workspace(&mut self, peer: PeerId) -> Result<String, DaemonError> {
        match self.own_workspace_or_shared(peer)? {
            Some(identifier) => Ok(identifier),
            None => Ok(self.compositor.agent_workspace()?),
        }
    }

    /// The cursor for the caller's pointer input, made at its first use in the caller's
    /// workspace. `Ok(None)` is the user's pointer, which only a compositor without agent
    /// cursors gets. `Err` is the outcome to answer: input is never sent to the user's pointer
    /// in place of an agent cursor that is revoked or refused.
    pub(crate) fn pointer_of(&mut self, peer: PeerId) -> Result<Option<CursorId>, ActOutcome> {
        if !self.capabilities.agent_cursor {
            return Ok(None);
        }
        let failed = |error: DaemonError| ActOutcome::Failed(error.to_string());
        match self
            .agents
            .get(peer)
            .ok_or(DaemonError::NoHello)
            .map_err(failed)?
            .cursor
        {
            CursorState::Live(cursor) => return Ok(Some(cursor)),
            CursorState::Revoked => {
                return Err(ActOutcome::Stopped(CURSOR_REVOKED_MESSAGE.to_owned()));
            }
            CursorState::None => {}
        }
        let workspace = match self.own_workspace_or_shared(peer) {
            Ok(workspace) => workspace,
            Err(DaemonError::Held(hold)) => return Err(hold.outcome()),
            Err(error) => return Err(failed(error)),
        };
        let agent = self
            .agents
            .get_mut(peer)
            .ok_or(DaemonError::NoHello)
            .map_err(failed)?;
        let created = match &workspace {
            Some(identifier) => self.compositor.create_cursor_in(identifier),
            None => self.compositor.create_cursor(&agent.name, agent.color),
        };
        tracing::info!(target: AUDIT, agent = %agent.name, workspace = ?workspace, cursor = ?created.as_ref().ok(), "agent cursor");
        let cursor = created.map_err(|error| failed(error.into()))?;
        agent.cursor = CursorState::Live(cursor);
        Ok(Some(cursor))
    }

    /// Tells the compositor that the caller acts on this window, so that the user's screen
    /// that shows it glows. Only an agent with a workspace has a colour to glow in.
    pub(crate) fn acting_on(&self, peer: PeerId, identifier: &str) {
        let Some(workspace) = self.agents.get(peer).and_then(|agent| agent.workspace.id()) else {
            return;
        };
        let Some(window) = self.toplevel_of(identifier) else {
            return;
        };
        if let Err(error) = self.compositor.acting_on(workspace, window) {
            tracing::debug!(%error, "cannot tell the compositor where the agent acts");
        }
    }

    pub(crate) fn on_workspace_change(
        &mut self,
        workspace: AgentWorkspaceId,
        change: WorkspaceChange,
    ) {
        let Some(agent) = self.agents.by_workspace_mut(workspace) else {
            return;
        };
        let identifier = agent
            .workspace
            .live()
            .map(|workspace| workspace.identifier.clone())
            .unwrap_or_default();
        if agent.workspace.apply(change) {
            tracing::info!(target: AUDIT, agent = %agent.name, workspace = %identifier, ?change, state = ?agent.workspace.pause_state(), "agent workspace changed");
        }
        if matches!(change, WorkspaceChange::Stopped | WorkspaceChange::Closed) {
            self.compositor.forget_hold(workspace);
        }
    }

    /// The layer already drops the revoked cursor's input. A pause also holds the agent before
    /// the workspace's own `paused` comes.
    pub(crate) fn on_cursor_revoked(&mut self, cursor: CursorId, reason: RevokeReason) {
        let Some(agent) = self.agents.by_cursor_mut(cursor) else {
            return;
        };
        agent.cursor = CursorState::revoked(reason);
        if reason == RevokeReason::Paused {
            agent.workspace.apply(WorkspaceChange::Paused);
        }
        tracing::info!(target: AUDIT, agent = %agent.name, ?cursor, ?reason, "agent cursor revoked");
    }
}
