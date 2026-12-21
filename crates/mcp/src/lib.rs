//! MCP on stdin and stdout, forwarding to the daemon. One instance per agent. The agent's name
//! comes from `CROWNOS_AGENT_NAME`, else from the MCP client's name at `initialize` ("Claude"
//! for `claude-code`). The agent is the parent process of this server. The compositor gives
//! each agent its colour.

mod action_argument;
mod agent_name;
mod bridge;
mod catalog;
mod generated;
mod observe;
mod task;
mod tools;

use anyhow::{Context, Result};
use rmcp::ServiceExt;

pub use bridge::Bridge;

/// Serves until the agent closes stdin.
///
/// # Errors
///
/// Fails when stdio breaks.
pub async fn run_stdio() -> Result<()> {
    let agent = std::env::var("CROWNOS_AGENT_NAME")
        .ok()
        .filter(|name| !name.trim().is_empty());
    let agent_pid = rustix::process::getppid()
        .and_then(|pid| u32::try_from(pid.as_raw_nonzero().get()).ok())
        .unwrap_or_default();
    let service = Bridge::new(agent, agent_pid)
        .serve(rmcp::transport::stdio())
        .await
        .context("starting the MCP server")?;
    service.waiting().await.context("serving MCP")?;
    Ok(())
}
