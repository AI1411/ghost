use super::*;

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
            AppTab::Storage
                if snapshot.interaction.storage_view == crate::app::StorageView::Projects =>
            {
                snapshot.project_rows().len()
            }
            AppTab::Storage
                if snapshot.interaction.storage_view == crate::app::StorageView::Changes =>
            {
                snapshot.changes().len()
            }
            AppTab::Storage => snapshot.visible_artifacts().len(),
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
