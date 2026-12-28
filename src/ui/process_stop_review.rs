use super::*;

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
