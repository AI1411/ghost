use super::*;

#[test]
fn selected_only_preserves_context_and_delegates_to_cancel_first_review() {
    let mut app = AppController::new();
    app.startup();
    add_artifacts_and_complete(
        &mut app,
        (0..3)
            .map(|n| {
                artifact(
                    &format!("/repo/{n}/node_modules"),
                    None,
                    ByteCount::Exact(10 + n),
                    0,
                )
            })
            .collect(),
    );
    app.switch_tab(AppTab::Storage);
    for _ in 0..3 {
        app.handle_input(AppInput::ToggleCleanupSelection, 0, 24, 80);
        app.handle_input(AppInput::MoveDown, 0, 24, 80);
    }
    app.interaction.search = "/repo/0".into();
    app.interaction.storage_sort = StorageSort::Path;
    app.interaction
        .storage_kind_filters
        .push(ArtifactKind::Dependencies);
    let mut expected = app.interaction.clone();
    app.handle_input(AppInput::ShowSelected, 0, 24, 80);
    app.handle_input(AppInput::MoveDown, 0, 24, 80);
    app.handle_input(AppInput::ToggleCleanupSelection, 0, 24, 80);
    expected.cleanup_selections.remove(1);
    app.handle_input(AppInput::OpenCleanupReview, 0, 24, 80);
    assert_eq!(
        app.interaction.cleanup_review.as_ref().unwrap().focus,
        CleanupReviewFocus::Cancel
    );
    app.handle_input(AppInput::Escape, 0, 24, 80);
    app.handle_input(AppInput::Escape, 0, 24, 80);
    assert_eq!(app.interaction, expected);
    app.handle_input(AppInput::ShowSelected, 0, 24, 80);
    for _ in 0..3 {
        app.handle_input(AppInput::ToggleCleanupSelection, 0, 24, 80);
    }
    assert!(app.interaction.cleanup_selections.is_empty());
    assert!(app
        .handle_input(AppInput::OpenCleanupReview, 0, 24, 80)
        .is_empty());
    app.handle_input(AppInput::Escape, 0, 24, 80);
    assert_eq!(app.interaction.selected_cursor, None);
}

#[test]
fn cleanup_selection_defaults_empty_toggles_by_path_and_keeps_basis() {
    let mut app = AppController::new();
    app.startup();
    app.set_observed_at(T0);
    let dependency = artifact(
        "/repo/app/node_modules",
        Some("/repo/app"),
        ByteCount::Exact(100),
        0,
    );
    let mut cache = artifact("/repo/cache", None, ByteCount::Exact(200), 0);
    cache.kind = ArtifactKind::ToolCache;
    cache.detection_reason = DetectionReason::KnownToolCache;
    add_artifacts_and_complete(&mut app, vec![dependency.clone(), cache]);
    app.interaction.tab = AppTab::Storage;

    assert!(app.interaction.cleanup_selections.is_empty());
    // The larger cache is the initial row and must not be selectable.
    app.handle_input(AppInput::ToggleCleanupSelection, 0, 24, 80);
    assert!(app.interaction.cleanup_selections.is_empty());

    app.handle_input(AppInput::MoveDown, 0, 24, 80);
    assert_eq!(
        app.interaction.selection_key,
        Some(artifact_key(&dependency.path))
    );
    app.handle_input(AppInput::ToggleCleanupSelection, 0, 24, 80);
    assert_eq!(app.interaction.cleanup_selections.len(), 1);
    let selection = &app.interaction.cleanup_selections[0];
    assert_eq!(selection.path, dependency.path);
    assert_eq!(
        selection.parent,
        dependency.path.parent().map(Path::to_path_buf)
    );
    assert_eq!(selection.kind, ArtifactKind::Dependencies);
    assert_eq!(
        selection.detection_reason,
        DetectionReason::NodeModulesWithPackageJson
    );
    assert_eq!(selection.project_boundary, dependency.project_boundary);
    assert_eq!(selection.size_at_selection, dependency.size);
    assert_eq!(selection.selected_at, T0);

    app.interaction.storage_kind_filters = vec![ArtifactKind::BuildOutput];
    app.handle_input(AppInput::CycleSort, 0, 24, 80);
    assert_eq!(app.interaction.cleanup_selections.len(), 1);
    assert_eq!(app.interaction.cleanup_selections[0].path, dependency.path);

    app.interaction.storage_kind_filters.clear();
    app.interaction.selection_key = Some(artifact_key(&dependency.path));
    app.handle_input(AppInput::ToggleCleanupSelection, 0, 24, 80);
    assert!(app.interaction.cleanup_selections.is_empty());
}

#[test]
fn successful_rescan_drops_cleanup_selections_whose_targets_are_gone() {
    let mut app = AppController::new();
    app.startup();
    let dependency = artifact("/repo/app/node_modules", None, ByteCount::Exact(100), 0);
    add_artifacts_and_complete(&mut app, vec![dependency]);
    app.interaction.tab = AppTab::Storage;
    app.handle_input(AppInput::ToggleCleanupSelection, 0, 24, 80);
    assert_eq!(app.interaction.cleanup_selections.len(), 1);

    app.handle_input(AppInput::Rescan, 1, 24, 80);
    app.handle_disk_event(DiskWorkerEvent::Completed {
        generation: 2,
        completion: DiskWorkerCompletion::Success,
    });

    assert!(app.interaction.cleanup_selections.is_empty());
}

#[test]
fn rescan_refreshes_selected_cleanup_measurements_before_confirmation() {
    let fixture = cleanup_fixture(ByteCount::Exact(100));
    let mut app = cleanup_app(
        &fixture,
        PortsOutcome::Success {
            listeners: Vec::new(),
        },
    );
    assert_eq!(
        app.interaction.cleanup_selections[0].size_at_selection,
        ByteCount::Exact(100)
    );

    app.handle_input(AppInput::Rescan, 1, 24, 80);
    let generation = app.runtime.disk_generation;
    let mut measured = fixture.artifact.clone();
    measured.size = ByteCount::Exact(200);
    app.handle_disk_event(DiskWorkerEvent::Artifact {
        generation,
        artifact: measured,
    });
    app.handle_disk_event(DiskWorkerEvent::Completed {
        generation,
        completion: DiskWorkerCompletion::Success,
    });

    assert_eq!(
        app.interaction.cleanup_selections[0].size_at_selection,
        ByteCount::Exact(200)
    );
}

#[test]
fn partial_rescan_keeps_cleanup_selections_until_their_state_is_known() {
    let mut app = AppController::new();
    app.startup();
    let dependency = artifact("/repo/app/node_modules", None, ByteCount::Exact(100), 0);
    add_artifacts_and_complete(&mut app, vec![dependency]);
    app.interaction.tab = AppTab::Storage;
    app.handle_input(AppInput::ToggleCleanupSelection, 0, 24, 80);

    app.handle_input(AppInput::Rescan, 1, 24, 80);
    app.handle_disk_event(DiskWorkerEvent::Completed {
        generation: 2,
        completion: DiskWorkerCompletion::Partial { issues: Vec::new() },
    });

    assert_eq!(app.interaction.cleanup_selections.len(), 1);
}

#[test]
fn cleanup_selection_rejects_project_source_and_cache_rows() {
    let mut app = AppController::new();
    app.startup();
    let project = artifact("/repo/project", None, ByteCount::Exact(100), 0);
    let source = artifact("/repo/project/src", None, ByteCount::Exact(100), 0);
    let mut cache = artifact("/repo/cache", None, ByteCount::Exact(50), 0);
    cache.kind = ArtifactKind::ToolCache;
    cache.detection_reason = DetectionReason::KnownToolCache;
    add_artifacts_and_complete(&mut app, vec![project.clone(), source.clone(), cache]);
    app.interaction.tab = AppTab::Storage;

    for artifact in [project, source] {
        app.interaction.selection_key = Some(artifact_key(&artifact.path));
        app.handle_input(AppInput::ToggleCleanupSelection, 0, 24, 80);
    }

    assert!(app.interaction.cleanup_selections.is_empty());
}

struct CleanupFixture {
    _temp: tempfile::TempDir,
    project: PathBuf,
    target: PathBuf,
    artifact: Artifact,
}

fn cleanup_fixture(size: ByteCount) -> CleanupFixture {
    let temp = tempfile::TempDir::new().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let project = root.join("project");
    let target = project.join("node_modules");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(project.join("package.json"), "{}").unwrap();
    std::fs::write(target.join("index.js"), "x").unwrap();
    let artifact = Artifact {
        path: target.clone(),
        kind: ArtifactKind::Dependencies,
        detection_reason: DetectionReason::NodeModulesWithPackageJson,
        size,
        latest_modified: Measurement::complete(T0),
        directories: Default::default(),
        shared_files: false,
        cleanup_protected: false,
        project_boundary: Some(project.clone()),
    };
    CleanupFixture {
        _temp: temp,
        project,
        target,
        artifact,
    }
}

fn select_cleanup_target(app: &mut AppController, artifact: &Artifact) {
    app.interaction.selection_key = Some(artifact_key(&artifact.path));
    app.handle_input(AppInput::ToggleCleanupSelection, 0, 24, 80);
}

fn fake_cleanup_executor(
    report: &CleanupVerificationReport,
    _mount_table: Option<&MountTable>,
    executed_at: SystemTime,
) -> CleanupExecutionReport {
    use crate::cleanup::{CleanupDecision, CleanupItemExecution};

    CleanupExecutionReport {
        executed_at,
        items: report
            .items
            .iter()
            .map(|item| {
                let status = match &item.decision {
                    CleanupDecision::Candidate => CleanupExecutionStatus::Moved {
                        destination: item.selection.path.with_file_name("trashed"),
                    },
                    CleanupDecision::Hold(reason) => CleanupExecutionStatus::Held(reason.clone()),
                };
                CleanupItemExecution {
                    selection: item.selection.clone(),
                    status,
                }
            })
            .collect(),
    }
}

static UNKNOWN_OUTCOME_EXECUTIONS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

fn outcome_cleanup_executor(
    report: &CleanupVerificationReport,
    _mount_table: Option<&MountTable>,
    executed_at: SystemTime,
) -> CleanupExecutionReport {
    use crate::cleanup::{CleanupDecision, CleanupItemExecution};

    CleanupExecutionReport {
        executed_at,
        items: report
            .items
            .iter()
            .map(|item| {
                let status = match &item.decision {
                    CleanupDecision::Hold(reason) => CleanupExecutionStatus::Held(reason.clone()),
                    CleanupDecision::Candidate => match item.selection.size_at_selection {
                        ByteCount::Exact(200) => {
                            UNKNOWN_OUTCOME_EXECUTIONS
                                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            CleanupExecutionStatus::Unknown {
                                reason: "test unknown outcome".to_string(),
                            }
                        }
                        ByteCount::Exact(300) => CleanupExecutionStatus::Failed {
                            reason: "test failed outcome".to_string(),
                        },
                        _ => CleanupExecutionStatus::Moved {
                            destination: item.selection.path.with_file_name("trashed"),
                        },
                    },
                };
                CleanupItemExecution {
                    selection: item.selection.clone(),
                    status,
                }
            })
            .collect(),
    }
}

fn cleanup_outcome_app(artifacts: Vec<Artifact>) -> AppController {
    let mut app = AppController::new();
    app.startup();
    app.set_observed_at(T0);
    app.set_mount_table(Some(test_mount_table()));
    app.set_cleanup_executor(outcome_cleanup_executor);
    add_artifacts_and_complete(&mut app, artifacts.clone());
    app.handle_ports_result(
        1,
        PortsOutcome::Success {
            listeners: Vec::new(),
        },
        T0,
    );
    app.interaction.tab = AppTab::Storage;
    for artifact in artifacts {
        app.interaction.selection_key = Some(artifact_key(&artifact.path));
        app.handle_input(AppInput::ToggleCleanupSelection, 0, 24, 80);
    }
    app
}

fn cleanup_app(fixture: &CleanupFixture, ports: PortsOutcome) -> AppController {
    let mut app = AppController::new();
    app.startup();
    app.set_observed_at(T0);
    app.set_mount_table(Some(test_mount_table()));
    app.set_cleanup_executor(fake_cleanup_executor);
    add_artifacts_and_complete(&mut app, vec![fixture.artifact.clone()]);
    app.handle_ports_result(1, ports, T0);
    app.interaction.tab = AppTab::Storage;
    select_cleanup_target(&mut app, &fixture.artifact);
    app
}

#[test]
fn cleanup_review_starts_on_cancel_and_confirm_executes_moves() {
    let fixture = cleanup_fixture(ByteCount::Exact(100));
    let mut app = cleanup_app(
        &fixture,
        PortsOutcome::Success {
            listeners: Vec::new(),
        },
    );

    app.handle_input(AppInput::OpenCleanupReview, 0, 24, 80);
    let review = app.interaction.cleanup_review.as_ref().unwrap();
    assert_eq!(review.focus, CleanupReviewFocus::Cancel);
    assert_eq!(review.report.movable_count(), 1);
    assert!(!app.snapshot().cleanup_review_stale);

    app.handle_input(AppInput::Enter, 0, 24, 80);
    assert!(app.interaction.cleanup_review.is_none());
    assert!(app.cleanup_execution().is_none());

    app.handle_input(AppInput::OpenCleanupReview, 0, 24, 80);
    app.handle_input(AppInput::MoveRight, 0, 24, 80);
    let actions = app.handle_input(AppInput::Enter, 0, 24, 80);

    assert!(actions
        .iter()
        .any(|action| matches!(action, AppAction::StartDiskScan { .. })));
    assert!(actions
        .iter()
        .any(|action| matches!(action, AppAction::StartPortsScan { .. })));
    let review = app.interaction.cleanup_review.as_ref().unwrap();
    assert!(review.execution.is_some());
    let execution = app.cleanup_execution().unwrap();
    assert_eq!(execution.moved_count(), 1);
    assert!(app.interaction.cleanup_selections.is_empty());

    app.handle_input(AppInput::Enter, 0, 24, 80);
    assert!(app.interaction.cleanup_review.is_none());
}

#[test]
fn cleanup_review_cannot_confirm_when_every_target_is_on_hold() {
    let fixture = cleanup_fixture(ByteCount::Exact(100));
    let mut app = AppController::new();
    app.startup();
    app.set_observed_at(T0);
    app.set_mount_table(Some(test_mount_table()));
    add_artifacts_and_complete(&mut app, vec![fixture.artifact.clone()]);
    app.interaction.tab = AppTab::Storage;
    select_cleanup_target(&mut app, &fixture.artifact);

    app.handle_input(AppInput::OpenCleanupReview, 0, 24, 80);
    assert_eq!(
        app.interaction
            .cleanup_review
            .as_ref()
            .unwrap()
            .report
            .movable_count(),
        0
    );
    let lines = crate::ui::cleanup_review_text_lines(&app.snapshot(), 80).join("\n");
    assert!(lines.contains("Move unavailable - all selected items are on hold"));

    app.handle_input(AppInput::MoveRight, 0, 24, 80);
    app.handle_input(AppInput::Enter, 0, 24, 80);

    assert!(app.interaction.cleanup_review.is_some());
    assert!(app.cleanup_execution().is_none());
}

#[test]
fn cleanup_review_invalidates_confirmation_when_the_target_changes() {
    let fixture = cleanup_fixture(ByteCount::Exact(100));
    let mut app = cleanup_app(
        &fixture,
        PortsOutcome::Success {
            listeners: Vec::new(),
        },
    );
    app.handle_input(AppInput::OpenCleanupReview, 0, 24, 80);
    assert!(!app.snapshot().cleanup_review_stale);

    std::fs::remove_dir_all(&fixture.target).unwrap();

    assert!(app.snapshot().cleanup_review_stale);
    let lines = crate::ui::cleanup_review_text_lines(&app.snapshot(), 80).join("\n");
    assert!(lines.contains("confirmation is stale"));
    app.handle_input(AppInput::MoveRight, 0, 24, 80);
    app.handle_input(AppInput::Enter, 0, 24, 80);
    assert!(app.interaction.cleanup_review.is_some());
    assert!(app.cleanup_execution().is_none());

    app.handle_input(AppInput::OpenCleanupReview, 0, 24, 80);
    let review = app.interaction.cleanup_review.as_ref().unwrap();
    assert_eq!(review.focus, CleanupReviewFocus::Cancel);
    assert_eq!(review.report.movable_count(), 0);
    assert!(!app.snapshot().cleanup_review_stale);
}

#[test]
fn cleanup_review_shows_the_hold_and_move_example_without_free_space_guarantee() {
    const GIB: u64 = 1024 * 1024 * 1024;
    let live = cleanup_fixture(ByteCount::Exact(72 * GIB / 10));
    let movable = cleanup_fixture(ByteCount::Exact(41 * GIB / 10));
    let mut app = AppController::new();
    app.startup();
    app.set_observed_at(T0);
    app.set_mount_table(Some(test_mount_table()));
    add_artifacts_and_complete(
        &mut app,
        vec![live.artifact.clone(), movable.artifact.clone()],
    );
    let mut live_listener = listener(5173, None);
    live_listener.project_boundary = Some(live.project.clone());
    app.handle_ports_result(
        1,
        PortsOutcome::Success {
            listeners: vec![live_listener],
        },
        T0,
    );
    app.interaction.tab = AppTab::Storage;
    select_cleanup_target(&mut app, &live.artifact);
    select_cleanup_target(&mut app, &movable.artifact);

    app.handle_input(AppInput::OpenCleanupReview, 0, 24, 80);
    let text = crate::ui::cleanup_review_text_lines(&app.snapshot(), 104).join("\n");

    assert!(text.contains("2 selected - 1 movable - 1 on hold"));
    assert!(text.contains("4.1 GiB will move to Trash"));
    assert!(text.contains("Free space may stay the same until Trash is emptied"));
    assert!(text.contains(&format!("MOVE {}", movable.target.display())));
    assert!(text.contains(&format!("HOLD {}", live.target.display())));
    assert!(text.contains("4.1 GiB"));
    assert!(text.contains("7.2 GiB"));
    assert!(text.contains("A new listener was detected after selection"));
}

#[test]
fn changing_filters_keeps_a_matching_selection_visible() {
    let mut app = AppController::new();
    app.startup();
    let mut first = artifact("/repo/app/target", None, ByteCount::Exact(200), 0);
    first.kind = ArtifactKind::BuildOutput;
    let dependency = artifact("/repo/app/node_modules", None, ByteCount::Exact(100), 0);
    add_artifacts_and_complete(&mut app, vec![first, dependency.clone()]);
    app.interaction.tab = AppTab::Storage;
    app.interaction.storage_kind_filters =
        vec![ArtifactKind::Dependencies, ArtifactKind::BuildOutput];
    app.interaction.selection_key = Some(artifact_key(&dependency.path));
    app.interaction.scroll = 1;

    app.handle_input(AppInput::ToggleFilterMode, 0, 24, 80);
    app.handle_input(AppInput::SearchChar('2'), 0, 24, 80);

    assert_eq!(
        app.interaction.storage_kind_filters,
        vec![ArtifactKind::Dependencies]
    );
    assert_eq!(app.interaction.scroll, 0);
}

#[test]
fn storage_detail_does_not_open_the_hidden_filter_modal() {
    let mut app = AppController::new();
    app.interaction.tab = AppTab::Storage;
    app.interaction.detail_key = Some("detail".to_string());

    let actions = app.handle_input(AppInput::ToggleFilterMode, 0, 24, 80);

    assert!(actions.is_empty());
    assert!(!app.interaction.filter_modal);
}

#[test]
fn filter_modal_toggles_multiple_conditions_without_losing_selection_key() {
    let mut app = AppController::new();
    app.startup();
    let first = artifact("/repo/app/node_modules", None, ByteCount::Exact(100), 0);
    let mut second = artifact("/repo/app/target", None, ByteCount::Exact(200), 0);
    second.kind = ArtifactKind::BuildOutput;
    add_artifacts_and_complete(&mut app, vec![first.clone(), second]);
    app.interaction.tab = AppTab::Storage;
    app.interaction.selection_key = Some(artifact_key(&first.path));

    app.handle_input(AppInput::ToggleFilterMode, 0, 24, 80);
    assert!(app.interaction.filter_modal);
    app.handle_input(AppInput::SearchChar('1'), 0, 24, 80);
    assert_eq!(
        app.interaction.storage_kind_filters,
        vec![ArtifactKind::Dependencies]
    );
    assert_eq!(
        app.interaction.selection_key,
        Some(artifact_key(&first.path))
    );
    app.handle_input(AppInput::SearchChar('1'), 0, 24, 80);
    assert!(app.interaction.storage_kind_filters.is_empty());
    app.handle_input(AppInput::Enter, 0, 24, 80);
    assert!(!app.interaction.filter_modal);
}

#[test]
fn ports_selection_scrolls_when_it_reaches_the_last_visible_row() {
    let mut app = AppController::new();
    app.startup();
    let listeners = (0..40)
        .map(|index| {
            let mut item = listener(3000 + index, None);
            item.key.pid = index as u32 + 1;
            item.key.start_token = format!("start-{index}");
            item
        })
        .collect();
    app.handle_ports_result(1, PortsOutcome::Success { listeners }, T0);
    app.interaction.tab = AppTab::Ports;
    app.interaction.selection_key = app.current_port_keys().first().cloned();

    let page = ports_list_capacity(24);
    app.handle_input(AppInput::PageDown, 0, 24, 80);
    assert_eq!(
        app.interaction.selection_key,
        app.current_port_keys().get(page).cloned()
    );
    assert_eq!(app.interaction.scroll, page);
    app.interaction.selection_key = app.current_port_keys().first().cloned();
    app.interaction.scroll = 0;

    for _ in 0..page {
        app.handle_input(AppInput::MoveDown, 0, 24, 80);
    }

    assert_eq!(app.interaction.scroll, 1);

    app.handle_input(AppInput::PageDown, 0, 24, 80);
    assert_eq!(
        app.interaction.selection_key,
        app.current_port_keys().get(page * 2).cloned()
    );
    assert_eq!(app.interaction.scroll, page * 2);
}

#[test]
fn port_sorts_are_deterministic_and_keep_missing_values_last() {
    let mut newest = listener(9000, None);
    newest.key.pid = 3;
    newest.key.start_token = "c".to_string();
    newest.started_at = Measurement::complete(T0 + Duration::from_secs(100));
    let mut oldest = listener(1000, None);
    oldest.key.pid = 2;
    oldest.key.start_token = "b".to_string();
    oldest.started_at = Measurement::complete(T0);
    let mut unknown = listener(5000, None);
    unknown.key.pid = 1;
    unknown.key.start_token = "a".to_string();
    unknown.started_at = Measurement::unknown();

    for input in [
        vec![newest.clone(), unknown.clone(), oldest.clone()],
        vec![oldest.clone(), newest.clone(), unknown.clone()],
    ] {
        let mut uptime = input.clone();
        sort_listeners(&mut uptime, PortSort::UptimeDescending);
        assert_eq!(
            uptime.iter().map(|item| item.key.port).collect::<Vec<_>>(),
            vec![1000, 9000, 5000]
        );

        let mut pid = input.clone();
        sort_listeners(&mut pid, PortSort::PidAscending);
        assert_eq!(
            pid.iter().map(|item| item.key.pid).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );

        let mut port = input;
        sort_listeners(&mut port, PortSort::PortAscending);
        assert_eq!(
            port.iter().map(|item| item.key.port).collect::<Vec<_>>(),
            vec![1000, 5000, 9000]
        );
    }
}

#[test]
fn overlay_scrolling_stops_at_the_end() {
    let mut app = AppController::new();
    app.handle_input(AppInput::ShowHelp, 0, 24, 80);
    for _ in 0..100 {
        app.handle_input(AppInput::MoveDown, 0, 24, 80);
    }
    let max_scroll = app.overlay_max_scroll(24, 80);
    assert_eq!(app.interaction.overlay_scroll, max_scroll);
}

#[test]
fn direct_tab_keys_open_unfiltered_lists() {
    let mut app = AppController::new();
    app.interaction.tab = AppTab::Storage;
    app.interaction.storage_kind_filters = vec![ArtifactKind::Dependencies];
    app.interaction.search = "node".to_string();
    app.interaction.detail_key = Some("detail".to_string());

    app.handle_input(AppInput::OpenTab(AppTab::Ports), 0, 24, 80);

    assert_eq!(app.interaction.tab, AppTab::Ports);
    assert!(app.interaction.storage_kind_filters.is_empty());
    assert_eq!(app.interaction.detail_key, None);
    assert_eq!(app.interaction.search, "node".to_string());
}

#[test]
fn resize_redraws_without_changing_selection_or_filters() {
    let mut app = AppController::new();
    app.interaction.tab = AppTab::Storage;
    app.interaction.selection_key = Some("selected".to_string());
    app.interaction.storage_kind_filters = vec![ArtifactKind::Dependencies];

    let actions = app.handle_input(AppInput::Resize, 0, 18, 60);

    assert!(matches!(actions.first(), Some(AppAction::Render(_))));
    assert_eq!(app.interaction.selection_key, Some("selected".to_string()));
    assert_eq!(
        app.interaction.storage_kind_filters,
        vec![ArtifactKind::Dependencies]
    );
}

#[test]
fn resize_keeps_a_selected_port_visible() {
    let mut app = AppController::new();
    app.startup();
    let listeners = (0..20)
        .map(|index| {
            let mut item = listener(3000 + index, None);
            item.key.pid = index as u32 + 1;
            item.key.start_token = format!("start-{index}");
            item
        })
        .collect();
    app.handle_ports_result(1, PortsOutcome::Success { listeners }, T0);
    app.interaction.tab = AppTab::Ports;
    let keys = app.current_port_keys();
    app.interaction.selection_key = keys.get(15).cloned();
    app.interaction.scroll = 0;

    app.handle_input(AppInput::Resize, 0, 10, 60);

    assert_eq!(app.interaction.scroll, 15);
}

#[test]
fn diagnostics_and_help_close_back_to_the_previous_screen_state() {
    let mut app = AppController::new();
    app.interaction.tab = AppTab::Storage;
    app.interaction.selection_key = Some("selected".to_string());
    app.interaction.scroll = 3;

    app.handle_input(AppInput::ShowDiagnostics, 0, 24, 80);
    assert!(app.interaction.diagnostics_open);
    app.handle_input(AppInput::Escape, 0, 24, 80);
    assert!(!app.interaction.diagnostics_open);
    assert_eq!(app.interaction.tab, AppTab::Storage);
    assert_eq!(app.interaction.selection_key, Some("selected".to_string()));
    assert_eq!(app.interaction.scroll, 3);

    app.handle_input(AppInput::ShowHelp, 0, 24, 80);
    assert!(app.interaction.help_open);
    app.handle_input(AppInput::Escape, 0, 24, 80);
    assert!(!app.interaction.help_open);
}

#[test]
fn disk_partial_does_not_change_ports_state() {
    let mut app = AppController::new();
    app.startup();
    app.handle_ports_result(
        1,
        PortsOutcome::Success {
            listeners: vec![listener(8080, None)],
        },
        T0,
    );
    let before = app.runtime.ports.clone();
    app.handle_disk_event(DiskWorkerEvent::Completed {
        generation: 1,
        completion: DiskWorkerCompletion::Partial {
            issues: vec![IssueDetail {
                source: IssueSource::Storage,
                operation: "test".to_string(),
                subject: IssueSubject::System("test"),
                cause: IssueCause::PermissionDenied,
                impact: "missing data".to_string(),
            }],
        },
    });

    assert_eq!(app.runtime.ports, before);
}

#[test]
fn cleanup_result_keeps_unknown_selected_for_fresh_confirmation_without_repeating_success() {
    let moved = cleanup_fixture(ByteCount::Exact(100));
    let unknown = cleanup_fixture(ByteCount::Exact(200));
    let failed = cleanup_fixture(ByteCount::Exact(300));
    let held = cleanup_fixture(ByteCount::Exact(400));
    let mut app = cleanup_outcome_app(vec![
        moved.artifact.clone(),
        unknown.artifact.clone(),
        failed.artifact.clone(),
        held.artifact.clone(),
    ]);
    for selection in &mut app.interaction.cleanup_selections {
        if selection.path == held.artifact.path {
            selection.artifact_identity = None;
        }
    }
    let before = UNKNOWN_OUTCOME_EXECUTIONS.load(std::sync::atomic::Ordering::SeqCst);

    app.handle_input(AppInput::OpenCleanupReview, 0, 24, 80);
    app.handle_input(AppInput::MoveRight, 0, 24, 80);
    app.handle_input(AppInput::Enter, 0, 24, 80);

    assert_eq!(
        UNKNOWN_OUTCOME_EXECUTIONS.load(std::sync::atomic::Ordering::SeqCst),
        before + 1
    );
    let lines = crate::ui::cleanup_review_text_lines(&app.snapshot(), 100).join("\n");
    assert!(lines.contains("1 moved - 1 held - 1 failed - 1 unknown"));
    assert!(lines.contains("MOVED"));
    assert!(lines.contains("UNKNOWN"));
    assert!(lines.contains("FAILED"));
    assert!(lines.contains("HELD"));
    assert_eq!(app.interaction.cleanup_selections.len(), 3);
    assert!(app
        .interaction
        .cleanup_selections
        .iter()
        .any(|selection| selection.path == unknown.artifact.path));
    assert!(app
        .interaction
        .cleanup_selections
        .iter()
        .all(|selection| selection.path != moved.artifact.path));

    app.handle_input(AppInput::Enter, 0, 24, 80);
    let ports_request = app.runtime.ports_request;
    app.handle_ports_result(
        ports_request,
        PortsOutcome::Success {
            listeners: Vec::new(),
        },
        T0,
    );
    app.handle_input(AppInput::OpenCleanupReview, 0, 24, 80);
    let review = app.interaction.cleanup_review.as_ref().unwrap();
    assert_eq!(review.report.items.len(), 3);
    assert!(review
        .report
        .items
        .iter()
        .all(|item| item.selection.path != moved.artifact.path));

    app.handle_input(AppInput::MoveRight, 0, 24, 80);
    app.handle_input(AppInput::Enter, 0, 24, 80);
    assert_eq!(
        UNKNOWN_OUTCOME_EXECUTIONS.load(std::sync::atomic::Ordering::SeqCst),
        before + 2
    );
}

#[test]
fn cleanup_result_separates_moved_size_from_unchanged_free_space_and_updates_listeners() {
    let fixture = cleanup_fixture(ByteCount::Exact(100));
    let mut app = cleanup_outcome_app(vec![fixture.artifact.clone()]);
    app.volume = Some(crate::volume::volume_usage_from_blocks(100, 50, 50, 1));

    app.handle_input(AppInput::OpenCleanupReview, 0, 24, 80);
    app.handle_input(AppInput::MoveRight, 0, 24, 80);
    app.handle_input(AppInput::Enter, 0, 24, 80);
    assert!(app.volume.is_none());

    app.volume = Some(crate::volume::volume_usage_from_blocks(100, 50, 50, 1));
    let request_id = app.runtime.ports_request;
    let mut reappeared = listener(5876, None);
    reappeared.key.pid = 4321;
    reappeared.key.start_token = "restarted".to_string();
    app.handle_ports_result(
        request_id,
        PortsOutcome::Success {
            listeners: vec![reappeared],
        },
        T0,
    );

    let lines = crate::ui::cleanup_review_text_lines(&app.snapshot(), 100).join("\n");
    assert!(lines.contains("Moved size: 100 B"));
    assert!(lines.contains("Available space: 50 B → 50 B (+0 B)"));
    assert!(lines.contains("Listeners: updated after cleanup"));
    assert_eq!(
        app.runtime.ports.value().map(|listeners| listeners.len()),
        Some(1)
    );
}

#[test]
fn cleanup_execution_remeasures_the_volume_immediately_before_moving() {
    let fixture = cleanup_fixture(ByteCount::Exact(100));
    let mut app = cleanup_outcome_app(vec![fixture.artifact.clone()]);
    app.set_volume_path(PathBuf::from("/"));
    app.volume = Some(crate::volume::volume_usage_from_blocks(1, 1, 1, 1));

    app.handle_input(AppInput::OpenCleanupReview, 0, 24, 80);
    app.handle_input(AppInput::MoveRight, 0, 24, 80);
    app.handle_input(AppInput::Enter, 0, 24, 80);

    let before = app
        .interaction
        .cleanup_review
        .as_ref()
        .and_then(|review| review.volume_before_execution.as_ref())
        .unwrap();
    assert_ne!(before.total, ByteCount::Exact(1));
}

#[test]
fn cleanup_result_survives_remeasurement_failure() {
    let fixture = cleanup_fixture(ByteCount::Exact(100));
    let mut app = cleanup_outcome_app(vec![fixture.artifact.clone()]);

    app.handle_input(AppInput::OpenCleanupReview, 0, 24, 80);
    app.handle_input(AppInput::MoveRight, 0, 24, 80);
    app.handle_input(AppInput::Enter, 0, 24, 80);
    let generation = app.runtime.disk_generation;
    app.handle_disk_event(DiskWorkerEvent::Completed {
        generation,
        completion: DiskWorkerCompletion::Failure { issues: Vec::new() },
    });

    let lines = crate::ui::cleanup_review_text_lines(&app.snapshot(), 100).join("\n");
    assert!(lines.contains("MOVED"));
    assert!(
        lines.contains("Available space: remeasurement unavailable; item results are unchanged")
    );
}
