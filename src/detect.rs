use std::{
    io,
    path::{Path, PathBuf},
};

use crate::domain::{IssueCause, IssueDetail, IssueSource, IssueSubject};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ArtifactKind {
    NodeModules,
    PythonVirtualEnvironment,
    NextBuildOutput,
    RustTarget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ArtifactCategory {
    Dependencies,
    BuildOutput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DetectionRule {
    NodeModulesWithPackageJson,
    PythonVirtualEnvironmentWithPyvenvCfg,
    NextBuildOutputWithPackageJson,
    RustTargetWithCargoToml,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactCandidate {
    pub path: PathBuf,
    pub kind: ArtifactKind,
    pub category: ArtifactCategory,
    pub evidence: DetectionEvidence,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectionEvidence {
    pub rule: DetectionRule,
    pub marker: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArtifactDetection {
    Candidate(ArtifactCandidate),
    NotArtifact,
    Inconclusive(IssueDetail),
}

pub fn detect_artifact(path: &Path) -> ArtifactDetection {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) => return ArtifactDetection::Inconclusive(issue_for_path(path, &error)),
    };
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return ArtifactDetection::NotArtifact;
    }

    let Some(name) = path.file_name() else {
        return ArtifactDetection::NotArtifact;
    };

    if name == "node_modules" {
        detect_with_parent_marker(
            path,
            "package.json",
            ArtifactKind::NodeModules,
            ArtifactCategory::Dependencies,
            DetectionRule::NodeModulesWithPackageJson,
        )
    } else if name == ".venv" {
        detect_with_inner_marker(
            path,
            "pyvenv.cfg",
            ArtifactKind::PythonVirtualEnvironment,
            ArtifactCategory::Dependencies,
            DetectionRule::PythonVirtualEnvironmentWithPyvenvCfg,
        )
    } else if name == ".next" {
        detect_with_parent_marker(
            path,
            "package.json",
            ArtifactKind::NextBuildOutput,
            ArtifactCategory::BuildOutput,
            DetectionRule::NextBuildOutputWithPackageJson,
        )
    } else if name == "target" {
        match std::fs::symlink_metadata(path.join("Cargo.toml")) {
            Ok(_) => ArtifactDetection::NotArtifact,
            Err(error) if error.kind() == io::ErrorKind::NotFound => detect_with_parent_marker(
                path,
                "Cargo.toml",
                ArtifactKind::RustTarget,
                ArtifactCategory::BuildOutput,
                DetectionRule::RustTargetWithCargoToml,
            ),
            Err(error) => {
                ArtifactDetection::Inconclusive(issue_for_path(&path.join("Cargo.toml"), &error))
            }
        }
    } else {
        ArtifactDetection::NotArtifact
    }
}

fn detect_with_parent_marker(
    path: &Path,
    marker_name: &str,
    kind: ArtifactKind,
    category: ArtifactCategory,
    rule: DetectionRule,
) -> ArtifactDetection {
    let Some(parent) = path.parent() else {
        return ArtifactDetection::NotArtifact;
    };
    detect_with_marker(path, parent.join(marker_name), kind, category, rule)
}

fn detect_with_inner_marker(
    path: &Path,
    marker_name: &str,
    kind: ArtifactKind,
    category: ArtifactCategory,
    rule: DetectionRule,
) -> ArtifactDetection {
    detect_with_marker(path, path.join(marker_name), kind, category, rule)
}

fn detect_with_marker(
    path: &Path,
    marker: PathBuf,
    kind: ArtifactKind,
    category: ArtifactCategory,
    rule: DetectionRule,
) -> ArtifactDetection {
    match std::fs::symlink_metadata(&marker) {
        Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => {
            ArtifactDetection::Candidate(ArtifactCandidate {
                path: path.to_path_buf(),
                kind,
                category,
                evidence: DetectionEvidence { rule, marker },
            })
        }
        Ok(_) => ArtifactDetection::NotArtifact,
        Err(error) if error.kind() == io::ErrorKind::NotFound => ArtifactDetection::NotArtifact,
        Err(error) => ArtifactDetection::Inconclusive(issue_for_path(&marker, &error)),
    }
}

fn issue_for_path(path: &Path, error: &io::Error) -> IssueDetail {
    IssueDetail {
        source: IssueSource::Storage,
        operation: "inspect detection marker".to_string(),
        subject: IssueSubject::Path(path.to_path_buf()),
        cause: match error.kind() {
            io::ErrorKind::PermissionDenied => IssueCause::PermissionDenied,
            io::ErrorKind::NotFound => IssueCause::NotFound,
            _ => IssueCause::Other(error.to_string()),
        },
        impact: "artifact detection is uncertain".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canonical_tempdir() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().canonicalize().expect("canonical tempdir");
        (temp, root)
    }

    fn candidate(path: &Path) -> ArtifactCandidate {
        match detect_artifact(path) {
            ArtifactDetection::Candidate(candidate) => candidate,
            other => panic!("expected candidate, got {other:?}"),
        }
    }

    #[test]
    fn four_supported_artifacts_are_classified_with_evidence() {
        let (_temp, root) = canonical_tempdir();
        let node = root.join("node-project/node_modules");
        let venv = root.join("python-project/.venv");
        let next = root.join("next-project/.next");
        let target = root.join("rust-project/target");
        for path in [&node, &venv, &next, &target] {
            std::fs::create_dir_all(path).expect("artifact directory");
        }
        std::fs::write(root.join("node-project/package.json"), "{}").expect("node marker");
        std::fs::write(venv.join("pyvenv.cfg"), "").expect("venv marker");
        std::fs::write(root.join("next-project/package.json"), "{}").expect("next marker");
        std::fs::write(root.join("rust-project/Cargo.toml"), "").expect("rust marker");

        let node = candidate(&node);
        assert_eq!(node.kind, ArtifactKind::NodeModules);
        assert_eq!(node.category, ArtifactCategory::Dependencies);
        assert_eq!(
            node.evidence.rule,
            DetectionRule::NodeModulesWithPackageJson
        );
        assert_eq!(node.evidence.marker, root.join("node-project/package.json"));

        let venv = candidate(&venv);
        assert_eq!(venv.kind, ArtifactKind::PythonVirtualEnvironment);
        assert_eq!(venv.category, ArtifactCategory::Dependencies);
        assert_eq!(
            venv.evidence.marker,
            root.join("python-project/.venv/pyvenv.cfg")
        );

        let next = candidate(&next);
        assert_eq!(next.kind, ArtifactKind::NextBuildOutput);
        assert_eq!(next.category, ArtifactCategory::BuildOutput);

        let target = candidate(&target);
        assert_eq!(target.kind, ArtifactKind::RustTarget);
        assert_eq!(target.category, ArtifactCategory::BuildOutput);
        assert_eq!(target.evidence.marker, root.join("rust-project/Cargo.toml"));
    }

    #[test]
    fn same_names_without_regular_marker_files_are_rejected() {
        let (_temp, root) = canonical_tempdir();
        let node = root.join("node_modules");
        let venv = root.join(".venv");
        let next = root.join(".next");
        let target = root.join("target");
        for path in [&node, &venv, &next, &target] {
            std::fs::create_dir_all(path).expect("artifact directory");
        }

        for path in [&node, &venv, &next, &target] {
            assert_eq!(detect_artifact(path), ArtifactDetection::NotArtifact);
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_marker_files_are_fake_markers() {
        use std::os::unix::fs::symlink;

        let (_temp, root) = canonical_tempdir();
        let project = root.join("project");
        let node = project.join("node_modules");
        std::fs::create_dir_all(&node).expect("artifact directory");
        std::fs::write(root.join("real-package.json"), "{}").expect("real file");
        symlink(root.join("real-package.json"), project.join("package.json"))
            .expect("marker symlink");

        assert_eq!(detect_artifact(&node), ArtifactDetection::NotArtifact);
    }

    #[test]
    fn a_rust_project_named_target_is_not_a_build_output() {
        let (_temp, root) = canonical_tempdir();
        let target_project = root.join("workspace/target");
        std::fs::create_dir_all(&target_project).expect("target project");
        std::fs::write(root.join("workspace/Cargo.toml"), "[workspace]").expect("workspace marker");
        std::fs::write(target_project.join("Cargo.toml"), "[package]").expect("package marker");

        assert_eq!(
            detect_artifact(&target_project),
            ArtifactDetection::NotArtifact
        );
    }

    #[test]
    fn dist_and_build_are_not_detected_from_names_alone() {
        let (_temp, root) = canonical_tempdir();
        for name in ["dist", "build"] {
            let path = root.join(name);
            std::fs::create_dir_all(&path).expect("output directory");
            assert_eq!(detect_artifact(&path), ArtifactDetection::NotArtifact);
        }
    }

    #[test]
    fn artifact_itself_can_be_detected_when_used_as_scan_root() {
        let (_temp, root) = canonical_tempdir();
        let artifact = root.join("project/target");
        std::fs::create_dir_all(&artifact).expect("artifact directory");
        std::fs::write(root.join("project/Cargo.toml"), "").expect("rust marker");

        let detected = candidate(&artifact);
        assert_eq!(detected.path, artifact);
    }

    #[cfg(unix)]
    #[test]
    fn inaccessible_marker_is_inconclusive() {
        use std::os::unix::fs::PermissionsExt;

        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let (_temp, root) = canonical_tempdir();
        let project = root.join("project");
        let node = project.join("node_modules");
        std::fs::create_dir_all(&node).expect("artifact directory");
        std::fs::write(project.join("package.json"), "{}").expect("node marker");
        std::fs::set_permissions(&project, std::fs::Permissions::from_mode(0o0)).expect("chmod");

        let result = detect_artifact(&node);
        std::fs::set_permissions(&project, std::fs::Permissions::from_mode(0o700))
            .expect("restore");

        assert!(matches!(result, ArtifactDetection::Inconclusive(_)));
    }
}
