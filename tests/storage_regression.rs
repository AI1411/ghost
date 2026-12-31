use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    time::SystemTime,
};

use ghost::{
    cache::{probe_standard_caches, CachePlatform, CacheStatus},
    candidates::{merge_candidates, CandidateInput, CandidateSource},
    cli::{ScanOrigin, ScanRequest},
    detect::{detect_artifact, ArtifactCategory, ArtifactDetection},
    domain::{Artifact, ArtifactKind, ByteCount, Completeness, DetectionReason},
    measure::{measure_tree_with_registry, HardlinkRegistry, MeasureConfig},
    scope::resolve_scope,
    summary::summarize_artifacts,
    walk::{walk_root, WalkConfig},
};

struct Fixture {
    _temp: tempfile::TempDir,
    home: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let closed = self.home.join("project-rust/target/closed");
        let _ = std::fs::set_permissions(closed, std::fs::Permissions::from_mode(0o700));
    }
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().canonicalize().expect("canonical home");
        let project_node = home.join("project-node");
        let project_rust = home.join("project-rust");

        std::fs::create_dir_all(project_node.join("node_modules/package/nested/node_modules"))
            .expect("node artifact");
        std::fs::write(project_node.join("package.json"), "{}").expect("package marker");
        std::fs::write(project_node.join("node_modules/package/index.js"), "module")
            .expect("dependency file");
        std::fs::write(
            project_node.join("node_modules/package/nested/node_modules/inner.js"),
            "inner",
        )
        .expect("nested dependency file");

        std::fs::create_dir_all(project_rust.join("target/debug")).expect("rust artifact");
        std::fs::write(project_rust.join("Cargo.toml"), "[package]").expect("cargo marker");
        std::fs::write(project_rust.join("target/debug/output"), "output").expect("build file");
        let closed = project_rust.join("target/closed");
        std::fs::create_dir_all(&closed).expect("unreadable directory");
        std::fs::write(closed.join("unreadable"), "unreadable").expect("unreadable file");
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000))
            .expect("close directory");

        let shared = project_node.join("node_modules/package/shared");
        std::fs::write(&shared, "shared").expect("shared file");
        std::fs::hard_link(&shared, project_rust.join("target/debug/shared-link"))
            .expect("shared hardlink");

        std::fs::create_dir_all(home.join(".npm/_cacache")).expect("npm cache");
        std::fs::write(home.join(".npm/_cacache/cache-entry"), "cache").expect("cache file");
        match CachePlatform::current() {
            CachePlatform::MacOs => {
                std::fs::create_dir_all(home.join("Library/Caches/pip")).expect("pip cache");
                std::fs::write(home.join("Library/Caches/pip/cache-entry"), "cache")
                    .expect("pip cache file");
                std::fs::create_dir_all(home.join("Library/other/node_modules"))
                    .expect("library noise");
            }
            CachePlatform::Linux => {
                std::fs::create_dir_all(home.join(".cache/pip")).expect("pip cache");
                std::fs::write(home.join(".cache/pip/cache-entry"), "cache")
                    .expect("pip cache file");
            }
        }

        std::fs::create_dir_all(home.join(".hidden/hidden-project/node_modules"))
            .expect("hidden artifact");
        std::fs::write(home.join(".hidden/hidden-project/package.json"), "{}")
            .expect("hidden marker");
        std::fs::write(
            home.join(".hidden/hidden-project/node_modules/hidden.js"),
            "hidden",
        )
        .expect("hidden file");

        std::fs::create_dir_all(home.join(".Trash/trashed-project/node_modules"))
            .expect("trash artifact");
        std::fs::write(home.join(".Trash/trashed-project/package.json"), "{}")
            .expect("trash marker");
        std::fs::create_dir_all(home.join("ordinary/node_modules")).expect("fake artifact");

        Self { _temp: temp, home }
    }
}

fn scan_fixture(request: &ScanRequest, cwd: &Path, home: &Path) -> Vec<Artifact> {
    let scope = resolve_scope(request, cwd, home);
    assert!(!scope.scan_failed(), "fixture roots should resolve");
    let config = WalkConfig {
        excludes: Default::default(),
        home: Some(home.to_path_buf()),
        trash_paths: vec![home.join(".Trash"), home.join(".local/share/Trash")],
        mount_table: None,
    };
    let detection_issues = RefCell::new(Vec::new());
    let mut inputs = Vec::new();

    for root in &scope.roots {
        let report = walk_root(root, &config, |path| match detect_artifact(path) {
            ArtifactDetection::Candidate(candidate) => Some(candidate),
            ArtifactDetection::NotArtifact => None,
            ArtifactDetection::Inconclusive(issue) => {
                detection_issues.borrow_mut().push(issue);
                None
            }
        });
        assert!(
            report.issues.is_empty(),
            "unexpected walk issues: {:?}",
            report.issues
        );
        for candidate in report.detections {
            let source = if candidate.path == root.path && root.explicit {
                CandidateSource::ExplicitRoot
            } else {
                CandidateSource::Scan
            };
            inputs.push(CandidateInput {
                path: candidate.path,
                kind: match candidate.category {
                    ArtifactCategory::Dependencies => ArtifactKind::Dependencies,
                    ArtifactCategory::BuildOutput => ArtifactKind::BuildOutput,
                },
                detection_reason: match candidate.evidence.rule {
                    ghost::detect::DetectionRule::NodeModulesWithPackageJson => {
                        DetectionReason::NodeModulesWithPackageJson
                    }
                    ghost::detect::DetectionRule::PythonVirtualEnvironmentWithPyvenvCfg => {
                        DetectionReason::VenvWithPyvenvCfg
                    }
                    ghost::detect::DetectionRule::NextBuildOutputWithPackageJson => {
                        DetectionReason::NextWithPackageJson
                    }
                    ghost::detect::DetectionRule::RustTargetWithCargoToml => {
                        DetectionReason::CargoTargetWithManifest
                    }
                },
                source,
            });
        }
    }
    assert!(detection_issues.borrow().is_empty());

    for probe in probe_standard_caches(home, CachePlatform::current(), &scope.roots, None) {
        if probe.status == CacheStatus::Present {
            inputs.push(CandidateInput {
                path: probe.path,
                kind: ArtifactKind::ToolCache,
                detection_reason: DetectionReason::KnownToolCache,
                source: CandidateSource::KnownCache,
            });
        }
    }

    let candidates = merge_candidates(inputs);
    let mut hardlinks = HardlinkRegistry::new();
    candidates
        .iter()
        .map(|candidate| {
            let measured = measure_tree_with_registry(
                &candidate.path,
                &MeasureConfig::default(),
                &mut hardlinks,
            );
            Artifact {
                path: candidate.path.clone(),
                kind: candidate.kind,
                detection_reason: candidate.detection_reason.clone(),
                size: measured.size,
                latest_modified: measured.latest_modified,
                directories: measured.directories.into(),
                shared_files: measured.shared_files,
                cleanup_protected: false,
                project_boundary: None,
            }
        })
        .collect()
}

fn allocated_independently(path: &Path, seen_hardlinks: &mut HashSet<(u64, u64)>) -> (u64, bool) {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return (0, true);
    };
    if metadata.file_type().is_symlink() {
        return (0, false);
    }
    let count_size = if metadata.is_file() && metadata.nlink() > 1 {
        seen_hardlinks.insert((metadata.dev(), metadata.ino()))
    } else {
        true
    };
    let mut total = if count_size && (metadata.is_file() || metadata.is_dir()) {
        metadata.blocks() * 512
    } else {
        0
    };
    let mut incomplete = false;
    if metadata.is_dir() {
        match std::fs::read_dir(path) {
            Ok(entries) => {
                for entry in entries {
                    match entry {
                        Ok(entry) => {
                            let (child, child_incomplete) =
                                allocated_independently(&entry.path(), seen_hardlinks);
                            total += child;
                            incomplete |= child_incomplete;
                        }
                        Err(_) => incomplete = true,
                    }
                }
            }
            Err(_) => incomplete = true,
        }
    }
    (total, incomplete)
}

fn independent_sizes(paths: &[PathBuf]) -> HashMap<PathBuf, (u64, bool)> {
    let mut seen = HashSet::new();
    paths
        .iter()
        .map(|path| {
            let result = allocated_independently(path, &mut seen);
            (path.clone(), result)
        })
        .collect()
}

fn artifact_paths(artifacts: &[Artifact]) -> Vec<PathBuf> {
    artifacts
        .iter()
        .map(|artifact| artifact.path.clone())
        .collect()
}

fn request_default() -> ScanRequest {
    ScanRequest {
        excludes: vec![],
        protected: vec![],
        origin: ScanOrigin::DefaultHome,
        paths: Vec::new(),
    }
}

#[test]
fn default_home_scan_detects_expected_categories_once() {
    let fixture = Fixture::new();
    let artifacts = scan_fixture(
        &request_default(),
        Path::new("/tmp/unrelated-startup-directory"),
        &fixture.home,
    );
    let pip_cache = match CachePlatform::current() {
        CachePlatform::MacOs => fixture.home.join("Library/Caches/pip"),
        CachePlatform::Linux => fixture.home.join(".cache/pip"),
    };
    let mut expected_paths = vec![
        fixture.home.join(".npm/_cacache"),
        pip_cache,
        fixture.home.join("project-node/node_modules"),
        fixture.home.join("project-rust/target"),
    ];
    expected_paths.sort_by_key(|path| path.as_os_str().as_encoded_bytes().to_vec());

    assert_eq!(artifact_paths(&artifacts), expected_paths);
    let paths = artifact_paths(&artifacts);
    let expected = independent_sizes(&paths);
    for artifact in &artifacts {
        let (expected_size, incomplete) = expected[&artifact.path];
        if incomplete {
            assert_eq!(
                artifact.size,
                ByteCount::AtLeast(expected_size),
                "{}",
                artifact.path.display()
            );
            assert_eq!(artifact.latest_modified.completeness, Completeness::Partial);
        } else {
            assert_eq!(
                artifact.size,
                ByteCount::Exact(expected_size),
                "{}",
                artifact.path.display()
            );
        }
    }

    let summaries = summarize_artifacts(&artifacts, SystemTime::now());
    let dependency = summaries
        .iter()
        .find(|summary| summary.kind == ArtifactKind::Dependencies)
        .expect("dependency summary");
    let build = summaries
        .iter()
        .find(|summary| summary.kind == ArtifactKind::BuildOutput)
        .expect("build summary");
    let cache = summaries
        .iter()
        .find(|summary| summary.kind == ArtifactKind::ToolCache)
        .expect("cache summary");
    assert_eq!(dependency.artifact_count, 1);
    assert_eq!(build.artifact_count, 1);
    assert_eq!(cache.artifact_count, 2);
    assert_eq!(
        dependency.total,
        artifacts
            .iter()
            .find(|artifact| artifact.kind == ArtifactKind::Dependencies)
            .expect("dependency artifact")
            .size
    );
    assert_eq!(
        build.total,
        artifacts
            .iter()
            .find(|artifact| artifact.kind == ArtifactKind::BuildOutput)
            .expect("build artifact")
            .size
    );
    assert!(
        artifacts
            .iter()
            .filter(|artifact| artifact.shared_files)
            .count()
            >= 2
    );
}

#[test]
fn explicit_hidden_roots_differ_from_default_and_order_is_deterministic() {
    let fixture = Fixture::new();
    let hidden = fixture.home.join(".hidden");
    let project = fixture.home.join("project-node");
    let forward = ScanRequest {
        excludes: vec![],
        protected: vec![],
        origin: ScanOrigin::ExplicitPaths,
        paths: vec![hidden.clone(), project.clone()],
    };
    let reverse = ScanRequest {
        excludes: vec![],
        protected: vec![],
        origin: ScanOrigin::ExplicitPaths,
        paths: vec![project, hidden],
    };

    let forward = scan_fixture(&forward, &fixture.home, &fixture.home);
    let reverse = scan_fixture(&reverse, &fixture.home, &fixture.home);

    assert_eq!(forward, reverse);
    assert_eq!(
        artifact_paths(&forward),
        vec![
            fixture.home.join(".hidden/hidden-project/node_modules"),
            fixture.home.join("project-node/node_modules"),
        ]
    );
    assert!(!artifact_paths(&forward)
        .iter()
        .any(|path| path.ends_with(".npm/_cacache")));
}

#[test]
fn artifact_itself_as_explicit_root_is_detected_once() {
    let fixture = Fixture::new();
    let artifact_root = fixture.home.join("project-node/node_modules");
    let request = ScanRequest {
        excludes: vec![],
        protected: vec![],
        origin: ScanOrigin::ExplicitPaths,
        paths: vec![artifact_root.clone()],
    };

    let artifacts = scan_fixture(&request, &fixture.home, &fixture.home);

    assert_eq!(artifact_paths(&artifacts), vec![artifact_root]);
}
