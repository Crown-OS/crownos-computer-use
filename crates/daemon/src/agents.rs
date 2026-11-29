//! Who is on each connection, so every action has a name, a workspace and a cursor.

use std::collections::HashMap;

use crownos_computer_use_protocol::PauseState;
use crownos_ipc::PeerId;
use crownos_window_layer::{AgentWorkspaceId, CursorId};

use crate::util::rate::RateLimiter;
use crate::workspace_state::{CursorState, WorkspaceState, combined_pause_state};

pub(crate) const ACTIONS_PER_SECOND: u32 = 20;

#[derive(Debug)]
pub(crate) struct Agent {
    pub(crate) name: String,
    /// The colour of a cursor on a compositor without agent workspaces. The workspace's colour
    /// replaces it.
    pub(crate) color: u32,
    /// The agent's own process, 0 for a client that is no agent.
    pub(crate) agent_pid: u32,
    /// The tag of the current task, from `begin_task`.
    pub(crate) task: Option<String>,
    /// Made at `begin_task`, or at the first request that puts something there.
    pub(crate) workspace: WorkspaceState,
    /// Made at the first pointer input. Each new `wl_seat` takes the input away from apps that
    /// follow the newest seat, such as GPUI apps, so an agent that never points makes none.
    pub(crate) cursor: CursorState,
    pub(crate) limiter: RateLimiter,
    /// The agent hook was told of the current stop. It is told once, so the agent stops the
    /// tool it was about to run and reports, and its later tools for a new request run.
    pub(crate) stop_reported: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Agents {
    next_id: u32,
    by_peer: HashMap<PeerId, Agent>,
}

impl Agents {
    pub(crate) fn register(
        &mut self,
        peer: PeerId,
        name: String,
        color: u32,
        agent_pid: u32,
    ) -> u32 {
        self.next_id += 1;
        let id = self.next_id;
        self.by_peer.insert(
            peer,
            Agent {
                name,
                color,
                agent_pid,
                task: None,
                workspace: WorkspaceState::default(),
                cursor: CursorState::default(),
                limiter: RateLimiter::per_second(ACTIONS_PER_SECOND),
                stop_reported: false,
            },
        );
        id
    }

    pub(crate) fn get(&self, peer: PeerId) -> Option<&Agent> {
        self.by_peer.get(&peer)
    }

    pub(crate) fn get_mut(&mut self, peer: PeerId) -> Option<&mut Agent> {
        self.by_peer.get_mut(&peer)
    }

    pub(crate) fn name(&self, peer: PeerId) -> &str {
        self.by_peer
            .get(&peer)
            .map_or("anonymous", |agent| agent.name.as_str())
    }

    pub(crate) fn peers(&self) -> impl Iterator<Item = PeerId> + '_ {
        self.by_peer.keys().copied()
    }

    pub(crate) fn remove(&mut self, peer: PeerId) -> Option<Agent> {
        self.by_peer.remove(&peer)
    }

    pub(crate) fn by_workspace_mut(&mut self, workspace: AgentWorkspaceId) -> Option<&mut Agent> {
        self.by_peer
            .values_mut()
            .find(|agent| agent.workspace.id() == Some(workspace))
    }

    pub(crate) fn by_cursor_mut(&mut self, cursor: CursorId) -> Option<&mut Agent> {
        self.by_peer
            .values_mut()
            .find(|agent| agent.cursor.live() == Some(cursor))
    }

    /// Whether the agent with this process may go on. A pid of 0 is no agent.
    pub(crate) fn pause_state(&mut self, agent_pid: u32) -> PauseState {
        if agent_pid == 0 {
            return PauseState::Running;
        }
        combined_pause_state(
            self.by_peer
                .values_mut()
                .filter(|agent| agent.agent_pid == agent_pid)
                .map(|agent| match agent.workspace.pause_state() {
                    PauseState::Stopped if agent.stop_reported => PauseState::Running,
                    PauseState::Stopped => {
                        agent.stop_reported = true;
                        PauseState::Stopped
                    }
                    state => state,
                }),
        )
    }
}
