use std::{
    cell::RefCell,
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex,
    },
    thread::JoinHandle,
};

use crate::{
    cache::{probe_in_scope, CachePlatform, CacheRejection, CacheStatus},
    candidates::{merge_candidates, CandidateInput, CandidateSource},
    detect::{detect_artifact, ArtifactCategory, ArtifactDetection, DetectionRule},
    domain::{
        Artifact, ArtifactKind, ByteCount, DetectionReason, IssueCause, IssueDetail, IssueSource,
        IssueSubject,
    },
    measure::{measure_tree_with_registry_and_control, HardlinkRegistry, MeasureConfig},
    platform::MountTable,
    project::{BoundaryOutcome, ProjectBoundaryFinder},
    scope::ScanRoot,
    volume::{measure_volume, VolumeUsage},
    walk::{walk_root_with_control, WalkConfig},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskWorkerEvent {
    Progress {
        generation: u64,
        target_count: usize,
        measured_bytes: ByteCount,
    },
    Artifact {
        generation: u64,
        artifact: Artifact,
    },
    Volume {
        generation: u64,
        usage: VolumeUsage,
    },
    Completed {
        generation: u64,
        completion: DiskWorkerCompletion,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskWorkerCompletion {
    Success,
    Partial { issues: Vec<IssueDetail> },
    Failure { issues: Vec<IssueDetail> },
}

#[derive(Debug)]
struct QueueState {
    events: VecDeque<DiskWorkerEvent>,
    capacity: usize,
    closed: bool,
    canceled: bool,
    waiting_confirmed: usize,
}

struct QueueInner {
    state: Mutex<QueueState>,
    available: Condvar,
    space: Condvar,
}

#[derive(Clone)]
pub struct ScanEventQueue {
    inner: Arc<QueueInner>,
}

impl ScanEventQueue {
    pub fn new(capacity: usize) -> Self {
        Self {
            inner: Arc::new(QueueInner {
                state: Mutex::new(QueueState {
                    events: VecDeque::new(),
                    capacity: capacity.max(1),
                    closed: false,
                    canceled: false,
                    waiting_confirmed: 0,
                }),
                available: Condvar::new(),
                space: Condvar::new(),
            }),
        }
    }

    pub fn try_pop(&self) -> Option<DiskWorkerEvent> {
        let mut state = self.inner.state.lock().unwrap();
        let event = state.events.pop_front();
        if event.is_some() {
            self.inner.space.notify_one();
        }
        event
    }

    pub fn pop(&self) -> Option<DiskWorkerEvent> {
        let mut state = self.inner.state.lock().unwrap();
        loop {
            if let Some(event) = state.events.pop_front() {
                self.inner.space.notify_one();
                return Some(event);
            }
            if state.closed || state.canceled {
                return None;
            }
            state = self.inner.available.wait(state).unwrap();
        }
    }

    pub fn close(&self) {
        let mut state = self.inner.state.lock().unwrap();
        state.closed = true;
        self.inner.available.notify_all();
        self.inner.space.notify_all();
    }

    fn cancel(&self) {
        let mut state = self.inner.state.lock().unwrap();
        state.canceled = true;
        state.closed = true;
        self.inner.available.notify_all();
        self.inner.space.notify_all();
    }

    fn send_progress(&self, event: DiskWorkerEvent) -> bool {
        let mut state = self.inner.state.lock().unwrap();
        if state.closed || state.canceled {
            return false;
        }
        let generation = event_generation(&event);
        if let Some(position) = state.events.iter().position(|queued| {
            matches!(queued, DiskWorkerEvent::Progress { generation: queued_generation, .. } if *queued_generation == generation)
        }) {
            state.events.remove(position);
            state.events.push_back(event);
        } else if state.events.len() < state.capacity {
            state.events.push_back(event);
        }
        self.inner.available.notify_one();
        true
    }

    fn send_confirmed(&self, event: DiskWorkerEvent) -> bool {
        let mut state = self.inner.state.lock().unwrap();
        loop {
            if state.closed || state.canceled {
                return false;
            }
            if state.events.len() < state.capacity {
                state.events.push_back(event);
                self.inner.available.notify_one();
                return true;
            }
            if let Some(position) = state
                .events
                .iter()
                .position(|queued| matches!(queued, DiskWorkerEvent::Progress { .. }))
            {
                state.events.remove(position);
                state.events.push_back(event);
                self.inner.available.notify_one();
                return true;
            }

            state.waiting_confirmed += 1;
            let next_state = self.inner.space.wait(state).unwrap();
            state = next_state;
            state.waiting_confirmed = state.waiting_confirmed.saturating_sub(1);
        }
    }

    #[cfg(test)]
    fn waiting_confirmed(&self) -> usize {
        self.inner.state.lock().unwrap().waiting_confirmed
    }
}

fn event_generation(event: &DiskWorkerEvent) -> u64 {
    match event {
        DiskWorkerEvent::Progress { generation, .. }
        | DiskWorkerEvent::Artifact { generation, .. }
        | DiskWorkerEvent::Volume { generation, .. }
        | DiskWorkerEvent::Completed { generation, .. } => *generation,
    }
}

#[derive(Debug, Clone)]
pub struct DiskWorkerPlan {
    pub protected: crate::scope::PathSet,
    pub excludes: crate::scope::PathSet,
    pub roots: Vec<ScanRoot>,
    pub home: PathBuf,
    pub trash_paths: Vec<PathBuf>,
    pub cache_platform: CachePlatform,
    pub mount_table: Option<MountTable>,
    pub initial_issues: Vec<IssueDetail>,
}

pub struct DiskWorkerHandle {
    pub queue: ScanEventQueue,
    cancel: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl DiskWorkerHandle {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.queue.cancel();
    }

    pub fn is_finished(&self) -> bool {
        self.join.as_ref().is_some_and(|join| join.is_finished())
    }

    pub fn join(mut self) {
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

pub fn spawn_disk_worker(
    generation: u64,
    plan: DiskWorkerPlan,
    queue_capacity: usize,
) -> DiskWorkerHandle {
    let queue = ScanEventQueue::new(queue_capacity);
    let cancel = Arc::new(AtomicBool::new(false));
    let thread_queue = queue.clone();
    let thread_cancel = cancel.clone();

    let join = std::thread::spawn(move || {
        run_disk_worker(generation, plan, thread_queue, thread_cancel);
    });

    DiskWorkerHandle {
        queue,
        cancel,
        join: Some(join),
    }
}

fn is_canceled(cancel: &AtomicBool) -> bool {
    cancel.load(Ordering::SeqCst)
}

fn same_directory(a: &std::path::Path, b: &std::path::Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (a.symlink_metadata(), b.symlink_metadata()) {
        (Ok(a), Ok(b)) => a.is_dir() && b.is_dir() && (a.dev(), a.ino()) == (b.dev(), b.ino()),
        _ => false,
    }
}

fn run_disk_worker(
    generation: u64,
    plan: DiskWorkerPlan,
    queue: ScanEventQueue,
    cancel: Arc<AtomicBool>,
) {
    let walk_config = WalkConfig {
        excludes: plan.excludes.clone(),
        home: Some(plan.home.clone()),
        trash_paths: plan.trash_paths.clone(),
        mount_table: plan.mount_table.clone(),
    };
    let mut issues = plan.initial_issues.clone();
    let mut inputs = Vec::new();
    let mut measured_bytes = ByteCount::ZERO;

    let cache_paths = crate::cache::standard_cache_paths(&plan.home, plan.cache_platform);
    let mut roots = plan.roots.clone();
    roots.retain(|root| !plan.excludes.contains(&root.path));
    if plan.cache_platform == CachePlatform::MacOs {
        for root in &mut roots {
            for (_, cache) in &cache_paths {
                let depth = root
                    .path
                    .components()
                    .count()
                    .min(cache.components().count());
                let prefix: PathBuf = root.path.components().take(depth).collect();
                let standard: PathBuf = cache.components().take(depth).collect();
                if prefix != standard
                    && prefix
                        .as_os_str()
                        .eq_ignore_ascii_case(standard.as_os_str())
                    && matches!(
                        crate::platform::inspect_link_free(&standard),
                        crate::platform::LinkInspection::Clear
                    )
                    && same_directory(&prefix, &standard)
                {
                    root.path = standard.join(root.path.strip_prefix(prefix).unwrap());
                    break;
                }
            }
        }
    }
    for root in &roots {
        if root.path.ancestors().any(|p| {
            p.file_name().is_some_and(|n| {
                n == ".git"
                    || (plan.cache_platform == CachePlatform::MacOs
                        && n.eq_ignore_ascii_case(".git")
                        && same_directory(p, &p.with_file_name(".git")))
            })
        }) || plan
            .trash_paths
            .iter()
            .any(|trash| root.path.starts_with(trash))
        {
            continue;
        }
        if cache_paths.iter().any(|(_, cache)| root.path == *cache) {
            continue;
        }
        if cache_paths
            .iter()
            .any(|(_, cache)| root.path.starts_with(cache))
        {
            inputs.push(CandidateInput {
                path: root.path.clone(),
                kind: ArtifactKind::ToolCache,
                detection_reason: DetectionReason::KnownToolCache,
                source: CandidateSource::KnownCache,
            });
            continue;
        }
        let root_detection_issues = RefCell::new(Vec::new());
        let report = walk_root_with_control(
            root,
            &walk_config,
            |path| match detect_artifact(path) {
                ArtifactDetection::Candidate(candidate) => Some(candidate),
                ArtifactDetection::NotArtifact => None,
                ArtifactDetection::Inconclusive(issue) => {
                    root_detection_issues.borrow_mut().push(issue);
                    None
                }
            },
            |_| !is_canceled(&cancel),
        );
        issues.extend(root_detection_issues.into_inner());
        issues.extend(report.issues);
        for candidate in report.detections {
            let source = if candidate.path == root.path && root.explicit {
                CandidateSource::ExplicitRoot
            } else {
                CandidateSource::Scan
            };
            inputs.push(CandidateInput {
                path: candidate.path,
                kind: artifact_kind(candidate.category),
                detection_reason: detection_reason(candidate.evidence.rule),
                source,
            });
            queue.send_progress(DiskWorkerEvent::Progress {
                generation,
                target_count: inputs.len(),
                measured_bytes,
            });
        }
        if is_canceled(&cancel) {
            return;
        }
    }

    for probe in probe_in_scope(
        &plan.home,
        plan.cache_platform,
        &roots,
        plan.mount_table.as_ref(),
        &plan.excludes,
    ) {
        match probe.status {
            CacheStatus::Present => inputs.push(CandidateInput {
                path: probe.path,
                kind: ArtifactKind::ToolCache,
                detection_reason: DetectionReason::KnownToolCache,
                source: CandidateSource::KnownCache,
            }),
            CacheStatus::Rejected(CacheRejection::Inaccessible(kind)) => {
                issues.push(cache_access_issue(&probe.path, kind));
            }
            CacheStatus::Missing
            | CacheStatus::NotDirectory
            | CacheStatus::Rejected(CacheRejection::ContainsLink(_))
            | CacheStatus::Rejected(CacheRejection::MountBoundary(_)) => {}
        }
    }

    let candidates = merge_candidates(inputs);
    let target_count = candidates.len();
    queue.send_progress(DiskWorkerEvent::Progress {
        generation,
        target_count,
        measured_bytes,
    });

    let mut hardlinks = HardlinkRegistry::new();
    let mut boundary_finder = ProjectBoundaryFinder::new();
    for candidate in &candidates {
        if is_canceled(&cancel) {
            return;
        }
        let measured = measure_tree_with_registry_and_control(
            &candidate.path,
            &MeasureConfig {
                excludes: plan.excludes.clone(),
                mount_table: plan.mount_table.clone(),
            },
            &mut hardlinks,
            |_| !is_canceled(&cancel),
        );
        if is_canceled(&cancel) {
            return;
        }
        issues.extend(measured.issues.clone());
        let artifact = Artifact {
            path: candidate.path.clone(),
            kind: candidate.kind,
            detection_reason: candidate.detection_reason.clone(),
            size: measured.size,
            latest_modified: measured.latest_modified,
            directories: measured.directories.into(),
            shared_files: measured.shared_files,
            cleanup_protected: plan.excludes.overlaps(&candidate.path)
                || plan.protected.overlaps(&candidate.path),
            project_boundary: candidate.path.parent().and_then(|parent| {
                match boundary_finder.find(parent, plan.mount_table.as_ref()) {
                    BoundaryOutcome::Found(boundary) => Some(boundary),
                    BoundaryOutcome::NotFound(_) | BoundaryOutcome::Inconclusive(_) => None,
                }
            }),
        };
        measured_bytes = measured_bytes + artifact.size;
        if !queue.send_confirmed(DiskWorkerEvent::Artifact {
            generation,
            artifact,
        }) {
            return;
        }
        queue.send_progress(DiskWorkerEvent::Progress {
            generation,
            target_count,
            measured_bytes,
        });
    }

    if is_canceled(&cancel) {
        return;
    }
    match measure_volume(&plan.home) {
        Ok(usage) => {
            if !queue.send_confirmed(DiskWorkerEvent::Volume { generation, usage }) {
                return;
            }
        }
        Err(error) => issues.push(volume_issue(&plan.home, error)),
    }

    let completion =
        if candidates.is_empty() && plan.roots.is_empty() && !plan.initial_issues.is_empty() {
            DiskWorkerCompletion::Failure { issues }
        } else if issues.is_empty() {
            DiskWorkerCompletion::Success
        } else {
            DiskWorkerCompletion::Partial { issues }
        };
    queue.send_confirmed(DiskWorkerEvent::Completed {
        generation,
        completion,
    });
    queue.close();
}

fn cache_access_issue(path: &Path, kind: std::io::ErrorKind) -> IssueDetail {
    IssueDetail {
        source: IssueSource::Storage,
        operation: "probe standard cache".to_string(),
        subject: IssueSubject::Path(path.to_path_buf()),
        cause: if kind == std::io::ErrorKind::PermissionDenied {
            IssueCause::PermissionDenied
        } else {
            IssueCause::Other(format!("cache probe failed with {kind:?}"))
        },
        impact: "cache usage is missing from the scan".to_string(),
    }
}

fn artifact_kind(category: ArtifactCategory) -> ArtifactKind {
    match category {
        ArtifactCategory::Dependencies => ArtifactKind::Dependencies,
        ArtifactCategory::BuildOutput => ArtifactKind::BuildOutput,
    }
}

fn detection_reason(rule: DetectionRule) -> DetectionReason {
    match rule {
        DetectionRule::NodeModulesWithPackageJson => DetectionReason::NodeModulesWithPackageJson,
        DetectionRule::PythonVirtualEnvironmentWithPyvenvCfg => DetectionReason::VenvWithPyvenvCfg,
        DetectionRule::NextBuildOutputWithPackageJson => DetectionReason::NextWithPackageJson,
        DetectionRule::RustTargetWithCargoToml => DetectionReason::CargoTargetWithManifest,
    }
}

fn volume_issue(path: &Path, error: std::io::Error) -> IssueDetail {
    IssueDetail {
        source: crate::domain::IssueSource::Volume,
        operation: "measure volume".to_string(),
        subject: crate::domain::IssueSubject::Path(path.to_path_buf()),
        cause: crate::domain::IssueCause::Other(error.to_string()),
        impact: "volume usage is unknown".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::{
        os::unix::fs::PermissionsExt,
        thread,
        time::{Duration, Instant},
    };

    use super::*;

    struct Fixture {
        _temp: tempfile::TempDir,
        home: PathBuf,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(
                self.home.join(".npm"),
                std::fs::Permissions::from_mode(0o700),
            );
        }
    }

    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let home = temp.path().canonicalize().unwrap();
            for name in ["node-a", "node-b"] {
                let project = home.join(name);
                std::fs::create_dir_all(project.join("node_modules/package")).unwrap();
                std::fs::write(project.join("package.json"), "{}").unwrap();
                std::fs::write(project.join("node_modules/package/index.js"), "x").unwrap();
            }
            Self { _temp: temp, home }
        }

        fn plan(&self) -> DiskWorkerPlan {
            DiskWorkerPlan {
                protected: Default::default(),
                excludes: Default::default(),
                roots: vec![ScanRoot {
                    path: self.home.clone(),
                    explicit: false,
                }],
                home: self.home.clone(),
                trash_paths: vec![self.home.join(".Trash")],
                cache_platform: CachePlatform::current(),
                mount_table: None,
                initial_issues: Vec::new(),
            }
        }
    }

    fn pop_artifact_count(queue: &ScanEventQueue) -> usize {
        let mut artifacts = 0;
        let mut completed = false;
        while !completed {
            match queue.pop() {
                Some(DiskWorkerEvent::Artifact { .. }) => artifacts += 1,
                Some(DiskWorkerEvent::Completed { .. }) => completed = true,
                Some(_) => {}
                None => break,
            }
        }
        artifacts
    }

    #[test]
    fn protect_is_path_scoped_and_keeps_artifacts_visible() {
        let fixture = Fixture::new();
        let mut plan = fixture.plan();
        for dir in ["one/demo", "two/demo"] {
            let project = plan.home.join(dir);
            std::fs::create_dir_all(project.join("node_modules")).unwrap();
            std::fs::write(project.join("package.json"), "{}").unwrap();
        }
        let request = crate::cli::Cli::parse_from([
            "ghost",
            "scan",
            "--protect",
            "one/demo",
            "--protect",
            "./node-a",
        ])
        .scan_request();
        plan.protected = crate::scope::PathSet::new(&request.protected, &plan.home);
        let worker = spawn_disk_worker(1, plan, 16);
        let mut count = 0;
        while let Some(event) = worker.queue.pop() {
            if let DiskWorkerEvent::Artifact { artifact, .. } = event {
                count += 1;
                let expected = artifact.path.starts_with(fixture.home.join("one/demo"))
                    || artifact.path.starts_with(fixture.home.join("node-a"));
                assert_eq!(artifact.cleanup_protected, expected);
                assert_eq!(crate::cleanup::cleanup_candidate(&artifact), !expected);
            }
        }
        worker.join();
        assert_eq!(count, 4);
    }

    #[test]
    fn exclusions_apply_to_explicit_roots_caches_and_artifact_interiors_on_rescan() {
        use std::os::unix::fs::MetadataExt;
        let fixture = Fixture::new();
        let mut plan = fixture.plan();
        let root = plan.home.join("node-a/node_modules");
        let cache = plan.home.join(".gradle/caches");
        std::fs::create_dir_all(&cache).unwrap();
        plan.roots.push(ScanRoot {
            path: cache,
            explicit: true,
        });
        std::fs::write(root.join("package/index.js"), vec![1; 65536]).unwrap();
        std::fs::write(root.join("package2"), "keep").unwrap();
        plan.excludes = crate::scope::PathSet::new(
            &[
                "node-b".into(),
                "./node-a/node_modules/package".into(),
                ".gradle".into(),
            ],
            &plan.home,
        );
        for generation in [1, 2] {
            let worker = spawn_disk_worker(generation, plan.clone(), 16);
            let mut count = 0;
            while let Some(event) = worker.queue.pop() {
                if let DiskWorkerEvent::Artifact { artifact, .. } = event {
                    count += 1;
                    assert_eq!(artifact.path, root);
                    assert_eq!(
                        artifact.size,
                        ByteCount::Exact(
                            (root.metadata().unwrap().blocks()
                                + root.join("package2").metadata().unwrap().blocks())
                                * 512
                        )
                    );
                    assert!(!crate::cleanup::cleanup_candidate(&artifact));
                    let selected =
                        crate::cleanup::capture_selection(&artifact, std::time::UNIX_EPOCH);
                    assert!(selected.protected);
                }
            }
            worker.join();
            assert_eq!(count, 1);
        }
    }

    #[test]
    fn explicit_git_metadata_inside_cache_is_not_a_candidate() {
        let fixture = Fixture::new();
        let mut plan = fixture.plan();
        plan.cache_platform = CachePlatform::MacOs;
        let path = plan.home.join(".gradle/caches/pkg/.GIT");
        std::fs::create_dir_all(&path).unwrap();
        let expected = usize::from(!path.with_file_name(".git").exists());
        plan.roots = vec![ScanRoot {
            path,
            explicit: true,
        }];
        let worker = spawn_disk_worker(1, plan, 16);
        assert_eq!(pop_artifact_count(&worker.queue), expected);
        worker.join();
    }

    #[test]
    fn alternate_case_cache_root_on_case_insensitive_volumes() {
        let fixture = Fixture::new();
        let mut plan = fixture.plan();
        plan.cache_platform = CachePlatform::MacOs;
        std::fs::create_dir_all(plan.home.join("Library/pnpm/store")).unwrap();
        let path = plan.home.join("library/pnpm/store");
        let expected = usize::from(path.exists());
        plan.roots = vec![ScanRoot {
            path,
            explicit: true,
        }];
        let worker = spawn_disk_worker(1, plan, 16);
        assert_eq!(pop_artifact_count(&worker.queue), expected);
        worker.join();
    }

    #[test]
    fn extra_tool_stores_are_measured_once_and_never_selectable() {
        for platform in [CachePlatform::MacOs, CachePlatform::Linux] {
            let fixture = Fixture::new();
            let mut plan = fixture.plan();
            plan.cache_platform = platform;
            for (_, path) in crate::cache::standard_cache_paths(&plan.home, platform)
                .into_iter()
                .skip(4)
            {
                std::fs::create_dir_all(path.join("node_modules")).unwrap();
                std::fs::write(path.join("package.json"), "{}").unwrap();
            }
            let worker = spawn_disk_worker(1, plan, 16);
            let mut count = 0;
            while let Some(event) = worker.queue.pop() {
                if let DiskWorkerEvent::Artifact { artifact, .. } = event {
                    if artifact.kind == ArtifactKind::ToolCache {
                        count += 1;
                        assert!(!crate::cleanup::cleanup_candidate(&artifact));
                    }
                }
            }
            worker.join();
            assert_eq!(count, 4);
        }
    }

    #[test]
    fn capacity_one_queue_delivers_every_confirmed_artifact() {
        let fixture = Fixture::new();
        let worker = spawn_disk_worker(1, fixture.plan(), 1);
        let queue = worker.queue.clone();
        let receiver = thread::spawn(move || pop_artifact_count(&queue));

        let artifacts = receiver.join().unwrap();
        worker.join();

        assert_eq!(artifacts, 2);
    }

    #[test]
    fn cancel_unblocks_a_confirmed_send_when_queue_is_full() {
        let fixture = Fixture::new();
        let worker = spawn_disk_worker(1, fixture.plan(), 1);
        let queue = worker.queue.clone();

        let deadline = Instant::now() + Duration::from_secs(2);
        while queue.waiting_confirmed() == 0 && Instant::now() < deadline {
            thread::yield_now();
        }
        assert_eq!(
            queue.waiting_confirmed(),
            1,
            "worker never blocked on a full queue"
        );

        worker.cancel();
        worker.join();
    }

    #[test]
    fn scan_reports_progress_and_success_completion() {
        let fixture = Fixture::new();
        let worker = spawn_disk_worker(7, fixture.plan(), 16);
        let mut saw_progress = false;
        let mut success = false;
        let mut saw_project_boundary = false;
        while let Some(event) = worker.queue.pop() {
            match event {
                DiskWorkerEvent::Progress {
                    generation,
                    target_count,
                    ..
                } => {
                    assert_eq!(generation, 7);
                    saw_progress |= target_count > 0;
                }
                DiskWorkerEvent::Completed { completion, .. } => {
                    success = matches!(completion, DiskWorkerCompletion::Success);
                }
                DiskWorkerEvent::Artifact { artifact, .. } => {
                    saw_project_boundary |= artifact.project_boundary.is_some();
                }
                _ => {}
            }
        }
        worker.join();
        assert!(saw_progress);
        assert!(success);
        assert!(saw_project_boundary);
    }
    #[test]
    fn inaccessible_known_cache_makes_completion_partial() {
        let fixture = Fixture::new();
        let cache_parent = fixture.home.join(".npm");
        std::fs::create_dir_all(cache_parent.join("_cacache")).unwrap();
        std::fs::set_permissions(&cache_parent, std::fs::Permissions::from_mode(0o000)).unwrap();

        let worker = spawn_disk_worker(1, fixture.plan(), 16);
        let mut partial_issues = Vec::new();
        while let Some(event) = worker.queue.pop() {
            if let DiskWorkerEvent::Completed {
                completion: DiskWorkerCompletion::Partial { issues },
                ..
            } = event
            {
                partial_issues = issues;
            }
        }
        worker.join();

        assert!(partial_issues.iter().any(|issue| {
            issue.cause == IssueCause::PermissionDenied
                && issue.subject == IssueSubject::Path(cache_parent.join("_cacache"))
        }));
    }

    #[test]
    fn nested_mount_content_is_not_counted() {
        let fixture = Fixture::new();
        let mount = fixture.home.join("nested-mount");
        std::fs::create_dir_all(mount.join("mount-project/node_modules/package")).unwrap();
        std::fs::write(mount.join("mount-project/package.json"), "{}").unwrap();
        std::fs::write(
            mount.join("mount-project/node_modules/package/index.js"),
            "x",
        )
        .unwrap();
        let mut plan = fixture.plan();
        plan.mount_table = Some(MountTable::new(vec![crate::platform::MountEntry {
            device: None,
            root: mount.clone(),
            mount_point: mount,
            source: b"testfs".to_vec(),
            fs_type: "testfs".to_string(),
        }]));

        let worker = spawn_disk_worker(1, plan, 16);
        let artifacts = pop_artifact_count(&worker.queue);
        worker.join();

        assert_eq!(artifacts, 2);
    }
}
