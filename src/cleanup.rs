use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};

use crate::{
    detect::{detect_artifact, ArtifactCategory, ArtifactDetection, DetectionRule},
    domain::{
        Artifact, ArtifactKind, ByteCount, DetectionReason, Listener, Measurement, Observation,
    },
    platform::{inspect_link_free, LinkInspection, MountTable},
    ports_poll::PortsOutcome,
    ports_scan::scan_ports_once,
    project::{find_project_boundary, BoundaryOutcome},
    trash::{cleanup_environment_supported, move_to_trash, TrashMoveError},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileIdentity {
    pub device: u64,
    pub inode: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupSelection {
    pub protected: bool,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanupDecision {
    Candidate,
    Hold(CleanupHoldReason),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanupHoldReason {
    Protected,
    Missing(PathBuf),
    Symlink(PathBuf),
    Inaccessible {
        path: PathBuf,
        kind: std::io::ErrorKind,
    },
    PermissionDenied(PathBuf),
    IdentityUnknown,
    Replaced,
    ClassificationChanged,
    ClassificationUnknown,
    BoundaryChanged,
    BoundaryMissing,
    BoundaryUnknown,
    PortsUnavailable,
    Live,
    UnsupportedEnvironment,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupItemVerification {
    pub selection: CleanupSelection,
    pub decision: CleanupDecision,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupVerificationReport {
    pub verified_at: SystemTime,
    pub items: Vec<CleanupItemVerification>,
    selection_inputs: Vec<CleanupSelection>,
    ports_input: Observation<Vec<Listener>>,
}

impl CleanupVerificationReport {
    pub fn is_stale_for(
        &self,
        selections: &[CleanupSelection],
        ports: &Observation<Vec<Listener>>,
        mount_table: Option<&MountTable>,
    ) -> bool {
        if self.selection_inputs != selections || self.ports_input != *ports {
            return true;
        }
        verify_cleanup_selections(selections, ports, mount_table, self.verified_at).items
            != self.items
    }

    pub fn movable_count(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.decision == CleanupDecision::Candidate)
            .count()
    }

    pub fn movable_size(&self) -> ByteCount {
        ByteCount::total(
            self.items
                .iter()
                .filter(|item| item.decision == CleanupDecision::Candidate)
                .map(|item| item.selection.size_at_selection),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanupExecutionStatus {
    Moved { destination: PathBuf },
    Held(CleanupHoldReason),
    Failed { reason: String },
    Unknown { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupItemExecution {
    pub selection: CleanupSelection,
    pub status: CleanupExecutionStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupExecutionReport {
    pub executed_at: SystemTime,
    pub items: Vec<CleanupItemExecution>,
}

impl CleanupExecutionReport {
    pub fn moved_count(&self) -> usize {
        self.items
            .iter()
            .filter(|item| matches!(item.status, CleanupExecutionStatus::Moved { .. }))
            .count()
    }
}

pub type CleanupPortsScanner = fn(Option<&MountTable>, SystemTime) -> Observation<Vec<Listener>>;

pub fn execute_cleanup_report(
    report: &CleanupVerificationReport,
    mount_table: Option<&MountTable>,
    executed_at: SystemTime,
) -> CleanupExecutionReport {
    execute_cleanup_report_with_scanner(report, mount_table, executed_at, scan_ports_for_cleanup)
}

#[cfg(test)]
pub(crate) fn execute_cleanup_report_with_scanner(
    report: &CleanupVerificationReport,
    mount_table: Option<&MountTable>,
    executed_at: SystemTime,
    scanner: CleanupPortsScanner,
) -> CleanupExecutionReport {
    execute_cleanup_report_using_scanner(report, mount_table, executed_at, scanner)
}

#[cfg(not(test))]
fn execute_cleanup_report_with_scanner(
    report: &CleanupVerificationReport,
    mount_table: Option<&MountTable>,
    executed_at: SystemTime,
    scanner: CleanupPortsScanner,
) -> CleanupExecutionReport {
    execute_cleanup_report_using_scanner(report, mount_table, executed_at, scanner)
}

fn execute_cleanup_report_using_scanner(
    report: &CleanupVerificationReport,
    mount_table: Option<&MountTable>,
    executed_at: SystemTime,
    scanner: CleanupPortsScanner,
) -> CleanupExecutionReport {
    let fresh_ports = scanner(mount_table, executed_at);
    let items = report
        .items
        .iter()
        .map(|item| {
            let selection = item.selection.clone();
            let status = match &item.decision {
                CleanupDecision::Hold(reason) => CleanupExecutionStatus::Held(reason.clone()),
                CleanupDecision::Candidate => {
                    execute_cleanup_candidate(&selection, &fresh_ports, mount_table)
                }
            };
            CleanupItemExecution { selection, status }
        })
        .collect();
    CleanupExecutionReport { executed_at, items }
}

fn scan_ports_for_cleanup(
    mount_table: Option<&MountTable>,
    observed_at: SystemTime,
) -> Observation<Vec<Listener>> {
    match scan_ports_once(0, mount_table) {
        PortsOutcome::Success { listeners } => Observation::Success {
            value: listeners,
            observed_at,
        },
        PortsOutcome::Partial { listeners, issues } => Observation::Partial {
            value: listeners,
            observed_at,
            issues,
        },
        PortsOutcome::Failure { issues } => Observation::Failure {
            observed_at,
            issues,
        },
    }
}

fn execute_cleanup_candidate(
    selection: &CleanupSelection,
    ports: &Observation<Vec<Listener>>,
    mount_table: Option<&MountTable>,
) -> CleanupExecutionStatus {
    match verify_cleanup_decision(selection, ports, mount_table) {
        CleanupDecision::Hold(reason) => return CleanupExecutionStatus::Held(reason),
        CleanupDecision::Candidate => {}
    }
    let Some(expected_identity) = selection.artifact_identity else {
        return CleanupExecutionStatus::Held(CleanupHoldReason::IdentityUnknown);
    };
    match move_to_trash(&selection.path, expected_identity) {
        Ok(moved) => CleanupExecutionStatus::Moved {
            destination: moved.destination,
        },
        Err(TrashMoveError::IdentityMismatch { .. }) => CleanupExecutionStatus::Unknown {
            reason: "the moved item identity did not match the confirmed target".to_string(),
        },
        Err(error) => {
            let reason = match error {
                TrashMoveError::Unsupported(reason) | TrashMoveError::Failed(reason) => reason,
                TrashMoveError::IdentityMismatch { .. } => unreachable!(),
            };
            if file_identity(&selection.path) == Some(expected_identity) {
                CleanupExecutionStatus::Failed { reason }
            } else {
                CleanupExecutionStatus::Unknown { reason }
            }
        }
    }
}

pub fn verify_cleanup_selections(
    selections: &[CleanupSelection],
    ports: &Observation<Vec<Listener>>,
    mount_table: Option<&MountTable>,
    verified_at: SystemTime,
) -> CleanupVerificationReport {
    CleanupVerificationReport {
        verified_at,
        items: selections
            .iter()
            .map(|selection| verify_cleanup_selection(selection, ports, mount_table))
            .collect(),
        selection_inputs: selections.to_vec(),
        ports_input: ports.clone(),
    }
}

fn verify_cleanup_selection(
    selection: &CleanupSelection,
    ports: &Observation<Vec<Listener>>,
    mount_table: Option<&MountTable>,
) -> CleanupItemVerification {
    let decision = verify_cleanup_decision(selection, ports, mount_table);
    CleanupItemVerification {
        selection: selection.clone(),
        decision,
    }
}

pub(crate) fn verify_cleanup_decision(
    selection: &CleanupSelection,
    ports: &Observation<Vec<Listener>>,
    mount_table: Option<&MountTable>,
) -> CleanupDecision {
    if selection.protected {
        return hold(CleanupHoldReason::Protected);
    }
    match inspect_link_free(&selection.path) {
        LinkInspection::Clear => {}
        LinkInspection::Symlink(path) => return hold(CleanupHoldReason::Symlink(path)),
        LinkInspection::Missing(path) => return hold(CleanupHoldReason::Missing(path)),
        LinkInspection::Inaccessible { path, kind } => {
            return hold(if kind == std::io::ErrorKind::PermissionDenied {
                CleanupHoldReason::PermissionDenied(path)
            } else {
                CleanupHoldReason::Inaccessible { path, kind }
            });
        }
    }

    let Some(parent) = selection
        .parent
        .clone()
        .or_else(|| selection.path.parent().map(Path::to_path_buf))
    else {
        return hold(CleanupHoldReason::IdentityUnknown);
    };
    let Some(artifact_identity) = file_identity(&selection.path) else {
        return hold(CleanupHoldReason::IdentityUnknown);
    };
    let Some(parent_identity) = file_identity(&parent) else {
        return hold(CleanupHoldReason::IdentityUnknown);
    };
    if selection.artifact_identity.is_none()
        || selection.parent_identity.is_none()
        || selection.artifact_identity != Some(artifact_identity)
        || selection.parent_identity != Some(parent_identity)
    {
        return hold(
            if selection.artifact_identity.is_none() || selection.parent_identity.is_none() {
                CleanupHoldReason::IdentityUnknown
            } else {
                CleanupHoldReason::Replaced
            },
        );
    }
    if !std::fs::symlink_metadata(&selection.path)
        .map(|metadata| metadata.is_dir())
        .unwrap_or(false)
    {
        return hold(CleanupHoldReason::Replaced);
    }

    let (kind, detection_reason) = match detect_artifact(&selection.path) {
        ArtifactDetection::Candidate(candidate) => (
            artifact_kind_from_detection(candidate.category),
            detection_reason_from_rule(candidate.evidence.rule),
        ),
        ArtifactDetection::NotArtifact => {
            return hold(CleanupHoldReason::ClassificationChanged);
        }
        ArtifactDetection::Inconclusive(_) => {
            return hold(CleanupHoldReason::ClassificationUnknown);
        }
    };
    if kind != selection.kind || detection_reason != selection.detection_reason {
        return hold(CleanupHoldReason::ClassificationChanged);
    }

    let current_boundary = match find_project_boundary(&parent, mount_table) {
        BoundaryOutcome::Found(boundary) => Some(boundary),
        BoundaryOutcome::NotFound(_) => return hold(CleanupHoldReason::BoundaryMissing),
        BoundaryOutcome::Inconclusive(_) => return hold(CleanupHoldReason::BoundaryUnknown),
    };
    if current_boundary != selection.project_boundary {
        return hold(CleanupHoldReason::BoundaryChanged);
    }

    if !parent_writable(&parent) {
        return hold(CleanupHoldReason::PermissionDenied(parent));
    }
    if !cleanup_environment_supported(
        &selection.path,
        &parent,
        current_boundary.as_deref(),
        mount_table,
    ) {
        return hold(CleanupHoldReason::UnsupportedEnvironment);
    }

    let listeners = match ports {
        Observation::Success { value, .. } => value,
        Observation::NotStarted
        | Observation::InProgress
        | Observation::Partial { .. }
        | Observation::Failure { .. }
        | Observation::Stale { .. } => return hold(CleanupHoldReason::PortsUnavailable),
    };
    if let Some(boundary) = current_boundary {
        if listeners
            .iter()
            .any(|listener| listener.project_boundary.as_ref() == Some(&boundary))
        {
            return hold(CleanupHoldReason::Live);
        }
    }

    CleanupDecision::Candidate
}

fn hold(reason: CleanupHoldReason) -> CleanupDecision {
    CleanupDecision::Hold(reason)
}

fn artifact_kind_from_detection(category: ArtifactCategory) -> ArtifactKind {
    match category {
        ArtifactCategory::Dependencies => ArtifactKind::Dependencies,
        ArtifactCategory::BuildOutput => ArtifactKind::BuildOutput,
    }
}

fn detection_reason_from_rule(rule: DetectionRule) -> DetectionReason {
    match rule {
        DetectionRule::NodeModulesWithPackageJson => DetectionReason::NodeModulesWithPackageJson,
        DetectionRule::PythonVirtualEnvironmentWithPyvenvCfg => DetectionReason::VenvWithPyvenvCfg,
        DetectionRule::NextBuildOutputWithPackageJson => DetectionReason::NextWithPackageJson,
        DetectionRule::RustTargetWithCargoToml => DetectionReason::CargoTargetWithManifest,
    }
}

fn parent_writable(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;

    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    unsafe { libc::access(path.as_ptr(), libc::W_OK | libc::X_OK) == 0 }
}

pub fn cleanup_candidate(artifact: &Artifact) -> bool {
    if artifact.cleanup_protected {
        return false;
    }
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
        protected: artifact.cleanup_protected,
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
    use crate::domain::{AddressFamily, Completeness, EndpointKey};
    use crate::platform::test_mount_table;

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
            directories: Default::default(),
            shared_files: false,
            cleanup_protected: false,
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
            directories: Default::default(),
            shared_files: false,
            cleanup_protected: false,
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

    struct VerificationFixture {
        _temp: tempfile::TempDir,
        project: PathBuf,
        artifact: PathBuf,
    }

    impl VerificationFixture {
        fn new() -> Self {
            let temp = tempfile::TempDir::new().unwrap();
            let root = temp.path().canonicalize().unwrap();
            let project = root.join("project");
            let artifact = project.join("node_modules");
            std::fs::create_dir_all(&artifact).unwrap();
            std::fs::write(project.join("package.json"), "{}").unwrap();
            std::fs::write(artifact.join("index.js"), "x").unwrap();
            Self {
                _temp: temp,
                project,
                artifact,
            }
        }

        fn artifact_model(&self) -> Artifact {
            Artifact {
                path: self.artifact.clone(),
                kind: ArtifactKind::Dependencies,
                detection_reason: DetectionReason::NodeModulesWithPackageJson,
                size: ByteCount::Exact(1),
                latest_modified: Measurement::unknown(),
                directories: Default::default(),
                shared_files: false,
                cleanup_protected: false,
                project_boundary: Some(self.project.clone()),
            }
        }

        fn selection(&self) -> CleanupSelection {
            capture_selection(&self.artifact_model(), SystemTime::UNIX_EPOCH)
        }
    }

    fn successful_ports(
        listeners: Vec<Listener>,
        observed_at: SystemTime,
    ) -> Observation<Vec<Listener>> {
        Observation::Success {
            value: listeners,
            observed_at,
        }
    }

    fn listener_in(project: &Path) -> Listener {
        Listener {
            key: EndpointKey {
                pid: 123,
                start_token: "start".to_string(),
                address_family: AddressFamily::Ipv4,
                address: std::net::IpAddr::from(std::net::Ipv4Addr::LOCALHOST),
                scope_id: None,
                port: 3000,
            },
            owner_uid: None,
            process_name: Some("node".to_string()),
            working_directory: Measurement::unknown(),
            project_boundary: Some(project.to_path_buf()),
            started_at: Measurement::unknown(),
            has_controlling_terminal: None,
        }
    }

    fn verify(
        selection: &CleanupSelection,
        ports: &Observation<Vec<Listener>>,
    ) -> CleanupVerificationReport {
        let mount_table = test_mount_table();
        verify_cleanup_selections(
            std::slice::from_ref(selection),
            ports,
            Some(&mount_table),
            SystemTime::UNIX_EPOCH,
        )
    }

    fn only_decision(report: &CleanupVerificationReport) -> &CleanupDecision {
        &report.items[0].decision
    }

    #[test]
    fn protected_selection_stays_held_during_review_and_execution() {
        let fixture = VerificationFixture::new();
        let mut selection = fixture.selection();
        selection.protected = true;
        let mut report = verify(
            &selection,
            &successful_ports(vec![], SystemTime::UNIX_EPOCH),
        );
        assert_eq!(
            only_decision(&report),
            &CleanupDecision::Hold(CleanupHoldReason::Protected)
        );
        report.items[0].decision = CleanupDecision::Candidate;
        let execution = execute_cleanup_report_with_scanner(
            &report,
            Some(&test_mount_table()),
            SystemTime::UNIX_EPOCH,
            successful_fresh_ports,
        );
        assert_eq!(
            execution.items[0].status,
            CleanupExecutionStatus::Held(CleanupHoldReason::Protected)
        );
        assert!(fixture.artifact.exists());
    }

    #[test]
    fn verification_accepts_an_unchanged_inactive_target() {
        let fixture = VerificationFixture::new();
        let selection = fixture.selection();
        let ports = successful_ports(Vec::new(), SystemTime::UNIX_EPOCH);

        let report = verify(&selection, &ports);

        assert_eq!(only_decision(&report), &CleanupDecision::Candidate);
        assert_eq!(report.movable_count(), 1);
        assert!(!report.is_stale_for(&[selection], &ports, Some(&test_mount_table())));
    }

    #[test]
    fn verification_holds_when_the_target_is_replaced_by_a_link() {
        let fixture = VerificationFixture::new();
        let selection = fixture.selection();
        let elsewhere = fixture.project.join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::remove_dir_all(&fixture.artifact).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &fixture.artifact).unwrap();
        let ports = successful_ports(Vec::new(), SystemTime::UNIX_EPOCH);

        let report = verify(&selection, &ports);

        assert_eq!(
            only_decision(&report),
            &CleanupDecision::Hold(CleanupHoldReason::Symlink(fixture.artifact.clone()))
        );
    }

    #[test]
    fn verification_holds_when_the_target_is_replaced() {
        let fixture = VerificationFixture::new();
        let selection = fixture.selection();
        std::fs::rename(&fixture.artifact, fixture.project.join("replaced-original")).unwrap();
        std::fs::create_dir(&fixture.artifact).unwrap();
        std::fs::write(fixture.artifact.join("index.js"), "new").unwrap();
        let ports = successful_ports(Vec::new(), SystemTime::UNIX_EPOCH);

        let report = verify(&selection, &ports);

        assert_eq!(
            only_decision(&report),
            &CleanupDecision::Hold(CleanupHoldReason::Replaced)
        );
    }

    #[test]
    fn verification_holds_when_a_listener_appears() {
        let fixture = VerificationFixture::new();
        let selection = fixture.selection();
        let before = successful_ports(Vec::new(), SystemTime::UNIX_EPOCH);
        assert_eq!(
            only_decision(&verify(&selection, &before)),
            &CleanupDecision::Candidate
        );
        let ports = successful_ports(
            vec![listener_in(&fixture.project)],
            SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1),
        );

        let report = verify(&selection, &ports);

        assert_eq!(
            only_decision(&report),
            &CleanupDecision::Hold(CleanupHoldReason::Live)
        );
    }

    #[test]
    fn verification_holds_when_listener_acquisition_is_not_complete() {
        let fixture = VerificationFixture::new();
        let selection = fixture.selection();
        for ports in [
            Observation::Failure {
                observed_at: SystemTime::UNIX_EPOCH,
                issues: Vec::new(),
            },
            Observation::Partial {
                value: Vec::new(),
                observed_at: SystemTime::UNIX_EPOCH,
                issues: Vec::new(),
            },
            Observation::InProgress,
        ] {
            let report = verify(&selection, &ports);
            assert_eq!(
                only_decision(&report),
                &CleanupDecision::Hold(CleanupHoldReason::PortsUnavailable)
            );
        }
    }

    #[test]
    fn verification_holds_when_the_parent_write_permission_is_removed() {
        use std::os::unix::fs::PermissionsExt;

        let fixture = VerificationFixture::new();
        let selection = fixture.selection();
        let original = std::fs::metadata(&fixture.project).unwrap().permissions();
        let ports = successful_ports(Vec::new(), SystemTime::UNIX_EPOCH);
        assert_eq!(
            only_decision(&verify(&selection, &ports)),
            &CleanupDecision::Candidate
        );
        std::fs::set_permissions(&fixture.project, std::fs::Permissions::from_mode(0o500)).unwrap();

        let report = verify(&selection, &ports);

        std::fs::set_permissions(&fixture.project, original).unwrap();
        assert_eq!(
            only_decision(&report),
            &CleanupDecision::Hold(CleanupHoldReason::PermissionDenied(fixture.project.clone()))
        );
    }

    #[test]
    fn verification_report_is_invalid_after_the_target_changes_on_disk() {
        let fixture = VerificationFixture::new();
        let selection = fixture.selection();
        let ports = successful_ports(Vec::new(), SystemTime::UNIX_EPOCH);
        let report = verify(&selection, &ports);
        assert!(!report.is_stale_for(&[selection.clone()], &ports, Some(&test_mount_table())));

        std::fs::remove_dir_all(&fixture.artifact).unwrap();

        assert!(report.is_stale_for(&[selection], &ports, Some(&test_mount_table())));
    }

    #[test]
    fn verification_report_is_invalid_after_selections_or_ports_change() {
        let fixture = VerificationFixture::new();
        let selection = fixture.selection();
        let first_time = SystemTime::UNIX_EPOCH;
        let ports = successful_ports(Vec::new(), first_time);
        let report = verify(&selection, &ports);

        assert!(!report.is_stale_for(&[selection.clone()], &ports, Some(&test_mount_table())));
        assert!(report.is_stale_for(&[], &ports, Some(&test_mount_table())));
        let refreshed =
            successful_ports(Vec::new(), first_time + std::time::Duration::from_secs(1));
        assert!(report.is_stale_for(&[selection], &refreshed, Some(&test_mount_table())));
    }

    #[test]
    fn verification_holds_a_candidate_without_a_project_boundary() {
        let temp = tempfile::TempDir::new().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let project = root.join("project");
        let artifact_path = project.join(".venv");
        std::fs::create_dir_all(&artifact_path).unwrap();
        std::fs::write(artifact_path.join("pyvenv.cfg"), "home = /usr/local\n").unwrap();
        let artifact = Artifact {
            path: artifact_path,
            kind: ArtifactKind::Dependencies,
            detection_reason: DetectionReason::VenvWithPyvenvCfg,
            size: ByteCount::Exact(1),
            latest_modified: Measurement::unknown(),
            directories: Default::default(),
            shared_files: false,
            cleanup_protected: false,
            project_boundary: None,
        };
        let selection = capture_selection(&artifact, SystemTime::UNIX_EPOCH);
        let ports = successful_ports(Vec::new(), SystemTime::UNIX_EPOCH);

        let report = verify(&selection, &ports);

        assert_eq!(
            only_decision(&report),
            &CleanupDecision::Hold(CleanupHoldReason::BoundaryMissing)
        );
    }

    fn successful_fresh_ports(
        _mount_table: Option<&MountTable>,
        observed_at: SystemTime,
    ) -> Observation<Vec<Listener>> {
        Observation::Success {
            value: Vec::new(),
            observed_at,
        }
    }

    #[test]
    fn execution_holds_a_changed_target_and_leaves_it_in_place() {
        let fixture = VerificationFixture::new();
        let selection = fixture.selection();
        let ports = successful_ports(Vec::new(), SystemTime::UNIX_EPOCH);
        let report = verify(&selection, &ports);
        assert_eq!(only_decision(&report), &CleanupDecision::Candidate);
        std::fs::rename(&fixture.artifact, fixture.project.join("replaced-original")).unwrap();
        std::fs::create_dir(&fixture.artifact).unwrap();
        std::fs::write(fixture.artifact.join("index.js"), "new").unwrap();
        let mount_table = test_mount_table();

        let execution = execute_cleanup_report_with_scanner(
            &report,
            Some(&mount_table),
            SystemTime::UNIX_EPOCH,
            successful_fresh_ports,
        );

        assert_eq!(
            execution.items[0].status,
            CleanupExecutionStatus::Held(CleanupHoldReason::Replaced)
        );
        assert!(fixture.artifact.is_dir());
        assert_eq!(
            std::fs::read_to_string(fixture.artifact.join("index.js")).unwrap(),
            "new"
        );
    }

    #[test]
    fn execution_holds_when_the_environment_cannot_be_reverified() {
        let fixture = VerificationFixture::new();
        let selection = fixture.selection();
        let ports = successful_ports(Vec::new(), SystemTime::UNIX_EPOCH);
        let report = verify(&selection, &ports);
        assert_eq!(only_decision(&report), &CleanupDecision::Candidate);

        let execution = execute_cleanup_report_with_scanner(
            &report,
            None,
            SystemTime::UNIX_EPOCH,
            successful_fresh_ports,
        );

        assert_eq!(
            execution.items[0].status,
            CleanupExecutionStatus::Held(CleanupHoldReason::UnsupportedEnvironment)
        );
        assert!(fixture.artifact.is_dir());
    }
    #[test]
    fn execution_uses_a_fresh_ports_scan_instead_of_the_review_snapshot() {
        fn failing_fresh_ports(
            _mount_table: Option<&MountTable>,
            observed_at: SystemTime,
        ) -> Observation<Vec<Listener>> {
            Observation::Failure {
                observed_at,
                issues: Vec::new(),
            }
        }

        let fixture = VerificationFixture::new();
        let selection = fixture.selection();
        let stale_ports = successful_ports(Vec::new(), SystemTime::UNIX_EPOCH);
        let report = verify(&selection, &stale_ports);
        assert_eq!(only_decision(&report), &CleanupDecision::Candidate);
        let mount_table = test_mount_table();

        let execution = execute_cleanup_report_with_scanner(
            &report,
            Some(&mount_table),
            SystemTime::UNIX_EPOCH,
            failing_fresh_ports,
        );

        assert_eq!(
            execution.items[0].status,
            CleanupExecutionStatus::Held(CleanupHoldReason::PortsUnavailable)
        );
        assert!(fixture.artifact.is_dir());
    }
}
