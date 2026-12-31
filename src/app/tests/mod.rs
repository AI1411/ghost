use std::{path::PathBuf, time::UNIX_EPOCH};

use crate::{
    disk_worker::DiskWorkerCompletion,
    domain::{
        ArtifactKind, ByteCount, DetectionReason, IssueCause, IssueDetail, IssueSource,
        IssueSubject, Measurement,
    },
    platform::test_mount_table,
    runtime::DiskScanStatus,
    signals::{LARGE_THRESHOLD_BYTES, OLD_THRESHOLD_SECONDS},
};

use super::*;

mod cleanup;
mod process_stop;

use std::time::Duration;

const T0: SystemTime = UNIX_EPOCH;

fn artifact(path: &str, boundary: Option<&str>, size: ByteCount, age: u64) -> Artifact {
    crate::test_support::artifact(
        path,
        ArtifactKind::Dependencies,
        size,
        Some(SystemTime::now() - Duration::from_secs(age)),
        boundary,
    )
}

fn listener(port: u16, boundary: Option<&str>) -> Listener {
    let mut listener = crate::test_support::listener(port, 1, "start", boundary);
    listener.has_controlling_terminal = Some(true);
    listener
}

#[test]
fn suggestions_rank_old_items_and_stop_at_target_without_selecting() {
    let mut app = AppController::new();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let mut mounts = test_mount_table().entries().to_vec();
    let mut unsupported = mounts[0].clone();
    unsupported.fs_type = "nfs".into();
    unsupported.mount_point = root.join("unsupported");
    mounts.push(unsupported);
    app.set_mount_table(Some(MountTable::new(mounts)));
    app.startup();
    app.switch_tab(AppTab::Storage);
    for (name, size, age) in [
        ("recent", 90, 1),
        ("small", 3, 120),
        ("large", 7, 90),
        ("busy", 100, 240),
        ("shared", 100, 240),
        ("unknown", 100, 240),
        ("unsupported", 100, 240),
    ] {
        let project = root.join(name);
        let path = project.join("node_modules");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(project.join("package.json"), "{}").unwrap();
        let mut item = artifact(
            path.to_str().unwrap(),
            project.to_str(),
            ByteCount::Exact(size),
            age * 86400,
        );
        item.shared_files = name == "shared";
        if name == "unknown" {
            item.latest_modified = Measurement::unknown();
        }
        app.handle_disk_event(DiskWorkerEvent::Artifact {
            generation: 1,
            artifact: item,
        });
    }
    app.handle_disk_event(DiskWorkerEvent::Completed {
        generation: 1,
        completion: DiskWorkerCompletion::Success,
    });
    let child = root.join("large/child");
    let mut nested = listener(5174, child.to_str());
    nested.working_directory = Measurement::complete(child);
    app.handle_ports_result(
        1,
        PortsOutcome::Success {
            listeners: vec![listener(5173, root.join("busy").to_str()), nested],
        },
        T0,
    );
    let initial = app.interaction.clone();
    app.handle_input(AppInput::ShowGoal, 0, 24, 80);
    for ch in "10B".chars() {
        app.handle_input(AppInput::SearchChar(ch), 0, 24, 80);
    }
    app.handle_input(AppInput::Enter, 0, 24, 80);
    assert!(!app.is_search_editing());
    let mut snapshot = app.snapshot();
    let result = snapshot.suggestions(10).unwrap();
    assert_eq!(result.total, 10);
    assert_eq!(result.items.len(), 2);
    assert!(result.items[0].path.starts_with(root.join("large")));
    assert_eq!(snapshot.suggestions(200).unwrap().total, 100);
    for expected in ["large", "small"] {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 8)).unwrap();
        terminal
            .draw(|frame| crate::ui::render_app(frame, &app.snapshot()))
            .unwrap();
        let line: String = (0..80)
            .map(|x| terminal.backend().buffer()[(x, 6)].symbol())
            .collect();
        assert!(line.contains(expected), "{line}");
        app.handle_input(AppInput::MoveDown, 0, 8, 80);
    }
    snapshot.ports = Observation::InProgress;
    assert!(snapshot.suggestions(10).is_none());
    for input in [
        AppInput::ToggleCleanupSelection,
        AppInput::OpenCleanupReview,
        AppInput::Escape,
    ] {
        app.handle_input(input, 0, 24, 80);
    }
    assert_eq!(app.interaction, initial);
}

#[test]
fn comparison_keeps_baseline_through_rescans_until_reset_or_clear() {
    let mut app = AppController::new();
    app.startup();
    app.switch_tab(AppTab::Storage);
    for generation in 1..=3 {
        app.handle_input(AppInput::SetBaseline, 0, 24, 80);
        app.handle_disk_event(DiskWorkerEvent::Artifact {
            generation,
            artifact: artifact(
                "/a/target",
                Some("/a"),
                ByteCount::Exact(generation * 10),
                0,
            ),
        });
        app.handle_disk_event(DiskWorkerEvent::Completed {
            generation,
            completion: DiskWorkerCompletion::Success,
        });
        if generation == 1 {
            assert!(app.interaction.baseline.is_none());
            app.handle_input(AppInput::SetBaseline, 0, 24, 80);
        }
        assert_eq!(
            app.snapshot().changes()[0].delta(),
            Some(i128::from(generation - 1) * 10)
        );
        if generation < 3 {
            app.handle_input(AppInput::Rescan, generation * 1000, 24, 80);
            assert!(app.snapshot().changes().is_empty());
        }
    }
    app.handle_input(AppInput::SetBaseline, 0, 24, 80);
    assert_eq!(app.snapshot().changes()[0].delta(), Some(0));
    app.handle_input(AppInput::ToggleChanges, 0, 24, 80);
    assert_eq!(app.interaction.storage_view, StorageView::Artifacts);
    app.handle_input(AppInput::ToggleChanges, 0, 24, 80);
    assert_eq!(app.interaction.storage_view, StorageView::Changes);
    app.handle_input(AppInput::ClearBaseline, 0, 24, 80);
    assert!(app.interaction.baseline.is_none());
    assert_eq!(app.interaction.storage_view, StorageView::Artifacts);
}

#[test]
fn project_summary_scopes_cleanup_and_restores_selected_project() {
    let mut app = AppController::new();
    app.startup();
    let mut cache = artifact("/a/cache", Some("/a"), ByteCount::Exact(500), 0);
    cache.kind = ArtifactKind::ToolCache;
    for artifact in [
        cache,
        artifact("/a/node_modules", Some("/a"), ByteCount::Exact(30), 0),
        artifact("/a/out", Some("/a"), ByteCount::Unknown, 0),
        artifact("/b/node_modules", Some("/b"), ByteCount::Exact(12), 0),
    ] {
        app.handle_disk_event(DiskWorkerEvent::Artifact {
            generation: 1,
            artifact,
        });
    }
    app.handle_ports_result(
        1,
        PortsOutcome::Success {
            listeners: vec![listener(3000, Some("/a"))],
        },
        T0,
    );
    app.switch_tab(AppTab::Storage);
    app.toggle_projects();
    app.interaction.search = "/".into();
    let snapshot = app.snapshot();
    let rows = snapshot.project_rows();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].total, ByteCount::AtLeast(30));
    assert_eq!(rows[0].candidates, ByteCount::Exact(30));
    assert_eq!(
        rows[0].ports.iter().copied().collect::<Vec<_>>(),
        vec![3000]
    );
    app.handle_input(AppInput::MoveDown, 0, 24, 80);
    app.handle_enter();
    assert_eq!(app.current_storage_keys().len(), 1);
    app.handle_toggle_cleanup_selection();
    assert_eq!(
        app.interaction.cleanup_selections[0].path,
        Path::new("/b/node_modules")
    );
    app.handle_escape();
    assert_eq!(app.interaction.selection_key, Some(rows[1].key()));
    assert_eq!(app.interaction.search, "/");
    assert_eq!(app.interaction.scroll, 0);
}

#[test]
fn startup_renders_before_starting_measurements() {
    let mut app = AppController::new();
    let actions = app.startup();

    assert!(matches!(actions[0], AppAction::Render(_)));
    assert!(actions
        .iter()
        .any(|action| matches!(action, AppAction::StartDiskScan { generation: 1 })));
    assert!(actions
        .iter()
        .any(|action| matches!(action, AppAction::StartPortsScan { request_id: 1 })));
}

#[test]
fn search_and_tab_input_redraw_without_rescanning() {
    let mut app = AppController::new();
    app.startup();
    let before_generation = app.runtime.disk_generation;

    app.handle_input(AppInput::StartSearch, 0, 24, 80);
    let search = app.handle_input(AppInput::SearchChar('n'), 0, 24, 80);
    app.handle_input(AppInput::Enter, 0, 24, 80);
    let tab = app.handle_input(AppInput::NextTab, 0, 24, 80);

    assert!(search
        .iter()
        .all(|action| matches!(action, AppAction::Render(_))));
    assert!(tab
        .iter()
        .all(|action| matches!(action, AppAction::Render(_))));
    assert_eq!(app.runtime.disk_generation, before_generation);
    assert_eq!(app.interaction.search, "n");
    assert_eq!(app.interaction.tab, AppTab::Storage);
}

#[test]
fn repeated_rescans_cancel_previous_generation_and_start_one_replacement() {
    let mut app = AppController::new();
    app.startup();

    let first = app.handle_input(AppInput::Rescan, 0, 24, 80);
    let second = app.handle_input(AppInput::Rescan, 1, 24, 80);

    assert!(first.contains(&AppAction::CancelDiskScan { generation: 1 }));
    assert!(first.contains(&AppAction::StartDiskScan { generation: 2 }));
    assert!(second.contains(&AppAction::CancelDiskScan { generation: 2 }));
    assert!(second.contains(&AppAction::StartDiskScan { generation: 3 }));
    assert_eq!(
        second
            .iter()
            .filter(|action| matches!(action, AppAction::StartDiskScan { .. }))
            .count(),
        1
    );
}

#[test]
fn confirmed_values_are_combined_with_live_old_and_large() {
    let mut app = AppController::new();
    app.startup();
    let artifact = artifact(
        "/repo/app/node_modules",
        Some("/repo/app"),
        ByteCount::Exact(LARGE_THRESHOLD_BYTES),
        OLD_THRESHOLD_SECONDS,
    );
    app.handle_disk_event(DiskWorkerEvent::Artifact {
        generation: 1,
        artifact,
    });
    app.handle_disk_event(DiskWorkerEvent::Volume {
        generation: 1,
        usage: VolumeUsage {
            total: ByteCount::Exact(100),
            used: ByteCount::Exact(40),
            available: ByteCount::Exact(60),
            issues: Vec::new(),
        },
    });
    app.handle_disk_event(DiskWorkerEvent::Completed {
        generation: 1,
        completion: DiskWorkerCompletion::Success,
    });
    app.handle_ports_result(
        1,
        PortsOutcome::Success {
            listeners: vec![listener(8080, Some("/repo/app"))],
        },
        T0,
    );

    let snapshot = app.snapshot();
    assert!(matches!(snapshot.disk, DiskScanStatus::Success { .. }));
    assert_eq!(
        snapshot.volume.as_ref().unwrap().available,
        ByteCount::Exact(60)
    );
    assert_eq!(snapshot.artifacts.len(), 1);
    assert!(snapshot.artifacts[0].live);
    assert!(snapshot.artifacts[0].signals.old.is_some());
    assert!(snapshot.artifacts[0].signals.large.is_some());
}

#[test]
fn quit_cancels_active_work_and_stops() {
    let mut app = AppController::new();
    app.startup();
    let actions = app.handle_input(AppInput::Quit, 0, 24, 80);

    assert!(actions.contains(&AppAction::CancelDiskScan { generation: 1 }));
    assert!(actions.contains(&AppAction::CancelPortsScan { request_id: 1 }));
    assert_eq!(actions.last(), Some(&AppAction::Stop));
}

#[test]
fn enter_while_help_is_open_does_not_change_the_underlying_tab() {
    let mut app = AppController::new();
    app.startup();
    assert_eq!(app.interaction.tab, AppTab::Overview);
    app.handle_input(AppInput::ShowHelp, 0, 24, 80);

    let actions = app.handle_input(AppInput::Enter, 0, 24, 80);

    assert!(actions.is_empty());
    assert_eq!(app.interaction.tab, AppTab::Overview);
    assert!(app.interaction.help_open);
}

#[test]
fn overview_selects_largest_category_and_enter_filters_storage() {
    let mut app = AppController::new();
    app.startup();
    let mut dependency = artifact("/repo/app/node_modules", None, ByteCount::Exact(100), 0);
    dependency.kind = ArtifactKind::Dependencies;
    let mut output = artifact("/repo/app/target", None, ByteCount::Exact(300), 0);
    output.kind = ArtifactKind::BuildOutput;
    for artifact in [dependency, output] {
        app.handle_disk_event(DiskWorkerEvent::Artifact {
            generation: 1,
            artifact,
        });
    }
    app.handle_disk_event(DiskWorkerEvent::Completed {
        generation: 1,
        completion: DiskWorkerCompletion::Success,
    });

    let overview = app.snapshot().overview;
    assert_eq!(overview.selected_category, ArtifactKind::BuildOutput);
    assert!(overview.proportions_visible);
    assert_eq!(overview.dev_files, ByteCount::Exact(400));
    assert_eq!(
        overview
            .selected_largest()
            .map(|largest| largest.path.as_path()),
        Some(std::path::Path::new("/repo/app/target"))
    );

    app.handle_input(AppInput::Enter, 0, 24, 80);
    assert_eq!(app.interaction.tab, AppTab::Storage);
    assert_eq!(
        app.interaction.storage_kind_filters,
        vec![ArtifactKind::BuildOutput]
    );
}

#[test]
fn home_end_follow_filtered_order_and_leave_selection_under_overlays() {
    let mut app = AppController::new();
    app.startup();
    app.switch_tab(AppTab::Storage);
    assert!(app.handle_input(AppInput::End, 0, 24, 80).is_empty());
    let items = (0..40)
        .map(|n| {
            artifact(
                &format!("/repo/{n:02}/target"),
                None,
                ByteCount::Exact(n),
                0,
            )
        })
        .collect();
    add_artifacts_and_complete(&mut app, items);
    app.interaction.search = "/repo/1".into();
    for tab in [AppTab::Storage, AppTab::Overview] {
        app.switch_tab(tab);
        app.handle_input(AppInput::End, 0, 24, 80);
        assert_eq!(app.interaction.scroll, 0);
        app.handle_input(AppInput::End, 0, 8, 80);
        assert_eq!(app.interaction.scroll, 9);
        let key = app.interaction.selection_key.clone();
        app.handle_input(AppInput::Resize, 0, 12, 60);
        assert_eq!(app.interaction.selection_key, key);
        app.handle_input(AppInput::ShowHelp, 0, 12, 60);
        app.handle_input(AppInput::End, 0, 12, 60);
        assert_eq!(
            app.interaction.overlay_scroll,
            app.overlay_max_scroll(12, 60)
        );
        app.handle_input(AppInput::Home, 0, 12, 60);
        assert_eq!(app.interaction.overlay_scroll, 0);
        assert_eq!(app.interaction.selection_key, key);
        app.handle_input(AppInput::Escape, 0, 12, 60);
        app.handle_input(AppInput::Home, 0, 12, 60);
        assert_eq!(app.interaction.scroll, 0);
        assert_ne!(app.interaction.selection_key, key);
    }
}

#[test]
fn home_end_scroll_details_and_handle_a_single_port() {
    let server = listener(3000, None);
    let mut app = app_with_related_artifact(vec![server.clone()]);
    app.switch_tab(AppTab::Ports);
    for input in [AppInput::End, AppInput::Home] {
        app.handle_input(input, 0, 10, 60);
        assert_eq!(app.interaction.selection_key, Some(listener_key(&server)));
    }
    app.handle_input(AppInput::Enter, 0, 10, 60);
    app.handle_input(AppInput::End, 0, 10, 60);
    assert!(app.interaction.detail_scroll > 0);
    assert_eq!(app.interaction.detail_scroll, app.detail_max_scroll(10, 60));
    app.handle_input(AppInput::Home, 0, 10, 60);
    assert_eq!(app.interaction.detail_scroll, 0);
}

#[test]
fn storage_pages_use_the_visible_row_count_after_wrapping() {
    let mut app = AppController::new();
    app.startup();
    let items = (0..40)
        .map(|n| {
            artifact(
                &format!("/repo/{}/project-{n:02}/target", "long".repeat(20)),
                None,
                ByteCount::Exact(n),
                0,
            )
        })
        .collect();
    add_artifacts_and_complete(&mut app, items);
    app.switch_tab(AppTab::Storage);
    let keys = app.current_storage_keys();
    let (_, page) = crate::ui::storage_list_layout(&app.snapshot(), 40, 24);
    assert!(page < storage_list_capacity(24));
    for (input, index) in [
        (AppInput::PageDown, page),
        (AppInput::PageDown, 2 * page),
        (AppInput::PageUp, page),
    ] {
        app.handle_input(input, 0, 24, 40);
        assert_eq!(app.interaction.selection_key.as_ref(), Some(&keys[index]));
    }
}

#[test]
fn storage_and_ports_lists_can_scroll_to_later_rows() {
    let mut app = AppController::new();
    app.startup();
    app.handle_input(AppInput::Enter, 0, 24, 80);
    assert_eq!(app.interaction.tab, AppTab::Storage);

    app.handle_input(AppInput::PageDown, 0, 24, 80);
    assert_eq!(app.interaction.scroll, 0);

    for index in 0..25 {
        let artifact = artifact(
            &format!("/repo/app/target-{index}"),
            None,
            ByteCount::Exact(1),
            0,
        );
        app.handle_disk_event(DiskWorkerEvent::Artifact {
            generation: 1,
            artifact,
        });
    }
    app.handle_input(AppInput::PageDown, 0, 15, 80);
    assert_eq!(app.interaction.scroll, 1);
    app.handle_input(AppInput::PageDown, 0, 15, 80);
    assert_eq!(app.interaction.scroll, 4);
    app.handle_input(AppInput::PageDown, 0, 15, 80);
    assert_eq!(app.interaction.scroll, 7);
}

#[test]
fn storage_selection_follows_the_visible_filtered_rows() {
    let mut app = AppController::new();
    app.startup();
    let mut first = artifact("/repo/app/target-a", None, ByteCount::Exact(300), 0);
    first.kind = ArtifactKind::BuildOutput;
    let mut second = artifact("/repo/app/target-b", None, ByteCount::Exact(200), 0);
    second.kind = ArtifactKind::BuildOutput;
    let dependency = artifact("/repo/app/node_modules", None, ByteCount::Exact(100), 0);
    for artifact in [first, second, dependency] {
        app.handle_disk_event(DiskWorkerEvent::Artifact {
            generation: 1,
            artifact,
        });
    }
    app.handle_input(AppInput::Enter, 0, 24, 80);
    assert_eq!(
        app.interaction.storage_kind_filters,
        vec![ArtifactKind::BuildOutput]
    );

    app.handle_input(AppInput::MoveUp, 0, 24, 80);
    assert_eq!(
        app.interaction.selection_key,
        Some(artifact_key(std::path::Path::new("/repo/app/target-a")))
    );
    app.handle_input(AppInput::MoveDown, 0, 24, 80);
    assert_eq!(
        app.interaction.selection_key,
        Some(artifact_key(std::path::Path::new("/repo/app/target-b")))
    );
    app.handle_input(AppInput::MoveDown, 0, 24, 80);
    assert_eq!(
        app.interaction.selection_key,
        Some(artifact_key(std::path::Path::new("/repo/app/target-b")))
    );
}

#[test]
fn storage_breakdown_is_read_only_and_restores_parent_and_detail() {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["debug/deps", "release"] {
        std::fs::create_dir_all(tmp.path().join(name)).unwrap();
    }
    let mut item = artifact("/repo/target", Some("/repo"), ByteCount::ZERO, 0);
    item.directories = crate::measure::measure_tree(tmp.path(), &Default::default())
        .directories
        .into();
    let mut app = AppController::new();
    app.startup();
    app.handle_disk_event(DiskWorkerEvent::Artifact {
        generation: 1,
        artifact: item,
    });
    app.interaction.tab = AppTab::Storage;
    app.handle_input(AppInput::Enter, 0, 24, 80);
    let detail = app.interaction.clone();
    for input in [
        AppInput::Enter,
        AppInput::End,
        AppInput::Enter,
        AppInput::ToggleCleanupSelection,
        AppInput::OpenCleanupReview,
        AppInput::Escape,
    ] {
        app.handle_input(input, 0, 24, 80);
    }
    assert_eq!(app.interaction.breakdown.as_ref().unwrap().cursor, 1);
    for shortcut in [AppInput::ShowDiagnostics, AppInput::ShowHelp] {
        app.handle_input(shortcut, 0, 24, 80);
        assert!(app.is_overlay_open());
        app.handle_input(AppInput::Escape, 0, 24, 80);
        assert_eq!(app.interaction.breakdown.as_ref().unwrap().cursor, 1);
    }
    app.handle_input(AppInput::Escape, 0, 24, 80);
    assert_eq!(app.interaction, detail);
    app.handle_input(AppInput::Enter, 0, 24, 80);
    app.handle_input(AppInput::NextTab, 0, 24, 80);
    assert!(app.interaction.breakdown.is_none());
    assert_eq!(app.interaction.tab, AppTab::Ports);
}

#[test]
fn storage_detail_scrolls_to_the_end_and_escape_restores_selection() {
    let mut app = AppController::new();
    app.startup();
    let long_path = format!("/repo/{}/node_modules", "長いプロジェクト名".repeat(16));
    app.handle_disk_event(DiskWorkerEvent::Artifact {
        generation: 1,
        artifact: artifact(&long_path, None, ByteCount::Exact(100), 0),
    });
    app.interaction.tab = AppTab::Storage;
    app.handle_input(AppInput::Enter, 0, 24, 20);
    let key = artifact_key(std::path::Path::new(&long_path));
    assert_eq!(app.interaction.detail_key, Some(key.clone()));

    for _ in 0..100 {
        app.handle_input(AppInput::MoveDown, 0, 24, 20);
    }
    let end_scroll = app.interaction.detail_scroll;
    assert!(end_scroll > 0);
    app.handle_input(AppInput::MoveDown, 0, 24, 20);
    assert_eq!(app.interaction.detail_scroll, end_scroll);

    app.interaction.selection_key = Some(key.clone());
    app.interaction.scroll = 3;
    app.handle_input(AppInput::Escape, 0, 24, 20);
    assert_eq!(app.interaction.detail_key, None);
    assert_eq!(app.interaction.selection_key, Some(key));
    assert_eq!(app.interaction.scroll, 3);
}

#[test]
fn manual_rescan_preserves_a_vanished_selected_listener() {
    let mut app = AppController::new();
    app.startup();
    let original = listener(3000, Some("/repo/app"));
    app.interaction.tab = AppTab::Ports;
    app.handle_ports_result(
        1,
        PortsOutcome::Success {
            listeners: vec![original.clone()],
        },
        T0,
    );
    app.interaction.selection_key = Some(listener_key(&original));

    app.handle_input(AppInput::Rescan, 10, 24, 80);
    app.handle_ports_result(2, PortsOutcome::Success { listeners: vec![] }, T0);

    assert_eq!(
        app.snapshot().missing_listener.as_ref().map(listener_key),
        Some(listener_key(&original))
    );
}

#[test]
fn entering_ports_selects_the_first_row_before_it_can_disappear() {
    let mut app = AppController::new();
    app.startup();
    let original = listener(3000, Some("/repo/app"));
    app.handle_ports_result(
        1,
        PortsOutcome::Success {
            listeners: vec![original.clone()],
        },
        T0,
    );

    app.handle_input(AppInput::NextTab, 0, 24, 80);
    app.handle_input(AppInput::NextTab, 0, 24, 80);

    assert_eq!(app.interaction.tab, AppTab::Ports);
    assert_eq!(app.interaction.selection_key, Some(listener_key(&original)));
    app.handle_ports_result(2, PortsOutcome::Success { listeners: vec![] }, T0);
    assert_eq!(
        app.snapshot().missing_listener.as_ref().map(listener_key),
        Some(listener_key(&original))
    );
}

#[test]
fn port_selection_keys_follow_display_order() {
    let mut app = AppController::new();
    let mut high = listener(4000, None);
    high.key.pid = 2;
    high.key.start_token = "high".to_string();
    let mut low = listener(3000, None);
    low.key.pid = 1;
    low.key.start_token = "low".to_string();
    app.runtime.ports = Observation::Success {
        value: vec![high, low.clone()],
        observed_at: T0,
    };

    assert_eq!(app.current_port_keys().first(), Some(&listener_key(&low)));
}

fn app_with_related_artifact(listeners: Vec<Listener>) -> AppController {
    let mut app = AppController::new();
    app.startup();
    app.handle_disk_event(DiskWorkerEvent::Artifact {
        generation: 1,
        artifact: artifact(
            "/repo/app/node_modules",
            Some("/repo/app"),
            ByteCount::Exact(100),
            0,
        ),
    });
    app.handle_disk_event(DiskWorkerEvent::Completed {
        generation: 1,
        completion: DiskWorkerCompletion::Success,
    });
    app.handle_ports_result(1, PortsOutcome::Success { listeners }, T0);
    app.interaction.tab = AppTab::Storage;
    app.interaction.selection_key =
        Some(artifact_key(std::path::Path::new("/repo/app/node_modules")));
    app
}

#[test]
fn storage_conditions_are_strict_and_local_to_artifacts() {
    let mut app = app_with_related_artifact(vec![listener(3000, Some("/repo/app"))]);
    let mut snapshot = app.snapshot();
    let day = 86400;
    snapshot.observed_at = T0 + Duration::from_secs(90 * day);
    snapshot.artifacts[0].artifact.latest_modified = Measurement::complete(T0);
    snapshot.artifacts[0].artifact.size = ByteCount::Exact(1 << 30);
    for query in [
        "age:>90d",
        "size:>1GiB",
        "age:",
        "size:>",
        "size:>1GB",
        "age:>2w",
        "size:>18446744073709551615TiB",
    ] {
        snapshot.interaction.search = query.into();
        assert!(snapshot.visible_artifacts().is_empty(), "{query}");
    }
    snapshot.observed_at += Duration::from_secs(1);
    snapshot.artifacts[0].artifact.size = ByteCount::Exact((1 << 30) + 1);
    snapshot.interaction.search = "app size:>1GiB 3000 age:>90d".into();
    assert_eq!(snapshot.visible_artifacts().len(), 1);
    assert!(overview_search_rows(&snapshot).is_empty());
    snapshot.artifacts[0].artifact.latest_modified = Measurement::unknown();
    assert!(snapshot.visible_artifacts().is_empty());
    snapshot.interaction.search = "size:>1GiB".into();
    snapshot.artifacts[0].artifact.size = ByteCount::AtLeast(2 << 30);
    assert!(snapshot.visible_artifacts().is_empty());
    app.interaction.search = "size:>1GiB".into();
    assert!(app.current_storage_keys().is_empty());
    app.handle_input(AppInput::Escape, 0, 24, 80);
    assert_eq!(app.current_storage_keys().len(), 1);
}

#[test]
fn reset_keeps_cleanup_sort_and_related_return_without_measuring() {
    let mut app = app_with_related_artifact(vec![listener(1234, Some("/repo/app"))]);
    app.handle_input(AppInput::ToggleCleanupSelection, 0, 24, 80);
    app.interaction.storage_sort = StorageSort::Path;
    app.interaction.search = "missing".into();
    app.interaction
        .storage_kind_filters
        .push(ArtifactKind::BuildOutput);
    app.interaction
        .storage_state_filters
        .push(StorageStateFilter::Large);
    assert!(app.current_storage_keys().is_empty());
    assert!(matches!(
        app.handle_input(AppInput::ResetFilters, 0, 24, 80)
            .as_slice(),
        [AppAction::Render(_)]
    ));
    assert_eq!(app.current_storage_keys().len(), 1);
    assert_eq!(app.interaction.cleanup_selections.len(), 1);
    assert_eq!(app.interaction.storage_sort, StorageSort::Path);
    app.handle_input(AppInput::JumpToPorts, 0, 24, 80);
    assert_eq!(app.interaction.tab, AppTab::Ports);
    app.interaction.search = "missing".into();
    app.handle_input(AppInput::StartSearch, 0, 24, 80);
    assert!(app
        .handle_input(AppInput::ResetFilters, 0, 24, 80)
        .is_empty());
    assert_eq!(app.interaction.search, "missing");
    app.handle_input(AppInput::Escape, 0, 24, 80);
    app.handle_input(AppInput::ResetFilters, 0, 24, 80);
    assert_eq!(app.current_port_keys().len(), 1);
    app.handle_input(AppInput::Escape, 0, 24, 80);
    assert_eq!(app.interaction.tab, AppTab::Storage);
}

#[test]
fn overview_p_uses_only_the_displayed_largest_artifact() {
    let mut app = AppController::new();
    app.startup();
    for item in [
        artifact(
            "/repo/large/node_modules",
            Some("/repo/large"),
            ByteCount::Exact(200),
            0,
        ),
        artifact(
            "/repo/small/node_modules",
            Some("/repo/small"),
            ByteCount::Exact(100),
            0,
        ),
    ] {
        app.handle_disk_event(DiskWorkerEvent::Artifact {
            generation: 1,
            artifact: item,
        });
    }
    app.handle_disk_event(DiskWorkerEvent::Completed {
        generation: 1,
        completion: DiskWorkerCompletion::Success,
    });
    app.handle_ports_result(
        1,
        PortsOutcome::Success {
            listeners: vec![listener(3000, Some("/repo/small"))],
        },
        T0,
    );

    app.handle_input(AppInput::JumpToPorts, 0, 24, 80);

    assert_eq!(app.interaction.tab, AppTab::Overview);
}

#[test]
fn overview_search_p_uses_the_selected_result_artifact() {
    let mut app = AppController::new();
    app.startup();
    for item in [
        artifact(
            "/repo/large-5173/node_modules",
            Some("/repo/large-5173"),
            ByteCount::Exact(200),
            0,
        ),
        artifact(
            "/repo/small-5173/node_modules",
            Some("/repo/small-5173"),
            ByteCount::Exact(100),
            0,
        ),
    ] {
        app.handle_disk_event(DiskWorkerEvent::Artifact {
            generation: 1,
            artifact: item,
        });
    }
    app.handle_disk_event(DiskWorkerEvent::Completed {
        generation: 1,
        completion: DiskWorkerCompletion::Success,
    });
    let related = listener(5173, Some("/repo/small-5173"));
    app.handle_ports_result(
        1,
        PortsOutcome::Success {
            listeners: vec![related.clone()],
        },
        T0,
    );
    app.interaction.search = "5173".to_string();
    app.handle_input(AppInput::MoveDown, 0, 24, 80);

    app.handle_input(AppInput::JumpToPorts, 0, 24, 80);

    assert_eq!(app.interaction.tab, AppTab::Ports);
    assert_eq!(app.interaction.selection_key, Some(listener_key(&related)));
}

#[test]
fn p_with_one_related_listener_selects_it_and_escape_restores_storage() {
    let related = listener(3000, Some("/repo/app"));
    let mut other = listener(4000, Some("/repo/other"));
    other.key.pid = 2;
    other.key.start_token = "other".to_string();
    let mut app = app_with_related_artifact(vec![related.clone(), other]);
    app.interaction.storage_kind_filters = vec![ArtifactKind::Dependencies];
    app.interaction.scroll = 2;
    app.interaction.search = "node_modules".to_string();

    app.handle_input(AppInput::JumpToPorts, 0, 24, 80);

    assert_eq!(app.interaction.tab, AppTab::Ports);
    assert_eq!(app.interaction.port_key_filter, None);
    assert_eq!(app.interaction.selection_key, Some(listener_key(&related)));
    assert_eq!(app.interaction.search, "");

    app.handle_input(AppInput::Escape, 0, 24, 80);

    assert_eq!(app.interaction.tab, AppTab::Storage);
    assert_eq!(
        app.interaction.selection_key,
        Some(artifact_key(std::path::Path::new("/repo/app/node_modules")))
    );
    assert_eq!(
        app.interaction.storage_kind_filters,
        vec![ArtifactKind::Dependencies]
    );
    assert_eq!(app.interaction.scroll, 2);
    assert_eq!(app.interaction.search, "node_modules");
}

#[test]
fn reverse_lookup_then_open_from_list_returns_to_list_first() {
    let mut app = app_with_related_artifact(vec![listener(3000, Some("/repo/app"))]);
    app.open_port(3000);
    for key in [
        AppInput::JumpToPorts,
        AppInput::ToggleProjects,
        AppInput::ToggleProjects,
        AppInput::Enter,
        AppInput::Escape,
    ] {
        app.handle_input(key, 0, 24, 80);
    }
    assert_eq!(app.interaction.storage_view, StorageView::Projects);
    assert!(app.interaction.selection_key.is_some());
}

#[test]
fn reverse_lookup_follows_detail_even_if_search_hides_row() {
    let mut app = app_with_related_artifact(vec![listener(3000, Some("/repo/app"))]);
    app.switch_tab(AppTab::Ports);
    app.handle_input(AppInput::Enter, 0, 24, 80);
    app.interaction.search = "not-matching".into();
    assert!(app.current_port_keys().is_empty());
    assert!(app.snapshot().related_project().is_some());
    app.handle_input(AppInput::JumpToPorts, 0, 24, 80);
    assert_eq!(app.interaction.tab, AppTab::Storage);
}

#[test]
fn reverse_lookup_restores_exact_listener_and_nested_project() {
    let target = listener(3000, Some("/repo/app"));
    let mut app = app_with_related_artifact(vec![target.clone(), listener(3001, Some("/other"))]);
    app.open_port(3001);
    assert!(app
        .handle_input(AppInput::JumpToPorts, 0, 24, 80)
        .is_empty());
    app.open_port(3000);
    app.interaction.search = "3000".into();
    app.handle_input(AppInput::Enter, 0, 24, 80);
    let original = app.interaction.clone();
    app.handle_input(AppInput::JumpToPorts, 0, 24, 80);
    assert_eq!(app.interaction.tab, AppTab::Storage);
    assert_eq!(app.current_storage_keys().len(), 1);
    assert_eq!(app.interaction.exact_port, None);
    app.interaction.search = "3000".into();
    app.handle_input(AppInput::Escape, 0, 24, 80);
    assert_eq!(app.interaction.tab, AppTab::Storage);
    assert!(app.interaction.search.is_empty());
    app.handle_input(AppInput::JumpToPorts, 0, 24, 80);
    assert_eq!(app.interaction.tab, AppTab::Ports);
    app.handle_input(AppInput::Escape, 0, 24, 80);
    assert!(matches!(
        app.interaction.storage_view,
        StorageView::Project { .. }
    ));
    app.handle_ports_result(
        app.runtime.ports_request,
        PortsOutcome::Success { listeners: vec![] },
        T0,
    );
    app.handle_input(AppInput::Escape, 0, 24, 80);
    assert_eq!(app.interaction.port_history.len(), 2);
    assert!(app
        .interaction
        .port_history
        .iter()
        .all(|event| event.contains("STOP PID 1")));
    assert_eq!(
        app.interaction,
        InteractionState {
            port_history: app.interaction.port_history.clone(),
            ..original
        }
    );
    assert_eq!(app.missing_listener, Some(target));
    assert!(app.selected_port_listener().is_none());
}

#[test]
fn p_with_multiple_related_listeners_filters_ports() {
    let first = listener(3000, Some("/repo/app"));
    let mut second = listener(3001, Some("/repo/app"));
    second.key.pid = 2;
    second.key.start_token = "second".to_string();
    let mut unrelated = listener(4000, Some("/repo/other"));
    unrelated.key.pid = 3;
    unrelated.key.start_token = "other".to_string();
    let mut app = app_with_related_artifact(vec![first.clone(), second.clone(), unrelated]);

    app.handle_input(AppInput::JumpToPorts, 0, 24, 80);

    assert_eq!(app.interaction.tab, AppTab::Ports);
    assert_eq!(
        app.interaction.port_key_filter,
        Some(vec![listener_key(&first), listener_key(&second)])
    );
}

#[test]
fn p_does_not_move_without_current_related_listeners() {
    let unrelated = listener(3000, Some("/repo/other"));
    let mut app = app_with_related_artifact(vec![unrelated]);
    app.handle_input(AppInput::JumpToPorts, 0, 24, 80);
    assert_eq!(app.interaction.tab, AppTab::Storage);

    let related = listener(3000, Some("/repo/app"));
    let mut app = app_with_related_artifact(vec![related]);
    app.runtime.ports_request = 2;
    app.handle_ports_result(2, PortsOutcome::Success { listeners: vec![] }, T0);
    app.handle_input(AppInput::JumpToPorts, 0, 24, 80);
    assert_eq!(app.interaction.tab, AppTab::Storage);
}

#[test]
fn p_does_not_move_from_stale_ports() {
    let related = listener(3000, Some("/repo/app"));
    let mut app = app_with_related_artifact(vec![related]);
    app.runtime.ports_request = 2;
    app.handle_ports_result(2, PortsOutcome::Failure { issues: Vec::new() }, T0);

    assert!(matches!(app.runtime.ports, Observation::Stale { .. }));
    app.handle_input(AppInput::JumpToPorts, 0, 24, 80);

    assert_eq!(app.interaction.tab, AppTab::Storage);
}

#[test]
fn missing_port_detail_scroll_includes_the_missing_notice() {
    let mut app = AppController::new();
    app.startup();
    let mut original = listener(3000, Some("/repo/app"));
    original.key.start_token = "original".to_string();
    app.interaction.tab = AppTab::Ports;
    app.handle_ports_result(
        1,
        PortsOutcome::Success {
            listeners: vec![original.clone()],
        },
        T0,
    );
    app.interaction.selection_key = Some(listener_key(&original));
    app.interaction.detail_key = Some(listener_key(&original));
    app.handle_ports_result(2, PortsOutcome::Success { listeners: vec![] }, T0);

    let with_notice = app.detail_max_scroll(5, 10);
    app.missing_listener = None;
    let without_notice = app.detail_max_scroll(5, 10);

    assert_eq!(with_notice, without_notice + 1);
}

fn app_with_searchable_artifact_and_port() -> AppController {
    let mut app = AppController::new();
    app.startup();
    app.handle_disk_event(DiskWorkerEvent::Artifact {
        generation: 1,
        artifact: artifact(
            "/repo/アプリ-5173/node_modules",
            Some("/repo/アプリ-5173"),
            ByteCount::Exact(100),
            0,
        ),
    });
    app.handle_disk_event(DiskWorkerEvent::Completed {
        generation: 1,
        completion: DiskWorkerCompletion::Success,
    });
    let mut related = listener(5173, Some("/repo/アプリ-5173"));
    related.process_name = Some("node".to_string());
    app.handle_ports_result(
        1,
        PortsOutcome::Success {
            listeners: vec![related],
        },
        T0,
    );
    app
}

#[test]
fn search_edit_commits_q_and_digits_and_escape_stages_are_distinct() {
    let mut app = AppController::new();
    app.handle_input(AppInput::StartSearch, 0, 24, 80);
    app.handle_input(AppInput::SearchChar('q'), 0, 24, 80);
    app.handle_input(AppInput::SearchChar('5'), 0, 24, 80);
    app.handle_input(AppInput::Enter, 0, 24, 80);
    assert_eq!(app.interaction.search, "q5");

    app.handle_input(AppInput::StartSearch, 0, 24, 80);
    app.handle_input(AppInput::SearchChar('x'), 0, 24, 80);
    app.handle_input(AppInput::Escape, 0, 24, 80);
    assert_eq!(app.interaction.search, "q5");
    assert!(!app.interaction.search_editing);

    app.handle_input(AppInput::Escape, 0, 24, 80);
    assert_eq!(app.interaction.search, "");
}

#[test]
fn overview_search_splits_storage_and_ports_and_opens_details() {
    let mut app = app_with_searchable_artifact_and_port();
    app.handle_input(AppInput::StartSearch, 0, 24, 80);
    for character in "5173".chars() {
        app.handle_input(AppInput::SearchChar(character), 0, 24, 80);
    }
    app.handle_input(AppInput::Enter, 0, 24, 80);

    let rows = overview_search_rows(&app.snapshot());
    assert_eq!(rows.len(), 2);
    assert!(matches!(rows[0], OverviewSearchRow::Artifact(_)));
    assert!(matches!(rows[1], OverviewSearchRow::Listener(_)));

    app.handle_input(AppInput::Enter, 0, 24, 80);
    assert_eq!(app.interaction.tab, AppTab::Storage);
    assert!(app.interaction.detail_key.is_some());

    let mut app = app_with_searchable_artifact_and_port();
    app.interaction.search = "5173".to_string();
    app.handle_input(AppInput::MoveDown, 0, 24, 80);
    app.handle_input(AppInput::Enter, 0, 24, 80);
    assert_eq!(app.interaction.tab, AppTab::Ports);
    assert!(app.interaction.detail_key.is_some());
}

#[test]
fn escape_from_overview_search_detail_returns_to_the_result_position() {
    let mut app = app_with_searchable_artifact_and_port();
    app.interaction.search = "5173".to_string();
    let rows = overview_search_rows(&app.snapshot());
    let artifact_row = rows[0].key().to_string();
    app.interaction.selection_key = Some(artifact_row.clone());
    app.interaction.scroll = 1;

    app.handle_input(AppInput::Enter, 0, 24, 80);
    assert_eq!(app.interaction.tab, AppTab::Storage);
    assert!(app.interaction.detail_key.is_some());

    app.handle_input(AppInput::Escape, 0, 24, 80);
    assert_eq!(app.interaction.tab, AppTab::Storage);
    app.handle_input(AppInput::Escape, 0, 24, 80);

    assert_eq!(app.interaction.tab, AppTab::Overview);
    assert_eq!(app.interaction.search, "5173");
    assert_eq!(app.interaction.selection_key, Some(artifact_row));
    assert_eq!(app.interaction.scroll, 1);
}

#[test]
fn nested_related_port_navigation_returns_through_each_parent_state() {
    let mut app = app_with_searchable_artifact_and_port();
    app.interaction.search = "5173".to_string();
    let rows = overview_search_rows(&app.snapshot());
    let artifact_row = rows[0].key().to_string();
    app.interaction.selection_key = Some(artifact_row.clone());

    app.handle_input(AppInput::Enter, 0, 24, 80);
    app.handle_input(AppInput::JumpToPorts, 0, 24, 80);
    assert_eq!(app.interaction.tab, AppTab::Ports);

    app.handle_input(AppInput::Escape, 0, 24, 80);
    assert_eq!(app.interaction.tab, AppTab::Storage);
    assert!(app.interaction.detail_key.is_some());
    app.handle_input(AppInput::Escape, 0, 24, 80);
    assert!(app.interaction.detail_key.is_none());
    app.handle_input(AppInput::Escape, 0, 24, 80);

    assert_eq!(app.interaction.tab, AppTab::Overview);
    assert_eq!(app.interaction.search, "5173");
    assert_eq!(app.interaction.selection_key, Some(artifact_row));
}

#[test]
fn escape_clears_search_made_inside_related_ports_before_returning() {
    let related = listener(3000, Some("/repo/app"));
    let mut app = app_with_related_artifact(vec![related]);
    app.handle_input(AppInput::JumpToPorts, 0, 24, 80);
    assert_eq!(app.interaction.tab, AppTab::Ports);

    app.handle_input(AppInput::StartSearch, 0, 24, 80);
    app.handle_input(AppInput::SearchChar('3'), 0, 24, 80);
    app.handle_input(AppInput::Enter, 0, 24, 80);
    assert_eq!(app.interaction.search, "3");

    app.handle_input(AppInput::Escape, 0, 24, 80);
    assert_eq!(app.interaction.tab, AppTab::Ports);
    assert_eq!(app.interaction.search, "");

    app.handle_input(AppInput::Escape, 0, 24, 80);
    assert_eq!(app.interaction.tab, AppTab::Storage);
}

#[test]
fn japanese_and_process_values_are_searchable() {
    let app = app_with_searchable_artifact_and_port();
    let snapshot = app.snapshot();
    let artifact = snapshot.artifacts.first().unwrap();
    let listener = snapshot.ports.value().unwrap().first().unwrap();

    assert!(artifact_matches_search(artifact, "アプリ"));
    assert!(artifact_matches_search(artifact, "node"));
    assert!(artifact_matches_search(artifact, "5173"));
    assert!(listener_matches_search(listener, "node"));
    assert!(listener_matches_search(listener, "5173"));
}

#[test]
fn enter_on_ports_opens_the_selected_listener_detail() {
    let mut app = AppController::new();
    app.startup();
    app.interaction.tab = AppTab::Ports;
    let listener = listener(3000, Some("/repo/app"));
    app.handle_ports_result(
        1,
        PortsOutcome::Success {
            listeners: vec![listener.clone()],
        },
        T0,
    );

    app.handle_input(AppInput::Enter, 0, 24, 80);

    assert_eq!(app.interaction.detail_key, Some(listener_key(&listener)));
    assert_eq!(app.interaction.selection_key, Some(listener_key(&listener)));
}

#[test]
fn vanished_selected_listener_stays_selected_instead_of_reused_pid() {
    let mut app = AppController::new();
    app.startup();
    let mut original = listener(3000, Some("/repo/app"));
    original.key.pid = 42;
    original.key.start_token = "original".to_string();
    app.interaction.tab = AppTab::Ports;
    app.handle_ports_result(
        1,
        PortsOutcome::Success {
            listeners: vec![original.clone()],
        },
        T0,
    );
    app.interaction.selection_key = Some(listener_key(&original));

    let mut reused = original.clone();
    reused.key.start_token = "reused".to_string();
    app.handle_ports_result(
        2,
        PortsOutcome::Success {
            listeners: vec![reused],
        },
        T0,
    );

    assert_eq!(app.interaction.selection_key, Some(listener_key(&original)));
    let snapshot = app.snapshot();
    assert_eq!(
        snapshot.missing_listener.as_ref().map(listener_key),
        Some(listener_key(&original))
    );
}

#[test]
fn enter_does_not_replace_a_missing_selection_with_another_artifact() {
    let mut app = AppController::new();
    app.startup();
    app.handle_disk_event(DiskWorkerEvent::Artifact {
        generation: 1,
        artifact: artifact("/repo/app/node_modules", None, ByteCount::Exact(100), 0),
    });
    app.interaction.tab = AppTab::Storage;
    app.interaction.selection_key = Some("ffff".to_string());

    app.handle_input(AppInput::Enter, 0, 24, 80);

    assert_eq!(app.interaction.detail_key, None);
}

fn add_artifacts_and_complete(app: &mut AppController, artifacts: Vec<Artifact>) {
    for artifact in artifacts {
        app.handle_disk_event(DiskWorkerEvent::Artifact {
            generation: 1,
            artifact,
        });
    }
    app.handle_disk_event(DiskWorkerEvent::Completed {
        generation: 1,
        completion: DiskWorkerCompletion::Success,
    });
}

fn sorted_paths(app: &AppController) -> Vec<String> {
    app.snapshot()
        .artifacts
        .iter()
        .map(|item| item.artifact.path.display().to_string())
        .collect()
}

#[test]
fn measuring_appends_rows_and_completion_sorts_ties_and_missing_values_last() {
    let mut app = AppController::new();
    app.startup();
    let mut first = artifact("/repo/z", None, ByteCount::Exact(10), 100);
    first.kind = ArtifactKind::BuildOutput;
    let mut second = artifact("/repo/a", None, ByteCount::Exact(10), 50);
    second.kind = ArtifactKind::BuildOutput;
    let mut third = artifact("/repo/m", None, ByteCount::Unknown, 10);
    third.kind = ArtifactKind::BuildOutput;
    third.latest_modified = Measurement::unknown();
    for artifact in [first.clone(), second.clone(), third.clone()] {
        app.handle_disk_event(DiskWorkerEvent::Artifact {
            generation: 1,
            artifact,
        });
    }

    assert_eq!(sorted_paths(&app), vec!["/repo/z", "/repo/a", "/repo/m"]);
    let selected = artifact_key(&first.path);
    app.interaction.tab = AppTab::Storage;
    app.interaction.selection_key = Some(selected.clone());

    app.handle_disk_event(DiskWorkerEvent::Completed {
        generation: 1,
        completion: DiskWorkerCompletion::Success,
    });

    assert_eq!(sorted_paths(&app), vec!["/repo/a", "/repo/z", "/repo/m"]);
    assert_eq!(app.interaction.selection_key, Some(selected));
    assert_eq!(app.interaction.scroll, 1);

    app.handle_input(AppInput::CycleSort, 0, 24, 80);
    assert_eq!(app.interaction.storage_sort, StorageSort::Oldest);
    assert_eq!(sorted_paths(&app), vec!["/repo/z", "/repo/a", "/repo/m"]);

    app.handle_input(AppInput::CycleSort, 0, 24, 80);
    assert_eq!(app.interaction.storage_sort, StorageSort::Path);
    assert_eq!(sorted_paths(&app), vec!["/repo/a", "/repo/m", "/repo/z"]);
}

#[test]
fn storage_filters_or_within_a_group_and_and_across_groups_and_search() {
    let mut app = AppController::new();
    app.startup();
    let mut large_dependency = artifact(
        "/repo/app/node_modules",
        None,
        ByteCount::Exact(LARGE_THRESHOLD_BYTES),
        0,
    );
    large_dependency.kind = ArtifactKind::Dependencies;
    let mut old_build = artifact(
        "/repo/app/target",
        None,
        ByteCount::Exact(10),
        OLD_THRESHOLD_SECONDS,
    );
    old_build.kind = ArtifactKind::BuildOutput;
    let mut plain_cache = artifact("/repo/cache", None, ByteCount::Exact(10), 0);
    plain_cache.kind = ArtifactKind::ToolCache;
    add_artifacts_and_complete(
        &mut app,
        vec![
            large_dependency.clone(),
            old_build.clone(),
            plain_cache.clone(),
        ],
    );
    app.interaction.tab = AppTab::Storage;

    app.interaction.storage_kind_filters =
        vec![ArtifactKind::Dependencies, ArtifactKind::BuildOutput];
    assert_eq!(
        app.current_storage_keys(),
        vec![
            artifact_key(&large_dependency.path),
            artifact_key(&old_build.path)
        ]
    );

    app.interaction.storage_state_filters = vec![StorageStateFilter::Large];
    assert_eq!(
        app.current_storage_keys(),
        vec![artifact_key(&large_dependency.path)]
    );

    app.interaction.storage_state_filters =
        vec![StorageStateFilter::Large, StorageStateFilter::Old];
    assert_eq!(
        app.current_storage_keys(),
        vec![
            artifact_key(&large_dependency.path),
            artifact_key(&old_build.path)
        ]
    );

    app.interaction.search = "target".to_string();
    assert_eq!(
        app.current_storage_keys(),
        vec![artifact_key(&old_build.path)]
    );
}

#[test]
fn reset_restores_all_listeners_after_an_empty_exact_port_lookup() {
    let mut app = AppController::new();
    app.open_port(3000);
    app.startup();
    app.handle_ports_result(
        app.runtime.ports_request,
        PortsOutcome::Success {
            listeners: vec![listener(13000, None)],
        },
        T0,
    );
    assert!(app.current_port_keys().is_empty());
    assert!(matches!(
        app.handle_input(AppInput::ResetFilters, 0, 24, 80)
            .as_slice(),
        [AppAction::Render(_)]
    ));
    assert_eq!(app.current_port_keys().len(), 1);
}

#[test]
fn exact_port_filters_navigation_across_refreshes_until_escape() {
    let mut app = AppController::new();
    app.open_port(3000);
    app.startup();
    let mut other = listener(13000, None);
    other.key.pid = 3000;
    let mut initial = listener(3000, None);
    initial.key.pid = 12;
    for pid in [12, 34] {
        let mut target = listener(3000, None);
        target.key.pid = pid;
        app.handle_ports_result(
            app.runtime.ports_request,
            PortsOutcome::Success {
                listeners: vec![other.clone(), target.clone()],
            },
            T0,
        );
        assert_eq!(app.interaction.selection_key, Some(listener_key(&initial)));
        let mut expected = vec![listener_key(&target)];
        if pid != initial.key.pid {
            expected.push(listener_key(&initial));
            assert_eq!(app.missing_listener.as_ref(), Some(&initial));
            assert!(app.selected_port_listener().is_none());
        }
        assert_eq!(app.current_port_keys(), expected);
    }
    app.handle_input(AppInput::Escape, 0, 24, 80);
    assert_eq!(app.current_port_keys().len(), 2);
}
