use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    net::{SocketAddr, SocketAddrV6},
    sync::Arc,
};

use super::*;

type Owners = BTreeSet<(u32, String)>;
const LIMIT: usize = 100;

#[derive(Default, Debug)]
pub(super) struct History {
    previous: Option<BTreeMap<SocketAddr, Owners>>,
}

impl History {
    pub(super) fn observe(
        &mut self,
        outcome: &PortsOutcome,
        at: SystemTime,
        log: &mut Arc<VecDeque<String>>,
    ) {
        let PortsOutcome::Success { listeners } = outcome else {
            return;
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
        if let Some(previous) = self.previous.as_ref() {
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
                        record(format!("START PID {pid}"));
                    }
                }
            }
        }
        self.previous = Some(current);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::listener;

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
