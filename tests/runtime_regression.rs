use std::{
    net::IpAddr,
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ghost::{
    app::{listener_key, AppController, AppInput, AppTab},
    disk_worker::{DiskWorkerCompletion, DiskWorkerEvent},
    domain::{
        AddressFamily, Artifact, ArtifactKind, ByteCount, Completeness, DetectionReason,
        EndpointKey, IssueCause, IssueDetail, IssueSource, IssueSubject, Measurement, Observation,
    },
    ports_poll::PortsOutcome,
    runtime::DiskScanStatus,
};

fn time(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}

fn measurement<T>(value: T) -> Measurement<T> {
    Measurement {
        value: Some(value),
        completeness: Completeness::Complete,
    }
}

fn artifact(path: &str, boundary: Option<&str>, modified: Option<SystemTime>) -> Artifact {
    Artifact {
        path: PathBuf::from(path),
        kind: ArtifactKind::Dependencies,
        detection_reason: DetectionReason::NodeModulesWithPackageJson,
        size: ByteCount::Exact(128),
        latest_modified: modified
            .map(measurement)
            .unwrap_or_else(Measurement::unknown),
        directories: Default::default(),
        shared_files: false,
        cleanup_protected: false,
        project_boundary: boundary.map(PathBuf::from),
    }
}

fn listener(
    port: u16,
    pid: u32,
    start_token: &str,
    boundary: Option<&str>,
) -> ghost::domain::Listener {
    ghost::domain::Listener {
        key: EndpointKey {
            pid,
            start_token: start_token.to_string(),
            address_family: AddressFamily::Ipv4,
            address: IpAddr::from([127, 0, 0, 1]),
            scope_id: None,
            port,
        },
        owner_uid: None,
        process_name: Some(format!("process-{start_token}")),
        working_directory: measurement(
            boundary
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/")),
        ),
        project_boundary: boundary.map(PathBuf::from),
        started_at: measurement(time(100)),
        has_controlling_terminal: Some(true),
    }
}

fn issue(detail: &str) -> IssueDetail {
    IssueDetail {
        source: IssueSource::Ports,
        operation: "scan".to_string(),
        subject: IssueSubject::System("test"),
        cause: IssueCause::Other(detail.to_string()),
        impact: detail.to_string(),
    }
}

fn complete_disk(app: &mut AppController, generation: u64, completion: DiskWorkerCompletion) {
    app.handle_disk_event(DiskWorkerEvent::Completed {
        generation,
        completion,
    });
}

#[test]
fn stale_generation_results_arriving_in_reverse_order_are_ignored() {
    let mut app = AppController::new();
    app.startup();
    app.handle_input(AppInput::Rescan, 0, 24, 80);

    app.handle_ports_result(
        1,
        PortsOutcome::Failure {
            issues: vec![issue("old failure")],
        },
        time(10),
    );
    app.handle_ports_result(
        1,
        PortsOutcome::Success {
            listeners: vec![listener(4000, 10, "old", Some("/repo/old"))],
        },
        time(11),
    );
    complete_disk(
        &mut app,
        1,
        DiskWorkerCompletion::Failure {
            issues: vec![issue("old disk failure")],
        },
    );
    app.handle_disk_event(DiskWorkerEvent::Artifact {
        generation: 1,
        artifact: artifact("/repo/old/node_modules", Some("/repo/old"), Some(time(1))),
    });
    complete_disk(&mut app, 1, DiskWorkerCompletion::Success);

    assert!(matches!(
        app.runtime.disk.status,
        DiskScanStatus::InProgress
    ));
    assert!(matches!(app.runtime.ports, Observation::InProgress));

    app.handle_disk_event(DiskWorkerEvent::Artifact {
        generation: 2,
        artifact: artifact("/repo/new/node_modules", Some("/repo/new"), Some(time(2))),
    });
    complete_disk(
        &mut app,
        2,
        DiskWorkerCompletion::Partial {
            issues: vec![issue("one root was unreadable")],
        },
    );
    app.handle_ports_result(2, PortsOutcome::Success { listeners: vec![] }, time(12));

    let snapshot = app.snapshot();
    assert!(matches!(snapshot.disk, DiskScanStatus::Partial { .. }));
    assert_eq!(snapshot.artifacts.len(), 1);
    assert_eq!(
        snapshot.artifacts[0].artifact.path,
        PathBuf::from("/repo/new/node_modules")
    );
    assert!(matches!(snapshot.ports, Observation::Success { ref value, .. } if value.is_empty()));
}

#[test]
fn partial_unknown_empty_stale_and_recovered_observations_stay_distinct() {
    let mut app = AppController::new();
    app.startup();
    let unknown = artifact("/repo/app/node_modules", Some("/repo/app"), None);
    app.handle_disk_event(DiskWorkerEvent::Artifact {
        generation: 1,
        artifact: unknown.clone(),
    });
    complete_disk(
        &mut app,
        1,
        DiskWorkerCompletion::Partial {
            issues: vec![issue("partial disk")],
        },
    );
    app.handle_ports_result(1, PortsOutcome::Success { listeners: vec![] }, time(20));

    let snapshot = app.snapshot();
    assert!(matches!(snapshot.disk, DiskScanStatus::Partial { .. }));
    assert_eq!(snapshot.artifacts.len(), 1);
    assert!(snapshot.artifacts[0].signals.old.is_none());
    assert!(matches!(snapshot.ports, Observation::Success { ref value, .. } if value.is_empty()));

    app.handle_ports_result(
        1,
        PortsOutcome::Failure {
            issues: vec![issue("ports failed")],
        },
        time(25),
    );
    let snapshot = app.snapshot();
    assert!(matches!(snapshot.ports, Observation::Stale { ref value, .. } if value.is_empty()));

    let recovered = listener(4100, 20, "recovered", Some("/repo/app"));
    app.handle_ports_result(
        1,
        PortsOutcome::Success {
            listeners: vec![recovered.clone()],
        },
        time(30),
    );

    let snapshot = app.snapshot();
    assert!(
        matches!(snapshot.ports, Observation::Success { observed_at, .. } if observed_at == time(30))
    );
    assert_eq!(
        snapshot.artifacts[0].related_listeners,
        vec![recovered.clone()]
    );
}

#[test]
fn pid_reuse_does_not_turn_a_missing_selection_into_the_reused_process() {
    let mut app = AppController::new();
    app.startup();
    let original = listener(4200, 42, "original", Some("/repo/app"));
    app.handle_ports_result(
        1,
        PortsOutcome::Success {
            listeners: vec![original.clone()],
        },
        time(40),
    );
    app.handle_input(AppInput::OpenTab(AppTab::Ports), 0, 24, 80);
    app.handle_input(AppInput::Enter, 0, 24, 80);

    assert_eq!(
        app.snapshot().interaction.detail_key,
        Some(listener_key(&original))
    );

    let reused = listener(4200, 42, "reused", Some("/repo/other"));
    app.handle_ports_result(
        1,
        PortsOutcome::Success {
            listeners: vec![reused.clone()],
        },
        time(45),
    );

    let snapshot = app.snapshot();
    assert_eq!(
        snapshot.interaction.selection_key,
        Some(listener_key(&original))
    );
    assert_eq!(
        snapshot.missing_listener.as_ref().map(listener_key),
        Some(listener_key(&original))
    );
    assert_ne!(listener_key(&original), listener_key(&reused));

    app.handle_ports_result(
        1,
        PortsOutcome::Success {
            listeners: vec![original.clone()],
        },
        time(50),
    );
    let snapshot = app.snapshot();
    assert_eq!(snapshot.missing_listener, None);
    assert_eq!(
        snapshot.interaction.detail_key,
        Some(listener_key(&original))
    );
}
