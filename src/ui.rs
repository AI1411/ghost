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
        ports_list_capacity, sort_listeners, storage_list_capacity, AppTab, CleanupReviewFocus,
        OverviewSearchRow, ProcessStopReviewFocus, ProcessStopReviewPhase, RenderSnapshot,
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
    if snapshot.interaction.process_stop_review.is_some() {
        lines = process_stop_review_text_lines(snapshot, width);
    } else if snapshot.interaction.cleanup_review.is_some() {
        lines = cleanup_review_text_lines(snapshot, width);
    } else if snapshot.interaction.diagnostics_open {
        lines = diagnostic_text_lines(snapshot, width);
    } else if snapshot.interaction.help_open {
        lines = help_text_lines();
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
    }
    frame.render_widget(
        Paragraph::new(lines.into_iter().map(Line::from).collect::<Vec<_>>())
            .wrap(Wrap { trim: false }),
        frame.area(),
    );
}

fn absolute_time(time: SystemTime) -> String {
    let datetime: DateTime<Utc> = time.into();
    datetime.format("%Y-%m-%d %H:%M:%S UTC").to_string()
}

fn issue_cause_name(cause: &IssueCause) -> String {
    match cause {
        IssueCause::PermissionDenied => "permission denied".to_string(),
        IssueCause::NotFound => "not found".to_string(),
        IssueCause::Unsupported => "unsupported".to_string(),
        IssueCause::InvalidData => "invalid data".to_string(),
        IssueCause::Timeout => "timeout".to_string(),
        IssueCause::Overflow => "overflow".to_string(),
        IssueCause::Other(message) => format!("other: {}", sanitize_text(message)),
    }
}

fn issue_subject_name(subject: &IssueSubject) -> String {
    match subject {
        IssueSubject::Path(path) => sanitize_path_bytes(path),
        IssueSubject::Process(pid) => format!("pid {pid}"),
        IssueSubject::System(name) => (*name).to_string(),
    }
}

fn push_issue_lines(lines: &mut Vec<String>, issues: &[IssueDetail]) {
    if issues.is_empty() {
        lines.push("issues: none".to_string());
    } else {
        lines.push(format!("issues: {}", issues.len()));
        for issue in issues {
            lines.push(format!(
                "  {:?} | {} | {} | {}",
                issue.source,
                issue_cause_name(&issue.cause),
                issue_subject_name(&issue.subject),
                sanitize_text(&issue.impact)
            ));
            lines.push(format!(
                "    operation: {} | affected scope: {}",
                sanitize_text(&issue.operation),
                match issue.source {
                    crate::domain::IssueSource::Scope => "scan root",
                    crate::domain::IssueSource::Storage => "storage measurement",
                    crate::domain::IssueSource::Ports => "listener inventory",
                    crate::domain::IssueSource::Volume => "volume usage",
                    crate::domain::IssueSource::Runtime => "runtime coordination",
                }
            ));
        }
    }
}

pub fn diagnostic_text_lines(snapshot: &RenderSnapshot, width: usize) -> Vec<String> {
    let mut lines = vec![
        "DIAGNOSTICS".to_string(),
        String::new(),
        "SCAN ROOTS".to_string(),
    ];
    if snapshot.scan_roots.is_empty() {
        lines.push("  none confirmed".to_string());
    } else {
        for root in &snapshot.scan_roots {
            lines.push(format!(
                "  {} ({})",
                sanitize_path_bytes(&root.path),
                if root.explicit { "explicit" } else { "default" }
            ));
        }
    }
    lines.push(String::new());
    lines.push("EXCLUSIONS".to_string());
    lines.push("  symlinks, hidden directories below roots, .git managed data, trash, ~/Library, and mount boundaries are not followed".to_string());
    lines.push(String::new());

    lines.push("STORAGE ACQUISITION".to_string());
    match &snapshot.disk {
        DiskScanStatus::NotStarted => {
            lines.push("  state: not started - press r to scan".to_string())
        }
        DiskScanStatus::InProgress => lines.push(format!(
            "  state: measuring - {} targets, {} known; wait for completion or press q to quit",
            snapshot.disk_target_count,
            format_byte_count(snapshot.measured_bytes)
        )),
        DiskScanStatus::Success {
            artifacts,
            observed_at,
        } => {
            lines.push(format!(
                "  state: complete at {}",
                absolute_time(*observed_at)
            ));
            if artifacts.is_empty() {
                lines.push("  detected artifacts: zero - check the scan roots above".to_string());
            }
        }
        DiskScanStatus::Partial {
            artifacts,
            observed_at,
            issues,
        } => {
            lines.push(format!(
                "  state: partial at {} - {} artifacts are known, {} issues affect the result; press r to retry",
                absolute_time(*observed_at),
                artifacts.len(),
                issues.len()
            ));
        }
        DiskScanStatus::Failure {
            observed_at,
            issues,
        } => {
            lines.push(format!(
                "  state: failed at {} - storage is unknown; press r to retry",
                absolute_time(*observed_at)
            ));
            lines.push(format!("  failure reasons: {}", issues.len()));
        }
    }
    let disk_issues = match &snapshot.disk {
        DiskScanStatus::Partial { issues, .. } | DiskScanStatus::Failure { issues, .. } => {
            issues.as_slice()
        }
        _ => &[],
    };
    push_issue_lines(&mut lines, disk_issues);
    lines.push(String::new());

    lines.push("LISTENER ACQUISITION".to_string());
    match &snapshot.ports {
        Observation::NotStarted => lines.push("  state: not started".to_string()),
        Observation::InProgress => lines.push("  state: measuring".to_string()),
        Observation::Success { value, observed_at } => lines.push(format!(
            "  state: complete at {} - {} endpoints",
            absolute_time(*observed_at),
            value.len()
        )),
        Observation::Partial { value, observed_at, issues } => lines.push(format!(
            "  state: partial at {} - {} endpoints known, {} issues; press r to retry",
            absolute_time(*observed_at),
            value.len(),
            issues.len()
        )),
        Observation::Failure { observed_at, issues } => lines.push(format!(
            "  state: failed at {} - listeners unknown; press r to retry ({} issues)",
            absolute_time(*observed_at),
            issues.len()
        )),
        Observation::Stale { value, last_success_at, failed_at, issues } => lines.push(format!(
            "  state: stale - last success {}, refresh failed at {}; {} endpoints shown, press r to retry ({} issues)",
            absolute_time(*last_success_at),
            absolute_time(*failed_at),
            value.len(),
            issues.len()
        )),
    }
    let port_issues = match &snapshot.ports {
        Observation::Partial { issues, .. }
        | Observation::Failure { issues, .. }
        | Observation::Stale { issues, .. } => issues.as_slice(),
        _ => &[],
    };
    push_issue_lines(&mut lines, port_issues);
    lines.push(String::new());

    lines.push("CURRENT RESULT".to_string());
    let query = snapshot.interaction.active_search();
    if !query.is_empty() {
        let count = match snapshot.interaction.tab {
            AppTab::Overview => overview_search_rows(snapshot).len(),
            AppTab::Storage => snapshot
                .artifacts
                .iter()
                .filter(|item| {
                    artifact_passes_filters(
                        item,
                        &snapshot.interaction.storage_kind_filters,
                        &snapshot.interaction.storage_state_filters,
                    ) && artifact_matches_search(item, query)
                })
                .count(),
            AppTab::Ports => snapshot
                .ports
                .value()
                .map(|listeners| {
                    listeners
                        .iter()
                        .filter(|listener| listener_matches_search(listener, query))
                        .count()
                })
                .unwrap_or(0),
        };
        let storage_unavailable = matches!(snapshot.disk, DiskScanStatus::Failure { .. });
        let ports_unavailable = snapshot.ports.value().is_none();
        let unavailable = match snapshot.interaction.tab {
            AppTab::Storage => storage_unavailable,
            AppTab::Ports => ports_unavailable,
            AppTab::Overview => storage_unavailable && ports_unavailable,
        };
        let incomplete = match snapshot.interaction.tab {
            AppTab::Storage => !matches!(snapshot.disk, DiskScanStatus::Success { .. }),
            AppTab::Ports => !matches!(snapshot.ports, Observation::Success { .. }),
            AppTab::Overview => {
                !matches!(snapshot.disk, DiskScanStatus::Success { .. })
                    || !matches!(snapshot.ports, Observation::Success { .. })
            }
        };
        if unavailable {
            lines.push(format!(
                "  search `{query}` cannot be evaluated because acquisition failed - press r to retry"
            ));
        } else if count == 0 && incomplete {
            lines.push(format!(
                "  search `{query}` has no matches in the currently known rows - acquisition is incomplete; press r to retry"
            ));
        } else if count == 0 {
            lines.push(format!(
                "  search `{query}` has no matching results - Esc clears it"
            ));
        } else if incomplete {
            lines.push(format!(
                "  search `{query}` matches {count} currently known rows - acquisition is incomplete"
            ));
        } else {
            lines.push(format!("  search `{query}` matches {count} rows"));
        }
    } else {
        lines.push("  no active search".to_string());
    }
    lines.push(String::new());
    lines.push("Esc close - Up/Down scroll".to_string());
    lines
        .into_iter()
        .flat_map(|line| wrap_cells(&line, width))
        .collect()
}

pub fn process_stop_review_text_lines(snapshot: &RenderSnapshot, width: usize) -> Vec<String> {
    let Some(review) = snapshot.interaction.process_stop_review.as_ref() else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    match &review.phase {
        ProcessStopReviewPhase::Unavailable(reason) => {
            lines.push("SERVER STOP / Unavailable".to_string());
            lines.push(format!("Stop unavailable: {}", sanitize_text(reason)));
            lines.push(String::new());
            lines.push("No process was signaled.".to_string());
            lines.push("Enter or Esc closes this dialog.".to_string());
        }
        ProcessStopReviewPhase::Confirmation => {
            let Some(target) = review.target.as_ref() else {
                return Vec::new();
            };
            lines.push("SERVER STOP / Confirm".to_string());
            lines.push(format!(
                "Stop PID {} ({}) listening on {}?",
                target.endpoint.pid,
                target
                    .process_name
                    .as_deref()
                    .map(sanitize_text)
                    .unwrap_or_else(|| "unknown".to_string()),
                endpoint_key_display(&target.endpoint)
            ));
            lines.push(format!(
                "Working directory: {}",
                sanitize_path_bytes(&target.working_directory)
            ));
            lines.push(format!(
                "Project boundary: {}",
                target
                    .project_boundary
                    .as_ref()
                    .map(|path| sanitize_path_bytes(path))
                    .unwrap_or_else(|| "unknown".to_string())
            ));
            lines.push(format!("Started: {}", absolute_time(target.started_at)));
            lines.push(String::new());
            lines.push("The process identity, owner, working directory, and listener will be checked again immediately before execution.".to_string());
            lines.push(
                "SIGTERM is requested once. No force kill or automatic retry is used.".to_string(),
            );
            lines.push(String::new());
            let cancel_marker = if review.focus == ProcessStopReviewFocus::Cancel {
                "›"
            } else {
                " "
            };
            let confirm_marker = if review.focus == ProcessStopReviewFocus::Confirm {
                "›"
            } else {
                " "
            };
            lines.push(format!(
                "{cancel_marker} Cancel    {confirm_marker} Stop this server"
            ));
            lines.push("Left/Right choose - Enter confirm choice - Esc back".to_string());
        }
        ProcessStopReviewPhase::Result(report) => {
            lines.push("SERVER STOP / Result".to_string());
            match &report.status {
                ProcessStopExecutionStatus::Signaled => {
                    lines.push("SIGTERM was requested once.".to_string());
                }
                ProcessStopExecutionStatus::NotExecuted(reason) => {
                    lines.push(format!(
                        "No signal was sent: {}",
                        process_stop_hold_reason(*reason)
                    ));
                }
                ProcessStopExecutionStatus::Failed(reason) => {
                    lines.push(format!("Signal request failed: {}", sanitize_text(reason)));
                }
            }
            match &report.post_state {
                ProcessPostState::NotChecked => {
                    lines.push("Current state: not checked".to_string());
                }
                ProcessPostState::Exited => {
                    lines.push("Current state: process exited".to_string());
                }
                ProcessPostState::StillRunning { pid } => {
                    lines.push(format!("Current state: PID {pid} is still running"));
                }
                ProcessPostState::EndpointReused { pid } => {
                    lines.push(format!("Current state: endpoint is now used by PID {pid}"));
                }
                ProcessPostState::Unknown(reason) => {
                    lines.push(format!(
                        "Current state: unknown ({})",
                        sanitize_text(reason)
                    ));
                }
            }
            lines.push("No additional stop was attempted.".to_string());
            lines.push("Enter or Esc closes this dialog.".to_string());
        }
    }

    lines
        .into_iter()
        .flat_map(|line| wrap_cells(&line, width))
        .collect()
}

fn endpoint_key_display(key: &crate::domain::EndpointKey) -> String {
    if key.address.is_unspecified() {
        return format!("*:{}", key.port);
    }
    if key.address.is_ipv6() {
        format!("[{}]:{}", key.address, key.port)
    } else {
        format!("{}:{}", key.address, key.port)
    }
}

fn process_stop_hold_reason(reason: ProcessStopHoldReason) -> &'static str {
    match reason {
        ProcessStopHoldReason::ScanUnavailable => {
            "the current listener state could not be verified"
        }
        ProcessStopHoldReason::ListenerMissing => "the selected listener disappeared",
        ProcessStopHoldReason::IdentityMismatch => "the process identity no longer matches",
        ProcessStopHoldReason::UnsupportedEnvironment => {
            "this environment cannot guarantee safe process identity"
        }
    }
}

pub fn cleanup_review_text_lines(snapshot: &RenderSnapshot, width: usize) -> Vec<String> {
    let Some(review) = snapshot.interaction.cleanup_review.as_ref() else {
        return Vec::new();
    };
    if let Some(execution) = review.execution.as_ref() {
        return cleanup_execution_text_lines(snapshot, review, execution, width);
    }
    let report = &review.report;
    let movable_count = report.movable_count();
    let hold_count = report.items.len().saturating_sub(movable_count);
    let mut lines = vec![
        "REVIEW / Move to Trash".to_string(),
        format!(
            "{} selected - {} movable - {} on hold",
            report.items.len(),
            movable_count,
            hold_count
        ),
        format!(
            "{} will move to Trash. Free space may stay the same until Trash is emptied.",
            format_byte_count(report.movable_size())
        ),
    ];
    if snapshot.cleanup_review_stale {
        lines.push("WARNING confirmation is stale because targets or listeners changed; press c to verify again".to_string());
    }
    lines.push(String::new());

    for item in &report.items {
        let selected = &item.selection;
        match &item.decision {
            CleanupDecision::Candidate => {
                lines.push(format!(
                    "MOVE {}  {}",
                    sanitize_path_bytes(&selected.path),
                    format_byte_count(selected.size_at_selection)
                ));
                lines.push(format!("  {}", cleanup_impact(selected.kind)));
            }
            CleanupDecision::Hold(reason) => {
                lines.push(format!(
                    "HOLD {}  {}",
                    sanitize_path_bytes(&selected.path),
                    format_byte_count(selected.size_at_selection)
                ));
                lines.push(format!("  {}", cleanup_hold_reason(reason)));
            }
        }
    }

    lines.push(String::new());
    lines.push("Before you continue".to_string());
    lines.push("Check for running builds. No process will be stopped.".to_string());
    let cancel_marker = if review.focus == CleanupReviewFocus::Cancel {
        "›"
    } else {
        " "
    };
    let confirm_marker = if review.focus == CleanupReviewFocus::Confirm {
        "›"
    } else {
        " "
    };
    let confirm_label = if snapshot.cleanup_review_stale {
        "Move unavailable - verify again".to_string()
    } else if movable_count == 0 {
        "Move unavailable - all selected items are on hold".to_string()
    } else {
        format!(
            "Move {} {} to Trash",
            movable_count,
            if movable_count == 1 {
                "folder"
            } else {
                "folders"
            }
        )
    };
    lines.push(format!(
        "{cancel_marker} Cancel    {confirm_marker} {confirm_label}"
    ));
    lines.push("Left/Right choose - Enter confirm choice - Esc back - c verify again".to_string());

    lines
        .into_iter()
        .flat_map(|line| wrap_cells(&line, width))
        .collect()
}

fn cleanup_execution_text_lines(
    snapshot: &RenderSnapshot,
    review: &crate::app::CleanupReviewState,
    execution: &crate::cleanup::CleanupExecutionReport,
    width: usize,
) -> Vec<String> {
    let moved = execution
        .items
        .iter()
        .filter(|item| matches!(item.status, CleanupExecutionStatus::Moved { .. }))
        .count();
    let held = execution
        .items
        .iter()
        .filter(|item| matches!(item.status, CleanupExecutionStatus::Held(_)))
        .count();
    let failed = execution
        .items
        .iter()
        .filter(|item| matches!(item.status, CleanupExecutionStatus::Failed { .. }))
        .count();
    let unknown = execution
        .items
        .iter()
        .filter(|item| matches!(item.status, CleanupExecutionStatus::Unknown { .. }))
        .count();
    let moved_size = ByteCount::total(execution.items.iter().filter_map(|item| {
        matches!(item.status, CleanupExecutionStatus::Moved { .. })
            .then_some(item.selection.size_at_selection)
    }));
    let mut lines = vec![
        "REVIEW / Move to Trash result".to_string(),
        format!("{moved} moved - {held} held - {failed} failed - {unknown} unknown"),
        format!("Moved size: {}", format_byte_count(moved_size)),
        cleanup_available_space_line(snapshot, review),
        cleanup_listener_remeasure_line(snapshot),
        String::new(),
    ];

    for item in &execution.items {
        let selected = &item.selection;
        match &item.status {
            CleanupExecutionStatus::Moved { destination } => {
                lines.push(format!(
                    "MOVED {}  {}",
                    sanitize_path_bytes(&selected.path),
                    format_byte_count(selected.size_at_selection)
                ));
                lines.push(format!("  Trash: {}", sanitize_path_bytes(destination)));
            }
            CleanupExecutionStatus::Held(reason) => {
                lines.push(format!(
                    "HELD {}  {}",
                    sanitize_path_bytes(&selected.path),
                    format_byte_count(selected.size_at_selection)
                ));
                lines.push(format!("  {}", cleanup_hold_reason(reason)));
            }
            CleanupExecutionStatus::Failed { reason } => {
                lines.push(format!(
                    "FAILED {}  {}",
                    sanitize_path_bytes(&selected.path),
                    format_byte_count(selected.size_at_selection)
                ));
                lines.push(format!("  {}", sanitize_text(reason)));
            }
            CleanupExecutionStatus::Unknown { reason } => {
                lines.push(format!(
                    "UNKNOWN {}  {}",
                    sanitize_path_bytes(&selected.path),
                    format_byte_count(selected.size_at_selection)
                ));
                lines.push(format!("  {}", sanitize_text(reason)));
            }
        }
    }

    lines.push(String::new());
    lines.push("No item was moved more than once in this execution.".to_string());
    lines.push(
        "Held, failed, and unknown items remain selected only for a fresh confirmation."
            .to_string(),
    );
    lines.push("Enter or Esc closes this result.".to_string());
    lines
        .into_iter()
        .flat_map(|line| wrap_cells(&line, width))
        .collect()
}

fn cleanup_available_space_line(
    snapshot: &RenderSnapshot,
    review: &crate::app::CleanupReviewState,
) -> String {
    let Some(after) = snapshot.volume.as_ref() else {
        return if matches!(
            snapshot.disk,
            DiskScanStatus::InProgress | DiskScanStatus::NotStarted
        ) {
            "Available space: measuring after cleanup".to_string()
        } else {
            "Available space: remeasurement unavailable; item results are unchanged".to_string()
        };
    };
    let Some(before) = review.volume_before_execution.as_ref() else {
        return format!(
            "Available space after cleanup: {}",
            format_byte_count(after.available)
        );
    };
    format!(
        "Available space: {} → {} ({})",
        format_byte_count(before.available),
        format_byte_count(after.available),
        byte_count_difference(before.available, after.available)
    )
}

fn byte_count_difference(before: ByteCount, after: ByteCount) -> String {
    match (before, after) {
        (ByteCount::Exact(before), ByteCount::Exact(after)) if after >= before => {
            format!("+{}", format_byte_count(ByteCount::Exact(after - before)))
        }
        (ByteCount::Exact(before), ByteCount::Exact(after)) => {
            format!("-{}", format_byte_count(ByteCount::Exact(before - after)))
        }
        _ => "difference unknown".to_string(),
    }
}

fn cleanup_listener_remeasure_line(snapshot: &RenderSnapshot) -> String {
    match &snapshot.ports {
        Observation::NotStarted | Observation::InProgress => {
            "Listeners: measuring after cleanup".to_string()
        }
        Observation::Success { .. } => "Listeners: updated after cleanup".to_string(),
        Observation::Partial { .. } => "Listeners: partially updated after cleanup".to_string(),
        Observation::Stale { .. } => {
            "Listeners: latest refresh failed; older data is shown".to_string()
        }
        Observation::Failure { .. } => {
            "Listeners: remeasurement failed; item results are unchanged".to_string()
        }
    }
}

fn cleanup_impact(kind: crate::domain::ArtifactKind) -> &'static str {
    match kind {
        crate::domain::ArtifactKind::Dependencies => {
            "Dependencies must be reinstalled before the next build."
        }
        crate::domain::ArtifactKind::BuildOutput => {
            "Build output will be rebuilt by the next build."
        }
        crate::domain::ArtifactKind::ToolCache => "Tool caches are not cleanup targets.",
    }
}

fn cleanup_hold_reason(reason: &CleanupHoldReason) -> String {
    match reason {
        CleanupHoldReason::Missing(path) => {
            format!(
                "The target or a parent is missing: {}",
                sanitize_path_bytes(path)
            )
        }
        CleanupHoldReason::Symlink(path) => {
            format!(
                "A link appeared in the target path: {}",
                sanitize_path_bytes(path)
            )
        }
        CleanupHoldReason::Inaccessible { path, kind } => format!(
            "The target cannot be inspected at {} ({kind:?})",
            sanitize_path_bytes(path)
        ),
        CleanupHoldReason::PermissionDenied(path) => format!(
            "Permission is insufficient to move the target from {}",
            sanitize_path_bytes(path)
        ),
        CleanupHoldReason::IdentityUnknown => {
            "The target identity recorded at selection cannot be verified".to_string()
        }
        CleanupHoldReason::Replaced => {
            "The target or its parent was replaced after selection".to_string()
        }
        CleanupHoldReason::ClassificationChanged => {
            "The target type or detection evidence changed after selection".to_string()
        }
        CleanupHoldReason::ClassificationUnknown => {
            "The target type cannot be determined now".to_string()
        }
        CleanupHoldReason::BoundaryChanged => {
            "The project boundary changed after selection".to_string()
        }
        CleanupHoldReason::BoundaryMissing => {
            "No project boundary was found for this item".to_string()
        }
        CleanupHoldReason::BoundaryUnknown => {
            "The project boundary cannot be determined now".to_string()
        }
        CleanupHoldReason::PortsUnavailable => {
            "The latest listener state is unavailable or incomplete".to_string()
        }
        CleanupHoldReason::Live => "A new listener was detected after selection".to_string(),
        CleanupHoldReason::UnsupportedEnvironment => {
            "This environment cannot guarantee a safe move to Trash".to_string()
        }
    }
}

pub fn help_text_lines() -> Vec<String> {
    vec![
        "HELP".to_string(),
        String::new(),
        "KEYS".to_string(),
        "  q / Ctrl-C quit".to_string(),
        "  Tab or 1/2/3 move between Overview, Storage, and Ports".to_string(),
        "  Up/Down/PgUp/PgDn move selection or scroll details".to_string(),
        "  Enter open detail or commit search".to_string(),
        "  Esc close detail/help/diagnostics, clear search, or return".to_string(),
        "  r rescan storage and listeners".to_string(),
        "  / search; typing q or digits while editing enters text".to_string(),
        "  f edit Storage kind/state filters".to_string(),
        "  s cycle sorting in Storage or Ports".to_string(),
        "  Space select/unselect a dependency or build output for later cleanup review".to_string(),
        "  c review selected cleanup targets; Cancel is selected first".to_string(),
        "  x review stopping the selected listener; Cancel is selected first".to_string(),
        "  p jump from an artifact to its related listeners".to_string(),
        "  i show scan scope, failures, times, and recovery guidance".to_string(),
        "  ? show this help".to_string(),
        String::new(),
        "LABELS".to_string(),
        "  LIVE    related to a currently listening process".to_string(),
        "  OLD     latest modification is at least 60 days old".to_string(),
        "  LARGE   measured size is at least 1 GiB".to_string(),
        "  PARTIAL some size or timestamp data is missing".to_string(),
        "  SHARED  hard-linked files are shared with another artifact".to_string(),
        "  DETACHED listener process has no controlling terminal".to_string(),
        "  STALE   latest listener refresh failed; older data is shown".to_string(),
        String::new(),
        "Partial or failed acquisition never turns unknown values into exact values. Press r to retry acquisition.".to_string(),
        "Esc close".to_string(),
    ]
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
            "STORAGE - {filter} - {} items, {} - {} selected",
            filtered.len(),
            format_byte_count(filtered_total),
            snapshot.interaction.cleanup_selections.len()
        )];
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
            "sort: {} - f filter - s sort - Space select - c review",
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

fn cleanup_selection_mark(
    item: &crate::app::ArtifactPresentation,
    snapshot: &RenderSnapshot,
) -> &'static str {
    if snapshot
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

fn artifact_line(
    item: &crate::app::ArtifactPresentation,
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
    if width < 80 {
        let endpoint_width = width.saturating_sub(32).max(10);
        let endpoint = truncate_cells_middle(&endpoint, endpoint_width);
        let process = truncate_cells(&process, 10);
        return truncate_cells(
            &format!(
                "{marker} {endpoint} {process:<10} {:>5} {signal}",
                listener.key.pid
            ),
            width,
        );
    }
    if width < 104 {
        return truncate_cells(
            &format!(
                "{marker}{endpoint:<21} {process:<12} {:>5} {:>6} {signal}",
                listener.key.pid, uptime
            ),
            width,
        );
    }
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
            domain::{
                Artifact, ArtifactKind, ByteCount, Completeness, DetectionReason, Measurement,
            },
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
                shared_files: false,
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

        snapshot.interaction.cleanup_selections.clear();
        let mut cache = item.clone();
        cache.artifact.path = PathBuf::from("/cache/npm");
        cache.artifact.kind = ArtifactKind::ToolCache;
        cache.artifact.detection_reason = DetectionReason::KnownToolCache;
        assert_eq!(cleanup_selection_mark(&cache, &snapshot), "[-]");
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
                diagnostics_open: false,
                help_open: false,
                overlay_scroll: 0,
                selection_key: None,
                scroll: 0,
                detail_key: None,
                detail_scroll: 0,
                port_key_filter: None,
                ports_return: Vec::new(),
                cleanup_selections: Vec::new(),
                cleanup_review: None,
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
}
