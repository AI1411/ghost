use std::{
    net::IpAddr,
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ghost::{
    app::{artifact_key, listener_key, AppController, AppInput, AppTab},
    disk_worker::{DiskWorkerCompletion, DiskWorkerEvent},
    domain::{
        AddressFamily, Artifact, ArtifactKind, ByteCount, Completeness, DetectionReason,
        EndpointKey, Listener, Measurement,
    },
    ports_poll::PortsOutcome,
    signals::{LARGE_THRESHOLD_BYTES, OLD_THRESHOLD_SECONDS},
};

fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000)
}

fn measurement<T>(value: T) -> Measurement<T> {
    Measurement {
        value: Some(value),
        completeness: Completeness::Complete,
    }
}

fn artifact() -> Artifact {
    Artifact {
        path: PathBuf::from("/repo/same/node_modules"),
        kind: ArtifactKind::Dependencies,
        detection_reason: DetectionReason::NodeModulesWithPackageJson,
        size: ByteCount::Exact(LARGE_THRESHOLD_BYTES),
        latest_modified: measurement(now() - Duration::from_secs(OLD_THRESHOLD_SECONDS)),
        directories: Default::default(),
        shared_files: false,
        cleanup_protected: false,
        project_boundary: Some(PathBuf::from("/repo/same")),
    }
}

fn listener(port: u16, boundary: &str, family: AddressFamily, address: IpAddr) -> Listener {
    Listener {
        key: EndpointKey {
            pid: 4242,
            start_token: "fixed-start".to_string(),
            address_family: family,
            address,
            scope_id: None,
            port,
        },
        owner_uid: Some(1000),
        process_name: Some("dev-server".to_string()),
        working_directory: measurement(PathBuf::from(boundary)),
        project_boundary: Some(PathBuf::from(boundary)),
        started_at: measurement(now() - Duration::from_secs(60)),
        has_controlling_terminal: Some(true),
    }
}

#[test]
fn old_large_live_thresholds_connect_to_ipv4_and_ipv6_and_return_to_selection() {
    let artifact = artifact();
    let ipv4 = listener(
        5173,
        "/repo/same",
        AddressFamily::Ipv4,
        IpAddr::from([127, 0, 0, 1]),
    );
    let ipv6 = listener(
        5173,
        "/repo/same",
        AddressFamily::Ipv6,
        "::1".parse().unwrap(),
    );
    let unrelated_same_name = listener(
        5173,
        "/other/same",
        AddressFamily::Ipv4,
        IpAddr::from([127, 0, 0, 2]),
    );

    let mut app = AppController::new();
    app.set_observed_at(now());
    app.startup();
    app.handle_disk_event(DiskWorkerEvent::Artifact {
        generation: 1,
        artifact: artifact.clone(),
    });
    app.handle_disk_event(DiskWorkerEvent::Completed {
        generation: 1,
        completion: DiskWorkerCompletion::Success,
    });
    app.handle_ports_result(
        1,
        PortsOutcome::Success {
            listeners: vec![ipv4.clone(), ipv6.clone(), unrelated_same_name.clone()],
        },
        now(),
    );

    let presented = app
        .snapshot()
        .artifacts
        .into_iter()
        .find(|item| item.artifact.path == artifact.path)
        .expect("artifact should be presented");
    assert!(presented.live);
    assert!(presented.signals.old.is_some());
    assert_eq!(
        presented.signals.old.unwrap().age_seconds,
        OLD_THRESHOLD_SECONDS
    );
    assert!(presented.signals.large.is_some());
    assert_eq!(
        presented
            .related_listeners
            .iter()
            .map(listener_key)
            .collect::<Vec<_>>(),
        vec![listener_key(&ipv4), listener_key(&ipv6)]
    );

    app.handle_input(AppInput::Enter, 0, 24, 80);
    assert_eq!(app.snapshot().interaction.tab, AppTab::Storage);
    app.handle_input(AppInput::MoveDown, 0, 24, 80);
    let selected = app.snapshot().interaction.selection_key.clone();
    assert_eq!(selected, Some(artifact_key(&artifact.path)));

    app.handle_input(AppInput::JumpToPorts, 0, 24, 80);
    let ports = app.snapshot();
    assert_eq!(ports.interaction.tab, AppTab::Ports);
    let filtered = ports
        .interaction
        .port_key_filter
        .as_ref()
        .expect("two related endpoints should be filtered");
    assert!(filtered.contains(&listener_key(&ipv4)));
    assert!(filtered.contains(&listener_key(&ipv6)));
    assert!(!filtered.contains(&listener_key(&unrelated_same_name)));

    app.handle_input(AppInput::Escape, 0, 24, 80);
    let restored = app.snapshot();
    assert_eq!(restored.interaction.tab, AppTab::Storage);
    assert_eq!(restored.interaction.selection_key, selected);
}

#[test]
fn actual_localhost_ipv4_and_ipv6_listeners_with_same_port_are_reported() {
    let ipv6 = match std::net::TcpListener::bind("[::1]:0") {
        Ok(socket) => socket,
        Err(error) => {
            eprintln!("IPv6 localhost is unavailable for this test: {error}");
            return;
        }
    };
    let port = ipv6.local_addr().unwrap().port();
    let ipv4 = match std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)) {
        Ok(socket) => socket,
        Err(error) => {
            eprintln!("IPv4 localhost could not share IPv6 test port {port}: {error}");
            return;
        }
    };

    let outcome = ghost::ports_scan::scan_ports_once(1, None);
    let listeners = match outcome {
        PortsOutcome::Success { listeners } | PortsOutcome::Partial { listeners, .. } => listeners,
        PortsOutcome::Failure { issues } => panic!("localhost scan failed: {issues:?}"),
    };
    let pid = std::process::id();
    let families = listeners
        .iter()
        .filter(|listener| listener.key.pid == pid && listener.key.port == port)
        .map(|listener| listener.key.address_family)
        .collect::<std::collections::HashSet<_>>();

    assert!(families.contains(&AddressFamily::Ipv4));
    assert!(families.contains(&AddressFamily::Ipv6));
    drop((ipv4, ipv6));
}
