use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};

use crate::domain::{Artifact, ArtifactKind, ByteCount, DetectionReason, Measurement};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileIdentity {
    pub device: u64,
    pub inode: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupSelection {
    pub path: PathBuf,
    pub parent: Option<PathBuf>,
    pub artifact_identity: Option<FileIdentity>,
    pub parent_identity: Option<FileIdentity>,
    pub kind: ArtifactKind,
    pub detection_reason: DetectionReason,
    pub project_boundary: Option<PathBuf>,
    pub size_at_selection: ByteCount,
    pub latest_modified_at_selection: Measurement<SystemTime>,
    pub selected_at: SystemTime,
}

pub fn cleanup_candidate(artifact: &Artifact) -> bool {
    if artifact.project_boundary.as_deref() == Some(artifact.path.as_path()) {
        return false;
    }
    let name = artifact.path.file_name().and_then(|name| name.to_str());
    match artifact.detection_reason {
        DetectionReason::NodeModulesWithPackageJson => name == Some("node_modules"),
        DetectionReason::VenvWithPyvenvCfg => name == Some(".venv"),
        DetectionReason::NextWithPackageJson => name == Some(".next"),
        DetectionReason::CargoTargetWithManifest => name == Some("target"),
        DetectionReason::KnownToolCache => false,
    }
}

pub fn capture_selection(artifact: &Artifact, selected_at: SystemTime) -> CleanupSelection {
    let parent = artifact.path.parent().map(Path::to_path_buf);
    CleanupSelection {
        artifact_identity: file_identity(&artifact.path),
        parent_identity: parent.as_deref().and_then(file_identity),
        parent,
        path: artifact.path.clone(),
        kind: artifact.kind,
        detection_reason: artifact.detection_reason.clone(),
        project_boundary: artifact.project_boundary.clone(),
        size_at_selection: artifact.size,
        latest_modified_at_selection: artifact.latest_modified.clone(),
        selected_at,
    }
}

fn file_identity(path: &Path) -> Option<FileIdentity> {
    use std::os::unix::fs::MetadataExt;

    let metadata = std::fs::symlink_metadata(path).ok()?;
    Some(FileIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::Completeness;

    #[test]
    fn dependencies_and_build_outputs_are_candidates_but_shared_caches_are_not() {
        let mut artifact = test_artifact("/repo/app/node_modules");
        assert!(cleanup_candidate(&artifact));
        artifact.path = PathBuf::from("/repo/app/target");
        artifact.kind = ArtifactKind::BuildOutput;
        artifact.detection_reason = DetectionReason::CargoTargetWithManifest;
        assert!(cleanup_candidate(&artifact));
        artifact.path = PathBuf::from("/repo/cache");
        artifact.kind = ArtifactKind::ToolCache;
        artifact.detection_reason = DetectionReason::KnownToolCache;
        assert!(!cleanup_candidate(&artifact));
    }

    #[test]
    fn project_roots_and_source_directories_are_not_candidates() {
        for path in ["/repo/project", "/repo/project/src"] {
            let mut artifact = test_artifact(path);
            artifact.kind = ArtifactKind::Dependencies;
            assert!(!cleanup_candidate(&artifact));
        }
    }

    #[test]
    fn an_artifact_that_is_its_own_project_boundary_is_not_a_candidate() {
        let mut artifact = test_artifact("/repo/workspace/target");
        artifact.kind = ArtifactKind::BuildOutput;
        artifact.detection_reason = DetectionReason::CargoTargetWithManifest;
        artifact.project_boundary = Some(artifact.path.clone());

        assert!(!cleanup_candidate(&artifact));
    }

    fn test_artifact(path: &str) -> Artifact {
        Artifact {
            path: PathBuf::from(path),
            kind: ArtifactKind::Dependencies,
            detection_reason: DetectionReason::NodeModulesWithPackageJson,
            size: ByteCount::ZERO,
            latest_modified: Measurement::unknown(),
            shared_files: false,
            project_boundary: None,
        }
    }

    #[test]
    fn capture_stores_path_parent_kind_reason_and_measurements() {
        let root = std::env::temp_dir().join(format!("ghost-c01-capture-{}", std::process::id()));
        let artifact_path = root.join("project").join("node_modules");
        std::fs::create_dir_all(&artifact_path).unwrap();
        let artifact_path = artifact_path.canonicalize().unwrap();
        let modified = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(42);
        let artifact = Artifact {
            path: artifact_path.clone(),
            kind: ArtifactKind::Dependencies,
            detection_reason: DetectionReason::NodeModulesWithPackageJson,
            size: ByteCount::Exact(123),
            latest_modified: Measurement {
                value: Some(modified),
                completeness: Completeness::Complete,
            },
            shared_files: false,
            project_boundary: artifact_path.parent().map(Path::to_path_buf),
        };
        let selected_at = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(100);

        let selection = capture_selection(&artifact, selected_at);

        assert_eq!(selection.path, artifact_path);
        assert_eq!(
            selection.parent,
            artifact.path.parent().map(Path::to_path_buf)
        );
        assert_eq!(selection.kind, ArtifactKind::Dependencies);
        assert_eq!(
            selection.detection_reason,
            DetectionReason::NodeModulesWithPackageJson
        );
        assert_eq!(selection.project_boundary, artifact.project_boundary);
        assert_eq!(selection.size_at_selection, ByteCount::Exact(123));
        assert_eq!(selection.latest_modified_at_selection.value, Some(modified));
        assert_eq!(selection.selected_at, selected_at);
        assert!(selection.artifact_identity.is_some());
        assert!(selection.parent_identity.is_some());
        std::fs::remove_dir_all(root).ok();
    }
}
