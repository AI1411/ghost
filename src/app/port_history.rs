use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    net::{SocketAddr, SocketAddrV6},
    sync::Arc,
};

use super::*;

type Owners = BTreeSet<(u32, String)>;
type Baseline = (BTreeMap<SocketAddr, Owners>, BTreeSet<u32>);
const LIMIT: usize = 100;

#[derive(Default, Debug)]
pub(super) struct History {
    previous: Option<Baseline>,
}

impl History {
    pub(super) fn observe(
        &mut self,
        outcome: &PortsOutcome,
        at: SystemTime,
        log: &mut Arc<VecDeque<String>>,
    ) {
        let (listeners, uncertain) = match outcome {
            PortsOutcome::Success { listeners } => (listeners, BTreeSet::new()),
            PortsOutcome::Partial { listeners, issues }
                if cfg!(target_os = "linux") && !issues.is_empty() =>
            {
                // Linux reports incomplete TCP tables and unmatched socket inodes
                // as system issues. A per-PID error need not hide other owners.
                let mut pids = BTreeSet::new();
                for issue in issues {
                    let crate::domain::IssueSubject::Process(pid) = issue.subject else {
                        return;
                    };
                    pids.insert(pid);
                }
                (listeners, pids)
            }
            _ => return,
        };
        let mut current = BTreeMap::<SocketAddr, Owners>::new();
        for row in listeners {
            let key = &row.key;
            if crate::listeners::is_temporary_start_token(&key.start_token) {
                return;
            }
            let addr = match key.address {
                std::net::IpAddr::V6(ip) => SocketAddr::V6(SocketAddrV6::new(
                    ip,
                    key.port,
                    0,
                    key.scope_id.unwrap_or_default(),
                )),
                ip => SocketAddr::new(ip, key.port),
            };
            current
                .entry(addr)
                .or_default()
                .insert((key.pid, key.start_token.clone()));
        }
        if let Some((previous, unreadable)) = self.previous.as_ref() {
            if !uncertain.is_empty() {
                for (addr, owners) in previous {
                    if owners.iter().any(|(pid, _)| uncertain.contains(pid)) {
                        current.insert(*addr, owners.clone());
                    }
                }
            }
            let empty = Owners::new();
            let time = chrono::DateTime::<chrono::Utc>::from(at);
            for addr in previous
                .keys()
                .chain(current.keys())
                .collect::<BTreeSet<_>>()
            {
                let old = previous.get(addr).unwrap_or(&empty);
                let new = current.get(addr).unwrap_or(&empty);
                let mut record = |event: String| {
                    let log = Arc::make_mut(log);
                    log.push_front(format!("{} {addr} {event}", time.format("%H:%M:%S")));
                    log.truncate(LIMIT);
                };
                if old.len() == 1 && new.len() == 1 && old != new {
                    record(format!(
                        "REPLACED PID {} -> {}",
                        old.first().unwrap().0,
                        new.first().unwrap().0
                    ));
                } else {
                    for (pid, _) in old.difference(new) {
                        record(format!("STOP PID {pid}"));
                    }
                    for (pid, _) in new.difference(old) {
                        if old.is_empty()
                            || !unreadable.contains(pid)
                            || old.iter().any(|(owner, _)| owner == pid)
                        {
                            record(format!("START PID {pid}"));
                        }
                    }
                }
            }
        }
        self.previous = Some((current, uncertain));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::listener;

    #[test]
    #[cfg(target_os = "linux")]
    fn unrelated_process_errors_do_not_mask_changes() {
        use crate::domain::{IssueCause, IssueDetail, IssueSource, IssueSubject};
        let mut history = History::default();
        let mut log = Arc::default();
        let mut observe = |listeners| {
            history.observe(
                &PortsOutcome::Partial {
                    listeners,
                    issues: vec![IssueDetail {
                        source: IssueSource::Ports,
                        operation: "read fd directory".into(),
                        subject: IssueSubject::Process(42),
                        cause: IssueCause::PermissionDenied,
                        impact: String::new(),
                    }],
                },
                SystemTime::UNIX_EPOCH,
                &mut log,
            )
        };
        observe(vec![
            listener(3000, 42, "a", None),
            listener(3002, 45, "d", None),
        ]);
        observe(vec![
            listener(3002, 45, "d", None),
            listener(3000, 44, "c", None),
            listener(3001, 43, "b", None),
        ]);
        observe(vec![
            listener(3000, 44, "c", None),
            listener(3002, 45, "d", None),
        ]);
        assert_eq!(log.len(), 2);
        assert!(log[0].contains("STOP PID 43") && log[1].contains("START PID 43"));
        history.observe(
            &PortsOutcome::Success {
                listeners: vec![
                    listener(3000, 44, "c", None),
                    listener(3002, 45, "d", None),
                    listener(3002, 42, "a", None),
                ],
            },
            SystemTime::UNIX_EPOCH,
            &mut log,
        );
        assert_eq!(log.len(), 3);
        assert!(log[0].contains("REPLACED PID 42 -> 44"));
    }

    #[test]
    fn pid_reuse_on_shared_socket_is_not_a_read_recovery() {
        let mut history = History::default();
        let mut log = Arc::default();
        let owners = |token| PortsOutcome::Success {
            listeners: vec![listener(3000, 1, token, None), listener(3000, 2, "b", None)],
        };
        history.observe(&owners("a"), SystemTime::UNIX_EPOCH, &mut log);
        history.previous.as_mut().unwrap().1.insert(1);
        history.observe(&owners("c"), SystemTime::UNIX_EPOCH, &mut log);
        assert_eq!(log.len(), 2);
        assert!(log[0].contains("START PID 1") && log[1].contains("STOP PID 1"));
    }

    #[test]
    fn compares_only_complete_current_polls_and_bounds_the_log() {
        let mut app = AppController::new();
        app.startup();
        let request = app.runtime.ports_request;
        let time = SystemTime::UNIX_EPOCH;
        let poll = |token| PortsOutcome::Success {
            listeners: vec![listener(3000, 1, token, None)],
        };
        app.handle_ports_result(request, poll("a"), time);
        app.handle_ports_result(
            request,
            PortsOutcome::Partial {
                listeners: vec![],
                issues: vec![],
            },
            time,
        );
        app.handle_ports_result(request, PortsOutcome::Failure { issues: vec![] }, time);
        app.handle_ports_result(request + 1, poll("stale"), time);
        app.handle_ports_result(request, poll("a"), time);
        assert!(app.interaction.port_history.is_empty());
        app.handle_ports_result(request, poll("b"), time);
        assert!(app.interaction.port_history[0].contains("REPLACED"));
        for _ in 0..LIMIT {
            app.handle_ports_result(request, PortsOutcome::Success { listeners: vec![] }, time);
            app.handle_ports_result(request, poll("b"), time);
        }
        assert_eq!(app.interaction.port_history.len(), LIMIT);
        assert!(app.interaction.port_history[0].contains("START"));
        assert!(app.interaction.port_history[1].contains("STOP"));
    }
}
