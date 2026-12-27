use std::time::SystemTime;

use crate::{
    domain::{Artifact, ArtifactKind, ByteCount, Listener, Observation},
    signals::evaluate_listener_signals,
    summary::{summarize_artifacts, CategorySummary, LargestArtifact},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverviewModel {
    pub dev_files: ByteCount,
    pub artifact_count: usize,
    pub listener_count: Option<usize>,
    pub detached_count: Option<usize>,
    pub ports_stale: bool,
    pub categories: Vec<CategorySummary>,
    pub selected_category: ArtifactKind,
    pub proportions_visible: bool,
}

impl OverviewModel {
    pub fn selected_largest(&self) -> Option<&LargestArtifact> {
        self.categories
            .iter()
            .find(|category| category.kind == self.selected_category)
            .and_then(|category| category.largest.as_ref())
    }
}

pub fn build_overview(
    artifacts: &[Artifact],
    ports: &Observation<Vec<Listener>>,
    scan_final: bool,
    requested_category: Option<ArtifactKind>,
    observed_at: SystemTime,
) -> OverviewModel {
    let dev_files = ByteCount::total(artifacts.iter().map(|artifact| artifact.size));
    let categories = summarize_artifacts(artifacts, observed_at);
    let selected_category = requested_category
        .filter(|requested| {
            categories
                .iter()
                .any(|category| category.kind == *requested)
        })
        .unwrap_or_else(|| categories[0].kind);
    let (listener_count, ports_stale) = match ports {
        Observation::Success { value, .. } | Observation::Partial { value, .. } => {
            (Some(value.len()), false)
        }
        Observation::Stale { value, .. } => (Some(value.len()), true),
        Observation::NotStarted | Observation::InProgress | Observation::Failure { .. } => {
            (None, false)
        }
    };
    let detached_count = ports.value().map(|listeners| {
        listeners
            .iter()
            .filter(|listener| {
                evaluate_listener_signals(listener, observed_at)
                    .detached
                    .is_some()
            })
            .count()
    });

    OverviewModel {
        dev_files,
        artifact_count: artifacts.len(),
        listener_count,
        detached_count,
        ports_stale,
        categories,
        selected_category,
        proportions_visible: scan_final && matches!(dev_files, ByteCount::Exact(_)),
    }
}

pub fn category_name(kind: ArtifactKind) -> &'static str {
    match kind {
        ArtifactKind::Dependencies => "Dependencies",
        ArtifactKind::BuildOutput => "Build outputs",
        ArtifactKind::ToolCache => "Tool caches",
    }
}

#[cfg(test)]
mod tests {
    use std::{
        net::IpAddr,
        path::PathBuf,
        time::{Duration, UNIX_EPOCH},
    };

    use crate::domain::{AddressFamily, DetectionReason, EndpointKey, Measurement};

    use super::*;

    const NOW: SystemTime = UNIX_EPOCH;

    fn artifact(path: &str, kind: ArtifactKind, size: ByteCount) -> Artifact {
        Artifact {
            path: PathBuf::from(path),
            kind,
            detection_reason: DetectionReason::NodeModulesWithPackageJson,
            size,
            latest_modified: Measurement::complete(NOW),
            shared_files: false,
            project_boundary: None,
        }
    }

    fn listener(detached: bool) -> Listener {
        Listener {
            key: EndpointKey {
                pid: 1,
                start_token: "start".to_string(),
                address_family: AddressFamily::Ipv4,
                address: IpAddr::from([127, 0, 0, 1]),
                scope_id: None,
                port: 3000,
            },
            owner_uid: None,
            process_name: None,
            working_directory: Measurement::unknown(),
            project_boundary: None,
            started_at: Measurement::complete(NOW - Duration::from_secs(90_000)),
            has_controlling_terminal: Some(!detached),
        }
    }

    #[test]
    fn categories_are_complete_sorted_and_select_the_largest_initially() {
        let gib = 1024u64 * 1024 * 1024;
        let artifacts = [
            artifact("/cache", ArtifactKind::ToolCache, ByteCount::Exact(8 * gib)),
            artifact(
                "/deps",
                ArtifactKind::Dependencies,
                ByteCount::Exact(18 * gib),
            ),
            artifact(
                "/out",
                ArtifactKind::BuildOutput,
                ByteCount::Exact(12 * gib),
            ),
        ];

        let model = build_overview(&artifacts, &Observation::NotStarted, true, None, NOW);

        assert_eq!(
            model
                .categories
                .iter()
                .map(|category| category.kind)
                .collect::<Vec<_>>(),
            vec![
                ArtifactKind::Dependencies,
                ArtifactKind::BuildOutput,
                ArtifactKind::ToolCache
            ]
        );
        assert_eq!(model.selected_category, ArtifactKind::Dependencies);
        assert_eq!(model.artifact_count, 3);
        assert_eq!(model.dev_files, ByteCount::Exact(38 * gib));
        assert!(model.proportions_visible);
    }

    #[test]
    fn proportions_stay_hidden_before_scan_completion_or_with_unknown_sizes() {
        let artifacts = [artifact(
            "/deps",
            ArtifactKind::Dependencies,
            ByteCount::Exact(1024),
        )];
        let in_progress = build_overview(&artifacts, &Observation::NotStarted, false, None, NOW);
        assert!(!in_progress.proportions_visible);

        let unknown = [artifact(
            "/deps",
            ArtifactKind::Dependencies,
            ByteCount::Unknown,
        )];
        let final_scan = build_overview(&unknown, &Observation::NotStarted, true, None, NOW);
        assert!(!final_scan.proportions_visible);
    }

    #[test]
    fn all_zero_categories_remain_visible_and_dependencies_are_initial_selection() {
        let model = build_overview(&[], &Observation::NotStarted, true, None, NOW);

        assert_eq!(model.categories.len(), 3);
        assert!(model
            .categories
            .iter()
            .all(|category| category.artifact_count == 0 && category.total == ByteCount::Exact(0)));
        assert_eq!(model.selected_category, ArtifactKind::Dependencies);
        assert!(model.proportions_visible);
        assert!(model.selected_largest().is_none());
    }

    #[test]
    fn listener_and_detached_counts_use_current_or_stale_values() {
        let listeners = vec![listener(true), listener(false)];
        let ports = Observation::Stale {
            value: listeners,
            last_success_at: NOW,
            failed_at: NOW,
            issues: Vec::new(),
        };

        let model = build_overview(&[], &ports, true, None, NOW);

        assert_eq!(model.listener_count, Some(2));
        assert_eq!(model.detached_count, Some(1));
        assert!(model.ports_stale);
    }
}
