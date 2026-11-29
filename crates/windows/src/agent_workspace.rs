//! The agent workspaces and agent cursors as the daemon sees them.

use serde::{Deserialize, Serialize};

/// One of the agent workspaces this connection created.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AgentWorkspaceId(pub u32);

/// A workspace that the compositor made for one agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentWorkspace {
    pub id: AgentWorkspaceId,
    /// The value for `WORKSPACE` and for `move_to_workspace`, such as `agent-1`.
    pub identifier: String,
    /// The colour that the compositor gave the agent, as `0xRRGGBB`.
    pub color: u32,
}

/// What the user did to an agent workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceChange {
    /// The user took over. The agent's cursors in it are revoked.
    Paused,
    /// The user gave the workspace back. The agent can make cursors again.
    Resumed,
    /// The user stopped the task. The workspace object is gone.
    Stopped,
    /// The user closed the workspace. The workspace object is gone.
    Closed,
}

/// Why the compositor took an agent cursor away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevokeReason {
    /// The user revoked this agent.
    User,
    /// The user revoked every agent.
    AllAgents,
    /// The session locked.
    Locked,
    /// The compositor did not make the seat.
    Refused,
    /// The user took over the agent workspace.
    Paused,
    /// A reason that this version does not know.
    Unknown(u32),
}
