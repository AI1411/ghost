use ratatui::{widgets::Clear, Frame};

pub fn clear(frame: &mut Frame<'_>) {
    frame.render_widget(Clear, frame.area());
}

use ratatui::{
    text::Line,
    widgets::{Paragraph, Wrap},
};

use crate::{
    app::{
        artifact_key, artifact_matches_search, artifact_passes_filters, detail_capacity,
        list_capacity, listener_key, listener_matches_search, overview_search_rows,
        ports_list_capacity, sort_listeners, storage_list_capacity, AppTab, OverviewSearchRow,
        RenderSnapshot,
    },
    display::{
        sanitize_path_bytes, sanitize_text, truncate_cells, truncate_cells_middle, wrap_cells,
    },
    domain::{ByteCount, Observation},
    overview::category_name,
    port_detail::port_detail_lines,
    runtime::DiskScanStatus,
    storage_detail::storage_detail_lines,
    summary::format_byte_count,
};
use std::{collections::HashSet, time::SystemTime};

pub fn render_app(frame: &mut Frame<'_>, snapshot: &RenderSnapshot) {
    clear(frame);
    let width = usize::from(frame.area().width).max(1);
    let height = usize::from(frame.area().height).max(1);
    let disk = match &snapshot.disk {
        DiskScanStatus::NotStarted => "disk: not started".to_string(),
        DiskScanStatus::InProgress => format!(
            "disk: scanning {} targets, {}",
            snapshot.disk_target_count,
            format_byte_count(snapshot.measured_bytes)
        ),
        DiskScanStatus::Success { artifacts, .. } => format!("disk: {} artifacts", artifacts.len()),
        DiskScanStatus::Partial {
            artifacts, issues, ..
        } => {
            format!(
                "disk: {} artifacts, {} issues",
                artifacts.len(),
                issues.len()
            )
        }
        DiskScanStatus::Failure { issues, .. } => format!("disk: failed ({} issues)", issues.len()),
    };
    let ports = match &snapshot.ports {
        Observation::NotStarted => "ports: not started".to_string(),
        Observation::InProgress => "ports: scanning".to_string(),
        Observation::Success { value, .. } => format!("ports: {} listeners", value.len()),
        Observation::Partial { value, issues, .. } => {
            format!("ports: {} listeners, {} issues", value.len(), issues.len())
        }
        Observation::Failure { .. } => "ports: unavailable".to_string(),
        Observation::Stale { value, .. } => format!("ports: {} listeners (stale)", value.len()),
    };
    let mut lines = vec![
        format!(
            "ghost - {:?} - search: {}",
            snapshot.interaction.tab, snapshot.interaction.search
        ),
        disk,
        ports,
        String::new(),
    ];
    match snapshot.interaction.tab {
        AppTab::Overview => lines.extend(overview_text_lines(snapshot, width, height)),
        AppTab::Storage => lines.extend(storage_text_lines(snapshot, width, height)),
        AppTab::Ports => lines.extend(ports_text_lines(snapshot, width, height)),
    }
    frame.render_widget(
        Paragraph::new(lines.into_iter().map(Line::from).collect::<Vec<_>>())
            .wrap(Wrap { trim: false }),
        frame.area(),
    );
}

fn overview_text_lines(snapshot: &RenderSnapshot, width: usize, height: usize) -> Vec<String> {
    if !snapshot.interaction.active_search().is_empty() {
        return overview_search_lines(snapshot, width, height);
    }
    let overview = &snapshot.overview;
    let volume = snapshot
        .volume
        .as_ref()
        .map(|usage| {
            format!(
                "{} / {}   {} available",
                format_byte_count(usage.used),
                format_byte_count(usage.total),
                format_byte_count(usage.available)
            )
        })
        .unwrap_or_else(|| "unknown".to_string());
    let listeners = overview
        .listener_count
        .map(|count| count.to_string())
        .unwrap_or_else(|| "?".to_string());
    let stale = if overview.ports_stale { " (stale)" } else { "" };
    let detached = overview
        .detached_count
        .map(|count| format!("   {count} detached"))
        .unwrap_or_default();
    let mut lines = vec![
        "MACHINE".to_string(),
        format!("Disk      {volume}"),
        format!(
            "Dev files {} in {} locations",
            format_byte_count(overview.dev_files),
            overview.artifact_count
        ),
        format!("TCP listeners {listeners}{stale}{detached}"),
        String::new(),
        "STORAGE".to_string(),
        "CATEGORY       SHARE OF DEV FILES      SIZE        PATHS  OLD".to_string(),
    ];
    lines.extend(overview.categories.iter().map(|category| {
        let marker = if category.kind == overview.selected_category {
            ">"
        } else {
            " "
        };
        let share = if overview.proportions_visible {
            share_display(category.total, overview.dev_files)
        } else {
            "--".to_string()
        };
        format!(
            "{} {:<13} {:<22} {:>10} {:>5} {:>4}",
            marker,
            category_name(category.kind),
            share,
            format_byte_count(category.total),
            category.artifact_count,
            category.old_count
        )
    }));
    lines.push(String::new());
    if let Some(largest) = overview.selected_largest() {
        let path = truncate_cells(
            &sanitize_path_bytes(&largest.path),
            width.saturating_sub(24),
        );
        lines.push(format!(
            "INSPECT FIRST  {}  {}",
            path,
            format_byte_count(largest.size)
        ));
    } else {
        lines.push("INSPECT FIRST  none".to_string());
    }
    lines
}

fn overview_search_lines(snapshot: &RenderSnapshot, width: usize, height: usize) -> Vec<String> {
    let rows = overview_search_rows(snapshot);
    let storage_count = rows
        .iter()
        .filter(|row| matches!(row, OverviewSearchRow::Artifact(_)))
        .count();
    let port_count = rows.len() - storage_count;
    let editing = if snapshot.interaction.search_editing {
        " (editing)"
    } else {
        ""
    };
    let mut lines = vec![
        format!(
            "SEARCH  /{}{editing}",
            sanitize_text(snapshot.interaction.active_search())
        ),
        format!("STORAGE {storage_count}   PORTS {port_count}"),
    ];
    if rows.is_empty() {
        lines.push("no matching results".to_string());
        return lines;
    }
    let selected_key = snapshot
        .interaction
        .selection_key
        .as_ref()
        .filter(|key| rows.iter().any(|row| row.key() == *key))
        .cloned()
        .or_else(|| rows.first().map(|row| row.key().to_string()));
    let capacity = list_capacity(height);
    let scroll = snapshot
        .interaction
        .scroll
        .min(rows.len().saturating_sub(1));
    for row in rows.iter().skip(scroll).take(capacity) {
        let marker = if Some(row.key()) == selected_key.as_deref() {
            "›"
        } else {
            " "
        };
        let text = match row {
            OverviewSearchRow::Artifact(key) => snapshot
                .artifacts
                .iter()
                .find(|item| artifact_key(&item.artifact.path) == *key)
                .map(|item| {
                    format!(
                        "storage {} {} {}",
                        category_name(item.artifact.kind),
                        format_byte_count(item.artifact.size),
                        sanitize_path_bytes(&item.artifact.path)
                    )
                }),
            OverviewSearchRow::Listener(key) => snapshot.ports.value().and_then(|listeners| {
                listeners
                    .iter()
                    .find(|listener| listener_key(listener) == *key)
                    .map(|listener| {
                        format!(
                            "port {}:{} pid {} {}",
                            listener.key.address,
                            listener.key.port,
                            listener.key.pid,
                            listener
                                .process_name
                                .as_deref()
                                .map(sanitize_text)
                                .unwrap_or_else(|| "?".to_string())
                        )
                    })
            }),
        };
        if let Some(text) = text {
            lines.push(truncate_cells(&format!("{marker}{text}"), width));
        }
    }
    lines.push("Enter open detail - Esc clear search".to_string());
    lines
}

fn share_display(category_total: ByteCount, dev_files: ByteCount) -> String {
    let (Some(category_bytes), Some(total_bytes)) =
        (category_total.lower_bound(), dev_files.lower_bound())
    else {
        return "--".to_string();
    };
    let percent = if total_bytes == 0 {
        0.0
    } else {
        category_bytes as f64 * 100.0 / total_bytes as f64
    };
    let filled = ((percent / 5.0).round() as usize).min(20);
    format!(
        "{}{} {:>4.1}%",
        "#".repeat(filled),
        "-".repeat(20 - filled),
        percent
    )
}

fn storage_text_lines(snapshot: &RenderSnapshot, width: usize, height: usize) -> Vec<String> {
    if snapshot.interaction.detail_key.is_some() {
        return storage_detail_view_lines(snapshot, width, height);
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
    let filter = format!("{kind_filter}/{state_filter}");
    let filtered = snapshot
        .artifacts
        .iter()
        .filter(|item| {
            artifact_passes_filters(
                item,
                &snapshot.interaction.storage_kind_filters,
                &snapshot.interaction.storage_state_filters,
            ) && artifact_matches_search(item, snapshot.interaction.active_search())
        })
        .collect::<Vec<_>>();
    let filtered_total = ByteCount::total(filtered.iter().map(|item| item.artifact.size));
    let scroll = snapshot
        .interaction
        .scroll
        .min(filtered.len().saturating_sub(1));
    let (selected_key, selection_missing) =
        choose_storage_selection(&filtered, snapshot.interaction.selection_key.as_ref());
    let build_lines = |capacity: usize| {
        let mut lines = vec![format!(
            "STORAGE - {filter} - {} items, {}",
            filtered.len(),
            format_byte_count(filtered_total)
        )];
        lines.extend(
            filtered
                .iter()
                .skip(scroll)
                .take(capacity)
                .map(|item| artifact_line(item, width, selected_key.as_deref())),
        );
        let remaining = filtered.len().saturating_sub(scroll + capacity);
        if remaining > 0 {
            lines.push(format!("... {remaining} more (PageDown)"));
        }
        lines.push(format!(
            "sort: {} - f filter - s sort",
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
                "FILTER 1{} dep 2{} build 3{} cache | 4{} live 5{} old 6{} large 7{} partial | Enter close",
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
        if lines.len() <= available_rows {
            return lines;
        }
    }
    build_lines(1)
}

fn port_detail_view_lines(snapshot: &RenderSnapshot, width: usize, height: usize) -> Vec<String> {
    let key = snapshot.interaction.detail_key.as_ref();
    let listener = key.and_then(|key| {
        snapshot.ports.value().and_then(|listeners| {
            listeners
                .iter()
                .find(|listener| listener_key(listener) == *key)
                .or(snapshot
                    .missing_listener
                    .as_ref()
                    .filter(|listener| listener_key(listener) == *key))
        })
    });
    let mut detail = listener
        .map(|listener| port_detail_lines(listener, &snapshot.artifacts, width))
        .unwrap_or_else(|| {
            vec![
                "PORT DETAIL".to_string(),
                "The selected listener is no longer present.".to_string(),
            ]
        });
    if listener.is_some_and(|listener| {
        snapshot
            .missing_listener
            .as_ref()
            .is_some_and(|missing| listener_key(missing) == listener_key(listener))
    }) {
        detail.insert(1, "No longer listening".to_string());
    }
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
        lines.push(format!("... {remaining} more lines (Down) - Esc back"));
    } else {
        lines.push("Esc back".to_string());
    }
    lines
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
    let detail = item
        .map(|item| storage_detail_lines(item, width))
        .unwrap_or_else(|| {
            vec![
                "STORAGE DETAIL".to_string(),
                "The selected artifact is no longer present.".to_string(),
            ]
        });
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
        lines.push(format!("... {remaining} more lines (Down) - Esc back"));
    } else {
        lines.push("Esc back".to_string());
    }
    lines
}

fn choose_storage_selection(
    filtered: &[&crate::app::ArtifactPresentation],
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

fn selected_summary_lines(item: &crate::app::ArtifactPresentation, width: usize) -> Vec<String> {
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

fn artifact_line(
    item: &crate::app::ArtifactPresentation,
    width: usize,
    selected_key: Option<&str>,
) -> String {
    let labels = judgment_labels(item).join(" ");
    let size = match item.artifact.size {
        ByteCount::Unknown => "?".to_string(),
        count => format_byte_count(count),
    };
    let path = truncate_cells_middle(
        &sanitize_path_bytes(&item.artifact.path),
        width.saturating_sub(42).max(8),
    );
    let key = artifact_key(&item.artifact.path);
    let marker = if selected_key == Some(key.as_str()) {
        ">"
    } else {
        " "
    };
    format!(
        "{} {} {:>10} {:>7} {}",
        marker,
        path,
        size,
        artifact_age(item),
        labels
    )
}

fn judgment_labels(item: &crate::app::ArtifactPresentation) -> Vec<&'static str> {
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

fn artifact_age(item: &crate::app::ArtifactPresentation) -> String {
    let Some(modified) = item.artifact.latest_modified.value else {
        return "?".to_string();
    };
    let Ok(duration) = SystemTime::now().duration_since(modified) else {
        return "future".to_string();
    };
    format_elapsed(duration.as_secs())
}

fn format_elapsed(seconds: u64) -> String {
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3_600 {
        format!("{}m", seconds / 60)
    } else if seconds < 86_400 {
        format!("{}h", seconds / 3_600)
    } else {
        format!("{}d", seconds / 86_400)
    }
}

fn ports_text_lines(snapshot: &RenderSnapshot, width: usize, height: usize) -> Vec<String> {
    if snapshot.interaction.detail_key.is_some() {
        return port_detail_view_lines(snapshot, width, height);
    }
    let Some(listeners) = snapshot.ports.value() else {
        return vec!["PORTS".to_string(), "listeners unavailable".to_string()];
    };
    let mut rows = listeners
        .iter()
        .filter(|listener| {
            snapshot
                .interaction
                .port_key_filter
                .as_ref()
                .is_none_or(|filter| filter.contains(&listener_key(listener)))
                && listener_matches_search(listener, snapshot.interaction.active_search())
        })
        .cloned()
        .collect::<Vec<_>>();
    sort_listeners(&mut rows, snapshot.interaction.port_sort);
    let endpoint_count = rows.len();
    let process_count = rows
        .iter()
        .map(|listener| (listener.key.pid, listener.key.start_token.clone()))
        .collect::<HashSet<_>>()
        .len();
    let detached_count = rows
        .iter()
        .filter(|listener| listener.has_controlling_terminal == Some(false))
        .count();
    let stale = if matches!(snapshot.ports, Observation::Stale { .. }) {
        " · stale"
    } else {
        ""
    };
    let mut lines = vec![
        "PORTS  /  TCP listeners".to_string(),
        format!(
            "{endpoint_count} endpoints · {process_count} processes · {detached_count} detached{stale}"
        ),
        format!(
            "sort: {} - s sort",
            match snapshot.interaction.port_sort {
                crate::app::PortSort::PortAscending => "port asc",
                crate::app::PortSort::UptimeDescending => "uptime desc",
                crate::app::PortSort::PidAscending => "pid asc",
            }
        ),
        "BIND ADDRESS         PROCESS       PID  UPTIME TTY   SIGNAL".to_string(),
    ];

    if let Some(missing) = &snapshot.missing_listener {
        rows.push(missing.clone());
    }
    if rows.is_empty() {
        lines.push("no listeners".to_string());
        return lines;
    }

    let capacity = ports_list_capacity(height);
    let selected_key = snapshot
        .interaction
        .selection_key
        .clone()
        .or_else(|| rows.first().map(listener_key));
    let scroll = snapshot
        .interaction
        .scroll
        .min(rows.len().saturating_sub(1));
    for listener in rows.iter().skip(scroll).take(capacity) {
        let key = listener_key(listener);
        let missing = snapshot
            .missing_listener
            .as_ref()
            .is_some_and(|missing| listener_key(missing) == key);
        lines.push(listener_row(
            listener,
            selected_key.as_deref() == Some(key.as_str()),
            missing,
            width,
        ));
    }
    let remaining = rows.len().saturating_sub(scroll + capacity);
    if remaining > 0 {
        lines.push(format!("... {remaining} more (PageDown)"));
    }
    if let Some(key) = selected_key {
        if let Some(listener) = rows.iter().find(|listener| listener_key(listener) == key) {
            if snapshot
                .missing_listener
                .as_ref()
                .is_some_and(|missing| listener_key(missing) == key)
            {
                lines.push("selected: No longer listening".to_string());
            } else if let Some(working_directory) = listener.working_directory.value.as_ref() {
                lines.push(format!(
                    "working dir {}",
                    truncate_cells_middle(
                        &sanitize_path_bytes(working_directory),
                        width.saturating_sub(13).max(1)
                    )
                ));
            }
        }
    }
    lines
}

fn listener_row(
    listener: &crate::domain::Listener,
    selected: bool,
    missing: bool,
    width: usize,
) -> String {
    let marker = if selected { "›" } else { " " };
    let endpoint = endpoint_display(listener);
    let process = listener
        .process_name
        .as_deref()
        .map(sanitize_text)
        .unwrap_or_else(|| "?".to_string());
    let uptime = listener
        .started_at
        .value
        .map(|started| {
            let elapsed = SystemTime::now()
                .duration_since(started)
                .map(|duration| duration.as_secs())
                .unwrap_or(0);
            format_elapsed(elapsed)
        })
        .unwrap_or_else(|| "--".to_string());
    let tty = match listener.has_controlling_terminal {
        Some(true) => "tty",
        Some(false) => "none",
        None => "?",
    };
    let signal = if missing {
        "No longer listening"
    } else if listener.has_controlling_terminal == Some(false) {
        "DETACHED"
    } else {
        "—"
    };
    truncate_cells(
        &format!(
            "{marker}{endpoint:<21} {process:<12} {:>5} {:>6} {:<5} {signal}",
            listener.key.pid, uptime, tty
        ),
        width,
    )
}

fn endpoint_display(listener: &crate::domain::Listener) -> String {
    let key = &listener.key;
    if key.address.is_unspecified() {
        return format!("*:{}", key.port);
    }
    if key.address.is_ipv6() {
        format!("[{}]:{}", key.address, key.port)
    } else {
        format!("{}:{}", key.address, key.port)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn presentation(live: bool, port: u16) -> crate::app::ArtifactPresentation {
        use crate::domain::{
            AddressFamily, Artifact, ArtifactKind, DetectionReason, EndpointKey, Listener,
            Measurement,
        };
        use crate::signals::{ArtifactSignals, LargeEvidence, OldEvidence};
        use std::{net::IpAddr, path::PathBuf, time::UNIX_EPOCH};

        let artifact = Artifact {
            path: PathBuf::from("/repo/app/node_modules"),
            kind: ArtifactKind::Dependencies,
            detection_reason: DetectionReason::NodeModulesWithPackageJson,
            size: ByteCount::Exact(2 * 1024 * 1024 * 1024),
            latest_modified: Measurement::complete(UNIX_EPOCH),
            shared_files: false,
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
            interaction: InteractionState {
                tab: AppTab::Storage,
                search: String::new(),
                search_edit: String::new(),
                search_editing: false,
                selected_category: None,
                storage_kind_filters: Vec::new(),
                storage_state_filters: Vec::new(),
                storage_sort: crate::app::StorageSort::SizeDescending,
                port_sort: crate::app::PortSort::PortAscending,
                filter_modal: false,
                selection_key: None,
                scroll: 0,
                detail_key: None,
                detail_scroll: 0,
                port_key_filter: None,
                ports_return: Vec::new(),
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
        };

        let lines = storage_text_lines(&snapshot, 80, 24);
        assert!(lines.len() <= 20);
        assert!(lines
            .iter()
            .any(|line| line.starts_with("related listeners:")));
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
            (2..=7).map(|pid| {
                port_listener(pid, &pid.to_string(), false, (3000 + pid) as u16, pid != 7)
            }),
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
    fn missing_listener_row_says_no_longer_listening() {
        let item = presentation(true, 3000);
        let listener = item.related_listeners[0].clone();
        let line = listener_row(&listener, true, true, 100);

        assert!(line.contains("No longer listening"));
    }

    #[test]
    fn simultaneous_judgments_put_live_first() {
        let line = artifact_line(&presentation(true, 3000), 100, None);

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
}
