use ratatui::{widgets::Clear, Frame};

pub fn clear(frame: &mut Frame<'_>) {
    frame.render_widget(Clear, frame.area());
}

use ratatui::{
    text::Line,
    widgets::{Paragraph, Wrap},
};

use crate::{
    app::{AppTab, RenderSnapshot},
    display::{sanitize_path_bytes, sanitize_text, truncate_cells, truncate_cells_middle},
    domain::{ByteCount, Observation},
    overview::category_name,
    runtime::DiskScanStatus,
    summary::format_byte_count,
};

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
        AppTab::Overview => lines.extend(overview_text_lines(snapshot, width)),
        AppTab::Storage => lines.extend(storage_text_lines(snapshot, width, height)),
        AppTab::Ports => lines.extend(ports_text_lines(snapshot, width, height)),
    }
    frame.render_widget(
        Paragraph::new(lines.into_iter().map(Line::from).collect::<Vec<_>>())
            .wrap(Wrap { trim: false }),
        frame.area(),
    );
}

fn overview_text_lines(snapshot: &RenderSnapshot, width: usize) -> Vec<String> {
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
    let filter = snapshot
        .interaction
        .storage_kind_filter
        .map(category_name)
        .unwrap_or("all");
    let filtered = snapshot
        .artifacts
        .iter()
        .filter(|item| {
            snapshot
                .interaction
                .storage_kind_filter
                .is_none_or(|kind| item.artifact.kind == kind)
        })
        .collect::<Vec<_>>();
    let capacity = height.saturating_sub(7).max(1);
    let scroll = snapshot
        .interaction
        .scroll
        .min(filtered.len().saturating_sub(1));
    let mut lines = vec![format!("STORAGE - {filter}")];
    lines.extend(
        filtered
            .iter()
            .skip(scroll)
            .take(capacity)
            .map(|item| artifact_line(item, width)),
    );
    let remaining = filtered.len().saturating_sub(scroll + capacity);
    if remaining > 0 {
        lines.push(format!("... {remaining} more (PageDown)"));
    }
    lines
}

fn artifact_line(item: &crate::app::ArtifactPresentation, width: usize) -> String {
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
    let size = match item.artifact.size {
        ByteCount::Unknown => "?".to_string(),
        count => format_byte_count(count),
    };
    let path = truncate_cells_middle(
        &sanitize_path_bytes(&item.artifact.path),
        width.saturating_sub(24),
    );
    format!("{} {:>10} {}", path, size, labels.join(" "))
}

fn ports_text_lines(snapshot: &RenderSnapshot, width: usize, height: usize) -> Vec<String> {
    let mut lines = vec!["PORTS".to_string()];
    if let Some(listeners) = snapshot.ports.value() {
        let capacity = height.saturating_sub(7).max(1);
        let scroll = snapshot
            .interaction
            .scroll
            .min(listeners.len().saturating_sub(1));
        lines.extend(
            listeners
                .iter()
                .skip(scroll)
                .take(capacity)
                .map(|listener| {
                    let name = listener
                        .process_name
                        .as_deref()
                        .map(sanitize_text)
                        .unwrap_or_else(|| "?".to_string());
                    truncate_cells(
                        &format!(
                            "{:>5} pid {:>5} {} {}",
                            listener.key.port, listener.key.pid, name, listener.key.address
                        ),
                        width,
                    )
                }),
        );
        let remaining = listeners.len().saturating_sub(scroll + capacity);
        if remaining > 0 {
            lines.push(format!("... {remaining} more (PageDown)"));
        }
    } else {
        lines.push("listeners unavailable".to_string());
    }
    lines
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
}
