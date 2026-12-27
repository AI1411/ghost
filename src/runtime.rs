use std::time::SystemTime;

use crate::domain::{Artifact, ByteCount, IssueDetail, Listener, Observation};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeState {
    pub disk_generation: u64,
    pub ports_request: u64,
    pub disk: DiskRuntimeState,
    pub ports: Observation<Vec<Listener>>,
}

impl RuntimeState {
    pub fn new() -> Self {
        Self {
            disk_generation: 0,
            ports_request: 0,
            disk: DiskRuntimeState::default(),
            ports: Observation::NotStarted,
        }
    }
}

impl Default for RuntimeState {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DiskRuntimeState {
    pub status: DiskScanStatus,
    pub target_count: usize,
    pub measured_bytes: ByteCount,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum DiskScanStatus {
    #[default]
    NotStarted,
    InProgress,
    Success {
        artifacts: Vec<Artifact>,
        observed_at: SystemTime,
    },
    Partial {
        artifacts: Vec<Artifact>,
        observed_at: SystemTime,
        issues: Vec<IssueDetail>,
    },
    Failure {
        observed_at: SystemTime,
        issues: Vec<IssueDetail>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeEvent {
    Start,
    RescanRequested,
    DiskProgress {
        generation: u64,
        target_count: usize,
        measured_bytes: ByteCount,
    },
    DiskCompleted {
        generation: u64,
        completion: DiskCompletion,
        observed_at: SystemTime,
    },
    PortsCompleted {
        request_id: u64,
        outcome: PortsOutcome,
        observed_at: SystemTime,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskCompletion {
    Success {
        artifacts: Vec<Artifact>,
    },
    Partial {
        artifacts: Vec<Artifact>,
        issues: Vec<IssueDetail>,
    },
    Failure {
        issues: Vec<IssueDetail>,
    },
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeEffect {
    StartDiskScan { generation: u64 },
    CancelDiskScan { generation: u64 },
    StartPortsRefresh { request_id: u64 },
    CancelPortsRefresh { request_id: u64 },
}

pub fn reduce(state: &mut RuntimeState, event: RuntimeEvent) -> Vec<RuntimeEffect> {
    match event {
        RuntimeEvent::Start => {
            if state.disk_generation != 0 {
                return Vec::new();
            }
            state.disk_generation = 1;
            state.ports_request = 1;
            state.disk.status = DiskScanStatus::InProgress;
            state.ports = Observation::InProgress;
            vec![
                RuntimeEffect::StartDiskScan { generation: 1 },
                RuntimeEffect::StartPortsRefresh { request_id: 1 },
            ]
        }
        RuntimeEvent::RescanRequested => {
            let old_disk_generation = state.disk_generation;
            let old_ports_request = state.ports_request;
            state.disk_generation += 1;
            state.ports_request += 1;
            state.disk = DiskRuntimeState {
                status: DiskScanStatus::InProgress,
                target_count: 0,
                measured_bytes: ByteCount::ZERO,
            };
            state.ports = Observation::InProgress;

            let mut effects = Vec::new();
            if old_disk_generation != 0 {
                effects.push(RuntimeEffect::CancelDiskScan {
                    generation: old_disk_generation,
                });
            }
            if old_ports_request != 0 {
                effects.push(RuntimeEffect::CancelPortsRefresh {
                    request_id: old_ports_request,
                });
            }
            effects.push(RuntimeEffect::StartDiskScan {
                generation: state.disk_generation,
            });
            effects.push(RuntimeEffect::StartPortsRefresh {
                request_id: state.ports_request,
            });
            effects
        }
        RuntimeEvent::DiskProgress {
            generation,
            target_count,
            measured_bytes,
        } => {
            if generation != state.disk_generation
                || state.disk.status != DiskScanStatus::InProgress
            {
                return Vec::new();
            }
            state.disk.target_count = target_count;
            state.disk.measured_bytes = measured_bytes;
            Vec::new()
        }
        RuntimeEvent::DiskCompleted {
            generation,
            completion,
            observed_at,
        } => {
            if generation != state.disk_generation
                || state.disk.status == DiskScanStatus::NotStarted
            {
                return Vec::new();
            }
            state.disk.status = match completion {
                DiskCompletion::Success { artifacts } => DiskScanStatus::Success {
                    artifacts,
                    observed_at,
                },
                DiskCompletion::Partial { artifacts, issues } => DiskScanStatus::Partial {
                    artifacts,
                    observed_at,
                    issues,
                },
                DiskCompletion::Failure { issues } => DiskScanStatus::Failure {
                    observed_at,
                    issues,
                },
            };
            Vec::new()
        }
        RuntimeEvent::PortsCompleted {
            request_id,
            outcome,
            observed_at,
        } => {
            if request_id != state.ports_request {
                return Vec::new();
            }
            state.ports = match outcome {
                PortsOutcome::Success { listeners } => Observation::Success {
                    value: listeners,
                    observed_at,
                },
                PortsOutcome::Partial { listeners, issues } => Observation::Partial {
                    value: listeners,
                    observed_at,
                    issues,
                },
                PortsOutcome::Failure { issues } => {
                    stale_or_failure(&state.ports, observed_at, issues)
                }
            };
            Vec::new()
        }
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
        path::PathBuf,
        time::{Duration, UNIX_EPOCH},
    };

    use crate::domain::{
        AddressFamily, ArtifactKind, Completeness, DetectionReason, EndpointKey, IssueCause,
        IssueSource, IssueSubject, Measurement,
    };

    use super::*;

    const T0: SystemTime = UNIX_EPOCH;

    fn artifact(path: &str) -> Artifact {
        Artifact {
            path: PathBuf::from(path),
            kind: ArtifactKind::Dependencies,
            detection_reason: DetectionReason::NodeModulesWithPackageJson,
            size: ByteCount::Exact(1),
            latest_modified: Measurement {
                value: Some(T0),
                completeness: Completeness::Complete,
            },
            shared_files: false,
            project_boundary: None,
        }
    }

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

    fn issue(detail: &str) -> IssueDetail {
        IssueDetail {
            source: IssueSource::Storage,
            operation: "test".to_string(),
            subject: IssueSubject::System("test"),
            cause: IssueCause::Other(detail.to_string()),
            impact: detail.to_string(),
        }
    }

    #[test]
    fn out_of_order_completion_from_old_generation_is_discarded() {
        let mut state = RuntimeState::new();
        reduce(&mut state, RuntimeEvent::Start);
        reduce(&mut state, RuntimeEvent::RescanRequested);

        reduce(
            &mut state,
            RuntimeEvent::DiskCompleted {
                generation: 1,
                completion: DiskCompletion::Success {
                    artifacts: vec![artifact("/old")],
                },
                observed_at: T0,
            },
        );
        assert!(matches!(state.disk.status, DiskScanStatus::InProgress));

        reduce(
            &mut state,
            RuntimeEvent::DiskCompleted {
                generation: 2,
                completion: DiskCompletion::Success {
                    artifacts: vec![artifact("/new")],
                },
                observed_at: T0 + Duration::from_secs(1),
            },
        );
        match &state.disk.status {
            DiskScanStatus::Success { artifacts, .. } => {
                assert_eq!(artifacts[0].path, PathBuf::from("/new"));
            }
            other => panic!("unexpected disk status: {other:?}"),
        }
    }

    #[test]
    fn stale_disk_progress_and_failure_are_discarded() {
        let mut state = RuntimeState::new();
        reduce(&mut state, RuntimeEvent::Start);
        reduce(&mut state, RuntimeEvent::RescanRequested);

        reduce(
            &mut state,
            RuntimeEvent::DiskProgress {
                generation: 1,
                target_count: 99,
                measured_bytes: ByteCount::Exact(99),
            },
        );
        reduce(
            &mut state,
            RuntimeEvent::DiskCompleted {
                generation: 1,
                completion: DiskCompletion::Failure {
                    issues: vec![issue("old failure")],
                },
                observed_at: T0,
            },
        );

        assert_eq!(state.disk.target_count, 0);
        assert_eq!(state.disk.measured_bytes, ByteCount::ZERO);
        assert_eq!(state.disk.status, DiskScanStatus::InProgress);
    }

    #[test]
    fn repeated_rescans_cancel_only_previous_work_and_keep_latest_ids() {
        let mut state = RuntimeState::new();
        reduce(&mut state, RuntimeEvent::Start);
        let first = reduce(&mut state, RuntimeEvent::RescanRequested);
        let second = reduce(&mut state, RuntimeEvent::RescanRequested);

        assert!(first.contains(&RuntimeEffect::CancelDiskScan { generation: 1 }));
        assert!(first.contains(&RuntimeEffect::StartDiskScan { generation: 2 }));
        assert!(second.contains(&RuntimeEffect::CancelDiskScan { generation: 2 }));
        assert!(second.contains(&RuntimeEffect::StartDiskScan { generation: 3 }));
        assert_eq!(state.disk_generation, 3);
        assert_eq!(state.ports_request, 3);
    }

    #[test]
    fn latest_disk_partial_failure_does_not_change_ports_observation() {
        let mut state = RuntimeState::new();
        reduce(&mut state, RuntimeEvent::Start);
        reduce(
            &mut state,
            RuntimeEvent::PortsCompleted {
                request_id: 1,
                outcome: PortsOutcome::Success {
                    listeners: vec![listener(8080)],
                },
                observed_at: T0,
            },
        );
        let before = state.ports.clone();

        reduce(
            &mut state,
            RuntimeEvent::DiskCompleted {
                generation: 1,
                completion: DiskCompletion::Partial {
                    artifacts: vec![artifact("/partial")],
                    issues: vec![issue("permission")],
                },
                observed_at: T0 + Duration::from_secs(1),
            },
        );

        assert_eq!(state.ports, before);
        assert!(matches!(state.disk.status, DiskScanStatus::Partial { .. }));
    }

    #[test]
    fn stale_ports_completion_from_old_request_is_discarded() {
        let mut state = RuntimeState::new();
        reduce(&mut state, RuntimeEvent::Start);
        reduce(&mut state, RuntimeEvent::RescanRequested);
        reduce(
            &mut state,
            RuntimeEvent::PortsCompleted {
                request_id: 1,
                outcome: PortsOutcome::Success {
                    listeners: vec![listener(8080)],
                },
                observed_at: T0,
            },
        );
        assert_eq!(state.ports, Observation::InProgress);

        reduce(
            &mut state,
            RuntimeEvent::PortsCompleted {
                request_id: 2,
                outcome: PortsOutcome::Success {
                    listeners: vec![listener(9090)],
                },
                observed_at: T0,
            },
        );
        assert!(matches!(state.ports, Observation::Success { .. }));
    }
}
