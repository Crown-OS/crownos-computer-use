//! Which connections get redacted output. The user decided that the
//! redaction covers the agents that Suja starts, and not the user's own
//! coding agents. A connection counts as Suja's when sujad is one of the
//! ancestors of its process, so an agent cannot leave the redaction by
//! starting a new bridge: its children are under sujad too.

use std::collections::HashMap;
use std::path::PathBuf;

use crownos_ipc::{Caller, Credentials, PeerId, Server};

use crate::redaction::RedactionPolicy;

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

/// What the walk up a process's ancestors found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ancestry {
    /// One of the executables runs the process or one of its ancestors.
    Descends,
    /// The walk reached the first process and found none of them.
    Unrelated,
    /// A parent could not be read, or the walk was too long: nothing is known.
    Unknown,
}

/// How the walk reads processes, so that tests can give a made-up tree.
pub(crate) trait ProcessTree {
    fn parent_of(&self, pid: i32) -> Option<i32>;
    fn executable_of(&self, pid: i32) -> Option<PathBuf>;
}

/// The processes of this system, read from `/proc`.
struct ProcTree;

impl ProcessTree for ProcTree {
    fn parent_of(&self, pid: i32) -> Option<i32> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let after_name = &stat[stat.rfind(')')? + 1..];
        after_name.split_whitespace().nth(1)?.parse().ok()
    }

    /// `None` also for a process of another user, which is not the user's sujad.
    fn executable_of(&self, pid: i32) -> Option<PathBuf> {
        std::fs::read_link(format!("/proc/{pid}/exe")).ok()
    }
}

/// Whether `pid` or one of its ancestors runs one of `executables`. Only a walk that reaches
/// the first process proves that none does.
pub(crate) fn ancestry(pid: i32, executables: &[PathBuf], tree: &impl ProcessTree) -> Ancestry {
    let mut current = pid;
    for _ in 0..MAX_ANCESTORS {
        if current <= 1 {
            return Ancestry::Unrelated;
        }
        if tree
            .executable_of(current)
            .is_some_and(|exe| executables.iter().any(|path| path == &exe))
        {
            return Ancestry::Descends;
        }
        match tree.parent_of(current) {
            Some(parent) => current = parent,
            None => return Ancestry::Unknown,
        }
    }
    Ancestry::Unknown
}

#[derive(Debug)]
pub(crate) struct Callers {
    ancestors: Vec<PathBuf>,
    policies: HashMap<PeerId, RedactionPolicy>,
}

impl Default for Callers {
    fn default() -> Self {
        Self {
            ancestors: redacted_ancestors(),
            policies: HashMap::new(),
        }
    }
}

impl Callers {
    /// Whether `peer` gets redacted output. A peer whose process cannot be
    /// read gets it too.
    pub(crate) fn policy(&mut self, server: &Server, peer: PeerId) -> RedactionPolicy {
        let credentials = server
            .peer_fd(peer)
            .and_then(|fd| Credentials::from_socket(fd).ok());
        self.classify(peer, credentials.map(|credentials| credentials.pid))
    }

    pub(crate) fn may_receive_titles(&mut self, caller: Caller<'_>) -> bool {
        self.classify(caller.peer, Some(caller.credentials.pid)) == RedactionPolicy::Unrestricted
    }

    /// A peer gets unredacted output only when its whole ancestry is known and has none of
    /// the redacted executables.
    fn classify(&mut self, peer: PeerId, pid: Option<i32>) -> RedactionPolicy {
        *self.policies.entry(peer).or_insert_with(|| {
            let unrelated = pid.is_some_and(|pid| {
                ancestry(pid, &self.ancestors, &ProcTree) == Ancestry::Unrelated
            });
            if unrelated {
                RedactionPolicy::Unrestricted
            } else {
                tracing::info!(target: crate::daemon::AUDIT, ?pid, "this connection gets redacted output");
                RedactionPolicy::Required
            }
        })
    }

    pub(crate) fn forget_departed(&mut self, is_connected: impl Fn(PeerId) -> bool) {
        self.policies.retain(|peer, _| is_connected(*peer));
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::Path;

    use super::*;

    /// A made-up tree: each pid with its parent and its executable.
    struct FakeTree(HashMap<i32, (Option<i32>, &'static str)>);

    impl ProcessTree for FakeTree {
        fn parent_of(&self, pid: i32) -> Option<i32> {
            self.0.get(&pid).and_then(|(parent, _)| *parent)
        }

        fn executable_of(&self, pid: i32) -> Option<PathBuf> {
            self.0.get(&pid).map(|(_, exe)| PathBuf::from(exe))
        }
    }

    fn sujad() -> Vec<PathBuf> {
        vec![PathBuf::from("/usr/bin/sujad")]
    }

    #[test]
    fn this_process_descends_from_its_own_executable_and_not_from_sujad() {
        let pid = i32::try_from(std::process::id()).unwrap_or(i32::MAX);
        let own = ProcTree
            .executable_of(pid)
            .map_or_else(Vec::new, |exe| vec![exe]);
        assert_eq!(ancestry(pid, &own, &ProcTree), Ancestry::Descends);
        assert_eq!(
            ancestry(pid, &[Path::new("/usr/bin/sujad").to_path_buf()], &ProcTree),
            Ancestry::Unrelated
        );
    }

    #[test]
    fn a_child_of_sujad_descends_and_a_walk_to_the_first_process_is_unrelated() {
        let tree = FakeTree(HashMap::from([
            (30, (Some(20), "/usr/bin/crownos-computer-use")),
            (20, (Some(10), "/usr/bin/sujad")),
            (10, (Some(1), "/usr/lib/systemd/systemd")),
            (31, (Some(10), "/usr/bin/codex")),
        ]));
        assert_eq!(ancestry(30, &sujad(), &tree), Ancestry::Descends);
        assert_eq!(ancestry(31, &sujad(), &tree), Ancestry::Unrelated);
    }

    #[test]
    fn an_unreadable_parent_or_an_endless_walk_is_unknown() {
        let unreadable = FakeTree(HashMap::from([(
            30,
            (None, "/usr/bin/crownos-computer-use"),
        )]));
        assert_eq!(ancestry(30, &sujad(), &unreadable), Ancestry::Unknown);
        let looped = FakeTree(HashMap::from([
            (30, (Some(40), "/usr/bin/crownos-computer-use")),
            (40, (Some(30), "/usr/bin/bash")),
        ]));
        assert_eq!(ancestry(30, &sujad(), &looped), Ancestry::Unknown);
    }
}
