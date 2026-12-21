//! The compositor from the daemon's side: one Wayland connection on its own thread.
//!
//! With `crownos_window_control_v1` the list carries process, placement and state and the daemon
//! can move windows about; without it `ext_foreign_toplevel_list_v1` still names them. Each agent
//! gets a workspace of its own through `crownos_agent_workspace_v1`. Input goes through an
//! agent's own `crownos_agent_cursor_v1` when the compositor offers one, else through
//! `crownos_input_injector_v1` and the user's pointer. Input for a revoked agent cursor is
//! dropped. Screenshots come from `ext_image_copy_capture_v1` into shared memory and leave as
//! PNG.

mod agent_workspace;
mod capture;
mod error;
mod input;
mod layer;
mod outputs;
pub mod util;
mod worker;
mod workspace_holds;
mod workspace_objects;

use std::sync::mpsc;
use std::time::Duration;

use crownos_computer_use_protocol::WindowInfo;
use tokio::sync::mpsc::UnboundedReceiver;

pub use agent_workspace::{AgentWorkspace, AgentWorkspaceId, RevokeReason, WorkspaceChange};
pub use error::WaylandError;
pub use input::{BTN_LEFT, BTN_RIGHT, CursorId, InputEvent, InputFrame};
pub use workspace_holds::WorkspaceHold;

use layer::Layer;
use worker::WorkerHandle;
use workspace_holds::WorkspaceHolds;
use workspace_objects::WorkspaceRequest;

/// How long the daemon waits for the compositor to make a workspace or a cursor.
const CREATE_TIMEOUT: Duration = Duration::from_secs(5);

/// What the compositor offered on connect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Capabilities {
    pub window_control: bool,
    pub input: bool,
    pub agent_cursor: bool,
    pub agent_workspace: bool,
    pub capture: bool,
}

/// What the compositor tells about windows, as it happens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowEvent {
    Opened(WindowInfo),
    Changed(WindowInfo),
    Closed(String),
    Focus(Option<String>),
    /// The user paused, resumed, stopped or closed an agent workspace.
    AgentWorkspace {
        workspace: AgentWorkspaceId,
        change: WorkspaceChange,
    },
    /// The compositor took an agent cursor away. Its input is dropped from now on.
    CursorRevoked {
        cursor: CursorId,
        reason: RevokeReason,
    },
}

/// A decoded picture of a window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// Tightly packed RGBA.
    pub rgba: Vec<u8>,
}

#[derive(Debug)]
pub(crate) enum Command {
    Capabilities(Reply<Capabilities>),
    /// Answers once the compositor's events that came before it are handled.
    Sync(Reply<Result<(), WaylandError>>),
    Windows(Reply<Vec<WindowInfo>>),
    Window(String, WindowAction, Reply<Result<(), WaylandError>>),
    AgentWorkspace(Reply<String>),
    Inject(
        InputFrame,
        Option<CursorId>,
        Reply<Result<(), WaylandError>>,
    ),
    CreateCursor(CursorPlace, Reply<Result<CursorId, WaylandError>>),
    DestroyCursor(CursorId),
    CreateAgentWorkspace(
        WorkspaceRequest,
        Reply<Result<AgentWorkspace, WaylandError>>,
    ),
    SetTask(AgentWorkspaceId, String),
    ActingOn(AgentWorkspaceId, String),
    Highlight(
        AgentWorkspaceId,
        String,
        crownos_ui_elements::Bounds,
        Reply<Result<(), WaylandError>>,
    ),
    FinishTask(AgentWorkspaceId),
    DestroyAgentWorkspace(AgentWorkspaceId),
    Screenshot(String, Reply<Result<Picture, WaylandError>>),
}

#[derive(Debug)]
pub(crate) enum WindowAction {
    Focus,
    Close,
    MakeVisible,
    MakeHidden,
    MoveToWorkspace(String),
    SetRectangle(i32, i32, i32, i32),
}

/// Where a new agent cursor works.
#[derive(Debug)]
pub(crate) enum CursorPlace {
    /// On the shared agent output, named and coloured by the daemon.
    Shared { name: String, color: u32 },
    /// In one agent workspace. A compositor whose cursors do not know agent workspaces
    /// refuses it.
    InWorkspace { workspace: String },
}

pub(crate) type Reply<T> = mpsc::SyncSender<T>;

/// The connection; cheap to clone, every method blocks for one roundtrip.
#[derive(Debug, Clone)]
pub struct Compositor {
    worker: std::sync::Arc<WorkerHandle<Command>>,
    holds: WorkspaceHolds,
}

impl Compositor {
    /// Connects to `$WAYLAND_DISPLAY` and binds what the compositor offers.
    ///
    /// # Errors
    ///
    /// Fails without a compositor, or when it offers neither window list.
    pub fn connect() -> Result<(Self, UnboundedReceiver<WindowEvent>), WaylandError> {
        let (events, receiver) = tokio::sync::mpsc::unbounded_channel();
        let holds = WorkspaceHolds::default();
        let layer_holds = holds.clone();
        let worker = WorkerHandle::spawn("crownos-window-layer", move |globals, queue| {
            Layer::bind(globals, queue, events, layer_holds)
        })?;
        Ok((
            Self {
                worker: std::sync::Arc::new(worker),
                holds,
            },
            receiver,
        ))
    }

    fn ask<T>(&self, make: impl FnOnce(Reply<T>) -> Command) -> Result<T, WaylandError> {
        let (reply, answer) = mpsc::sync_channel(1);
        self.worker.send(make(reply))?;
        answer.recv().map_err(|_| WaylandError::ThreadGone)
    }

    /// As `ask`, for an answer that the compositor gives, which can never come.
    fn ask_compositor<T>(
        &self,
        make: impl FnOnce(Reply<Result<T, WaylandError>>) -> Command,
    ) -> Result<T, WaylandError> {
        let (reply, answer) = mpsc::sync_channel(1);
        self.worker.send(make(reply))?;
        answer
            .recv_timeout(CREATE_TIMEOUT)
            .map_err(|error| match error {
                mpsc::RecvTimeoutError::Timeout => WaylandError::NoAnswer,
                mpsc::RecvTimeoutError::Disconnected => WaylandError::ThreadGone,
            })?
    }

    /// # Errors
    ///
    /// Fails once the connection is gone.
    pub fn capabilities(&self) -> Result<Capabilities, WaylandError> {
        self.ask(Command::Capabilities)
    }

    /// # Errors
    ///
    /// Fails once the connection is gone.
    pub fn windows(&self) -> Result<Vec<WindowInfo>, WaylandError> {
        self.ask(Command::Windows)
    }

    fn window_action(&self, identifier: &str, action: WindowAction) -> Result<(), WaylandError> {
        self.ask(|reply| Command::Window(identifier.to_owned(), action, reply))?
    }

    /// # Errors
    ///
    /// Fails if the connection or the controlled window is gone.
    pub fn focus(&self, identifier: &str) -> Result<(), WaylandError> {
        self.window_action(identifier, WindowAction::Focus)
    }

    /// # Errors
    ///
    /// Fails if the connection or the controlled window is gone.
    pub fn close(&self, identifier: &str) -> Result<(), WaylandError> {
        self.window_action(identifier, WindowAction::Close)
    }

    /// # Errors
    ///
    /// Fails if the connection or the controlled window is gone.
    pub fn make_visible(&self, identifier: &str) -> Result<(), WaylandError> {
        self.window_action(identifier, WindowAction::MakeVisible)
    }

    /// # Errors
    ///
    /// Fails if the connection or the controlled window is gone.
    pub fn make_hidden(&self, identifier: &str) -> Result<(), WaylandError> {
        self.window_action(identifier, WindowAction::MakeHidden)
    }

    /// # Errors
    ///
    /// Fails if the connection or the controlled window is gone.
    pub fn move_to_workspace(&self, identifier: &str, workspace: &str) -> Result<(), WaylandError> {
        self.window_action(
            identifier,
            WindowAction::MoveToWorkspace(workspace.to_owned()),
        )
    }

    /// # Errors
    ///
    /// Fails if the connection or the controlled window is gone.
    pub fn set_rectangle(
        &self,
        identifier: &str,
        rectangle: (i32, i32, i32, i32),
    ) -> Result<(), WaylandError> {
        self.window_action(
            identifier,
            WindowAction::SetRectangle(rectangle.0, rectangle.1, rectangle.2, rectangle.3),
        )
    }

    /// The agent workspace's identifier, empty when the compositor has none.
    ///
    /// # Errors
    ///
    /// Fails once the connection is gone.
    pub fn agent_workspace(&self) -> Result<String, WaylandError> {
        self.ask(Command::AgentWorkspace)
    }

    /// Delivers one frame of input through `cursor`, or the user's seat when `None`.
    ///
    /// # Errors
    ///
    /// Fails once the connection is gone.
    pub fn inject(&self, frame: InputFrame, cursor: Option<CursorId>) -> Result<(), WaylandError> {
        self.ask(|reply| Command::Inject(frame, cursor, reply))?
    }

    /// A cursor of the agent's own on the shared agent output, when the compositor offers them.
    ///
    /// # Errors
    ///
    /// Fails without the protocol or when the compositor refuses.
    pub fn create_cursor(&self, name: &str, color: u32) -> Result<CursorId, WaylandError> {
        let place = CursorPlace::Shared {
            name: name.to_owned(),
            color,
        };
        self.ask_compositor(|reply| Command::CreateCursor(place, reply))
    }

    /// A cursor of the agent's own that works only in the agent workspace `workspace`. The
    /// compositor shows the workspace's agent name and colour on it.
    ///
    /// # Errors
    ///
    /// Fails without the protocol, when the compositor's cursors do not know agent workspaces,
    /// or when the compositor refuses.
    pub fn create_cursor_in(&self, workspace: &str) -> Result<CursorId, WaylandError> {
        let place = CursorPlace::InWorkspace {
            workspace: workspace.to_owned(),
        };
        self.ask_compositor(|reply| Command::CreateCursor(place, reply))
    }

    /// A workspace of the agent's own, tagged with `task`. `pid` is the agent's process, 0 if
    /// unknown. A text that the protocol does not allow is made safe first.
    ///
    /// # Errors
    ///
    /// Fails without the protocol, or when the compositor cannot make the workspace.
    pub fn create_agent_workspace(
        &self,
        agent: &str,
        task: &str,
        pid: u32,
    ) -> Result<AgentWorkspace, WaylandError> {
        let request = WorkspaceRequest {
            agent: agent.to_owned(),
            task: task.to_owned(),
            pid,
        };
        self.ask_compositor(|reply| Command::CreateAgentWorkspace(request, reply))
    }

    /// # Errors
    ///
    /// Fails once the connection is gone.
    pub fn set_task(&self, workspace: AgentWorkspaceId, task: &str) -> Result<(), WaylandError> {
        self.worker
            .send(Command::SetTask(workspace, task.to_owned()))
    }

    /// Tells the compositor that the agent of `workspace` acts on the window `identifier`, so
    /// that the screen that shows it glows.
    ///
    /// # Errors
    ///
    /// Fails once the connection is gone.
    pub fn acting_on(
        &self,
        workspace: AgentWorkspaceId,
        identifier: &str,
    ) -> Result<(), WaylandError> {
        self.worker
            .send(Command::ActingOn(workspace, identifier.to_owned()))
    }

    /// # Errors
    ///
    /// Fails if the workspace is gone or the compositor lacks native guidance.
    pub fn highlight(
        &self,
        workspace: AgentWorkspaceId,
        window: &str,
        bounds: crownos_ui_elements::Bounds,
    ) -> Result<(), WaylandError> {
        self.ask(|reply| Command::Highlight(workspace, window.to_owned(), bounds, reply))?
    }

    /// The user's hold on `workspace` now: the compositor's events that came before this call
    /// are handled first, also when the daemon has not read them yet.
    ///
    /// # Errors
    ///
    /// Fails once the connection is gone, or when the compositor does not answer.
    pub fn hold_now(
        &self,
        workspace: AgentWorkspaceId,
    ) -> Result<Option<WorkspaceHold>, WaylandError> {
        self.ask_compositor(Command::Sync)?;
        Ok(self.holds.get(workspace))
    }

    /// The daemon handled the end of `workspace`, so its hold is not needed any more.
    pub fn forget_hold(&self, workspace: AgentWorkspaceId) {
        self.holds.forget(workspace);
    }

    /// The agent completed its task. The workspace stays with its windows.
    ///
    /// # Errors
    ///
    /// Fails once the connection is gone.
    pub fn finish_task(&self, workspace: AgentWorkspaceId) -> Result<(), WaylandError> {
        self.worker.send(Command::FinishTask(workspace))
    }

    /// The agent left. The compositor keeps the workspace as finished.
    ///
    /// # Errors
    ///
    /// Fails once the connection is gone.
    pub fn destroy_agent_workspace(&self, workspace: AgentWorkspaceId) -> Result<(), WaylandError> {
        self.worker.send(Command::DestroyAgentWorkspace(workspace))
    }

    /// # Errors
    ///
    /// Fails once the connection is gone.
    pub fn destroy_cursor(&self, cursor: CursorId) -> Result<(), WaylandError> {
        self.worker.send(Command::DestroyCursor(cursor))
    }

    /// One frame of the window, decoded.
    ///
    /// # Errors
    ///
    /// Fails without capture support, for an unknown window, or when the compositor refuses.
    pub fn screenshot(&self, identifier: &str) -> Result<Picture, WaylandError> {
        self.ask(|reply| Command::Screenshot(identifier.to_owned(), reply))?
    }
}
