//! Which connections get redacted output. The user decided that the
//! redaction covers the agents that Suja starts, and not the user's own
//! coding agents. A connection counts as Suja's when sujad is one of the
//! ancestors of its process, so an agent cannot leave the redaction by
//! starting a new bridge: its children are under sujad too.

use std::collections::HashMap;
use std::path::PathBuf;

use crownos_ipc::{Caller, Credentials, PeerId, Server};

const REDACTED_ANCESTORS: [&str; 1] = ["/usr/bin/sujad"];
/// Debug builds only: more executables, separated by `:`, whose
/// descendants get redacted output, for nested tests.
#[cfg(debug_assertions)]
const DEBUG_REDACTED_ANCESTORS: &str = "CROWNOS_COMPUTER_USE_DEBUG_REDACTED_ANCESTORS";
/// More than any real process tree, so a loop of parent ids cannot hang.
const MAX_ANCESTORS: usize = 64;

fn redacted_ancestors() -> Vec<PathBuf> {
    let mut ancestors: Vec<PathBuf> = REDACTED_ANCESTORS.iter().map(PathBuf::from).collect();
    #[cfg(debug_assertions)]
    if let Ok(more) = std::env::var(DEBUG_REDACTED_ANCESTORS) {
        ancestors.extend(
            more.split(':')
                .filter(|path| !path.is_empty())
                .map(PathBuf::from),
        );
    }
    ancestors
}

fn parent_of(pid: i32) -> Option<i32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after_name = &stat[stat.rfind(')')? + 1..];
    after_name.split_whitespace().nth(1)?.parse().ok()
}

fn executable_of(pid: i32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/exe")).ok()
}

/// Whether `pid` or one of its ancestors runs one of `executables`.
pub(crate) fn descends_from(pid: i32, executables: &[PathBuf]) -> bool {
    let mut current = pid;
    for _ in 0..MAX_ANCESTORS {
        if current <= 1 {
            return false;
        }
        if executable_of(current).is_some_and(|exe| executables.iter().any(|path| path == &exe)) {
            return true;
        }
        match parent_of(current) {
            Some(parent) => current = parent,
            None => return false,
        }
    }
    false
}

#[derive(Debug)]
pub(crate) struct Callers {
    ancestors: Vec<PathBuf>,
    redacted: HashMap<PeerId, bool>,
}

impl Default for Callers {
    fn default() -> Self {
        Self {
            ancestors: redacted_ancestors(),
            redacted: HashMap::new(),
        }
    }
}

impl Callers {
    /// Whether `peer` gets redacted output. A peer whose process cannot be
    /// read gets it too.
    pub(crate) fn redacted(&mut self, server: &Server, peer: PeerId) -> bool {
        let credentials = server
            .peer_fd(peer)
            .and_then(|fd| Credentials::from_socket(fd).ok());
        self.classify(peer, credentials.map(|credentials| credentials.pid))
    }

    pub(crate) fn may_receive_titles(&mut self, caller: Caller<'_>) -> bool {
        !self.classify(caller.peer, Some(caller.credentials.pid))
    }

    fn classify(&mut self, peer: PeerId, pid: Option<i32>) -> bool {
        *self.redacted.entry(peer).or_insert_with(|| {
            let redacted = pid.is_none_or(|pid| descends_from(pid, &self.ancestors));
            if redacted {
                tracing::info!(target: crate::daemon::AUDIT, ?pid, "this connection gets redacted output");
            }
            redacted
        })
    }

    pub(crate) fn forget_departed(&mut self, is_connected: impl Fn(PeerId) -> bool) {
        self.redacted.retain(|peer, _| is_connected(*peer));
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn this_process_descends_from_its_own_executable_and_not_from_sujad() {
        let pid = i32::try_from(std::process::id()).unwrap_or(i32::MAX);
        let own = executable_of(pid).map_or_else(Vec::new, |exe| vec![exe]);
        assert!(descends_from(pid, &own));
        assert!(!descends_from(
            pid,
            &[Path::new("/usr/bin/sujad").to_path_buf()]
        ));
    }
}
