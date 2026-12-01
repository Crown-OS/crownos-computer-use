//! The user's holds on agent workspaces, as soon as the compositor sends them. The daemon reads
//! them in the middle of a request, before it sends input that the compositor cannot stop, such
//! as browser or accessibility input.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::agent_workspace::{AgentWorkspaceId, WorkspaceChange};

/// Why the user holds an agent workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceHold {
    Paused,
    Stopped,
}

/// Shared by the connection thread, which writes each change, and the daemon, which reads.
#[derive(Debug, Clone, Default)]
pub(crate) struct WorkspaceHolds(Arc<Mutex<HashMap<AgentWorkspaceId, WorkspaceHold>>>);

impl WorkspaceHolds {
    fn holds(&self) -> MutexGuard<'_, HashMap<AgentWorkspaceId, WorkspaceHold>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn record(&self, workspace: AgentWorkspaceId, change: WorkspaceChange) {
        let mut holds = self.holds();
        match change {
            WorkspaceChange::Paused => {
                holds.insert(workspace, WorkspaceHold::Paused);
            }
            WorkspaceChange::Stopped => {
                holds.insert(workspace, WorkspaceHold::Stopped);
            }
            WorkspaceChange::Resumed | WorkspaceChange::Closed => {
                holds.remove(&workspace);
            }
        }
    }

    pub(crate) fn get(&self, workspace: AgentWorkspaceId) -> Option<WorkspaceHold> {
        self.holds().get(&workspace).copied()
    }

    pub(crate) fn forget(&self, workspace: AgentWorkspaceId) {
        self.holds().remove(&workspace);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hold_lasts_from_the_takeover_until_the_resume_or_the_close() {
        let holds = WorkspaceHolds::default();
        let (first, second) = (AgentWorkspaceId(1), AgentWorkspaceId(2));
        assert_eq!(holds.get(first), None);
        holds.record(first, WorkspaceChange::Paused);
        holds.record(second, WorkspaceChange::Stopped);
        assert_eq!(holds.get(first), Some(WorkspaceHold::Paused));
        assert_eq!(holds.get(second), Some(WorkspaceHold::Stopped));
        holds.record(first, WorkspaceChange::Resumed);
        assert_eq!(holds.get(first), None);
        holds.record(first, WorkspaceChange::Paused);
        holds.record(first, WorkspaceChange::Closed);
        assert_eq!(holds.get(first), None);
        holds.forget(second);
        assert_eq!(holds.get(second), None);
    }
}
