use std::collections::HashSet;

use crate::domain::{Completeness, Listener, Measurement};

pub const TEMPORARY_START_PREFIX: &str = "ghost-temporary-start:";

pub fn temporary_start_token(scan_sequence: u64, pid: u32) -> String {
    format!("{TEMPORARY_START_PREFIX}{scan_sequence}:{pid}")
}

pub fn is_temporary_start_token(token: &str) -> bool {
    let Some(rest) = token.strip_prefix(TEMPORARY_START_PREFIX) else {
        return false;
    };
    let mut parts = rest.split(':');
    matches!(parts.next(), Some(scan) if !scan.is_empty() && scan.bytes().all(|byte| byte.is_ascii_digit()))
        && matches!(parts.next(), Some(pid) if !pid.is_empty() && pid.bytes().all(|byte| byte.is_ascii_digit()))
        && parts.next().is_none()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListenerInventory {
    pub listeners: Vec<Listener>,
    pub process_count: usize,
    pub listener_count: usize,
}

pub fn deduplicate_listeners(inputs: impl IntoIterator<Item = Listener>) -> ListenerInventory {
    let mut listeners: Vec<Listener> = Vec::new();
    let mut indexes = std::collections::HashMap::new();

    for input in inputs {
        if let Some(index) = indexes.get(&input.key).copied() {
            merge_listener(&mut listeners[index], input);
        } else {
            indexes.insert(input.key.clone(), listeners.len());
            listeners.push(input);
        }
    }

    let process_identities: HashSet<(u32, &str)> = listeners
        .iter()
        .map(|listener| (listener.key.pid, listener.key.start_token.as_str()))
        .collect();

    ListenerInventory {
        listener_count: listeners.len(),
        process_count: process_identities.len(),
        listeners,
    }
}

fn merge_listener(target: &mut Listener, incoming: Listener) {
    if target.owner_uid.is_none() {
        target.owner_uid = incoming.owner_uid;
    }
    if target.process_name.is_none() {
        target.process_name = incoming.process_name;
    }
    if target.project_boundary.is_none() {
        target.project_boundary = incoming.project_boundary;
    }
    if target.has_controlling_terminal.is_none() {
        target.has_controlling_terminal = incoming.has_controlling_terminal;
    }
    merge_measurement(&mut target.working_directory, incoming.working_directory);
    merge_measurement(&mut target.started_at, incoming.started_at);
}

fn merge_measurement<T>(target: &mut Measurement<T>, incoming: Measurement<T>) {
    let replace = match (&target.completeness, &incoming.completeness) {
        (Completeness::Partial, Completeness::Complete) => true,
        (_, _) if target.value.is_none() && incoming.value.is_some() => true,
        _ => false,
    };
    if replace {
        *target = incoming;
    }
}

#[cfg(test)]
mod tests {
    use std::{
        net::IpAddr,
        path::PathBuf,
        time::{Duration, SystemTime, UNIX_EPOCH},
    };

    use crate::domain::{AddressFamily, EndpointKey};

    use super::*;

    fn listener(pid: u32, start_token: &str, address: IpAddr, port: u16) -> Listener {
        Listener {
            key: EndpointKey {
                pid,
                start_token: start_token.to_string(),
                address_family: if address.is_ipv4() {
                    AddressFamily::Ipv4
                } else {
                    AddressFamily::Ipv6
                },
                address,
                scope_id: None,
                port,
            },
            owner_uid: Some(501),
            process_name: Some("server".to_string()),
            working_directory: Measurement::unknown(),
            project_boundary: None,
            started_at: Measurement::unknown(),
            has_controlling_terminal: None,
        }
    }

    #[test]
    fn only_identical_keys_are_merged() {
        let mut first = listener(100, "start", "127.0.0.1".parse().unwrap(), 8080);
        first.working_directory = Measurement::unknown();
        let mut duplicate = listener(100, "start", "127.0.0.1".parse().unwrap(), 8080);
        duplicate.working_directory = Measurement::complete(PathBuf::from("/project"));
        duplicate.started_at = Measurement::complete(UNIX_EPOCH + Duration::from_secs(10));

        let inventory = deduplicate_listeners(vec![first, duplicate]);

        assert_eq!(inventory.listener_count, 1);
        assert_eq!(inventory.process_count, 1);
        assert_eq!(
            inventory.listeners[0].working_directory.value,
            Some(PathBuf::from("/project"))
        );
        assert_eq!(
            inventory.listeners[0].started_at.value,
            Some(UNIX_EPOCH + Duration::from_secs(10))
        );
    }

    #[test]
    fn same_port_ipv4_and_ipv6_remain_two_listeners() {
        let inventory = deduplicate_listeners(vec![
            listener(100, "start", "0.0.0.0".parse().unwrap(), 8080),
            listener(100, "start", "::".parse().unwrap(), 8080),
        ]);

        assert_eq!(inventory.listener_count, 2);
        assert_eq!(inventory.process_count, 1);
    }

    #[test]
    fn same_port_different_pids_and_reused_pids_are_distinct() {
        let inventory = deduplicate_listeners(vec![
            listener(100, "start-a", "127.0.0.1".parse().unwrap(), 8080),
            listener(101, "start-a", "127.0.0.1".parse().unwrap(), 8080),
            listener(100, "start-b", "127.0.0.1".parse().unwrap(), 8080),
        ]);

        assert_eq!(inventory.listener_count, 3);
        assert_eq!(inventory.process_count, 3);
    }

    #[test]
    fn temporary_tokens_are_scan_local_and_not_reused_next_scan() {
        let first = temporary_start_token(1, 100);
        let same_scan = temporary_start_token(1, 100);
        let next_scan = temporary_start_token(2, 100);

        assert_eq!(first, same_scan);
        assert_ne!(first, next_scan);
        assert!(is_temporary_start_token(&first));
        assert!(!is_temporary_start_token("scan-1-100"));
        assert!(!is_temporary_start_token("start"));
    }

    #[test]
    fn temporary_identity_counts_as_one_process_for_multiple_ports() {
        let token = temporary_start_token(1, 100);
        let inventory = deduplicate_listeners(vec![
            listener(100, &token, "127.0.0.1".parse().unwrap(), 8080),
            listener(100, &token, "127.0.0.1".parse().unwrap(), 8081),
        ]);

        assert_eq!(inventory.listener_count, 2);
        assert_eq!(inventory.process_count, 1);
    }

    #[test]
    fn duplicate_incomplete_measurement_does_not_replace_complete_value() {
        let mut first = listener(100, "start", "127.0.0.1".parse().unwrap(), 8080);
        first.started_at = Measurement::complete(SystemTime::UNIX_EPOCH);
        let duplicate = listener(100, "start", "127.0.0.1".parse().unwrap(), 8080);

        let inventory = deduplicate_listeners(vec![first, duplicate]);

        assert_eq!(
            inventory.listeners[0].started_at.value,
            Some(SystemTime::UNIX_EPOCH)
        );
    }
}
