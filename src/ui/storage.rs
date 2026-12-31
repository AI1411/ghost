use super::*;

fn empty_storage(snapshot: &RenderSnapshot, lines: &mut Vec<String>) {
    let total = snapshot.storage_scope_count();
    match &snapshot.disk {
        DiskScanStatus::NotStarted => lines.push("Scan not started".into()),
        DiskScanStatus::InProgress => lines.push("Scanning storage…".into()),
        DiskScanStatus::Failure { .. } => lines.push("Scan failed · i diagnostics".into()),
        DiskScanStatus::Partial { .. } => lines.push("Incomplete scan · i diagnostics".into()),
        DiskScanStatus::Success { .. } if total == 0 => lines.push(
            match snapshot.interaction.storage_view {
                crate::app::StorageView::Projects => "No projects detected",
                crate::app::StorageView::Project { .. } => {
                    "No artifacts in this project · Esc back"
                }
                _ => "No artifacts detected",
            }
            .into(),
        ),
        _ => {}
    }
    if total > 0 {
        lines.push(shared::no_matches(snapshot, total));
    }
}

fn selected_lines(
    snapshot: &RenderSnapshot,
    cursor: usize,
    width: usize,
    height: usize,
) -> Vec<String> {
    let selections = &snapshot.interaction.cleanup_selections;
    if selections.is_empty() {
        return vec!["No selections".into()];
    }
    let cursor = cursor.min(selections.len() - 1);
    let capacity = storage_list_capacity(height);
    let start = (cursor + 1).saturating_sub(capacity);
    let mut lines = vec![format!(
        "SELECTED ONLY  {}/{}",
        cursor + 1,
        selections.len()
    )];
    for (index, item) in selections.iter().enumerate().skip(start).take(capacity) {
        let marker = if index == cursor { ">" } else { " " };
        let size = format_byte_count(item.size_at_selection);
        let path =
            truncate_cells_middle(&sanitize_path_bytes(&item.path), width.saturating_sub(18));
        lines.push(truncate_cells(
            &format!("{marker} [x] {size:>10} {path}"),
            width,
        ));
    }
    let item = &selections[cursor];
    if !snapshot
        .artifacts
        .iter()
        .any(|row| row.artifact.path == item.path)
    {
        lines.push("Not seen in current scan · showing last known size".into());
    }
    lines.extend(wrap_cells(&sanitize_path_bytes(&item.path), width.max(1)));
    lines
}

fn goal_lines(
    snapshot: &RenderSnapshot,
    goal: &crate::app::goal::Goal,
    width: usize,
    height: usize,
) -> Vec<String> {
    let mut lines = vec![];
    if goal.editing {
        lines.push(format!("Target: {}▏", sanitize_text(&goal.text)));
        lines.push("Enter a positive size, e.g. 10GiB".into());
        if !goal.text.is_empty() && goal.bytes().is_none() {
            lines.push("Invalid size · B KiB MiB GiB TiB".into());
        }
    } else if let Some(target) = goal.bytes() {
        let size = |n| format_byte_count(ByteCount::Exact(n));
        lines.push(format!("SUGGESTIONS  Target: {}", size(target)));
        if let Some(result) = snapshot.suggestions(target) {
            lines.push(format!(
                "Total: {}  Shortfall: {}",
                size(result.total),
                size(target.saturating_sub(result.total))
            ));
            if height >= 9 {
                lines.push(format!(
                    "{} candidates · OLD first, then size",
                    result.items.len()
                ));
            }
            if height >= 8 {
                lines.push("Estimate only, not guaranteed free space".into());
            }
            let page = crate::app::goal::Goal::capacity(height);
            let start = goal.scroll.min(result.items.len().saturating_sub(page));
            for (i, item) in result.items.iter().enumerate().skip(start).take(page) {
                let path = truncate_cells_middle(
                    &sanitize_path_bytes(&item.path),
                    width.saturating_sub(20),
                );
                lines.push(format!(
                    "{:3} {:>13} {path}",
                    i + 1,
                    format_byte_count(item.size)
                ));
            }
        } else {
            lines.push("Waiting for reliable disk and port data".into());
        }
    }
    lines
        .iter()
        .map(|line| truncate_cells(line, width))
        .collect()
}

fn breakdown_lines(tree: &crate::app::Breakdown, width: usize, height: usize) -> Vec<String> {
    let dir = tree.current();
    let partial = if matches!(dir.total, ByteCount::Exact(_)) {
        ""
    } else {
        "PARTIAL "
    };
    let mut lines = vec![
        format!(
            "{partial}BREAKDOWN  {}  read only",
            format_byte_count(dir.total)
        ),
        truncate_cells_middle(&sanitize_path_bytes(&tree.path()), width),
        format!(
            "Direct files: {}  ·  {} directories",
            format_byte_count(ByteCount::Exact(dir.direct_files)),
            dir.children.len()
        ),
    ];
    let page = crate::app::Breakdown::capacity(height);
    let start = (tree.cursor + 1).saturating_sub(page);
    for (i, &child) in dir.children.iter().enumerate().skip(start).take(page) {
        let entry = &tree.dirs[child];
        let marker = if tree.cursor == i { ">" } else { " " };
        let name =
            truncate_cells_middle(&sanitize_path_bytes(&entry.name), width.saturating_sub(18));
        lines.push(format!(
            "{marker} {:>13} {name}/",
            format_byte_count(entry.total)
        ));
    }
    lines
        .iter()
        .map(|line| truncate_cells(line, width))
        .collect()
}

pub(super) fn storage_text_lines(
    snapshot: &RenderSnapshot,
    width: usize,
    height: usize,
) -> Vec<String> {
    if let Some(goal) = &snapshot.interaction.goal {
        return goal_lines(snapshot, goal, width, height);
    }
    if let Some(tree) = &snapshot.interaction.breakdown {
        return breakdown_lines(tree, width, height);
    }
    if let Some(cursor) = snapshot.interaction.selected_cursor {
        return selected_lines(snapshot, cursor, width, height);
    }
    if snapshot.interaction.detail_key.is_some() {
        return storage_detail_view_lines(snapshot, width, height);
    }
    storage_list_layout(snapshot, width, height).0
}

pub(crate) fn storage_list_layout(
    snapshot: &RenderSnapshot,
    width: usize,
    height: usize,
) -> (Vec<String>, usize) {
    if snapshot.interaction.storage_view == crate::app::StorageView::Projects {
        return (
            project_lines(snapshot, width, height),
            storage_list_capacity(height),
        );
    }
    if snapshot.interaction.storage_view == crate::app::StorageView::Changes {
        return (
            comparison_lines(snapshot, width, height),
            storage_list_capacity(height),
        );
    }
    let kind_filter = if snapshot.interaction.storage_kind_filters.is_empty() {
        "all".to_string()
    } else {
        snapshot
            .interaction
            .storage_kind_filters
            .iter()
            .map(|kind| category_name(*kind))
            .collect::<Vec<_>>()
            .join("+")
    };
    let state_filter = if snapshot.interaction.storage_state_filters.is_empty() {
        "all".to_string()
    } else {
        snapshot
            .interaction
            .storage_state_filters
            .iter()
            .map(|state| match state {
                crate::app::StorageStateFilter::Live => "LIVE",
                crate::app::StorageStateFilter::Old => "OLD",
                crate::app::StorageStateFilter::Large => "LARGE",
                crate::app::StorageStateFilter::Partial => "PARTIAL",
            })
            .collect::<Vec<_>>()
            .join("+")
    };
    let filter = if matches!(
        snapshot.interaction.storage_view,
        crate::app::StorageView::Project { .. }
    ) {
        format!("project (Esc back) {kind_filter}/{state_filter}")
    } else {
        format!("{kind_filter}/{state_filter}")
    };
    let filtered = snapshot.visible_artifacts();
    let filtered_total = ByteCount::total(filtered.iter().map(|item| item.artifact.size));
    let selections = &snapshot.interaction.cleanup_selections;
    let summary = if selections.is_empty() {
        "0 selected".to_string()
    } else {
        let paths: HashSet<_> = filtered.iter().map(|row| &row.artifact.path).collect();
        let hidden = selections
            .iter()
            .filter(|item| !paths.contains(&item.path))
            .count();
        format!("{} selected · {hidden} hidden", selections.len())
    };
    let (selected_key, selection_missing) =
        choose_storage_selection(&filtered, snapshot.interaction.selection_key.as_ref());
    let selected_index = selected_key.as_ref().and_then(|key| {
        filtered
            .iter()
            .position(|item| artifact_key(&item.artifact.path) == *key)
    });
    let build_lines = |capacity: usize| {
        let scroll = shared::list_start(
            snapshot.interaction.scroll,
            selected_index,
            filtered.len(),
            capacity,
        );
        let mut lines = vec![format!(
            "STORAGE - {summary} - {filter} - {} items, {}",
            filtered.len(),
            format_byte_count(filtered_total)
        )];
        if filtered.is_empty() {
            empty_storage(snapshot, &mut lines);
        }
        lines.extend(filtered.iter().skip(scroll).take(capacity).map(|item| {
            artifact_line(
                item,
                width,
                selected_key.as_deref(),
                cleanup_selection_mark(item, snapshot),
            )
        }));
        let remaining = filtered.len().saturating_sub(scroll + capacity);
        if remaining > 0 {
            lines.push(format!("... {remaining} more (PageDown)"));
        }
        lines.push(format!(
            "sort: {}",
            match snapshot.interaction.storage_sort {
                crate::app::StorageSort::SizeDescending => "size desc",
                crate::app::StorageSort::Oldest => "oldest",
                crate::app::StorageSort::Path => "path",
            }
        ));
        if snapshot.interaction.filter_modal {
            let mark_kind = |kind| {
                if snapshot.interaction.storage_kind_filters.contains(&kind) {
                    "[x]"
                } else {
                    "[ ]"
                }
            };
            let mark_state = |state| {
                if snapshot.interaction.storage_state_filters.contains(&state) {
                    "[x]"
                } else {
                    "[ ]"
                }
            };
            lines.push(format!(
                "FILTER 1{} dep 2{} build 3{} cache | 4{} live 5{} old 6{} large 7{} partial",
                mark_kind(crate::domain::ArtifactKind::Dependencies),
                mark_kind(crate::domain::ArtifactKind::BuildOutput),
                mark_kind(crate::domain::ArtifactKind::ToolCache),
                mark_state(crate::app::StorageStateFilter::Live),
                mark_state(crate::app::StorageStateFilter::Old),
                mark_state(crate::app::StorageStateFilter::Large),
                mark_state(crate::app::StorageStateFilter::Partial),
            ));
        }
        lines.push(String::new());
        if selection_missing {
            lines.push("SELECTED  no longer present".to_string());
        } else if let Some(selected) = selected_key.as_ref().and_then(|key| {
            filtered
                .iter()
                .find(|item| artifact_key(&item.artifact.path) == *key)
        }) {
            lines.extend(selected_summary_lines(selected, width));
        } else {
            lines.push("SELECTED  none".to_string());
        }
        lines
    };

    let available_rows = height.saturating_sub(4).max(1);
    let max_capacity = storage_list_capacity(height).min(filtered.len()).max(1);
    for capacity in (1..=max_capacity).rev() {
        let lines = build_lines(capacity);
        let rows = 1 + lines
            .iter()
            .skip(1)
            .map(|line| {
                crate::display::cell_width(line)
                    .div_ceil(width.max(1))
                    .max(1)
            })
            .sum::<usize>();
        if rows <= available_rows {
            return (lines, capacity);
        }
    }
    (build_lines(1), 1)
}

fn storage_detail_view_lines(
    snapshot: &RenderSnapshot,
    width: usize,
    height: usize,
) -> Vec<String> {
    let key = snapshot.interaction.detail_key.as_ref();
    let item = key.and_then(|key| {
        snapshot
            .artifacts
            .iter()
            .find(|item| artifact_key(&item.artifact.path) == *key)
    });
    let detail = if snapshot.interaction.storage_view == crate::app::StorageView::Changes {
        snapshot.change_detail(key.map(String::as_str).unwrap_or_default(), width)
    } else {
        item.map(|item| storage_detail_lines(item, width))
            .unwrap_or_else(|| {
                vec![
                    "STORAGE DETAIL".to_string(),
                    "The selected artifact is no longer present.".to_string(),
                ]
            })
    };
    let capacity = detail_capacity(height);
    let max_scroll = detail.len().saturating_sub(capacity);
    let scroll = snapshot.interaction.detail_scroll.min(max_scroll);
    let mut lines = detail
        .iter()
        .skip(scroll)
        .take(capacity)
        .cloned()
        .collect::<Vec<_>>();
    let remaining = detail.len().saturating_sub(scroll + capacity);
    if remaining > 0 {
        lines.push(format!("... {remaining} more lines"));
    }
    lines
}

pub(super) fn choose_storage_selection(
    filtered: &[&ArtifactPresentation],
    requested: Option<&String>,
) -> (Option<String>, bool) {
    if let Some(requested) = requested {
        let exists = filtered
            .iter()
            .any(|item| artifact_key(&item.artifact.path) == *requested);
        return (Some(requested.clone()), !exists);
    }
    (
        filtered
            .first()
            .map(|item| artifact_key(&item.artifact.path)),
        false,
    )
}

pub(super) fn selected_summary_lines(item: &ArtifactPresentation, width: usize) -> Vec<String> {
    let path = sanitize_path_bytes(&item.artifact.path);
    let labels = judgment_labels(item).join(" ");
    let listeners = if item.related_listeners.is_empty() {
        "none".to_string()
    } else {
        item.related_listeners
            .iter()
            .map(|listener| {
                format!(
                    ":{} {}(pid {})",
                    listener.key.port,
                    listener
                        .process_name
                        .as_deref()
                        .map(sanitize_text)
                        .unwrap_or_else(|| "?".to_string()),
                    listener.key.pid
                )
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut lines = vec!["SELECTED".to_string()];
    lines.extend(wrap_cells(&path, width.max(1)));
    lines.extend([format!(
        "{} {} {} {}",
        category_name(item.artifact.kind),
        format_byte_count(item.artifact.size),
        artifact_age(item),
        labels
    )]);
    lines.extend(wrap_cells(
        &format!("related listeners: {listeners}"),
        width.max(1),
    ));
    lines
}

pub(super) fn cleanup_selection_mark(
    item: &ArtifactPresentation,
    snapshot: &RenderSnapshot,
) -> &'static str {
    if item.artifact.cleanup_protected {
        "[P]"
    } else if snapshot
        .interaction
        .cleanup_selections
        .iter()
        .any(|selection| selection.path == item.artifact.path)
    {
        "[x]"
    } else if cleanup_candidate(&item.artifact) {
        "[ ]"
    } else {
        "[-]"
    }
}

pub(super) fn artifact_line(
    item: &ArtifactPresentation,
    width: usize,
    selected_key: Option<&str>,
    cleanup_mark: &str,
) -> String {
    let labels = judgment_labels(item).join(" ");
    let size = match item.artifact.size {
        ByteCount::Unknown => "?".to_string(),
        count => format_byte_count(count),
    };
    let path = truncate_cells_middle(
        &sanitize_path_bytes(&item.artifact.path),
        width.saturating_sub(46).max(8),
    );
    let key = artifact_key(&item.artifact.path);
    let marker = if selected_key == Some(key.as_str()) {
        ">"
    } else {
        " "
    };
    if width < 80 {
        return truncate_cells(&format!("{marker} {cleanup_mark} {path} {size:>10}"), width);
    }
    if width < 104 {
        let labels = truncate_cells(&labels, 24);
        return truncate_cells(
            &format!("{marker} {cleanup_mark} {path} {size:>10} {labels}"),
            width,
        );
    }
    truncate_cells(
        &format!(
            "{} {} {} {:>10} {:>7} {}",
            marker,
            cleanup_mark,
            path,
            size,
            artifact_age(item),
            labels
        ),
        width,
    )
}

fn judgment_labels(item: &ArtifactPresentation) -> Vec<&'static str> {
    let mut labels = Vec::new();
    if item.live {
        labels.push("LIVE");
    }
    if item.signals.old.is_some() {
        labels.push("OLD");
    }
    if item.signals.large.is_some() {
        labels.push("LARGE");
    }
    if item.size_partial || item.time_partial {
        labels.push("PARTIAL");
    }
    if item.artifact.shared_files {
        labels.push("SHARED");
    }
    labels
}

fn artifact_age(item: &ArtifactPresentation) -> String {
    let Some(modified) = item.artifact.latest_modified.value else {
        return "?".to_string();
    };
    let Ok(duration) = SystemTime::now().duration_since(modified) else {
        return "future".to_string();
    };
    format_elapsed(duration.as_secs())
}

fn project_lines(snapshot: &RenderSnapshot, width: usize, height: usize) -> Vec<String> {
    let rows = snapshot.project_rows();
    let state = &snapshot.interaction;
    let selected = state
        .selection_key
        .clone()
        .or_else(|| rows.first().map(|row| row.key()));
    let mut lines = vec![
        "PROJECTS".into(),
        if width < 64 {
            "  TOTAL       PROJECT"
        } else {
            "    TOTAL     CANDIDATES  TCP PORTS        PROJECT"
        }
        .to_string(),
    ];
    if height < 13 {
        lines.clear();
    }
    let mut summary = None;
    if rows.is_empty() {
        empty_storage(snapshot, &mut lines);
        return lines;
    }
    let complete = matches!(&snapshot.ports, Observation::Success {value, ..} if value.iter().all(|listener| listener.project_boundary.is_some()));
    let index = selected
        .as_ref()
        .and_then(|key| rows.iter().position(|row| row.key() == *key));
    let capacity = storage_list_capacity(height);
    let start = shared::list_start(state.scroll, index, rows.len(), capacity);
    for row in rows.iter().skip(start).take(capacity) {
        let marker = if Some(row.key()) == selected {
            ">"
        } else {
            " "
        };
        let ports = if row.ports.is_empty() {
            if complete { "none" } else { "unknown" }.to_owned()
        } else {
            let mut ports = row
                .ports
                .iter()
                .map(u16::to_string)
                .collect::<Vec<_>>()
                .join(",");
            if !complete {
                ports.push('?');
            }
            ports
        };
        if Some(row.key()) == selected && (width < 64 || ports.len() > 16) {
            summary = Some(format!(
                "Candidates {} · TCP {ports}",
                format_byte_count(row.candidates)
            ));
        }
        if width < 64 {
            let prefix = if width < 26 {
                format!("{marker} ")
            } else {
                format!("{marker} {:>10} ", format_byte_count(row.total))
            };
            let path = truncate_cells_middle(
                &sanitize_path_bytes(row.path),
                width.saturating_sub(prefix.len()),
            );
            lines.push(format!("{prefix}{path}"));
            continue;
        }
        let path = truncate_cells_middle(&sanitize_path_bytes(row.path), width.saturating_sub(44));
        lines.push(format!(
            "{marker} {:>10} {:>11}  {:<16} {path}",
            format_byte_count(row.total),
            format_byte_count(row.candidates),
            truncate_cells(&ports, 16)
        ));
    }
    lines.extend(summary);
    if !matches!(snapshot.disk, DiskScanStatus::Success { .. }) {
        lines.push("Incomplete scan · totals may change".into());
    }
    lines
}

fn comparison_lines(snapshot: &RenderSnapshot, width: usize, height: usize) -> Vec<String> {
    use crate::app::comparison::Sample;
    fn sample_text(sample: Sample, absent: &str) -> String {
        match sample {
            Sample::Measured(bytes) => format_byte_count(bytes),
            Sample::Absent => absent.into(),
            Sample::Unknown => "?".into(),
        }
    }
    let mut lines = vec!["CHANGES - growth desc".into()];
    match snapshot.disk {
        DiskScanStatus::InProgress | DiskScanStatus::NotStarted => {
            lines.push("Waiting for scan completion".into());
            return lines;
        }
        DiskScanStatus::Failure { .. } => {
            lines.push("Scan failed · baseline retained".into());
            return lines;
        }
        _ => {}
    }
    let rows = snapshot.changes();
    let state = &snapshot.interaction;
    let compact = width < 60;
    lines.push(
        if compact {
            "  CHANGE       PATH"
        } else {
            "        BEFORE        NOW       CHANGE  PATH"
        }
        .into(),
    );
    if rows.is_empty() {
        empty_storage(snapshot, &mut lines);
    }
    let selected = state
        .selection_key
        .as_ref()
        .and_then(|key| rows.iter().position(|row| row.key() == *key));
    let start = shared::list_start(
        state.scroll,
        selected,
        rows.len(),
        storage_list_capacity(height),
    );
    for (index, row) in rows
        .iter()
        .enumerate()
        .skip(start)
        .take(storage_list_capacity(height))
    {
        let selected = state
            .selection_key
            .as_ref()
            .map_or(index == 0, |key| key == &row.key());
        let marker = if selected { ">" } else { " " };
        let delta = row.delta().map_or_else(
            || "?".into(),
            |value| {
                let sign = if value < 0 { "-" } else { "+" };
                format!(
                    "{sign}{}",
                    crate::summary::format_binary_bytes(value.unsigned_abs() as u64)
                )
            },
        );
        let prefix = if compact {
            let status = match (row.before, row.after) {
                (Sample::Absent, _) => "NEW ",
                (_, Sample::Absent) => "GONE ",
                _ => "",
            };
            format!("{marker} {status}{delta} ")
        } else {
            format!(
                "{marker} {:>11} {:>11} {delta:>12}  ",
                sample_text(row.before, "NEW"),
                sample_text(row.after, "GONE")
            )
        };
        let path = truncate_cells_middle(
            &sanitize_path_bytes(row.path),
            width.saturating_sub(prefix.len()),
        );
        lines.push(format!("{prefix}{path}"));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn changes_keep_paths_and_signed_sizes_visible_on_narrow_terminals() {
        use crate::{
            app::{AppController, AppInput},
            disk_worker::{DiskWorkerCompletion, DiskWorkerEvent},
            domain::ArtifactKind,
        };
        let mut app = AppController::new();
        app.startup();
        app.handle_input(AppInput::OpenTab(AppTab::Storage), 0, 24, 40);
        for generation in 1..=2 {
            if generation == 2 {
                app.handle_input(AppInput::SetBaseline, 0, 24, 40);
                app.handle_input(AppInput::Rescan, 0, 24, 40);
                app.handle_disk_event(DiskWorkerEvent::Artifact {
                    generation,
                    artifact: crate::test_support::artifact(
                        "/a/target",
                        ArtifactKind::BuildOutput,
                        ByteCount::Exact(1024),
                        None,
                        Some("/a"),
                    ),
                });
            }
            app.handle_disk_event(DiskWorkerEvent::Completed {
                generation,
                completion: DiskWorkerCompletion::Success,
            });
        }
        for width in [40, 80] {
            let lines = storage_text_lines(&app.snapshot(), width, 24);
            let hints = crate::ui::footer::key_hints(&app.snapshot(), width);
            assert!(hints.starts_with("Enter detail") && hints.contains("d items"));
            assert!(!hints.contains("f filter") && !hints.contains("s sort"));
            let row = lines
                .iter()
                .find(|line| line.contains("/a/target"))
                .unwrap();
            assert!(row.contains("NEW") && row.contains("+1.0 KiB"));
        }
        app.handle_input(AppInput::SetBaseline, 0, 24, 40);
        app.handle_input(AppInput::Rescan, 0, 24, 40);
        app.handle_disk_event(DiskWorkerEvent::Completed {
            generation: 3,
            completion: DiskWorkerCompletion::Success,
        });
        app.handle_input(AppInput::Enter, 0, 24, 40);
        let detail = storage_text_lines(&app.snapshot(), 40, 24).join("\n");
        assert!(
            detail.contains("/a/target") && detail.contains("Now: absent"),
            "{detail}"
        );
        app.handle_input(AppInput::StartSearch, 0, 24, 40);
        app.handle_input(AppInput::SearchChar('z'), 0, 24, 40);
        app.handle_input(AppInput::Enter, 0, 24, 40);
        let results = app.snapshot();
        assert!(results.interaction.detail_key.is_none());
        assert!(results.changes().is_empty());
        let message = storage_text_lines(&results, 80, 24).join("\n");
        assert!(message.contains("0 of 1") && message.contains("Shift+R"));
        app.handle_input(AppInput::ResetFilters, 0, 24, 40);
        assert_eq!(app.snapshot().changes().len(), 1);
        assert!(!crate::ui::footer::key_hints(&results, 80).contains("Enter detail"));
    }
}
