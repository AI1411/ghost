use super::*;

pub(super) fn overview_text_lines(
    snapshot: &RenderSnapshot,
    width: usize,
    height: usize,
) -> Vec<String> {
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
        if width < 80 {
            format!(
                "{} {:<13} {:>10} {:>5}",
                marker,
                category_name(category.kind),
                format_byte_count(category.total),
                category.artifact_count,
            )
        } else if width < 104 {
            format!(
                "{} {:<13} {:>10} {:>5} {:>4}",
                marker,
                category_name(category.kind),
                format_byte_count(category.total),
                category.artifact_count,
                category.old_count
            )
        } else {
            format!(
                "{} {:<13} {:<22} {:>10} {:>5} {:>4}",
                marker,
                category_name(category.kind),
                share,
                format_byte_count(category.total),
                category.artifact_count,
                category.old_count
            )
        }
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
        .max(
            rows.iter()
                .position(|row| Some(row.key()) == selected_key.as_deref())
                .map_or(0, |index| (index + 1).saturating_sub(capacity)),
        )
        .min(rows.len().saturating_sub(capacity));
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

pub(super) fn share_display(category_total: ByteCount, dev_files: ByteCount) -> String {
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
