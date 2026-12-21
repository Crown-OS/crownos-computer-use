use std::fs::File;
use std::io::{Read as _, Seek as _};
use std::os::fd::OwnedFd;
use std::sync::OnceLock;
use std::time::Duration;

use crownos_computer_use_protocol::computer_use::{self as proto};
use crownos_computer_use_protocol::{
    ActOutcome, PauseState, STOPPED_MESSAGE, Screenshot, WindowInfo, error_code,
};
use crownos_ipc::adapter::tokio::AsyncClient;
use crownos_ipc::{MethodMsg, RemoteError};
use crownos_ui_elements::{Action, Element, Snapshot};
use rustix::fs::{MemfdFlags, memfd_create};
use tokio::sync::Mutex;

use crate::agent_name::{FALLBACK_AGENT_NAME, display_name};

/// How often a paused agent asks whether it may go on.
const PAUSE_POLL: Duration = Duration::from_secs(1);

/// The daemon, as one agent's connection.
pub struct Bridge {
    client: Mutex<Option<AsyncClient>>,
    pub(crate) catalog: Mutex<crate::catalog::Catalog>,
    pub(crate) profile: Option<String>,
    pub(crate) task: Mutex<crate::task::Task>,
    agent: OnceLock<String>,
    agent_pid: u32,
}

impl std::fmt::Debug for Bridge {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Bridge")
            .field("agent", &self.agent())
            .field("agent_pid", &self.agent_pid)
            .finish_non_exhaustive()
    }
}

type Reply<T> = Result<T, crownos_ipc::Error>;

/// What the user decided after a pause.
enum AfterPause {
    Resumed,
    Stopped,
}

impl Bridge {
    /// A bridge for the agent with the process `agent_pid`. It connects at the first request,
    /// after `initialize`, so that the agent's name is known. `agent` is the name; without one
    /// the name comes from the MCP client at `initialize`.
    pub fn new(agent: Option<String>, agent_pid: u32) -> Self {
        Self {
            client: Mutex::new(None),
            profile: None,
            task: Mutex::default(),
            catalog: Mutex::default(),
            agent: agent.map_or_else(OnceLock::new, OnceLock::from),
            agent_pid,
        }
    }

    pub(crate) fn permits(&self, name: &str) -> bool {
        self.profile.as_ref().is_none_or(|tool| {
            name == tool
                || matches!(
                    name,
                    "begin_task"
                        | "end_task"
                        | "list_windows"
                        | "observe"
                        | "open_url"
                        | "make_visible"
                )
        })
    }

    pub(crate) fn agent(&self) -> &str {
        self.agent.get().map_or(FALLBACK_AGENT_NAME, String::as_str)
    }

    /// Names the agent after its MCP client, unless a name is set already.
    pub(crate) fn name_after_client(&self, client_name: &str) {
        let _ = self.agent.set(display_name(client_name));
    }

    /// One request. Connects again when the daemon closed the connection, for example after a
    /// restart. A request that failed is not sent again, because the daemon can have done it
    /// already.
    async fn send<M: MethodMsg>(&self, args: &M::Args, fds: Vec<OwnedFd>) -> Reply<M::Reply> {
        let mut client = self.client.lock().await;
        let connected = match client.take() {
            Some(open) if !open.client().is_closed() => client.insert(open),
            _ => client.insert(introduce(self.agent(), self.agent_pid).await?),
        };
        connected.call::<M>(args, fds).await
    }

    /// A held call may no longer be appropriate after the user edits the workspace.
    async fn request<M: MethodMsg>(&self, args: &M::Args, fds: Vec<OwnedFd>) -> Reply<M::Reply> {
        match self.send::<M>(args, fds).await {
            Err(crownos_ipc::Error::Remote(remote)) if remote.code == error_code::PAUSED => {
                Err(match self.wait_while_paused().await? {
                    AfterPause::Stopped => stopped(),
                    AfterPause::Resumed => crownos_ipc::Error::Remote(RemoteError::new(
                        error_code::PAUSED,
                        "The user resumed. The held call was not replayed. Read the current state before continuing.",
                    )),
                })
            }
            reply => reply,
        }
    }

    /// A takeover can change the meaning of a ref. Never resubmit a held ref.
    async fn act_request<M: MethodMsg<Reply = ActOutcome>>(
        &self,
        args: &M::Args,
    ) -> Reply<ActOutcome> {
        match self.send::<M>(args, Vec::new()).await {
            Ok(ActOutcome::Paused) => Ok(match self.wait_while_paused().await? {
                AfterPause::Stopped => ActOutcome::Stopped(STOPPED_MESSAGE.to_owned()),
                AfterPause::Resumed => ActOutcome::Failed(
                    "The user resumed. Read the window again and choose a new ref.".to_owned(),
                ),
            }),
            Err(crownos_ipc::Error::Remote(remote)) if remote.code == error_code::STOPPED => {
                Ok(ActOutcome::Stopped(remote.message))
            }
            reply => reply,
        }
    }

    /// Asks once a second until the user resumes or stops the agent.
    async fn wait_while_paused(&self) -> Reply<AfterPause> {
        tracing::info!("the user took over; waiting until they hand the workspace back");
        loop {
            tokio::time::sleep(PAUSE_POLL).await;
            let state = self
                .send::<proto::pause_state>(
                    &proto::pause_state {
                        agent_pid: self.agent_pid,
                    },
                    Vec::new(),
                )
                .await?;
            match state {
                PauseState::Paused => {}
                PauseState::Running => return Ok(AfterPause::Resumed),
                PauseState::Stopped => return Ok(AfterPause::Stopped),
            }
        }
    }

    pub(crate) async fn begin_task(&self, title: String) -> Reply<String> {
        self.request::<proto::begin_task>(&proto::begin_task { title }, Vec::new())
            .await
    }

    pub(crate) async fn end_task(&self) -> Reply<()> {
        self.request::<proto::end_task>(&proto::end_task {}, Vec::new())
            .await
    }

    pub(crate) async fn list_windows(&self) -> Reply<Vec<WindowInfo>> {
        self.request::<proto::list_windows>(&proto::list_windows {}, Vec::new())
            .await
    }

    pub(crate) async fn snapshot(&self, window: String, interactive_only: bool) -> Reply<Snapshot> {
        self.request::<proto::snapshot>(
            &proto::snapshot {
                window,
                interactive_only,
            },
            Vec::new(),
        )
        .await
    }

    pub(crate) async fn find(
        &self,
        window: String,
        role: Option<String>,
        name: Option<String>,
        text: Option<String>,
    ) -> Reply<Vec<Element>> {
        self.request::<proto::find>(
            &proto::find {
                window,
                role,
                name,
                text,
            },
            Vec::new(),
        )
        .await
    }

    pub(crate) async fn act(&self, reference: String, action: Action) -> Reply<ActOutcome> {
        self.act_request::<proto::act>(&proto::act { reference, action })
            .await
    }

    pub(crate) async fn type_secret(&self, reference: String, name: String) -> Reply<ActOutcome> {
        self.act_request::<proto::type_secret>(&proto::type_secret { reference, name })
            .await
    }

    pub(crate) async fn fill_login(
        &self,
        username_reference: String,
        password_reference: String,
        username_name: String,
        password_name: String,
    ) -> Reply<ActOutcome> {
        self.act_request::<proto::fill_login>(&proto::fill_login {
            username_reference,
            password_reference,
            username_name,
            password_name,
        })
        .await
    }

    /// The window as PNG bytes with its size.
    pub(crate) async fn screenshot(&self, window: String) -> Reply<(Screenshot, Vec<u8>)> {
        let sink = memfd_create("crownos-computer-use-screenshot", MemfdFlags::CLOEXEC)
            .map_err(|errno| crownos_ipc::Error::Io(errno.into()))?;
        let mut file = File::from(sink.try_clone().map_err(crownos_ipc::Error::Io)?);
        let info = self
            .request::<proto::screenshot>(&proto::screenshot { window }, vec![sink])
            .await?;
        let mut png = Vec::with_capacity(usize::try_from(info.png_bytes).unwrap_or_default());
        file.rewind().map_err(crownos_ipc::Error::Io)?;
        file.read_to_end(&mut png).map_err(crownos_ipc::Error::Io)?;
        Ok((info, png))
    }

    pub(crate) async fn focus(&self, window: String) -> Reply<()> {
        self.request::<proto::focus>(&proto::focus { window }, Vec::new())
            .await
    }

    pub(crate) async fn close(&self, window: String) -> Reply<()> {
        self.request::<proto::close>(&proto::close { window }, Vec::new())
            .await
    }

    pub(crate) async fn make_visible(&self, window: String) -> Reply<()> {
        self.request::<proto::make_visible>(&proto::make_visible { window }, Vec::new())
            .await
    }

    pub(crate) async fn make_hidden(&self, window: String) -> Reply<()> {
        self.request::<proto::make_hidden>(&proto::make_hidden { window }, Vec::new())
            .await
    }

    pub(crate) async fn launch(&self, command: Vec<String>, headless: bool) -> Reply<u32> {
        self.request::<proto::launch>(&proto::launch { command, headless }, Vec::new())
            .await
    }

    pub(crate) async fn agent_workspace(&self) -> Reply<String> {
        self.request::<proto::agent_workspace>(&proto::agent_workspace {}, Vec::new())
            .await
    }

    pub(crate) async fn open_url(&self, url: String) -> Reply<WindowInfo> {
        self.request::<proto::open_url>(&proto::open_url { url }, Vec::new())
            .await
    }
}

fn stopped() -> crownos_ipc::Error {
    crownos_ipc::Error::Remote(RemoteError::new(error_code::STOPPED, STOPPED_MESSAGE))
}

async fn introduce(agent: &str, agent_pid: u32) -> Reply<AsyncClient> {
    let mut client = AsyncClient::connect(proto::SERVICE)?;
    client
        .call::<proto::hello>(
            &proto::hello {
                agent: agent.to_owned(),
                color: 0,
                agent_pid,
            },
            Vec::new(),
        )
        .await?;
    Ok(client)
}
