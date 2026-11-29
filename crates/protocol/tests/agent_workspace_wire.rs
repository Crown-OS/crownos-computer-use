use crownos_computer_use_protocol::computer_use::{begin_task, hello, pause_state};
use crownos_computer_use_protocol::{ActOutcome, PauseState, STOPPED_MESSAGE, error_code};
use crownos_ipc::{RemoteError, postcard};
use serde::Serialize;
use serde::de::DeserializeOwned;

fn round_trip<T: Serialize + DeserializeOwned>(value: &T) -> Result<T, postcard::Error> {
    postcard::from_bytes(&postcard::to_stdvec(value)?)
}

#[test]
fn hello_carries_the_agent_process() -> Result<(), postcard::Error> {
    let request = hello {
        agent: "Claude".to_owned(),
        color: 0,
        agent_pid: 4242,
    };
    let decoded = round_trip(&request)?;
    assert_eq!(decoded.agent, "Claude");
    assert_eq!(decoded.agent_pid, 4242);
    Ok(())
}

#[test]
fn task_and_pause_requests_cross_the_daemon_socket() -> Result<(), postcard::Error> {
    let task = round_trip(&begin_task {
        title: "Edit website text".to_owned(),
    })?;
    assert_eq!(task.title, "Edit website text");
    assert_eq!(round_trip(&pause_state { agent_pid: 7 })?.agent_pid, 7);
    for state in [PauseState::Running, PauseState::Paused, PauseState::Stopped] {
        assert_eq!(round_trip(&state)?, state);
    }
    Ok(())
}

#[test]
fn paused_and_stopped_outcomes_cross_the_daemon_socket() -> Result<(), postcard::Error> {
    let stopped = ActOutcome::Stopped(STOPPED_MESSAGE.to_owned());
    assert_eq!(round_trip(&stopped)?, stopped);
    assert_eq!(round_trip(&ActOutcome::Paused)?, ActOutcome::Paused);
    Ok(())
}

#[test]
fn the_hold_codes_are_not_crownos_ipc_codes() {
    let ipc_codes = [
        RemoteError::UNKNOWN_METHOD,
        RemoteError::HANDLER,
        RemoteError::UNAUTHORIZED,
        RemoteError::LIMIT,
    ];
    assert!(!ipc_codes.contains(&error_code::PAUSED));
    assert!(!ipc_codes.contains(&error_code::STOPPED));
    assert_ne!(error_code::PAUSED, error_code::STOPPED);
}
