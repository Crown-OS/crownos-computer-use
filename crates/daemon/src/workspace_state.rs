//! The state of one agent's own workspace and of its cursor, and how the user's takeover, resume
//! and stop change them.

use crownos_computer_use_protocol::PauseState;
use crownos_window_layer::{
    AgentWorkspace, AgentWorkspaceId, CursorId, RevokeReason, WorkspaceChange,
};

/// Why the daemon does not do an agent's request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hold {
    /// The user took over. The agent sends the request again when it may go on.
    Paused,
    /// The user stopped the task. The agent stops and reports.
    Stopped,
}

/// The agent's workspace as the daemon knows it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) enum WorkspaceState {
    /// Not made yet, or closed by the user. The next request that needs one makes one.
    #[default]
    Absent,
    Working(AgentWorkspace),
    Paused(AgentWorkspace),
    /// The user stopped the task. The compositor dropped the workspace object. Only a new
    /// task ends this state.
    Stopped,
}

impl WorkspaceState {
    /// The workspace while its object lives, paused or not.
    pub(crate) const fn live(&self) -> Option<&AgentWorkspace> {
        match self {
            Self::Working(workspace) | Self::Paused(workspace) => Some(workspace),
            Self::Absent | Self::Stopped => None,
        }
    }

    pub(crate) fn id(&self) -> Option<AgentWorkspaceId> {
        self.live().map(|workspace| workspace.id)
    }

    pub(crate) const fn hold(&self) -> Option<Hold> {
        match self {
            Self::Paused(_) => Some(Hold::Paused),
            Self::Stopped => Some(Hold::Stopped),
            Self::Absent | Self::Working(_) => None,
        }
    }

    pub(crate) const fn pause_state(&self) -> PauseState {
        match self.hold() {
            None => PauseState::Running,
            Some(Hold::Paused) => PauseState::Paused,
            Some(Hold::Stopped) => PauseState::Stopped,
        }
    }

    pub(crate) fn made(&mut self, workspace: AgentWorkspace) {
        *self = Self::Working(workspace);
    }

    /// A new task after a stop starts from no workspace.
    pub(crate) fn begin_task(&mut self) {
        if *self == Self::Stopped {
            *self = Self::Absent;
        }
    }

    /// Applies what the user did. Returns false when the change does not apply to this state.
    pub(crate) fn apply(&mut self, change: WorkspaceChange) -> bool {
        let next = match (std::mem::take(self), change) {
            (Self::Working(workspace) | Self::Paused(workspace), WorkspaceChange::Paused) => {
                Self::Paused(workspace)
            }
            (Self::Paused(workspace) | Self::Working(workspace), WorkspaceChange::Resumed) => {
                Self::Working(workspace)
            }
            (Self::Working(_) | Self::Paused(_), WorkspaceChange::Stopped) => Self::Stopped,
            (Self::Working(_) | Self::Paused(_), WorkspaceChange::Closed) => Self::Absent,
            (unchanged, _) => {
                *self = unchanged;
                return false;
            }
        };
        *self = next;
        true
    }
}

/// The agent's own cursor.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum CursorState {
    /// Made at the next pointer action.
    #[default]
    None,
    Live(CursorId),
    /// The user took the cursor away. The agent gets no new one until its next task.
    Revoked,
}

impl CursorState {
    pub(crate) const fn live(self) -> Option<CursorId> {
        match self {
            Self::Live(cursor) => Some(cursor),
            Self::None | Self::Revoked => None,
        }
    }

    /// The state after the compositor revoked the live cursor. A cursor lost to a pause, a lock
    /// or a refusal can be made again; one that the user took away cannot.
    pub(crate) const fn revoked(reason: RevokeReason) -> Self {
        match reason {
            RevokeReason::Paused | RevokeReason::Locked | RevokeReason::Refused => Self::None,
            RevokeReason::User | RevokeReason::AllAgents | RevokeReason::Unknown(_) => {
                Self::Revoked
            }
        }
    }
}

/// The state of an agent whose several connections have one process: a paused one wins, then
/// a stopped one.
pub(crate) fn combined_pause_state(states: impl IntoIterator<Item = PauseState>) -> PauseState {
    states
        .into_iter()
        .fold(PauseState::Running, |combined, state| {
            match (combined, state) {
                (PauseState::Paused, _) | (_, PauseState::Paused) => PauseState::Paused,
                (PauseState::Stopped, _) | (_, PauseState::Stopped) => PauseState::Stopped,
                (PauseState::Running, PauseState::Running) => PauseState::Running,
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace() -> AgentWorkspace {
        AgentWorkspace {
            id: AgentWorkspaceId(1),
            identifier: "agent-1".to_owned(),
            color: 0x2483ff,
        }
    }

    fn working() -> WorkspaceState {
        let mut state = WorkspaceState::default();
        state.made(workspace());
        state
    }

    #[test]
    fn a_new_agent_has_no_workspace_and_runs() {
        let state = WorkspaceState::default();
        assert_eq!(state.live(), None);
        assert_eq!(state.hold(), None);
        assert_eq!(state.pause_state(), PauseState::Running);
    }

    #[test]
    fn takeover_pauses_and_resume_continues_in_the_same_workspace() {
        let mut state = working();
        assert!(state.apply(WorkspaceChange::Paused));
        assert_eq!(state.hold(), Some(Hold::Paused));
        assert_eq!(state.pause_state(), PauseState::Paused);
        assert_eq!(state.id(), Some(AgentWorkspaceId(1)));
        assert!(state.apply(WorkspaceChange::Resumed));
        assert_eq!(state, WorkspaceState::Working(workspace()));
        assert_eq!(state.pause_state(), PauseState::Running);
    }

    #[test]
    fn stop_holds_every_request_until_a_new_task() {
        let mut state = working();
        assert!(state.apply(WorkspaceChange::Paused));
        assert!(state.apply(WorkspaceChange::Stopped));
        assert_eq!(state.hold(), Some(Hold::Stopped));
        assert_eq!(state.live(), None);
        assert!(!state.apply(WorkspaceChange::Resumed));
        assert_eq!(state, WorkspaceState::Stopped);
        state.begin_task();
        assert_eq!(state, WorkspaceState::Absent);
    }

    #[test]
    fn a_closed_workspace_is_forgotten() {
        let mut state = working();
        assert!(state.apply(WorkspaceChange::Closed));
        assert_eq!(state, WorkspaceState::Absent);
        assert_eq!(state.hold(), None);
    }

    #[test]
    fn changes_without_a_workspace_do_nothing() {
        let mut state = WorkspaceState::default();
        for change in [
            WorkspaceChange::Paused,
            WorkspaceChange::Resumed,
            WorkspaceChange::Stopped,
            WorkspaceChange::Closed,
        ] {
            assert!(!state.apply(change));
            assert_eq!(state, WorkspaceState::Absent);
        }
        let mut working = working();
        working.begin_task();
        assert_eq!(working.live(), Some(&workspace()));
    }

    #[test]
    fn only_a_user_revoke_keeps_the_cursor_away() {
        assert_eq!(
            CursorState::revoked(RevokeReason::Paused),
            CursorState::None
        );
        assert_eq!(
            CursorState::revoked(RevokeReason::Locked),
            CursorState::None
        );
        assert_eq!(
            CursorState::revoked(RevokeReason::User),
            CursorState::Revoked
        );
        assert_eq!(
            CursorState::revoked(RevokeReason::AllAgents),
            CursorState::Revoked
        );
        assert_eq!(
            CursorState::revoked(RevokeReason::Unknown(9)),
            CursorState::Revoked
        );
        assert_eq!(CursorState::Live(CursorId(3)).live(), Some(CursorId(3)));
        assert_eq!(CursorState::Revoked.live(), None);
    }

    #[test]
    fn a_paused_connection_wins_over_a_stopped_one() {
        use PauseState::{Paused, Running, Stopped};
        assert_eq!(combined_pause_state([]), Running);
        assert_eq!(combined_pause_state([Running, Running]), Running);
        assert_eq!(combined_pause_state([Running, Stopped]), Stopped);
        assert_eq!(combined_pause_state([Stopped, Paused, Running]), Paused);
        assert_eq!(combined_pause_state([Paused, Stopped]), Paused);
    }
}
