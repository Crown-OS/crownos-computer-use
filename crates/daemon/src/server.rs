//! The crownos-ipc service: every request runs on the daemon with the caller's identity.

use std::cell::RefCell;
use std::os::fd::OwnedFd;

use anyhow::{Context, Result, bail};
use crownos_computer_use_protocol::computer_use::{self, Handler};
use crownos_computer_use_protocol::{ActOutcome, PauseState, Screenshot, WindowInfo};
use crownos_ipc::adapter::tokio::serve_with_outbox;
use crownos_ipc::{PeerId, RemoteError, Server, ServiceBuilder};
use crownos_ui_elements::{Action, Element, Query, Snapshot};
use crownos_window_layer::{Compositor, WindowEvent};
use tokio::runtime::Handle;
use tokio::sync::Notify;

use crate::daemon::{Daemon, DaemonError};
use crate::outbox::{Outbox, Outgoing};
use crate::redaction::RedactionPolicy;

pub(crate) async fn run() -> Result<()> {
    let (compositor, window_events) =
        Compositor::connect().context("connecting to the compositor")?;
    let capabilities = compositor.capabilities()?;
    tracing::info!(?capabilities, "connected to the compositor");
    let daemon = RefCell::new(Daemon::new(compositor, capabilities));
    let mut server = ServiceBuilder::new(computer_use::SERVICE)
        .build()
        .context("binding the daemon socket")?;
    let handle = Handle::current();
    let mut outbox = Outbox::new(window_events);
    let compositor_lost = Notify::new();
    tokio::select! {
        served = serve_with_outbox(
            &mut server,
            |server, peer, message| {
                dispatch(&handle, &mut daemon.borrow_mut(), server, peer, message)
            },
            |context| outbox.poll(context),
            |server, outgoing| match outgoing {
                Outgoing::Window(event) => emit(server, &mut daemon.borrow_mut(), event),
                Outgoing::CheckDepartures => forget_departed(&mut daemon.borrow_mut(), server),
                Outgoing::CompositorLost => compositor_lost.notify_one(),
            },
        ) => served.context("serving"),
        () = compositor_lost.notified() => {
            bail!("the compositor connection is lost, so the daemon stops to be started again")
        }
        _ = tokio::signal::ctrl_c() => Ok(()),
    }
}

/// Broadcasts window events. What the user does to agent workspaces and cursors goes to the
/// daemon only.
fn emit(server: &mut Server, daemon: &mut Daemon, event: WindowEvent) {
    let sent = match event {
        WindowEvent::Opened(window) | WindowEvent::Changed(window) => server
            .emit_where(&computer_use::WindowOpened { window }, |caller| {
                daemon.callers.may_receive_titles(caller)
            }),
        WindowEvent::Closed(identifier) => {
            daemon.forget(&identifier);
            server.emit(&computer_use::WindowClosed { identifier })
        }
        WindowEvent::Focus(identifier) => server.emit(&computer_use::FocusChanged { identifier }),
        WindowEvent::AgentWorkspace { workspace, change } => {
            daemon.on_workspace_change(workspace, change);
            Ok(())
        }
        WindowEvent::CursorRevoked { cursor, reason } => {
            daemon.on_cursor_revoked(cursor, reason);
            Ok(())
        }
    };
    if let Err(error) = sent {
        tracing::debug!(%error, "cannot broadcast a window event");
    }
}

impl From<DaemonError> for RemoteError {
    fn from(error: DaemonError) -> Self {
        match error {
            DaemonError::Held(hold) => hold.remote_error(),
            other => Self::handler(other.to_string()),
        }
    }
}

/// Destroys the cursor of each agent whose connection the server closed.
fn forget_departed(daemon: &mut Daemon, server: &Server) {
    let is_connected = |peer| server.peer_fd(peer).is_some();
    daemon.forget_departed(is_connected);
    daemon.callers.forget_departed(is_connected);
}

fn dispatch(
    handle: &Handle,
    daemon: &mut Daemon,
    server: &mut Server,
    peer: PeerId,
    message: crownos_ipc::Message,
) -> Result<bool, crownos_ipc::Error> {
    forget_departed(daemon, server);
    let policy = daemon.callers.policy(server, peer);
    let mut requests = Requests {
        handle,
        daemon,
        peer,
        policy,
    };
    computer_use::dispatch(&mut requests, server, peer, message)?;
    forget_departed(daemon, server);
    Ok(true)
}

struct Requests<'a> {
    handle: &'a Handle,
    daemon: &'a mut Daemon,
    peer: PeerId,
    /// Whether the caller is an agent that Suja started.
    policy: RedactionPolicy,
}

impl Requests<'_> {
    /// Runs one async daemon request to its end on this thread.
    fn block_on<T>(
        &mut self,
        request: impl AsyncFnOnce(&mut Daemon, PeerId) -> Result<T, DaemonError>,
    ) -> Result<T, RemoteError> {
        let peer = self.peer;
        let daemon = &mut *self.daemon;
        let handle = self.handle;
        Ok(tokio::task::block_in_place(|| {
            handle.block_on(request(daemon, peer))
        })?)
    }

    /// Fails while the user holds the caller: nothing is done, and the error says why.
    fn check_hold(&self) -> Result<(), RemoteError> {
        Ok(self.daemon.check_hold(self.peer)?)
    }
}

/// Requests that act on the desktop or read windows wait while the user holds the agent.
/// `list_windows`, `agent_workspace`, `end_task` and `pause_state` do not.
impl Handler for Requests<'_> {
    fn hello(&mut self, agent: String, color: u32, agent_pid: u32) -> Result<u32, RemoteError> {
        Ok(self.daemon.hello(self.peer, agent, color, agent_pid)?)
    }

    fn begin_task(&mut self, title: String) -> Result<String, RemoteError> {
        Ok(self.daemon.begin_task(self.peer, title)?)
    }

    fn end_task(&mut self) -> Result<(), RemoteError> {
        Ok(self.daemon.end_task(self.peer)?)
    }

    fn pause_state(&mut self, agent_pid: u32) -> Result<PauseState, RemoteError> {
        Ok(self.daemon.pause_state(agent_pid))
    }

    fn list_windows(&mut self) -> Result<Vec<WindowInfo>, RemoteError> {
        let policy = self.policy;
        self.block_on(async |daemon, _| daemon.windows_for(policy).await)
    }

    fn snapshot(
        &mut self,
        window: String,
        interactive_only: bool,
    ) -> Result<Snapshot, RemoteError> {
        self.check_hold()?;
        let policy = self.policy;
        self.block_on(async |daemon, _| daemon.snapshot(&window, interactive_only, policy).await)
    }

    fn find(
        &mut self,
        window: String,
        role: Option<String>,
        name: Option<String>,
        text: Option<String>,
    ) -> Result<Vec<Element>, RemoteError> {
        self.check_hold()?;
        Ok(self
            .daemon
            .find(&window, &Query { role, name, text }, self.policy)?)
    }

    fn act(&mut self, reference: String, action: Action) -> Result<ActOutcome, RemoteError> {
        if let Some(hold) = self.daemon.hold(self.peer) {
            return Ok(hold.outcome());
        }
        self.block_on(async |daemon, peer| daemon.act(peer, &reference, &action).await)
    }

    fn type_secret(&mut self, reference: String, name: String) -> Result<ActOutcome, RemoteError> {
        if let Some(hold) = self.daemon.hold(self.peer) {
            return Ok(hold.outcome());
        }
        self.block_on(async |daemon, peer| daemon.type_secret(peer, &reference, &name).await)
    }

    fn fill_login(
        &mut self,
        username_reference: String,
        password_reference: String,
        username_name: String,
        password_name: String,
    ) -> Result<ActOutcome, RemoteError> {
        if let Some(hold) = self.daemon.hold(self.peer) {
            return Ok(hold.outcome());
        }
        self.block_on(async |daemon, peer| {
            daemon
                .fill_login(
                    peer,
                    &username_reference,
                    &password_reference,
                    &username_name,
                    &password_name,
                )
                .await
        })
    }

    fn screenshot(&mut self, window: String, sink: OwnedFd) -> Result<Screenshot, RemoteError> {
        self.check_hold()?;
        let policy = self.policy;
        self.block_on(async |daemon, _| daemon.screenshot(&window, sink, policy).await)
    }

    fn focus(&mut self, window: String) -> Result<(), RemoteError> {
        self.check_hold()?;
        self.block_on(async |daemon, peer| daemon.focus(peer, &window).await)
    }

    fn close(&mut self, window: String) -> Result<(), RemoteError> {
        self.check_hold()?;
        self.block_on(async |daemon, peer| daemon.close(peer, &window).await)
    }

    fn make_visible(&mut self, window: String) -> Result<(), RemoteError> {
        self.check_hold()?;
        Ok(self.daemon.make_visible(self.peer, &window)?)
    }

    fn make_hidden(&mut self, window: String) -> Result<(), RemoteError> {
        self.check_hold()?;
        Ok(self.daemon.make_hidden(self.peer, &window)?)
    }

    fn launch(&mut self, command: Vec<String>, headless: bool) -> Result<u32, RemoteError> {
        self.check_hold()?;
        Ok(self.daemon.launch(self.peer, &command, headless)?)
    }

    fn agent_workspace(&mut self) -> Result<String, RemoteError> {
        Ok(self.daemon.agent_workspace(self.peer)?)
    }

    fn open_url(&mut self, url: String) -> Result<WindowInfo, RemoteError> {
        self.check_hold()?;
        let policy = self.policy;
        self.block_on(async |daemon, peer| daemon.open_url(peer, &url, policy).await)
    }
}
