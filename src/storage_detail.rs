use std::time::SystemTime;

use chrono::{DateTime, Utc};

use crate::{
    app::ArtifactPresentation,
    display::{sanitize_path_bytes, sanitize_text, wrap_cells},
    domain::{ByteCount, DetectionReason},
    overview::category_name,
    summary::format_byte_count,
};

pub fn storage_detail_lines(item: &ArtifactPresentation, width: usize) -> Vec<String> {
    let width = width.max(1);
    let artifact = &item.artifact;
    let mut lines = Vec::new();
    push_detail_line(&mut lines, "STORAGE DETAIL", width);
    if artifact.cleanup_protected {
        push_detail_line(
            &mut lines,
            "PROTECTED: cleanup disabled by scan settings",
            width,
        );
    }
    push_detail_line(
        &mut lines,
        &format!("Path: {}", sanitize_path_bytes(&artifact.path)),
        width,
    );
    push_detail_line(
        &mut lines,
        &format!("Kind: {}", category_name(artifact.kind)),
        width,
    );
    if artifact.detection_reason == DetectionReason::KnownToolCache {
        if let Some(kind) = crate::cache::cache_kind(&artifact.path) {
            push_detail_line(&mut lines, &format!("Cache: {kind:?} (read only)"), width);
        }
    }
    push_detail_line(
        &mut lines,
        &format!("Size: {}", size_description(artifact.size)),
        width,
    );
    match artifact.latest_modified.value {
        Some(modified) => {
            push_detail_line(
                &mut lines,
                &format!(
                    "Latest modified: {} ({})",
                    format_absolute_time(modified),
                    age_description(modified)
                ),
                width,
            );
            if item.time_partial {
                push_detail_line(
                    &mut lines,
                    "Latest modified is partial; some entries could not be read.",
                    width,
                );
            }
        }
        None => push_detail_line(&mut lines, "Latest modified: unknown", width),
    }
    push_detail_line(
        &mut lines,
        &format!("Detection: {}", detection_name(&artifact.detection_reason)),
        width,
    );
    push_detail_line(
        &mut lines,
        &format!(
            "Project boundary: {}",
            artifact
                .project_boundary
                .as_ref()
                .map(|path| sanitize_path_bytes(path))
                .unwrap_or_else(|| "unknown".to_string())
        ),
        width,
    );
    push_detail_line(
        &mut lines,
        &format!("Judgments: {}", judgment_description(item)),
        width,
    );
    if artifact.shared_files {
        push_detail_line(
            &mut lines,
            "Shared files: yes; hard-linked content is counted once across artifacts.",
            width,
        );
    }
    match artifact.size {
        ByteCount::AtLeast(_) => push_detail_line(
            &mut lines,
            "Size is a lower bound; unmeasured entries are missing, not free space.",
            width,
        ),
        ByteCount::Unknown => push_detail_line(
            &mut lines,
            "Size is unknown because the measurement is missing; it is not free space.",
            width,
        ),
        ByteCount::Exact(_) => {}
    }
    if item.related_listeners.is_empty() {
        push_detail_line(&mut lines, "Related listeners: none", width);
    } else {
        push_detail_line(&mut lines, "Related listeners:", width);
        for listener in &item.related_listeners {
            push_detail_line(
                &mut lines,
                &format!(
                    "- :{} {}(pid {}) at {}",
                    listener.key.port,
                    listener
                        .process_name
                        .as_deref()
                        .map(sanitize_text)
                        .unwrap_or_else(|| "?".to_string()),
                    listener.key.pid,
                    listener.key.address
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

fn judgment_description(item: &ArtifactPresentation) -> String {
    let mut parts = Vec::new();
    if item.live {
        parts.push("LIVE (a current listener is associated)".to_string());
    }
    if let Some(old) = &item.signals.old {
        parts.push(format!(
            "OLD ({}s old, threshold {}s)",
            old.age_seconds, old.threshold_seconds
        ));
    }
    if let Some(large) = &item.signals.large {
        let basis = if large.lower_bound_only {
            "lower bound"
        } else {
            "measured"
        };
        parts.push(format!(
            "LARGE ({} bytes {basis}, threshold {} bytes)",
            large.bytes, large.threshold_bytes
        ));
    }
    if item.size_partial || item.time_partial {
        parts.push("PARTIAL (some measurement data is missing)".to_string());
    }
    if parts.is_empty() {
        "none".to_string()
    } else {
        parts.join("; ")
    }
}

fn detection_name(reason: &DetectionReason) -> &'static str {
    match reason {
        DetectionReason::NodeModulesWithPackageJson => "node_modules with package.json",
        DetectionReason::VenvWithPyvenvCfg => "Python venv with pyvenv.cfg",
        DetectionReason::NextWithPackageJson => ".next with package.json",
        DetectionReason::CargoTargetWithManifest => "Cargo target with Cargo.toml",
        DetectionReason::KnownToolCache => "known tool cache",
    }
}

fn format_absolute_time(time: SystemTime) -> String {
    let datetime: DateTime<Utc> = time.into();
    datetime.format("%Y-%m-%d %H:%M:%S UTC").to_string()
}

fn age_description(modified: SystemTime) -> String {
    let now = SystemTime::now();
    match now.duration_since(modified) {
        Ok(duration) => format!("{}s ago", duration.as_secs()),
        Err(_) => "in the future".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::{
        net::IpAddr,
        path::PathBuf,
        time::{Duration, UNIX_EPOCH},
    };

    use crate::{
        app::ArtifactPresentation,
        domain::{AddressFamily, Artifact, ArtifactKind, EndpointKey, Listener, Measurement},
        signals::{ArtifactSignals, LargeEvidence, OldEvidence},
    };

    use super::*;

    fn presentation(size: ByteCount) -> ArtifactPresentation {
        let artifact = Artifact {
            path: PathBuf::from("/repo/長い-project/node_modules"),
            kind: ArtifactKind::Dependencies,
            detection_reason: DetectionReason::NodeModulesWithPackageJson,
            size,
            latest_modified: Measurement::complete(UNIX_EPOCH),
            directories: Default::default(),
            shared_files: true,
            cleanup_protected: false,
            project_boundary: Some(PathBuf::from("/repo/長い-project")),
        };
        ArtifactPresentation {
            artifact,
            live: true,
            signals: ArtifactSignals {
                old: Some(OldEvidence {
                    latest_modified: UNIX_EPOCH,
                    observed_at: UNIX_EPOCH + Duration::from_secs(60 * 86_400),
                    age_seconds: 60 * 86_400,
                    threshold_seconds: 60 * 86_400,
                }),
                large: Some(LargeEvidence {
                    bytes: 2 * 1024 * 1024 * 1024,
                    lower_bound_only: true,
                    threshold_bytes: 1024 * 1024 * 1024,
                }),
            },
            size_partial: !matches!(size, ByteCount::Exact(_)),
            time_partial: false,
            related_listeners: vec![Listener {
                key: EndpointKey {
                    pid: 42,
                    start_token: "start".to_string(),
                    address_family: AddressFamily::Ipv4,
                    address: IpAddr::from([127, 0, 0, 1]),
                    scope_id: None,
                    port: 3000,
                },
                owner_uid: None,
                process_name: Some("node".to_string()),
                working_directory: Measurement::unknown(),
                project_boundary: Some(PathBuf::from("/repo/長い-project")),
                started_at: Measurement::unknown(),
                has_controlling_terminal: Some(true),
            }],
        }
    }

    #[test]
    fn detail_explains_evidence_and_lower_bound_without_calling_it_freeable() {
        let lines = storage_detail_lines(
            &presentation(ByteCount::AtLeast(2 * 1024 * 1024 * 1024)),
            40,
        )
        .join("\n");

        assert!(lines.contains("1970-01-01 00:00:00 UTC"));
        assert!(lines.contains("lower bound"));
        let flattened = lines.replace('\n', "");
        assert!(flattened.contains("unmeasured entries are missing, not free space"));
        assert!(flattened.contains("OLD (5184000s old, threshold 5184000s)"));
        assert!(flattened.contains("LARGE (2147483648 bytes lower bound"));
        assert!(flattened.contains("hard-linked content is counted once"));
        assert!(flattened.contains(":3000 node(pid 42)"));
        assert!(!lines.contains("解放可能"));

        let narrow_lines = storage_detail_lines(
            &presentation(ByteCount::AtLeast(2 * 1024 * 1024 * 1024)),
            20,
        );
        assert!(narrow_lines
            .iter()
            .all(|line| unicode_width::UnicodeWidthStr::width(line.as_str()) <= 20));
    }

    #[test]
    fn unknown_size_and_missing_time_stay_distinct() {
        let mut item = presentation(ByteCount::Unknown);
        item.artifact.latest_modified = Measurement::unknown();
        let lines = storage_detail_lines(&item, 40).join("\n");

        assert!(lines.contains("Size: unknown"));
        assert!(lines.contains("Latest modified: unknown"));
        assert!(lines.replace('\n', "").contains("measurement is missing"));
    }
}
