use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use crate::domain::{Artifact, ArtifactKind, EndpointKey, Listener, Observation};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CorrelationIndex {
    artifact_to_listeners: BTreeMap<PathBuf, BTreeSet<EndpointKey>>,
    listener_to_artifacts: BTreeMap<EndpointKey, BTreeSet<PathBuf>>,
}

impl CorrelationIndex {
    pub fn listeners_for_artifact(&self, artifact_path: &Path) -> Vec<&EndpointKey> {
        self.artifact_to_listeners
            .get(artifact_path)
            .map(|keys| keys.iter().collect())
            .unwrap_or_default()
    }

    pub fn artifacts_for_listener(&self, listener_key: &EndpointKey) -> Vec<&PathBuf> {
        self.listener_to_artifacts
            .get(listener_key)
            .map(|paths| paths.iter().collect())
            .unwrap_or_default()
    }

    pub fn is_live(&self, artifact_path: &Path) -> bool {
        self.artifact_to_listeners
            .get(artifact_path)
            .is_some_and(|listeners| !listeners.is_empty())
    }
}

pub fn build_correlation_index(
    artifacts: &[Artifact],
    current_listeners: &[Listener],
) -> CorrelationIndex {
    let mut artifacts_by_boundary: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
    let mut listeners_by_boundary: BTreeMap<PathBuf, Vec<EndpointKey>> = BTreeMap::new();

    for artifact in artifacts {
        if artifact.kind == ArtifactKind::ToolCache {
            continue;
        }
        if let Some(boundary) = &artifact.project_boundary {
            artifacts_by_boundary
                .entry(boundary.clone())
                .or_default()
                .push(artifact.path.clone());
        }
    }
    for listener in current_listeners {
        if let Some(boundary) = &listener.project_boundary {
            listeners_by_boundary
                .entry(boundary.clone())
                .or_default()
                .push(listener.key.clone());
        }
    }

    let mut index = CorrelationIndex::default();
    for (boundary, artifact_paths) in artifacts_by_boundary {
        let listener_keys = listeners_by_boundary
            .get(&boundary)
            .cloned()
            .unwrap_or_default();
        for artifact_path in artifact_paths {
            for listener_key in &listener_keys {
                index
                    .artifact_to_listeners
                    .entry(artifact_path.clone())
                    .or_default()
                    .insert(listener_key.clone());
                index
                    .listener_to_artifacts
                    .entry(listener_key.clone())
                    .or_default()
                    .insert(artifact_path.clone());
            }
        }
    }
    index
}

pub fn build_correlation_index_from_observation(
    artifacts: &[Artifact],
    listener_observation: &Observation<Vec<Listener>>,
) -> CorrelationIndex {
    match listener_observation {
        Observation::Success { value, .. } | Observation::Partial { value, .. } => {
            build_correlation_index(artifacts, value)
        }
        Observation::NotStarted
        | Observation::InProgress
        | Observation::Failure { .. }
        | Observation::Stale { .. } => build_correlation_index(artifacts, &[]),
    }
}

#[cfg(test)]
mod tests {
    use std::{net::IpAddr, time::SystemTime};

    use crate::domain::{
        AddressFamily, ArtifactKind, ByteCount, Completeness, DetectionReason, EndpointKey,
        Measurement,
    };

    use super::*;

    fn artifact(path: &str, boundary: Option<&str>) -> Artifact {
        Artifact {
            path: PathBuf::from(path),
            kind: ArtifactKind::Dependencies,
            detection_reason: DetectionReason::NodeModulesWithPackageJson,
            size: ByteCount::Exact(10),
            latest_modified: Measurement {
                value: Some(SystemTime::UNIX_EPOCH),
                completeness: Completeness::Complete,
            },
            shared_files: false,
            project_boundary: boundary.map(PathBuf::from),
        }
    }

    fn listener(port: u16, boundary: Option<&str>, token: &str) -> Listener {
        Listener {
            key: EndpointKey {
                pid: 100,
                start_token: token.to_string(),
                address_family: AddressFamily::Ipv4,
                address: IpAddr::from([127, 0, 0, 1]),
                scope_id: None,
                port,
            },
            owner_uid: Some(501),
            process_name: Some("server".to_string()),
            working_directory: Measurement::unknown(),
            project_boundary: boundary.map(PathBuf::from),
            started_at: Measurement::unknown(),
            has_controlling_terminal: Some(true),
        }
    }

    #[test]
    fn many_to_many_relations_are_traversable_from_both_sides() {
        let artifacts = vec![
            artifact("/repo/app/node_modules", Some("/repo/app")),
            artifact("/repo/app/target", Some("/repo/app")),
        ];
        let listeners = vec![
            listener(8080, Some("/repo/app"), "start-a"),
            listener(8081, Some("/repo/app"), "start-b"),
        ];

        let index = build_correlation_index(&artifacts, &listeners);

        assert_eq!(
            index
                .listeners_for_artifact(Path::new("/repo/app/node_modules"))
                .len(),
            2
        );
        assert_eq!(
            index
                .listeners_for_artifact(Path::new("/repo/app/target"))
                .len(),
            2
        );
        assert_eq!(index.artifacts_for_listener(&listeners[0].key).len(), 2);
        assert!(index.is_live(Path::new("/repo/app/node_modules")));
    }

    #[test]
    fn common_caches_are_not_correlated_even_inside_a_boundary() {
        let mut cache = artifact("/repo/app/cache", Some("/repo/app"));
        cache.kind = ArtifactKind::ToolCache;
        let listeners = vec![listener(8080, Some("/repo/app"), "start-a")];

        let index = build_correlation_index(&[cache.clone()], &listeners);

        assert!(!index.is_live(&cache.path));
        assert!(index.artifacts_for_listener(&listeners[0].key).is_empty());
    }

    #[test]
    fn missing_boundaries_and_same_prefix_paths_are_not_live() {
        let artifacts = vec![
            artifact("/cache/npm", None),
            artifact("/repo/application/node_modules", Some("/repo/application")),
        ];
        let listeners = vec![
            listener(8080, None, "start-a"),
            listener(8081, Some("/repo/app"), "start-b"),
        ];

        let index = build_correlation_index(&artifacts, &listeners);

        assert!(!index.is_live(Path::new("/cache/npm")));
        assert!(!index.is_live(Path::new("/repo/application/node_modules")));
        assert!(index.artifacts_for_listener(&listeners[0].key).is_empty());
        assert!(index.artifacts_for_listener(&listeners[1].key).is_empty());
    }

    #[test]
    fn appearance_and_disappearance_change_index_without_changing_artifacts() {
        let artifacts = vec![artifact("/repo/app/node_modules", Some("/repo/app"))];

        let absent = build_correlation_index(&artifacts, &[]);
        assert!(!absent.is_live(Path::new("/repo/app/node_modules")));

        let current = vec![listener(8080, Some("/repo/app"), "start-a")];
        let present = build_correlation_index(&artifacts, &current);
        assert!(present.is_live(Path::new("/repo/app/node_modules")));

        let disappeared = build_correlation_index(&artifacts, &[]);
        assert!(!disappeared.is_live(Path::new("/repo/app/node_modules")));
    }

    #[test]
    fn stale_observation_is_not_live_even_when_it_has_a_previous_value() {
        let artifacts = vec![artifact("/repo/app/node_modules", Some("/repo/app"))];
        let stale = Observation::Stale {
            value: vec![listener(8080, Some("/repo/app"), "start-a")],
            last_success_at: SystemTime::UNIX_EPOCH,
            failed_at: SystemTime::UNIX_EPOCH,
            issues: Vec::new(),
        };

        let index = build_correlation_index_from_observation(&artifacts, &stale);

        assert!(!index.is_live(Path::new("/repo/app/node_modules")));
    }
}
