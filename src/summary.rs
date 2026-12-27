use std::{
    collections::BTreeMap,
    path::PathBuf,
    time::{Duration, SystemTime},
};

use crate::domain::{Artifact, ArtifactKind, ByteCount, Completeness};

const OLD_THRESHOLD: Duration = Duration::from_secs(60 * 86_400);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategorySummary {
    pub kind: ArtifactKind,
    pub artifact_count: usize,
    pub total: ByteCount,
    pub old_count: usize,
    pub largest: Option<LargestArtifact>,
    pub proportions_visible: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LargestArtifact {
    pub path: PathBuf,
    pub size: ByteCount,
}

pub fn summarize_artifacts(artifacts: &[Artifact], now: SystemTime) -> Vec<CategorySummary> {
    let mut grouped = BTreeMap::<ArtifactKind, Vec<&Artifact>>::new();
    for artifact in artifacts {
        grouped.entry(artifact.kind).or_default().push(artifact);
    }

    let mut summaries = [
        ArtifactKind::Dependencies,
        ArtifactKind::BuildOutput,
        ArtifactKind::ToolCache,
    ]
    .into_iter()
    .map(|kind| {
        let artifacts = grouped.remove(&kind).unwrap_or_default();
        let total = ByteCount::total(artifacts.iter().map(|artifact| artifact.size));
        let old_count = artifacts
            .iter()
            .filter(|artifact| is_old(artifact, now))
            .count();
        let largest = artifacts
            .iter()
            .filter_map(|artifact| {
                artifact.size.lower_bound().map(|size| {
                    (
                        size,
                        artifact.path.as_os_str().as_encoded_bytes().to_vec(),
                        LargestArtifact {
                            path: artifact.path.clone(),
                            size: artifact.size,
                        },
                    )
                })
            })
            .max_by(|(left_size, left_path, _), (right_size, right_path, _)| {
                left_size
                    .cmp(right_size)
                    .then_with(|| right_path.cmp(left_path))
            })
            .map(|(_, _, largest)| largest);

        CategorySummary {
            kind,
            artifact_count: artifacts.len(),
            total,
            old_count,
            largest,
            proportions_visible: matches!(total, ByteCount::Exact(_)),
        }
    })
    .collect::<Vec<_>>();

    summaries.sort_by(|left, right| {
        right
            .total
            .lower_bound()
            .cmp(&left.total.lower_bound())
            .then_with(|| left.kind.cmp(&right.kind))
    });
    summaries
}

fn is_old(artifact: &Artifact, now: SystemTime) -> bool {
    if artifact.latest_modified.completeness != Completeness::Complete {
        return false;
    }
    artifact
        .latest_modified
        .value
        .and_then(|modified| now.duration_since(modified).ok())
        .is_some_and(|age| age >= OLD_THRESHOLD)
}

pub fn format_byte_count(count: ByteCount) -> String {
    match count {
        ByteCount::Exact(bytes) => format_binary_bytes(bytes),
        ByteCount::AtLeast(bytes) => format!(">= {}", format_binary_bytes(bytes)),
        ByteCount::Unknown => "?".to_string(),
    }
}

pub fn format_binary_bytes(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut unit = 0;
    let mut scale = 1u128;
    let bytes = u128::from(bytes);
    while unit + 1 < UNITS.len() && bytes >= scale * 1024 {
        unit += 1;
        scale *= 1024;
    }
    if unit == 0 {
        return format!("{bytes} B");
    }

    let tenths = (bytes * 10 + scale / 2) / scale;
    format!("{}.{} {}", tenths / 10, tenths % 10, UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{DetectionReason, Measurement};
    use std::time::UNIX_EPOCH;

    fn artifact(path: &str, size: ByteCount, modified: Option<SystemTime>) -> Artifact {
        Artifact {
            path: PathBuf::from(path),
            kind: ArtifactKind::Dependencies,
            detection_reason: DetectionReason::NodeModulesWithPackageJson,
            size,
            latest_modified: match modified {
                Some(modified) => Measurement::complete(modified),
                None => Measurement::unknown(),
            },
            shared_files: false,
            project_boundary: None,
        }
    }

    #[test]
    fn raw_totals_match_the_category_breakdown() {
        let now = UNIX_EPOCH + Duration::from_secs(100 * 86_400);
        let artifacts = [
            artifact("/a", ByteCount::Exact(100), Some(now - OLD_THRESHOLD)),
            artifact("/b", ByteCount::AtLeast(200), Some(now)),
            artifact("/c", ByteCount::Unknown, Some(now - OLD_THRESHOLD)),
        ];

        let summaries = summarize_artifacts(&artifacts, now);

        assert_eq!(summaries.len(), 3);
        assert_eq!(summaries[0].artifact_count, 3);
        assert_eq!(summaries[0].total, ByteCount::AtLeast(300));
        assert_eq!(summaries[0].old_count, 2);
        assert!(!summaries[0].proportions_visible);
    }

    #[test]
    fn exact_zero_and_unknown_remain_distinct() {
        let zero = summarize_artifacts(
            &[artifact("/zero", ByteCount::Exact(0), None)],
            SystemTime::now(),
        );
        let unknown = summarize_artifacts(
            &[artifact("/unknown", ByteCount::Unknown, None)],
            SystemTime::now(),
        );

        assert!(zero
            .iter()
            .all(|summary| summary.total == ByteCount::Exact(0)));
        assert!(zero[0].proportions_visible);
        let unknown_dependencies = unknown
            .iter()
            .find(|summary| summary.kind == ArtifactKind::Dependencies)
            .unwrap();
        assert_eq!(unknown_dependencies.total, ByteCount::Unknown);
        assert!(!unknown_dependencies.proportions_visible);
    }

    #[test]
    fn tied_largest_artifact_uses_path_order() {
        let artifacts = [
            artifact("/z", ByteCount::Exact(10), None),
            artifact("/a", ByteCount::Exact(10), None),
        ];

        let summaries = summarize_artifacts(&artifacts, SystemTime::now());

        assert_eq!(
            summaries[0]
                .largest
                .as_ref()
                .map(|largest| largest.path.as_path()),
            Some(std::path::Path::new("/a"))
        );
    }

    #[test]
    fn binary_display_uses_one_decimal_only_at_rendering_boundary() {
        assert_eq!(format_binary_bytes(1023), "1023 B");
        assert_eq!(format_binary_bytes(1024), "1.0 KiB");
        assert_eq!(format_binary_bytes(1024 * 1024 * 1024), "1.0 GiB");
        assert_eq!(format_binary_bytes(1024 * 1024 * 1024 - 1), "1024.0 MiB");
    }

    #[test]
    fn values_that_round_to_same_display_keep_distinct_raw_totals() {
        let gib = 1024u64 * 1024 * 1024;
        let artifacts = [
            artifact("/a", ByteCount::Exact(gib), None),
            artifact("/b", ByteCount::Exact(gib + 4 * 1024 * 1024), None),
        ];
        let summaries = summarize_artifacts(&artifacts, SystemTime::now());

        assert_eq!(
            format_binary_bytes(gib),
            format_binary_bytes(gib + 4 * 1024 * 1024)
        );
        assert_eq!(
            summaries[0].total,
            ByteCount::Exact(gib * 2 + 4 * 1024 * 1024)
        );
        assert_eq!(format_byte_count(ByteCount::AtLeast(gib)), ">= 1.0 GiB");
        assert_eq!(format_byte_count(ByteCount::Unknown), "?");
    }
}
