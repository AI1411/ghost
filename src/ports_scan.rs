use crate::{
    domain::{IssueCause, IssueDetail, IssueSource, IssueSubject, Listener, Measurement},
    platform::MountTable,
    ports_poll::PortsOutcome,
    project::{BoundaryOutcome, ProjectBoundaryFinder},
};

pub fn scan_ports_once(scan_sequence: u64, mount_table: Option<&MountTable>) -> PortsOutcome {
    let outcome = scan_platform_listeners(scan_sequence);
    match outcome {
        PortsOutcome::Success { listeners } => PortsOutcome::Success {
            listeners: attach_project_boundaries(listeners, mount_table),
        },
        PortsOutcome::Partial { listeners, issues } => PortsOutcome::Partial {
            listeners: attach_project_boundaries(listeners, mount_table),
            issues,
        },
        failure => failure,
    }
}

fn attach_project_boundaries(
    mut listeners: Vec<Listener>,
    mount_table: Option<&MountTable>,
) -> Vec<Listener> {
    let mut finder = ProjectBoundaryFinder::new();
    for listener in &mut listeners {
        listener.project_boundary = match &listener.working_directory {
            Measurement {
                value: Some(path),
                completeness: crate::domain::Completeness::Complete,
            } => match finder.find(path, mount_table) {
                BoundaryOutcome::Found(boundary) => Some(boundary),
                BoundaryOutcome::NotFound(_) | BoundaryOutcome::Inconclusive(_) => None,
            },
            _ => None,
        };
    }
    listeners
}

#[cfg(target_os = "macos")]
fn scan_platform_listeners(scan_sequence: u64) -> PortsOutcome {
    use crate::macos_ports::{scan_macos_listeners, MacPortsScan, SystemCommandRunner};

    let mut runner = SystemCommandRunner;
    let effective_uid = unsafe { libc::geteuid() };
    match scan_macos_listeners(
        &mut runner,
        effective_uid,
        scan_sequence,
        std::time::Duration::from_millis(1_300),
    ) {
        MacPortsScan::Empty => PortsOutcome::Success {
            listeners: Vec::new(),
        },
        MacPortsScan::Report(report) => {
            let mut issues = report.issues;
            issues.extend(report.failures.into_iter().map(|failure| {
                issue(
                    failure.operation,
                    match failure.kind {
                        crate::macos_ports::CommandFailureKind::PermissionDenied => {
                            IssueCause::PermissionDenied
                        }
                        crate::macos_ports::CommandFailureKind::Timeout => IssueCause::Timeout,
                        crate::macos_ports::CommandFailureKind::InvalidOutput => {
                            IssueCause::InvalidData
                        }
                        _ => IssueCause::Other(failure.message),
                    },
                )
            }));
            if issues.is_empty() {
                PortsOutcome::Success {
                    listeners: report.listeners,
                }
            } else {
                PortsOutcome::Partial {
                    listeners: report.listeners,
                    issues,
                }
            }
        }
        MacPortsScan::Failure(failure) => PortsOutcome::Failure {
            issues: vec![issue(
                failure.operation,
                match failure.kind {
                    crate::macos_ports::CommandFailureKind::PermissionDenied => {
                        IssueCause::PermissionDenied
                    }
                    crate::macos_ports::CommandFailureKind::Timeout => IssueCause::Timeout,
                    crate::macos_ports::CommandFailureKind::InvalidOutput => {
                        IssueCause::InvalidData
                    }
                    _ => IssueCause::Other(failure.message),
                },
            )],
        },
    }
}

#[cfg(target_os = "linux")]
fn scan_platform_listeners(_scan_sequence: u64) -> PortsOutcome {
    match crate::linux_ports::scan_current_linux_listeners() {
        Ok(report) if report.issues.is_empty() => PortsOutcome::Success {
            listeners: report.listeners,
        },
        Ok(report) => PortsOutcome::Partial {
            listeners: report.listeners,
            issues: report.issues,
        },
        Err(error) => PortsOutcome::Failure {
            issues: vec![issue(
                "read /proc TCP tables",
                if error.kind() == std::io::ErrorKind::PermissionDenied {
                    IssueCause::PermissionDenied
                } else {
                    IssueCause::Other(error.to_string())
                },
            )],
        },
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn scan_platform_listeners(_scan_sequence: u64) -> PortsOutcome {
    PortsOutcome::Failure {
        issues: vec![issue("scan listeners", IssueCause::Unsupported)],
    }
}

fn issue(operation: &str, cause: IssueCause) -> IssueDetail {
    IssueDetail {
        source: IssueSource::Ports,
        operation: operation.to_string(),
        subject: IssueSubject::System("listener scan"),
        cause,
        impact: "listener state is unavailable or incomplete".to_string(),
    }
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "macos")]
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_scan_returns_a_valid_observation_outcome() {
        match scan_ports_once(1, None) {
            PortsOutcome::Success { listeners } | PortsOutcome::Partial { listeners, .. } => {
                for listener in listeners {
                    assert!(!listener.key.start_token.is_empty());
                }
            }
            PortsOutcome::Failure { issues } => panic!("local listener scan failed: {issues:?}"),
        }
    }
}
