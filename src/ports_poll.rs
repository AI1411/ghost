use std::time::SystemTime;

use crate::domain::{IssueDetail, Listener, Observation};

pub const PORTS_POLL_INTERVAL_MILLIS: u64 = 5_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortsOutcome {
    Success {
        listeners: Vec<Listener>,
    },
    Partial {
        listeners: Vec<Listener>,
        issues: Vec<IssueDetail>,
    },
    Failure {
        issues: Vec<IssueDetail>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortsPollController {
    interval_ms: u64,
    next_due_ms: u64,
    in_progress: bool,
    request_id: u64,
}

impl PortsPollController {
    pub fn new() -> Self {
        Self::with_interval(PORTS_POLL_INTERVAL_MILLIS)
    }

    pub fn with_interval(interval_ms: u64) -> Self {
        Self {
            interval_ms,
            next_due_ms: 0,
            in_progress: false,
            request_id: 0,
        }
    }

    pub fn request_manual_refresh(&mut self, now_ms: u64) {
        self.next_due_ms = self.next_due_ms.min(now_ms);
    }

    pub fn poll(&mut self, now_ms: u64) -> Option<u64> {
        if self.in_progress || now_ms < self.next_due_ms {
            return None;
        }
        self.in_progress = true;
        self.request_id += 1;
        self.next_due_ms = now_ms.saturating_add(self.interval_ms);
        Some(self.request_id)
    }

    pub fn scan_started(&mut self, now_ms: u64) {
        self.in_progress = true;
        self.request_id += 1;
        self.next_due_ms = now_ms.saturating_add(self.interval_ms);
    }

    pub fn complete_scan(&mut self) {
        self.in_progress = false;
    }

    pub fn in_progress(&self) -> bool {
        self.in_progress
    }

    pub fn current_request_id(&self) -> u64 {
        self.request_id
    }
}

impl Default for PortsPollController {
    fn default() -> Self {
        Self::new()
    }
}

pub fn apply_ports_outcome(
    previous: &Observation<Vec<Listener>>,
    outcome: PortsOutcome,
    observed_at: SystemTime,
) -> Observation<Vec<Listener>> {
    match outcome {
        PortsOutcome::Success { listeners } => Observation::Success {
            value: listeners,
            observed_at,
        },
        PortsOutcome::Partial { listeners, issues } => Observation::Partial {
            value: listeners,
            observed_at,
            issues,
        },
        PortsOutcome::Failure { issues } => stale_or_failure(previous, observed_at, issues),
    }
}

fn stale_or_failure(
    previous: &Observation<Vec<Listener>>,
    failed_at: SystemTime,
    issues: Vec<IssueDetail>,
) -> Observation<Vec<Listener>> {
    match previous {
        Observation::Success { value, observed_at }
        | Observation::Partial {
            value, observed_at, ..
        }
        | Observation::Stale {
            value,
            last_success_at: observed_at,
            ..
        } => Observation::Stale {
            value: value.clone(),
            last_success_at: *observed_at,
            failed_at,
            issues,
        },
        _ => Observation::Failure {
            observed_at: failed_at,
            issues,
        },
    }
}

#[cfg(test)]
mod tests {
    use std::{
        net::IpAddr,
        time::{Duration, UNIX_EPOCH},
    };

    use crate::domain::{
        AddressFamily, EndpointKey, IssueCause, IssueSource, IssueSubject, Measurement,
    };

    use super::*;

    const T0: SystemTime = UNIX_EPOCH;

    fn listener(port: u16) -> Listener {
        Listener {
            key: EndpointKey {
                pid: 1,
                start_token: "start".to_string(),
                address_family: AddressFamily::Ipv4,
                address: IpAddr::from([127, 0, 0, 1]),
                scope_id: None,
                port,
            },
            owner_uid: None,
            process_name: None,
            working_directory: Measurement::unknown(),
            project_boundary: None,
            started_at: Measurement::unknown(),
            has_controlling_terminal: None,
        }
    }

    fn issue() -> IssueDetail {
        IssueDetail {
            source: IssueSource::Ports,
            operation: "test".to_string(),
            subject: IssueSubject::System("test"),
            cause: IssueCause::Other("failure".to_string()),
            impact: "listener state is unavailable".to_string(),
        }
    }

    #[test]
    fn first_scan_is_immediate_and_later_scans_wait_for_monotonic_interval() {
        let mut controller = PortsPollController::new();
        assert_eq!(controller.poll(10_000), Some(1));
        controller.complete_scan();

        assert_eq!(controller.poll(14_999), None);
        assert_eq!(controller.poll(15_000), Some(2));
    }

    #[test]
    fn scans_do_not_overlap_even_when_a_scan_passes_the_next_tick() {
        let mut controller = PortsPollController::new();
        assert_eq!(controller.poll(0), Some(1));

        assert_eq!(controller.poll(5_000), None);
        controller.complete_scan();
        assert_eq!(controller.poll(6_500), Some(2));
    }

    #[test]
    fn manual_refresh_during_scan_starts_once_after_completion() {
        let mut controller = PortsPollController::new();
        assert_eq!(controller.poll(0), Some(1));

        controller.request_manual_refresh(2_000);
        assert_eq!(controller.poll(2_000), None);
        controller.complete_scan();
        assert_eq!(controller.poll(2_000), Some(2));
        assert_eq!(controller.poll(2_000), None);
    }

    #[test]
    fn failure_after_success_marks_previous_value_stale() {
        let success_at = T0;
        let failed_at = T0 + Duration::from_secs(5);
        let previous = apply_ports_outcome(
            &Observation::NotStarted,
            PortsOutcome::Success {
                listeners: vec![listener(8080)],
            },
            success_at,
        );

        let next = apply_ports_outcome(
            &previous,
            PortsOutcome::Failure {
                issues: vec![issue()],
            },
            failed_at,
        );

        match next {
            Observation::Stale {
                value,
                last_success_at,
                failed_at: actual_failed_at,
                ..
            } => {
                assert_eq!(value.len(), 1);
                assert_eq!(last_success_at, success_at);
                assert_eq!(actual_failed_at, failed_at);
            }
            other => panic!("unexpected observation: {other:?}"),
        }
    }

    #[test]
    fn initial_failure_is_unknown_and_successful_empty_clears_stale_rows() {
        let initial = apply_ports_outcome(
            &Observation::NotStarted,
            PortsOutcome::Failure {
                issues: vec![issue()],
            },
            T0,
        );
        assert!(matches!(initial, Observation::Failure { .. }));

        let previous = Observation::Stale {
            value: vec![listener(8080)],
            last_success_at: T0,
            failed_at: T0,
            issues: vec![issue()],
        };
        let recovered = apply_ports_outcome(
            &previous,
            PortsOutcome::Success {
                listeners: Vec::new(),
            },
            T0 + Duration::from_secs(5),
        );
        match recovered {
            Observation::Success { value, .. } => assert!(value.is_empty()),
            other => panic!("unexpected observation: {other:?}"),
        }
    }
}
