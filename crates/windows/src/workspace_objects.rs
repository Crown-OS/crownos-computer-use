//! The `crownos_agent_workspace_v1` objects of this connection, and what the compositor says on
//! them.

use std::collections::HashMap;

use crownos_protocols::agent_workspace::v1::client::crownos_agent_workspace_manager_v1::CrownosAgentWorkspaceManagerV1;
use crownos_protocols::agent_workspace::v1::client::crownos_agent_workspace_v1::{
    self, CrownosAgentWorkspaceV1,
};
use wayland_client::globals::GlobalList;
use wayland_client::{Connection, Dispatch, QueueHandle};

use crate::agent_workspace::{AgentWorkspace, AgentWorkspaceId, WorkspaceChange};
use crate::error::WaylandError;
use crate::layer::Layer;
use crate::util::protocol_text::protocol_text;
use crate::workspace_holds::WorkspaceHolds;
use crate::{Reply, WindowEvent};

const MANAGER_VERSION: std::ops::RangeInclusive<u32> = 1..=2;
const AGENT_FALLBACK: &str = "Agent";

pub(crate) type WorkspaceReply = Reply<Result<AgentWorkspace, WaylandError>>;

/// What the daemon asks for when it makes an agent workspace.
#[derive(Debug)]
pub(crate) struct WorkspaceRequest {
    pub(crate) agent: String,
    pub(crate) task: String,
    pub(crate) pid: u32,
}

#[derive(Debug)]
pub(crate) struct WorkspaceObjects {
    manager: Option<CrownosAgentWorkspaceManagerV1>,
    objects: HashMap<AgentWorkspaceId, CrownosAgentWorkspaceV1>,
    waiters: HashMap<AgentWorkspaceId, WorkspaceReply>,
    next_id: u32,
    holds: WorkspaceHolds,
}

impl WorkspaceObjects {
    pub(crate) fn bind(
        globals: &GlobalList,
        queue: &QueueHandle<Layer>,
        holds: WorkspaceHolds,
    ) -> Self {
        Self {
            manager: globals.bind(queue, MANAGER_VERSION, ()).ok(),
            objects: HashMap::new(),
            waiters: HashMap::new(),
            next_id: 1,
            holds,
        }
    }

    pub(crate) const fn is_available(&self) -> bool {
        self.manager.is_some()
    }

    /// Asks for a workspace. `reply` gets it at `ready`, or an error at `closed`.
    pub(crate) fn create(
        &mut self,
        request: &WorkspaceRequest,
        reply: WorkspaceReply,
        queue: &QueueHandle<Layer>,
    ) {
        let Some(manager) = &self.manager else {
            let _ = reply.send(Err(WaylandError::Missing("crownos_agent_workspace_v1")));
            return;
        };
        let id = AgentWorkspaceId(self.next_id);
        self.next_id += 1;
        let agent = protocol_text(&request.agent, AGENT_FALLBACK);
        let task = protocol_text(&request.task, &agent).into_owned();
        let object = manager.create(agent.into_owned(), task, request.pid, queue, id);
        self.objects.insert(id, object);
        self.waiters.insert(id, reply);
    }

    pub(crate) fn set_task(&self, id: AgentWorkspaceId, task: &str) {
        if let Some(object) = self.objects.get(&id) {
            object.set_task(protocol_text(task, AGENT_FALLBACK).into_owned());
        }
    }

    pub(crate) fn acting_on(&self, id: AgentWorkspaceId, window: String) {
        if let Some(object) = self.objects.get(&id) {
            object.acting_on(window);
        }
    }

    pub(crate) fn highlight(
        &self,
        id: AgentWorkspaceId,
        window: String,
        bounds: crownos_ui_elements::Bounds,
    ) -> Result<(), WaylandError> {
        use wayland_client::Proxy;
        let object = self
            .objects
            .get(&id)
            .ok_or(WaylandError::WorkspaceRefused)?;
        if object.version() < 2 {
            return Err(WaylandError::Missing("native control highlights"));
        }
        object.highlight(window, bounds.x, bounds.y, bounds.width, bounds.height);
        Ok(())
    }

    pub(crate) fn finish(&self, id: AgentWorkspaceId) {
        if let Some(object) = self.objects.get(&id) {
            object.finish();
        }
    }

    pub(crate) fn destroy(&mut self, id: AgentWorkspaceId) {
        self.waiters.remove(&id);
        self.holds.forget(id);
        if let Some(object) = self.objects.remove(&id) {
            object.destroy();
        }
    }

    /// The change to tell the daemon, if any. A workspace whose `ready` comes after the
    /// daemon stopped waiting is destroyed: nobody else knows it.
    fn on_event(
        &mut self,
        id: AgentWorkspaceId,
        event: crownos_agent_workspace_v1::Event,
    ) -> Option<WorkspaceChange> {
        match event {
            crownos_agent_workspace_v1::Event::Ready { identifier, color } => {
                let workspace = AgentWorkspace {
                    id,
                    identifier,
                    color,
                };
                let delivered = self
                    .waiters
                    .remove(&id)
                    .is_some_and(|reply| reply.send(Ok(workspace)).is_ok());
                if !delivered {
                    self.destroy(id);
                }
                None
            }
            crownos_agent_workspace_v1::Event::Paused => Some(WorkspaceChange::Paused),
            crownos_agent_workspace_v1::Event::Resumed => Some(WorkspaceChange::Resumed),
            crownos_agent_workspace_v1::Event::Stopped => self.end(id, WorkspaceChange::Stopped),
            crownos_agent_workspace_v1::Event::Closed => self.end(id, WorkspaceChange::Closed),
            _ => None,
        }
    }

    /// The object is inert after `stopped` and `closed`. A workspace that never got `ready`
    /// was refused, which only its waiter learns.
    fn end(&mut self, id: AgentWorkspaceId, change: WorkspaceChange) -> Option<WorkspaceChange> {
        if let Some(object) = self.objects.remove(&id) {
            object.destroy();
        }
        match self.waiters.remove(&id) {
            Some(reply) => {
                let _ = reply.send(Err(WaylandError::WorkspaceRefused));
                None
            }
            None => Some(change),
        }
    }
}

impl Dispatch<CrownosAgentWorkspaceV1, AgentWorkspaceId> for Layer {
    fn event(
        state: &mut Self,
        _workspace: &CrownosAgentWorkspaceV1,
        event: crownos_agent_workspace_v1::Event,
        id: &AgentWorkspaceId,
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
    ) {
        if let Some(change) = state.workspaces.on_event(*id, event) {
            state.workspaces.holds.record(*id, change);
            state.emit(WindowEvent::AgentWorkspace {
                workspace: *id,
                change,
            });
        }
    }
}

wayland_client::delegate_noop!(Layer: ignore CrownosAgentWorkspaceManagerV1);
