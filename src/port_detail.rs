use std::time::SystemTime;

use chrono::{DateTime, Utc};

use crate::{
    app::ArtifactPresentation,
    display::{sanitize_path_bytes, sanitize_text, wrap_cells},
    domain::{ArtifactKind, ByteCount, Listener},
    overview::category_name,
    summary::format_byte_count,
};

pub(crate) fn bind_scope(address: std::net::IpAddr) -> &'static str {
    let address = address.to_canonical();
    if address.is_unspecified() {
        "ALL"
    } else if address.is_loopback() {
        "LOCAL"
    } else {
        "IP"
    }
}

pub fn port_detail_lines(
    listener: &Listener,
    artifacts: &[ArtifactPresentation],
    width: usize,
) -> Vec<String> {
    let width = width.max(1);
    let key = &listener.key;
    let mut lines = Vec::new();
    push_detail_line(&mut lines, "PORT DETAIL", width);
    push_detail_line(
        &mut lines,
        &format!(
            "Endpoint: {}:{} ({:?})",
            key.address, key.port, key.address_family
        ),
        width,
    );
    push_detail_line(
        &mut lines,
        &format!("Bind scope: {}", bind_scope(key.address)),
        width,
    );
    push_detail_line(&mut lines, &format!("PID: {}", key.pid), width);
    push_detail_line(
        &mut lines,
        &format!(
            "Process: {}",
            listener
                .process_name
                .as_deref()
                .map(sanitize_text)
                .unwrap_or_else(|| "unknown".to_string())
        ),
        width,
    );
    push_detail_line(
        &mut lines,
        &format!("Start token: {}", sanitize_text(&key.start_token)),
        width,
    );
    match listener.started_at.value {
        Some(started) => push_detail_line(
            &mut lines,
            &format!(
                "Started: {} ({})",
                format_absolute_time(started),
                age_description(started)
            ),
            width,
        ),
        None => {
            push_detail_line(&mut lines, "Started: unknown", width);
            push_detail_line(
                &mut lines,
                "Start time is unknown because the platform did not provide a readable process start time.",
                width,
            );
        }
    }
    match listener.working_directory.value.as_ref() {
        Some(path) => push_detail_line(
            &mut lines,
            &format!("Working directory: {}", sanitize_path_bytes(path)),
            width,
        ),
        None => {
            push_detail_line(&mut lines, "Working directory: unknown", width);
            push_detail_line(
                &mut lines,
                "The working directory could not be read for this process; PID and endpoint remain known.",
                width,
            );
        }
    }
    push_detail_line(
        &mut lines,
        &format!(
            "Project boundary: {}",
            listener
                .project_boundary
                .as_ref()
                .map(|path| sanitize_path_bytes(path))
                .unwrap_or_else(|| "unknown".to_string())
        ),
        width,
    );
    push_detail_line(
        &mut lines,
        &format!(
            "Controlling terminal: {}",
            match listener.has_controlling_terminal {
                Some(true) => "yes",
                Some(false) => "no (DETACHED)",
                None => "unknown",
            }
        ),
        width,
    );

    let related = artifacts
        .iter()
        .filter(|item| {
            item.artifact.kind != ArtifactKind::ToolCache
                && listener.project_boundary.is_some()
                && item.artifact.project_boundary == listener.project_boundary
        })
        .collect::<Vec<_>>();
    if related.is_empty() {
        push_detail_line(&mut lines, "Related artifacts: none", width);
    } else {
        push_detail_line(
            &mut lines,
            &format!("Related artifacts: {}", related.len()),
            width,
        );
        for item in related {
            push_detail_line(
                &mut lines,
                &format!(
                    "- {} {} {}",
                    category_name(item.artifact.kind),
                    size_description(item.artifact.size),
                    sanitize_path_bytes(&item.artifact.path)
                ),
                width,
            );
        }
    }
    lines
}

fn push_detail_line(lines: &mut Vec<String>, text: &str, width: usize) {
    lines.extend(wrap_cells(text, width));
}

fn size_description(size: ByteCount) -> String {
    match size {
        ByteCount::Exact(_) => format!("{} (measured)", format_byte_count(size)),
        ByteCount::AtLeast(_) => format!("{} (lower bound)", format_byte_count(size)),
        ByteCount::Unknown => "unknown".to_string(),
    }
}

fn format_absolute_time(time: SystemTime) -> String {
    let datetime: DateTime<Utc> = time.into();
    datetime.format("%Y-%m-%d %H:%M:%S UTC").to_string()
}

fn age_description(started: SystemTime) -> String {
    let now = SystemTime::now();
    match now.duration_since(started) {
        Ok(duration) => format!("{}s ago", duration.as_secs()),
        Err(_) => "in the future".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::{
        path::PathBuf,
        time::{Duration, UNIX_EPOCH},
    };

    use crate::{
        domain::{Artifact, ArtifactKind, DetectionReason, Measurement},
        signals::ArtifactSignals,
    };

    use super::*;

    fn listener(boundary: &str) -> Listener {
        let mut listener = crate::test_support::listener(3000, 42, "start", Some(boundary));
        listener.process_name = Some("node".to_string());
        listener.has_controlling_terminal = Some(false);
        listener
    }

    fn presentation(path: &str, boundary: &str) -> ArtifactPresentation {
        ArtifactPresentation {
            artifact: Artifact {
                path: PathBuf::from(path),
                kind: ArtifactKind::Dependencies,
                detection_reason: DetectionReason::NodeModulesWithPackageJson,
                size: ByteCount::Exact(100),
                latest_modified: Measurement::complete(UNIX_EPOCH + Duration::from_secs(1)),
                directories: Default::default(),
                shared_files: false,
                cleanup_protected: false,
                project_boundary: Some(PathBuf::from(boundary)),
            },
            live: true,
            signals: ArtifactSignals::default(),
            size_partial: false,
            time_partial: false,
            related_listeners: Vec::new(),
        }
    }

    #[test]
    fn same_named_paths_in_other_boundaries_are_not_related() {
        let listener = listener("/repo/one/app");
        let artifacts = vec![
            presentation("/repo/one/app/node_modules", "/repo/one/app"),
            presentation("/repo/one/app/.next", "/repo/one/app"),
            presentation("/repo/two/app/node_modules", "/repo/two/app"),
        ];

        let text = port_detail_lines(&listener, &artifacts, 100).join("\n");

        assert!(text.contains("Related artifacts: 2"));
        assert!(text.contains("/repo/one/app/node_modules"));
        assert!(text.contains("/repo/one/app/.next"));
        assert!(!text.contains("/repo/two/app/node_modules"));
    }

    #[test]
    fn unknown_boundaries_and_common_caches_are_not_related() {
        let mut unknown_listener = listener("/repo/app");
        unknown_listener.project_boundary = None;
        let mut unknown_cache = presentation("/cache/shared", "/repo/app");
        unknown_cache.artifact.project_boundary = None;
        unknown_cache.artifact.kind = ArtifactKind::ToolCache;
        let mut project_cache = presentation("/repo/app/cache", "/repo/app");
        project_cache.artifact.kind = ArtifactKind::ToolCache;

        let unknown_text = port_detail_lines(&unknown_listener, &[unknown_cache], 100).join(
            "
",
        );
        assert!(unknown_text.contains("Related artifacts: none"));

        let project_text = port_detail_lines(&listener("/repo/app"), &[project_cache], 100).join(
            "
",
        );
        assert!(project_text.contains("Related artifacts: none"));
    }

    #[test]
    fn unreadable_cwd_keeps_pid_endpoint_and_explains_unknown() {
        let text = port_detail_lines(&listener("/repo/app"), &[], 100).join("\n");

        assert!(text.contains("PID: 42"));
        assert!(text.contains("Endpoint: 127.0.0.1:3000"));
        assert!(text.contains("Working directory: unknown"));
        assert!(text.contains("could not be read"));
    }
}
