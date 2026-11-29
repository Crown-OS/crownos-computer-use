//! The daemon's own `RemoteError` codes, after the crownos-ipc ones.

/// The user took over the agent's workspace and nothing was done. Send the request again when
/// `pause_state` says `Running`.
pub const PAUSED: u32 = 100;
/// The user stopped the agent's task. The message is `STOPPED_MESSAGE`.
pub const STOPPED: u32 = 101;
