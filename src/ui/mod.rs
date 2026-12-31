mod cleanup_review;
mod diagnostics;
mod footer;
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
            artifact_key, detail_capacity, list_capacity, listener_key, listener_matches_search,
            overview_search_rows, ports_list_capacity, sort_listeners, storage_list_capacity,
            ArtifactPresentation, OverviewSearchRow, RenderSnapshot,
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
    let prefix = if width >= cell_width(&full) + 10 {
        full.as_str()
    } else {
        "/"
    };
    let budget = width.saturating_sub(cell_width(prefix) + 1);
    let mut remaining = budget;
    let mut start = query.len();
    for (index, cluster) in query.grapheme_indices(true).rev() {
        let Some(rest) = remaining.checked_sub(cell_width(cluster)) else {
            break;
        };
        remaining = rest;
        start = index;
    }
    truncate_cells(&format!("{prefix}{}▏", &query[start..]), width)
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
    let (mut lines, mut bottom) = if let Some(mut overlay) = overlay_layout(snapshot, width, height)
    {
        let scroll = snapshot.interaction.overlay_scroll.min(overlay.max_scroll);
        overlay.lines.drain(..scroll);
        (overlay.lines, overlay.choices)
    } else {
        let mut lines = vec![search_header(&snapshot.interaction, width), disk, ports];
        match snapshot.interaction.tab {
            AppTab::Overview => lines.extend(overview_text_lines(snapshot, width, height)),
            AppTab::Storage => lines.extend(storage_text_lines(snapshot, width, height)),
            AppTab::Ports => lines.extend(ports_text_lines(snapshot, width, height)),
        }
        (lines, Vec::new())
    };
    bottom.push(footer::key_hints(snapshot, width));
    let body_height = height.saturating_sub(bottom.len());
    if snapshot.interaction.process_stop_review.is_none()
        && snapshot.interaction.cleanup_review.is_none()
        && !snapshot.interaction.diagnostics_open
        && !snapshot.interaction.help_open
        && !snapshot.interaction.history_open
        && snapshot.interaction.detail_key.is_none()
    {
        let header_rows = match snapshot.interaction.tab {
            AppTab::Storage => 1,
            AppTab::Ports => 4,
            AppTab::Overview if !snapshot.interaction.active_search().is_empty() => 2,
            AppTab::Overview => 0,
        };
        for line in lines.iter_mut().take(3 + header_rows) {
            if crate::display::cell_width(line) > width {
                *line = truncate_cells(line, width);
            }
        }
    }
    let mut body = frame.area();
    body.height = body_height as u16;
    let mut footer = frame.area();
    footer.y += body.height;
    footer.height -= body.height;
    frame.render_widget(
        Paragraph::new(lines.into_iter().map(Line::from).collect::<Vec<_>>())
            .wrap(Wrap { trim: false }),
        body,
    );
    frame.render_widget(
        Paragraph::new(bottom.into_iter().map(Line::from).collect::<Vec<_>>()),
        footer,
    );
}

pub(crate) struct OverlayLayout {
    lines: Vec<String>,
    choices: Vec<String>,
    pub(crate) max_scroll: usize,
}

pub(crate) fn overlay_layout(
    snapshot: &RenderSnapshot,
    width: usize,
    height: usize,
) -> Option<OverlayLayout> {
    let state = &snapshot.interaction;
    let (mut lines, has_choices) = if let Some(review) = &state.process_stop_review {
        (
            process_stop_review_text_lines(snapshot, width),
            matches!(review.phase, ProcessStopReviewPhase::Confirmation),
        )
    } else if let Some(review) = &state.cleanup_review {
        (
            cleanup_review_text_lines(snapshot, width),
            review.execution.is_none(),
        )
    } else if state.diagnostics_open {
        (diagnostic_text_lines(snapshot, width), false)
    } else if state.history_open {
        let mut lines = wrap_cells("TCP HISTORY · all ports · UTC · newest first", width);
        if state.port_history.is_empty() {
            lines.extend(wrap_cells(
                "No changes observed between complete scans.",
                width,
            ));
        }
        for event in state.port_history.iter() {
            lines.extend(wrap_cells(event, width));
        }
        (lines, false)
    } else if state.help_open {
        (wrapped_help(width), false)
    } else {
        return None;
    };
    let mut choices = Vec::new();
    if has_choices {
        if let Some(buttons) = lines.pop() {
            choices = wrap_cells(&buttons, width);
            if choices.len() >= height.saturating_sub(1) {
                lines.append(&mut choices);
            }
        }
    }
    let visible = detail_capacity(height).min(height.saturating_sub(1 + choices.len()));
    let max_scroll = lines.len().saturating_sub(visible);
    Some(OverlayLayout {
        lines,
        choices,
        max_scroll,
    })
}
