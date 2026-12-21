//! Who is on each connection, so every action has a name, a workspace and a cursor.

use std::collections::HashMap;
use std::hash::Hash;

use crownos_computer_use_protocol::PauseState;
use crownos_ipc::PeerId;
use crownos_ui_elements::{ElementRef, SnapshotId};
use crownos_window_layer::{AgentWorkspaceId, CursorId};

use crate::util::rate::RateLimiter;
use crate::workspace_state::{CursorState, Hold, WorkspaceState, combined_pause_state};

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
    retired_through: SnapshotId,
}

/// A connection said `hello` a second time. Its first introduction stays, with its workspace,
/// its cursor and the user's pause or stop.
#[derive(Debug, thiserror::Error)]
#[error("this connection already said hello")]
pub(crate) struct AlreadyIntroduced;

/// The agents by connection. `Peer` is a type parameter only so that tests can name
/// connections without a server.
#[derive(Debug)]
pub(crate) struct Agents<Peer = PeerId> {
    next_id: u32,
    by_peer: HashMap<Peer, Agent>,
}

impl<Peer> Default for Agents<Peer> {
    fn default() -> Self {
        Self {
            next_id: 0,
            by_peer: HashMap::new(),
        }
    }
}

impl<Peer: Copy + Eq + Hash> Agents<Peer> {
    /// Introduces the agent of a new connection and gives it its number.
    ///
    /// # Errors
    ///
    /// [`AlreadyIntroduced`] when the connection said hello before. Its agent is not changed.
    pub(crate) fn register(
        &mut self,
        peer: Peer,
        name: String,
        color: u32,
        agent_pid: u32,
    ) -> Result<u32, AlreadyIntroduced> {
        if self.by_peer.contains_key(&peer) {
            return Err(AlreadyIntroduced);
        }
        self.next_id += 1;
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
                retired_through: SnapshotId(0),
            },
        );
        Ok(self.next_id)
    }

    pub(crate) fn get(&self, peer: Peer) -> Option<&Agent> {
        self.by_peer.get(&peer)
    }

    pub(crate) fn get_mut(&mut self, peer: Peer) -> Option<&mut Agent> {
        self.by_peer.get_mut(&peer)
    }

    pub(crate) fn name(&self, peer: Peer) -> &str {
        self.by_peer
            .get(&peer)
            .map_or("anonymous", |agent| agent.name.as_str())
    }

    pub(crate) fn peers(&self) -> impl Iterator<Item = Peer> + '_ {
        self.by_peer.keys().copied()
    }

    pub(crate) fn remove(&mut self, peer: Peer) -> Option<Agent> {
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

    /// Whether the agent with this process may go on. A pid of 0 is no agent. A stop is
    /// answered one time: it is marked as told only when the answer is `Stopped`, so a stop
    /// that a paused connection of the same process hides is told after the resume.
    pub(crate) fn pause_state(&mut self, agent_pid: u32) -> PauseState {
        if agent_pid == 0 {
            return PauseState::Running;
        }
        let mut connections: Vec<&mut Agent> = self
            .by_peer
            .values_mut()
            .filter(|agent| agent.agent_pid == agent_pid)
            .collect();
        let answer =
            combined_pause_state(connections.iter().map(|agent| agent.untold_pause_state()));
        if answer == PauseState::Stopped {
            for agent in &mut connections {
                if agent.hold() == Some(Hold::Stopped) {
                    agent.stop_reported = true;
                }
            }
        }
        answer
    }
}

impl Agent {
    pub(crate) const fn retire_refs(&mut self, latest: SnapshotId) {
        self.retired_through = latest;
    }

    pub(crate) fn check_ref(
        &self,
        reference: ElementRef,
    ) -> Result<(), crownos_computer_use_protocol::ActOutcome> {
        if reference.snapshot.0 <= self.retired_through.0 {
            return Err(crownos_computer_use_protocol::ActOutcome::Failed(
                "The workspace changed. Read the window again and choose a new ref.".to_owned(),
            ));
        }
        Ok(())
    }

    pub(crate) const fn hold(&self) -> Option<Hold> {
        if matches!(self.cursor, CursorState::Revoked) {
            return Some(Hold::Stopped);
        }
        self.workspace.hold()
    }

    /// The state of this connection, with a stop that was already told counted as running.
    const fn untold_pause_state(&self) -> PauseState {
        match self.hold() {
            Some(Hold::Paused) => PauseState::Paused,
            Some(Hold::Stopped) if !self.stop_reported => PauseState::Stopped,
            _ => PauseState::Running,
        }
    }
}

#[cfg(test)]
mod tests {
    use anyhow::Context as _;
    use crownos_window_layer::{AgentWorkspace, AgentWorkspaceId, WorkspaceChange};

    use super::*;

    const AGENT_PID: u32 = 42;

    fn working(agents: &mut Agents<u32>, peer: u32, workspace: u32) {
        if let Some(agent) = agents.get_mut(peer) {
            agent.workspace.made(AgentWorkspace {
                id: AgentWorkspaceId(workspace),
                identifier: format!("agent-{workspace}"),
                color: 0x2483ff,
            });
        }
    }

    fn change(agents: &mut Agents<u32>, peer: u32, change: WorkspaceChange) {
        if let Some(agent) = agents.get_mut(peer) {
            agent.workspace.apply(change);
        }
    }

    #[test]
    fn cursor_revocation_holds_semantic_calls_and_reports_the_stop_once() -> anyhow::Result<()> {
        let mut agents = Agents::<u32>::default();
        agents.register(1, "First".to_owned(), 0, AGENT_PID)?;
        working(&mut agents, 1, 1);
        let agent = agents.get_mut(1).context("agent must be registered")?;
        agent.cursor = CursorState::revoked(crownos_window_layer::RevokeReason::AllAgents);
        assert_eq!(agent.hold(), Some(Hold::Stopped));
        assert_eq!(agents.pause_state(AGENT_PID), PauseState::Stopped);
        assert_eq!(agents.pause_state(AGENT_PID), PauseState::Running);
        assert_eq!(agents.get(1).and_then(Agent::hold), Some(Hold::Stopped));
        Ok(())
    }

    #[test]
    fn handover_retires_only_the_affected_agents_old_refs() -> anyhow::Result<()> {
        let mut agents = Agents::<u32>::default();
        agents.register(1, "First".to_owned(), 0, 1)?;
        agents.register(2, "Second".to_owned(), 0, 2)?;
        let first = agents.get_mut(1).context("agent must be registered")?;
        first.retire_refs(SnapshotId(7));
        assert!(first.check_ref("@s7:e3".parse()?).is_err());
        assert!(first.check_ref("@s8:e3".parse()?).is_ok());
        assert!(
            agents
                .get(2)
                .context("agent must be registered")?
                .check_ref("@s7:e3".parse()?)
                .is_ok()
        );
        Ok(())
    }

    #[test]
    fn a_second_hello_keeps_the_hold_of_the_first() {
        let mut agents = Agents::<u32>::default();
        assert_eq!(
            agents.register(1, "Codex".to_owned(), 0, AGENT_PID).ok(),
            Some(1)
        );
        working(&mut agents, 1, 1);
        change(&mut agents, 1, WorkspaceChange::Paused);
        assert!(
            agents
                .register(1, "Codex".to_owned(), 0, AGENT_PID)
                .is_err()
        );
        assert_eq!(agents.pause_state(AGENT_PID), PauseState::Paused);
        assert_eq!(
            agents.get(1).and_then(|agent| agent.workspace.id()),
            Some(AgentWorkspaceId(1))
        );
        assert_eq!(agents.register(2, "Claude".to_owned(), 0, 7).ok(), Some(2));
    }

    #[test]
    fn a_stop_hidden_by_a_pause_is_told_after_the_resume() {
        let mut agents = Agents::<u32>::default();
        for peer in [1, 2] {
            assert!(
                agents
                    .register(peer, "Codex".to_owned(), 0, AGENT_PID)
                    .is_ok()
            );
            working(&mut agents, peer, peer);
        }
        change(&mut agents, 1, WorkspaceChange::Stopped);
        change(&mut agents, 2, WorkspaceChange::Paused);
        assert_eq!(agents.pause_state(AGENT_PID), PauseState::Paused);
        assert_eq!(agents.pause_state(AGENT_PID), PauseState::Paused);
        change(&mut agents, 2, WorkspaceChange::Resumed);
        assert_eq!(agents.pause_state(AGENT_PID), PauseState::Stopped);
        assert_eq!(agents.pause_state(AGENT_PID), PauseState::Running);
    }
}
