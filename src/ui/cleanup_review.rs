use super::*;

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
