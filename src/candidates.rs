use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use crate::domain::{ArtifactKind, DetectionReason};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CandidateSource {
    Scan,
    KnownCache,
    ExplicitRoot,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateInput {
    pub path: PathBuf,
    pub kind: ArtifactKind,
    pub detection_reason: DetectionReason,
    pub source: CandidateSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedCandidate {
    pub path: PathBuf,
    pub kind: ArtifactKind,
    pub detection_reason: DetectionReason,
    pub sources: BTreeSet<CandidateSource>,
}

pub fn merge_candidates(inputs: impl IntoIterator<Item = CandidateInput>) -> Vec<MergedCandidate> {
    let mut by_path = BTreeMap::<Vec<u8>, MergedCandidate>::new();

    for input in inputs {
        let key = path_key(&input.path);
        by_path
            .entry(key)
            .and_modify(|candidate| {
                if (input.kind, &input.detection_reason)
                    < (candidate.kind, &candidate.detection_reason)
                {
                    candidate.kind = input.kind;
                    candidate.detection_reason = input.detection_reason.clone();
                }
                candidate.sources.insert(input.source);
            })
            .or_insert_with(|| MergedCandidate {
                path: input.path,
                kind: input.kind,
                detection_reason: input.detection_reason,
                sources: BTreeSet::from([input.source]),
            });
    }

    let mut merged = Vec::new();
    for candidate in by_path.into_values() {
        if merged
            .iter()
            .any(|parent: &MergedCandidate| candidate.path.strip_prefix(&parent.path).is_ok())
        {
            continue;
        }
        merged.push(candidate);
    }
    merged
}

fn path_key(path: &Path) -> Vec<u8> {
    path.as_os_str().as_encoded_bytes().to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(path: &str, source: CandidateSource) -> CandidateInput {
        CandidateInput {
            path: PathBuf::from(path),
            kind: ArtifactKind::Dependencies,
            detection_reason: DetectionReason::NodeModulesWithPackageJson,
            source,
        }
    }

    #[test]
    fn duplicate_candidates_appear_once_with_all_sources() {
        let merged = merge_candidates([
            input("/home/a/node_modules", CandidateSource::Scan),
            input("/home/a/node_modules", CandidateSource::ExplicitRoot),
        ]);

        assert_eq!(merged.len(), 1);
        assert_eq!(
            merged[0].sources,
            BTreeSet::from([CandidateSource::Scan, CandidateSource::ExplicitRoot])
        );
    }

    #[test]
    fn conflicting_duplicate_metadata_is_deterministic() {
        let mut first = input("/home/a/node_modules", CandidateSource::Scan);
        first.kind = ArtifactKind::BuildOutput;
        first.detection_reason = DetectionReason::CargoTargetWithManifest;
        let mut second = input("/home/a/node_modules", CandidateSource::KnownCache);
        second.kind = ArtifactKind::Dependencies;
        second.detection_reason = DetectionReason::NodeModulesWithPackageJson;

        let forward = merge_candidates([first.clone(), second.clone()]);
        let reverse = merge_candidates([second, first]);

        assert_eq!(forward, reverse);
        assert_eq!(forward[0].kind, ArtifactKind::Dependencies);
        assert_eq!(
            forward[0].detection_reason,
            DetectionReason::NodeModulesWithPackageJson
        );
    }

    #[test]
    fn nested_candidates_keep_only_the_outer_candidate() {
        let merged = merge_candidates([
            input("/home/a/project/node_modules", CandidateSource::Scan),
            input("/home/a/project", CandidateSource::ExplicitRoot),
            input("/home/b/node_modules", CandidateSource::Scan),
        ]);

        assert_eq!(
            merged
                .iter()
                .map(|candidate| candidate.path.as_path())
                .collect::<Vec<_>>(),
            [
                Path::new("/home/a/project"),
                Path::new("/home/b/node_modules")
            ]
        );
    }

    #[test]
    fn result_is_deterministic_for_reversed_input_order() {
        let forward = merge_candidates([
            input("/home/a/node_modules", CandidateSource::Scan),
            input("/home/b/node_modules", CandidateSource::Scan),
            input("/home/a", CandidateSource::ExplicitRoot),
        ]);
        let reverse = merge_candidates([
            input("/home/a", CandidateSource::ExplicitRoot),
            input("/home/b/node_modules", CandidateSource::Scan),
            input("/home/a/node_modules", CandidateSource::Scan),
        ]);

        assert_eq!(forward, reverse);
        assert_eq!(forward.len(), 2);
        assert_eq!(forward[0].path, PathBuf::from("/home/a"));
        assert_eq!(forward[1].path, PathBuf::from("/home/b/node_modules"));
    }

    #[test]
    fn same_name_in_another_directory_is_not_removed() {
        let merged = merge_candidates([
            input("/home/a/node_modules", CandidateSource::Scan),
            input("/home/b/node_modules", CandidateSource::Scan),
        ]);

        assert_eq!(merged.len(), 2);
    }
}
