#[test]
fn compact_bind_rows_keep_pid_port_and_status() {
    let mut listener = crate::test_support::listener(54321, 98765, "start", None);
    listener.process_name = Some("python".into());
    listener.has_controlling_terminal = Some(false);
    for width in [36, 40, 52, 79] {
        let row = listener_row(&listener, true, false, width);
        assert!(row.contains("pyt"), "{row}");
        assert!(
            row.contains(":54321") && row.contains("98765 DETACHED"),
            "{row}"
        );
        let mut other = listener.clone();
        other.key.address = "127.0.0.2".parse().unwrap();
        assert_ne!(row, listener_row(&other, true, false, width));
    }
}

#[test]
fn bind_scope_in_list_and_detail() {
    let mut listener = crate::test_support::listener(3000, 105, "start", None);
    for (ip, label) in [
        ("127.0.0.2", "LOCAL"),
        ("::1", "LOCAL"),
        ("::ffff:127.0.0.1", "LOCAL"),
        ("0.0.0.0", "ALL"),
        ("::ffff:0.0.0.0", "ALL"),
        ("::", "ALL"),
        ("192.0.2.1", "IP"),
        ("2001:db8::1", "IP"),
    ] {
        listener.key.address = ip.parse().unwrap();
        for width in [40, 80, 104] {
            let row = listener_row(&listener, true, false, width);
            assert!(
                row.starts_with(&format!("›{label} ")) && row.contains(":3000"),
                "{row}"
            );
            assert!(
                port_detail_lines(&listener, &[], width).contains(&format!("Bind scope: {label}"))
            );
        }
    }
}

use super::*;

#[test]
fn editing_header_tracks_each_tab_without_wrapping() {
    use crate::app::{AppController, AppInput};
    for tab in [AppTab::Overview, AppTab::Storage, AppTab::Ports] {
        let mut app = AppController::new();
        let mut input = |key| {
            app.handle_input(key, 0, 24, 80);
            search_header(&app.snapshot().interaction, 80)
        };
        input(AppInput::OpenTab(tab));
        assert!(input(AppInput::StartSearch).contains("editing /▏"));
        input(AppInput::SearchChar('3'));
        assert!(input(AppInput::Enter).ends_with("search: 3"));
        input(AppInput::StartSearch);
        for c in "日本語".repeat(40).chars() {
            input(AppInput::SearchChar(c));
        }
        let line = input(AppInput::SearchBackspace);
        assert!(line.ends_with("日本▏"));
        assert!(crate::display::cell_width(&line) <= 80);
        assert!(input(AppInput::Escape).ends_with("search: 3"));
        assert_eq!(search_header(&app.snapshot().interaction, 20), "/3");
    }
}

#[test]
fn diagnostics_show_roots_issues_times_impact_and_retry_guidance() {
    use crate::{
        app::AppController,
        disk_worker::{DiskWorkerCompletion, DiskWorkerEvent},
        domain::{IssueCause, IssueDetail, IssueSource, IssueSubject},
        ports_poll::PortsOutcome,
        scope::ScanRoot,
    };
    use std::{path::PathBuf, time::UNIX_EPOCH};

    let issue = |source: IssueSource, operation: &str, impact: &str| IssueDetail {
        source,
        operation: operation.to_string(),
        subject: IssueSubject::Path(PathBuf::from("/denied/path")),
        cause: IssueCause::PermissionDenied,
        impact: impact.to_string(),
    };
    let mut app = AppController::new();
    app.set_scan_roots(vec![ScanRoot {
        path: PathBuf::from("/home/example"),
        explicit: false,
    }]);
    app.startup();
    app.handle_disk_event(DiskWorkerEvent::Completed {
        generation: 1,
        completion: DiskWorkerCompletion::Partial {
            issues: vec![issue(
                IssueSource::Storage,
                "measure",
                "size is a lower bound",
            )],
        },
    });
    app.handle_ports_result(
        1,
        PortsOutcome::Failure {
            issues: vec![issue(IssueSource::Ports, "lsof", "listeners are unknown")],
        },
        UNIX_EPOCH,
    );
    let mut snapshot = app.snapshot();
    snapshot.interaction.tab = AppTab::Ports;
    snapshot.interaction.search = "missing".to_string();

    let lines = diagnostic_text_lines(&snapshot, 100);
    let text = lines.join("\n");
    assert!(text.contains("/home/example (default)"));
    assert!(text.contains("state: partial at "));
    assert!(text.contains("size is a lower bound"));
    assert!(text.contains("affected scope: storage measurement"));
    assert!(text.contains("state: failed"));
    assert!(text.contains("listeners are unknown"));
    assert!(text.contains("press r to retry"));
    assert!(text.contains("search `missing` cannot be evaluated because acquisition failed"));
    assert!(ports_text_lines(&snapshot, 80, 24)
        .join("\n")
        .contains("scan failed"));
    assert!(storage_text_lines(&snapshot, 80, 24)
        .join("\n")
        .contains("Incomplete scan"));
}

#[test]
fn empty_lists_distinguish_in_progress_zero_and_filtered() {
    use crate::{app::AppController, ports_poll::PortsOutcome};
    let mut app = AppController::new();
    app.startup();
    assert!(storage_text_lines(&app.snapshot(), 80, 24)
        .join("\n")
        .contains("Scanning"));
    app.handle_ports_result(
        1,
        PortsOutcome::Success {
            listeners: vec![crate::test_support::listener(3000, 1, "start", None)],
        },
        std::time::UNIX_EPOCH,
    );
    let mut snapshot = app.snapshot();
    snapshot.interaction.search = "not-a-match".into();
    snapshot.artifacts = vec![presentation(false, 3000)];
    for lines in [
        ports_text_lines(&snapshot, 80, 24),
        storage_text_lines(&snapshot, 80, 24),
    ] {
        let text = lines.join("\n");
        assert!(text.contains("0 of 1") && text.contains("Shift+R"));
        assert!(!text.contains("no listeners"));
    }
    snapshot.ports = Observation::Success {
        value: vec![],
        observed_at: std::time::UNIX_EPOCH,
    };
    assert!(ports_text_lines(&snapshot, 80, 24)
        .join("\n")
        .contains("no listeners"));
    let mut other = presentation(false, 4000);
    other.artifact.project_boundary = Some("/repo/other".into());
    snapshot.artifacts.push(other);
    snapshot.interaction.storage_view = crate::app::StorageView::Projects;
    assert!(storage_text_lines(&snapshot, 80, 24)
        .join("\n")
        .contains("0 of 2"));
    snapshot.interaction.storage_view = crate::app::StorageView::Project {
        path: "/repo/app".into(),
        list_query: Some(String::new()),
        scroll: 0,
    };
    assert!(storage_text_lines(&snapshot, 80, 24)
        .join("\n")
        .contains("0 of 1"));
}

#[test]
fn zero_detection_is_distinguished_in_diagnostics() {
    use crate::{
        app::AppController,
        disk_worker::{DiskWorkerCompletion, DiskWorkerEvent},
    };
    let mut app = AppController::new();
    app.startup();
    app.handle_disk_event(DiskWorkerEvent::Completed {
        generation: 1,
        completion: DiskWorkerCompletion::Success,
    });

    let text = diagnostic_text_lines(&app.snapshot(), 100).join("\n");
    assert!(text.contains("state: complete"));
    assert!(text.contains("detected artifacts: zero"));
}

#[test]
fn help_lists_keys_labels_and_unknown_guidance() {
    let text = help_text_lines().join("\n");
    for expected in [
        "q / Ctrl-C quit",
        "f edit Storage kind/state filters",
        "s cycle sorting",
        "LIVE    related to a currently listening process",
        "PARTIAL some size or timestamp data is missing",
        "STALE   latest listener refresh failed",
        "unknown values into exact values",
    ] {
        assert!(text.contains(expected), "missing {expected}");
    }
}
#[test]
fn overview_share_uses_raw_exact_bytes_and_hides_unknowns() {
    let gib = 1024u64 * 1024 * 1024;
    let total = ByteCount::Exact((38.6 * gib as f64) as u64);
    let dependencies = ByteCount::Exact((18.2 * gib as f64) as u64);
    let build_outputs = ByteCount::Exact((12.4 * gib as f64) as u64);
    let caches = ByteCount::Exact((8.0 * gib as f64) as u64);

    assert!(share_display(dependencies, total).contains("47.2%"));
    assert!(share_display(build_outputs, total).contains("32.1%"));
    assert!(share_display(caches, total).contains("20.7%"));
    assert_eq!(share_display(ByteCount::Unknown, total), "--");
    assert!(share_display(ByteCount::Exact(0), ByteCount::Exact(0)).contains("0.0%"));
}

#[test]
fn elapsed_display_uses_compact_units() {
    assert_eq!(format_elapsed(0), "0s");
    assert_eq!(format_elapsed(59), "59s");
    assert_eq!(format_elapsed(60), "1m");
    assert_eq!(format_elapsed(3_600), "1h");
    assert_eq!(format_elapsed(86_400), "1d");
}

fn japanese_artifact_app() -> crate::app::AppController {
    use crate::{
        disk_worker::{DiskWorkerCompletion, DiskWorkerEvent},
        domain::{Artifact, ArtifactKind, ByteCount, Completeness, DetectionReason, Measurement},
    };
    use std::{path::PathBuf, time::Duration};

    let mut app = crate::app::AppController::new();
    app.startup();
    app.handle_disk_event(DiskWorkerEvent::Artifact {
        generation: 1,
        artifact: Artifact {
            path: PathBuf::from("/開発/非常に長いプロジェクト名/node_modules"),
            kind: ArtifactKind::Dependencies,
            detection_reason: DetectionReason::NodeModulesWithPackageJson,
            size: ByteCount::Exact(1_073_741_824),
            latest_modified: Measurement {
                value: Some(SystemTime::now() - Duration::from_secs(86_400)),
                completeness: Completeness::Complete,
            },
            directories: Default::default(),
            shared_files: false,
            cleanup_protected: false,
            project_boundary: None,
        },
    });
    app.handle_disk_event(DiskWorkerEvent::Completed {
        generation: 1,
        completion: DiskWorkerCompletion::Success,
    });
    app
}

#[test]
fn empty_exact_port_lookup_does_not_offer_to_stop_an_unrelated_listener() {
    let mut snapshot = japanese_artifact_app().snapshot();
    snapshot.interaction.tab = AppTab::Ports;
    snapshot.interaction.exact_port = Some(3000);
    snapshot.ports = Observation::Success {
        value: vec![crate::test_support::listener(13000, 1, "start", None)],
        observed_at: std::time::UNIX_EPOCH,
    };
    let hints = footer::key_hints(&snapshot, 80);
    assert!(hints.starts_with("Esc all ports") && !hints.contains("stop"));
    snapshot.interaction.search = "missing".into();
    assert!(footer::key_hints(&snapshot, 80).starts_with("Esc clear search"));
}

#[test]
fn footer_tracks_modes_and_keeps_long_review_choices_visible() {
    use crate::app::AppInput;
    use ratatui::{backend::TestBackend, Terminal};
    let mut app = japanese_artifact_app();
    let draw = |snapshot: &RenderSnapshot, width| {
        let mut term = Terminal::new(TestBackend::new(width, 24)).unwrap();
        term.draw(|frame| render_app(frame, snapshot)).unwrap();
        let buf = term.backend().buffer();
        let row = |y| (0..width).map(|x| buf[(x, y)].symbol()).collect::<String>();
        (row(22), row(23))
    };
    assert!(draw(&app.snapshot(), 80).1.starts_with("Enter breakdown"));
    app.handle_input(AppInput::OpenTab(AppTab::Storage), 0, 24, 80);
    let mut live = app.snapshot();
    live.artifacts = vec![presentation(true, 3000)];
    assert!(draw(&live, 20).1.trim() == "p related ports");
    live.interaction.storage_view = crate::app::StorageView::Projects;
    let (_, hints) = draw(&live, 80);
    assert!(hints.starts_with("Enter items") && hints.contains("g all items"));
    assert!(!hints.contains("Space") && !hints.contains("f filter"));
    assert!(!draw(&app.snapshot(), 80).1.contains("p related"));
    app.handle_input(AppInput::Enter, 0, 24, 80);
    assert!(draw(&app.snapshot(), 40).1.starts_with("Esc back"));
    app.handle_input(AppInput::Escape, 0, 24, 80);
    assert!(draw(&app.snapshot(), 80).1.contains("Space select"));
    app.handle_input(AppInput::StartSearch, 0, 24, 80);
    let (_, hints) = draw(&app.snapshot(), 80);
    assert!(hints.contains("Esc cancel") && !hints.contains("Space"));
    app.handle_input(AppInput::Escape, 0, 24, 80);
    app.handle_input(AppInput::ToggleCleanupSelection, 0, 24, 80);
    app.handle_input(AppInput::OpenCleanupReview, 0, 24, 80);
    let mut snapshot = app.snapshot();
    let review = snapshot.interaction.cleanup_review.as_mut().unwrap();
    let first = review.report.items[0].clone();
    review.report.items.resize(30, first);
    let (buttons, hints) = draw(&snapshot, 80);
    assert!(buttons.contains("› Cancel") && buttons.contains("Move unavailable"));
    assert!(hints.contains("c verify again") && !hints.contains("confirm"));
    for _ in 0..50 {
        app.handle_input(AppInput::PageDown, 0, 4, 13);
    }
    let mut tiny = Terminal::new(TestBackend::new(13, 4)).unwrap();
    tiny.draw(|frame| render_app(frame, &app.snapshot()))
        .unwrap();
    let last = tiny.backend().to_string();
    assert!(last.contains("hold"), "{last}");
}

#[test]
fn test_backend_renders_japanese_paths_at_reference_and_small_sizes() {
    use ratatui::{backend::TestBackend, Terminal};

    let app = japanese_artifact_app();
    let mut snapshot = app.snapshot();
    snapshot.interaction.tab = AppTab::Storage;
    snapshot.interaction.selection_key = snapshot
        .artifacts
        .first()
        .map(|item| artifact_key(&item.artifact.path));

    for (width, height) in [(104, 30), (80, 24), (60, 18)] {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| render_app(frame, &snapshot)).unwrap();
        let screen = terminal.backend().to_string();

        assert!(
            screen.contains("STORAGE"),
            "missing storage at {width}x{height}"
        );
        if width == 104 {
            assert!(
                screen.contains("開発"),
                "missing Japanese path at {width}x{height}"
            );
        } else {
            assert!(
                screen.contains("…"),
                "missing truncation at {width}x{height}"
            );
        }
        assert!(screen.contains(">") || screen.contains("›"));
        assert!(
            screen.contains("LARGE"),
            "missing text state at {width}x{height}"
        );
    }

    snapshot.interaction.detail_key = snapshot.interaction.selection_key.clone();
    let backend = TestBackend::new(60, 18);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|frame| render_app(frame, &snapshot)).unwrap();
    let detail_screen = terminal.backend().to_string();
    assert!(detail_screen.contains("STORAGE DETAIL"));
    assert!(detail_screen.contains("Esc back"));
}

#[test]
fn storage_marks_cleanup_selection_and_ineligible_caches() {
    use crate::cleanup::capture_selection;
    use crate::domain::{ArtifactKind, DetectionReason};
    use std::path::PathBuf;

    let app = japanese_artifact_app();
    let mut snapshot = app.snapshot();
    snapshot.interaction.tab = AppTab::Storage;
    let item = snapshot.artifacts[0].clone();
    assert_eq!(cleanup_selection_mark(&item, &snapshot), "[ ]");
    assert!(storage_text_lines(&snapshot, 80, 24)[0].contains("0 selected"));

    snapshot
        .interaction
        .cleanup_selections
        .push(capture_selection(&item.artifact, SystemTime::UNIX_EPOCH));
    assert_eq!(cleanup_selection_mark(&item, &snapshot), "[x]");
    assert!(storage_text_lines(&snapshot, 80, 24)[0].contains("1 selected"));
    assert!(artifact_line(&item, 80, None, "[x]").contains("[x]"));
    snapshot.interaction.scroll = 100;
    assert!(storage_text_lines(&snapshot, 80, 24)[0].contains("0 hidden"));
    snapshot.interaction.search = "missing".into();
    assert!(storage_text_lines(&snapshot, 80, 24)[0].contains("1 hidden"));
    snapshot.interaction.selected_cursor = Some(0);
    snapshot.artifacts.clear();
    let text = storage_text_lines(&snapshot, 80, 24).join("\n");
    assert!(text.contains("last known size"));

    snapshot.interaction.cleanup_selections.clear();
    let mut cache = item.clone();
    cache.artifact.path = PathBuf::from("/cache/npm");
    cache.artifact.kind = ArtifactKind::ToolCache;
    cache.artifact.detection_reason = DetectionReason::KnownToolCache;
    assert_eq!(cleanup_selection_mark(&cache, &snapshot), "[-]");
    let mut protected = item.clone();
    protected.artifact.cleanup_protected = true;
    assert_eq!(cleanup_selection_mark(&protected, &snapshot), "[P]");
}

#[test]
fn narrow_storage_uses_simple_rows_but_keeps_text_state_in_summary() {
    let item = presentation(true, 3000);
    let wide = artifact_line(&item, 104, None, "[ ]");
    let medium = artifact_line(&item, 80, None, "[ ]");
    let narrow = artifact_line(&item, 60, None, "[ ]");

    assert!(wide.contains("LIVE"));
    assert!(medium.contains("LIVE"));
    assert!(!narrow.contains("LIVE"));
    assert!(narrow.contains('…'));
}

fn presentation(live: bool, port: u16) -> crate::app::ArtifactPresentation {
    use crate::domain::{
        AddressFamily, Artifact, ArtifactKind, DetectionReason, EndpointKey, Listener, Measurement,
    };
    use crate::signals::{ArtifactSignals, LargeEvidence, OldEvidence};
    use std::{net::IpAddr, path::PathBuf, time::UNIX_EPOCH};

    let artifact = Artifact {
        path: PathBuf::from("/repo/app/node_modules"),
        kind: ArtifactKind::Dependencies,
        detection_reason: DetectionReason::NodeModulesWithPackageJson,
        size: ByteCount::Exact(2 * 1024 * 1024 * 1024),
        latest_modified: Measurement::complete(UNIX_EPOCH),
        directories: Default::default(),
        shared_files: false,
        cleanup_protected: false,
        project_boundary: Some(PathBuf::from("/repo/app")),
    };
    let listener = Listener {
        key: EndpointKey {
            pid: 42,
            start_token: "start".to_string(),
            address_family: AddressFamily::Ipv4,
            address: IpAddr::from([127, 0, 0, 1]),
            scope_id: None,
            port,
        },
        owner_uid: None,
        process_name: Some("node".to_string()),
        working_directory: Measurement::unknown(),
        project_boundary: Some(PathBuf::from("/repo/app")),
        started_at: Measurement::unknown(),
        has_controlling_terminal: Some(true),
    };
    crate::app::ArtifactPresentation {
        artifact,
        live,
        signals: ArtifactSignals {
            old: Some(OldEvidence {
                latest_modified: UNIX_EPOCH,
                observed_at: UNIX_EPOCH,
                age_seconds: 60 * 86_400,
                threshold_seconds: 60 * 86_400,
            }),
            large: Some(LargeEvidence {
                bytes: 2 * 1024 * 1024 * 1024,
                lower_bound_only: false,
                threshold_bytes: 1024 * 1024 * 1024,
            }),
        },
        size_partial: false,
        time_partial: false,
        related_listeners: vec![listener],
    }
}

#[test]
fn long_selected_path_leaves_room_for_related_listeners() {
    use crate::{
        app::InteractionState,
        overview::{build_overview, OverviewMeasurement},
    };
    use std::time::UNIX_EPOCH;

    let items = (0..12)
        .map(|index| {
            let mut item = presentation(true, 3000 + index);
            item.artifact.path = std::path::PathBuf::from(format!(
                "/very/long/shared/prefix/that/keeps/going/project-{index}/node_modules"
            ));
            item
        })
        .collect::<Vec<_>>();
    let snapshot = RenderSnapshot {
        observed_at: UNIX_EPOCH,
        interaction: InteractionState {
            tab: AppTab::Storage,
            search: String::new(),
            search_edit: String::new(),
            search_editing: false,
            selected_category: None,
            storage_kind_filters: Vec::new(),
            storage_state_filters: Vec::new(),
            baseline: None,
            storage_view: crate::app::StorageView::Artifacts,
            storage_sort: crate::app::StorageSort::SizeDescending,
            port_sort: crate::app::PortSort::PortAscending,
            filter_modal: false,
            diagnostics_open: false,
            help_open: false,
            history_open: false,
            port_history: Default::default(),
            overlay_scroll: 0,
            selection_key: None,
            scroll: 0,
            detail_key: None,
            detail_scroll: 0,
            exact_port: None,
            port_key_filter: None,
            ports_return: Vec::new(),
            cleanup_selections: Vec::new(),
            cleanup_review: None,
            selected_cursor: None,
            goal: None,
            breakdown: None,
            process_stop_review: None,
        },
        disk: DiskScanStatus::NotStarted,
        disk_target_count: 0,
        measured_bytes: ByteCount::Exact(0),
        ports: Observation::NotStarted,
        missing_listener: None,
        volume: None,
        overview: build_overview(
            &[],
            &Observation::NotStarted,
            OverviewMeasurement::Complete,
            None,
            UNIX_EPOCH,
        ),
        artifacts: items,
        scan_roots: Vec::new(),
        cleanup_review_stale: false,
        goal_mounts: None,
    };

    let lines = storage_text_lines(&snapshot, 80, 24);
    assert!(lines.len() <= 20);
    assert!(lines
        .iter()
        .any(|line| line.starts_with("related listeners:")));
    use ratatui::{backend::TestBackend, Terminal};
    let mut terminal = Terminal::new(TestBackend::new(40, 24)).unwrap();
    terminal.draw(|frame| render_app(frame, &snapshot)).unwrap();
    let screen = terminal.backend().to_string();
    assert!(screen.contains("related listeners: :3000"), "{screen}");
}

#[test]
fn missing_requested_selection_is_not_replaced_by_first_row() {
    let item = presentation(true, 3000);
    let rows = [&item];
    let missing_key = "ffff".to_string();

    let (selected, missing) = choose_storage_selection(&rows, Some(&missing_key));
    assert_eq!(selected, Some(missing_key));
    assert!(missing);

    let (selected, missing) = choose_storage_selection(&rows, None);
    assert_eq!(
        selected,
        Some(artifact_key(std::path::Path::new("/repo/app/node_modules")))
    );
    assert!(!missing);
}

#[test]
fn short_overview_keeps_last_category_visible() {
    use ratatui::{backend::TestBackend, Terminal};
    let mut snapshot = japanese_artifact_app().snapshot();
    snapshot.overview.selected_category = snapshot.overview.categories.last().unwrap().kind;
    let mut terminal = Terminal::new(TestBackend::new(40, 14)).unwrap();
    terminal.draw(|frame| render_app(frame, &snapshot)).unwrap();
    let screen = terminal.backend().to_string();
    assert!(
        screen.contains(&format!(
            "> {}",
            category_name(snapshot.overview.selected_category)
        )),
        "{screen}"
    );
}

#[test]
fn narrow_filter_keeps_all_shortcuts_and_close_hint() {
    use ratatui::{backend::TestBackend, Terminal};
    let mut snapshot = japanese_artifact_app().snapshot();
    snapshot.interaction.tab = AppTab::Storage;
    snapshot.interaction.filter_modal = true;
    for width in [40, 80] {
        let mut terminal = Terminal::new(TestBackend::new(width, 24)).unwrap();
        terminal.draw(|frame| render_app(frame, &snapshot)).unwrap();
        let screen = terminal.backend().to_string();
        assert!(
            screen.contains("partial") && screen.contains("Enter"),
            "{screen}"
        );
    }
}

#[test]
fn narrow_ports_end_keeps_the_last_listener_visible() {
    use crate::{
        app::{AppController, AppInput},
        ports_poll::PortsOutcome,
    };
    use ratatui::{backend::TestBackend, Terminal};
    let mut app = AppController::new();
    app.startup();
    let listeners = (3000..3020)
        .map(|port| crate::test_support::listener(port, 1, "start", None))
        .collect();
    app.handle_ports_result(
        1,
        PortsOutcome::Success { listeners },
        SystemTime::UNIX_EPOCH,
    );
    app.handle_input(AppInput::OpenTab(AppTab::Ports), 0, 16, 40);
    app.handle_input(AppInput::End, 0, 16, 40);
    let mut terminal = Terminal::new(TestBackend::new(40, 16)).unwrap();
    terminal
        .draw(|frame| render_app(frame, &app.snapshot()))
        .unwrap();
    let screen = terminal.backend().to_string();
    assert!(
        screen.contains("bind 127.0.0.1:3019") && screen.contains("›"),
        "{screen}"
    );
    let mut snapshot = app.snapshot();
    if let Observation::Success { value, .. } = &mut snapshot.ports {
        value.push(crate::test_support::listener(2000, 2, "new", None));
    }
    assert!(ports_text_lines(&snapshot, 40, 16)
        .iter()
        .any(|row| row.starts_with('›') && row.contains("3019")));
}

#[test]
fn ports_summary_counts_endpoints_and_processes_separately() {
    use crate::domain::{AddressFamily, EndpointKey, Listener, Measurement};
    use std::{net::IpAddr, path::PathBuf, time::UNIX_EPOCH};

    fn port_listener(pid: u32, token: &str, ipv6: bool, port: u16, tty: bool) -> Listener {
        Listener {
            key: EndpointKey {
                pid,
                start_token: token.to_string(),
                address_family: if ipv6 {
                    AddressFamily::Ipv6
                } else {
                    AddressFamily::Ipv4
                },
                address: if ipv6 {
                    "::1".parse().unwrap()
                } else {
                    IpAddr::from([127, 0, 0, 1])
                },
                scope_id: None,
                port,
            },
            owner_uid: None,
            process_name: Some("node".to_string()),
            working_directory: Measurement::complete(PathBuf::from("/repo/app")),
            project_boundary: None,
            started_at: Measurement::complete(UNIX_EPOCH),
            has_controlling_terminal: Some(tty),
        }
    }

    let mut listeners = vec![
        port_listener(1, "node", false, 3000, true),
        port_listener(1, "node", true, 3000, true),
    ];
    listeners.extend(
        (2..=7)
            .map(|pid| port_listener(pid, &pid.to_string(), false, (3000 + pid) as u16, pid != 7)),
    );
    assert_eq!(listeners.len(), 8);
    let processes = listeners
        .iter()
        .map(|listener| (listener.key.pid, listener.key.start_token.clone()))
        .collect::<std::collections::HashSet<_>>()
        .len();
    assert_eq!(processes, 7);

    let rows = listeners
        .iter()
        .map(|listener| listener_row(listener, false, false, 100))
        .collect::<Vec<_>>();
    assert!(rows.iter().any(|row| row.contains("127.0.0.1:3000")));
    assert!(rows.iter().any(|row| row.contains("[::1]:3000")));
    assert!(rows.iter().any(|row| row.contains("DETACHED")));
}

#[test]
fn long_process_paths_keep_the_selected_pid_and_status_visible() {
    let mut listener = crate::test_support::listener(54321, 98765, "start", None);
    listener.process_name = Some(format!("/opt/{}/python", "開発環境".repeat(20)));
    listener.key.address = "2001:db8:1234:1234:1234:1234:1234:4321".parse().unwrap();
    listener.key.address_family = crate::domain::AddressFamily::Ipv6;
    for width in [80, 104] {
        let row = listener_row(&listener, true, true, width);
        assert!(row.contains("python"), "{row}");
        assert!(
            row.starts_with('›') && row.contains(":54321") && row.contains("98765"),
            "{row}"
        );
        assert!(row.ends_with("No longer listening"), "{row}");
        assert!(crate::display::cell_width(&row) <= width);
    }
}

#[test]
fn missing_listener_row_says_no_longer_listening() {
    let item = presentation(true, 3000);
    let listener = item.related_listeners[0].clone();
    let line = listener_row(&listener, true, true, 100);

    assert!(line.contains("No longer listening"));
}

#[test]
fn simultaneous_judgments_put_live_first() {
    let line = artifact_line(&presentation(true, 3000), 100, None, "[ ]");

    assert!(line.find("LIVE").unwrap() < line.find("OLD").unwrap());
    assert!(line.find("OLD").unwrap() < line.find("LARGE").unwrap());
}

#[test]
fn selected_summary_uses_only_the_current_items_listeners() {
    let first = selected_summary_lines(&presentation(true, 3000), 100).join("\n");
    let second = selected_summary_lines(&presentation(true, 4000), 20).join("\n");

    assert!(first.contains(":3000 node(pid 42)"));
    assert!(!first.contains(":4000"));
    let flattened = second.replace('\n', "");
    assert!(flattened.contains(":4000 node(pid 42)"));
    assert!(flattened.contains("/repo/app/node_modules"));
    assert!(!second.contains('…'));
    assert!(!second.contains(":3000"));
}

#[test]
fn compact_project_selection_shows_candidate_size_and_listeners() {
    use crate::{
        app::{AppController, AppInput},
        disk_worker::DiskWorkerEvent,
        domain::ArtifactKind,
        ports_poll::PortsOutcome,
    };
    let mut app = AppController::new();
    app.startup();
    app.handle_disk_event(DiskWorkerEvent::Artifact {
        generation: 1,
        artifact: crate::test_support::artifact(
            "/repo/node_modules",
            ArtifactKind::Dependencies,
            ByteCount::Exact(1024),
            None,
            Some("/repo"),
        ),
    });
    app.handle_ports_result(
        1,
        PortsOutcome::Success {
            listeners: vec![crate::test_support::listener(
                3000,
                1,
                "start",
                Some("/repo"),
            )],
        },
        SystemTime::UNIX_EPOCH,
    );
    app.handle_input(AppInput::OpenTab(AppTab::Storage), 0, 24, 40);
    app.handle_input(AppInput::ToggleProjects, 0, 24, 40);
    let short = storage_text_lines(&app.snapshot(), 40, 8);
    assert!(short[0].starts_with('>') && short[0].contains("/repo"));
    let lines = storage_text_lines(&app.snapshot(), 40, 24);
    assert!(lines.iter().any(|line| line.contains("/repo")));
    assert!(lines
        .iter()
        .any(|line| line.contains("Candidates 1.0 KiB · TCP 3000")));
}
