mod cleanup_review;
mod diagnostics;
mod help;
mod overview;
mod ports;
mod process_stop_review;
mod shared;
mod storage;
#[cfg(test)]
mod tests;

pub use cleanup_review::cleanup_review_text_lines;
pub use diagnostics::diagnostic_text_lines;
pub use help::help_text_lines;
pub(crate) use help::wrapped_help;
use overview::overview_text_lines;
#[cfg(test)]
use overview::share_display;
#[cfg(test)]
use ports::listener_row;
use ports::ports_text_lines;
pub use process_stop_review::process_stop_review_text_lines;
use shared::{absolute_time, format_elapsed};
pub(crate) use storage::storage_list_layout;
use storage::storage_text_lines;
#[cfg(test)]
use storage::{
    artifact_line, choose_storage_selection, cleanup_selection_mark, selected_summary_lines,
};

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
        view_model::{
            artifact_key, artifact_matches_search, artifact_passes_filters, detail_capacity,
            list_capacity, listener_key, listener_matches_search, overview_search_rows,
            ports_list_capacity, sort_listeners, storage_list_capacity, ArtifactPresentation,
            OverviewSearchRow, RenderSnapshot,
        },
        AppTab, CleanupReviewFocus, ProcessStopReviewFocus, ProcessStopReviewPhase,
    },
    cleanup::{cleanup_candidate, CleanupDecision, CleanupExecutionStatus, CleanupHoldReason},
    display::{
        sanitize_path_bytes, sanitize_text, truncate_cells, truncate_cells_middle, wrap_cells,
    },
    domain::{ByteCount, IssueCause, IssueDetail, IssueSubject, Observation},
    overview::category_name,
    port_detail::port_detail_lines,
    process_stop::{ProcessPostState, ProcessStopExecutionStatus, ProcessStopHoldReason},
    runtime::DiskScanStatus,
    storage_detail::storage_detail_lines,
    summary::format_byte_count,
};
use chrono::{DateTime, Utc};
use std::{collections::HashSet, time::SystemTime};

fn search_header(state: &crate::app::InteractionState, width: usize) -> String {
    use crate::display::cell_width;
    use unicode_segmentation::UnicodeSegmentation;

    let query = sanitize_text(state.active_search());
    if !state.search_editing {
        let header = format!("ghost - {:?} - search: {query}", state.tab);
        if !query.is_empty() && cell_width(&header) > width {
            return truncate_cells_middle(&format!("/{query}"), width);
        }
        return truncate_cells(&header, width);
    }
    let full = format!("ghost - {:?} - editing /", state.tab);
    let hint = "  Enter apply · Esc cancel";
    let (prefix, suffix) = if width >= cell_width(&full) + cell_width(hint) + 10 {
        (full.as_str(), hint)
    } else if width >= 36 {
        ("/", hint)
    } else {
        ("/", "")
    };
    let budget = width.saturating_sub(cell_width(prefix) + cell_width(suffix) + 1);
    let mut remaining = budget;
    let mut start = query.len();
    for (index, cluster) in query.grapheme_indices(true).rev() {
        let Some(rest) = remaining.checked_sub(cell_width(cluster)) else {
            break;
        };
        remaining = rest;
        start = index;
    }
    truncate_cells(&format!("{prefix}{}▏{suffix}", &query[start..]), width)
}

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
        search_header(&snapshot.interaction, width),
        disk,
        ports,
        String::new(),
    ];
    match snapshot.interaction.tab {
        AppTab::Overview => lines.extend(overview_text_lines(snapshot, width, height)),
        AppTab::Storage => lines.extend(storage_text_lines(snapshot, width, height)),
        AppTab::Ports => lines.extend(ports_text_lines(snapshot, width, height)),
    }
    if snapshot.interaction.process_stop_review.is_some() {
        lines = process_stop_review_text_lines(snapshot, width);
    } else if snapshot.interaction.cleanup_review.is_some() {
        lines = cleanup_review_text_lines(snapshot, width);
    } else if snapshot.interaction.diagnostics_open {
        lines = diagnostic_text_lines(snapshot, width);
    } else if snapshot.interaction.help_open {
        lines = wrapped_help(width);
    }
    if snapshot.interaction.process_stop_review.is_some()
        || snapshot.interaction.cleanup_review.is_some()
        || snapshot.interaction.diagnostics_open
        || snapshot.interaction.help_open
    {
        let visible = detail_capacity(height);
        let max_scroll = lines.len().saturating_sub(visible);
        lines = lines
            .into_iter()
            .skip(snapshot.interaction.overlay_scroll.min(max_scroll))
            .collect();
    } else if snapshot.interaction.detail_key.is_none() {
        let header_rows = match snapshot.interaction.tab {
            AppTab::Storage => 1,
            AppTab::Ports => 4,
            AppTab::Overview if !snapshot.interaction.active_search().is_empty() => 2,
            AppTab::Overview => 0,
        };
        for line in lines.iter_mut().take(4 + header_rows) {
            if crate::display::cell_width(line) > width {
                *line = truncate_cells(line, width);
            }
        }
    }
    frame.render_widget(
        Paragraph::new(lines.into_iter().map(Line::from).collect::<Vec<_>>())
            .wrap(Wrap { trim: false }),
        frame.area(),
    );
}
