use std::{
    collections::VecDeque,
    io,
    path::{Path, PathBuf},
};

use crate::{
    domain::{IssueCause, IssueDetail, IssueSource, IssueSubject},
    platform::MountTable,
    scope::ScanRoot,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExcludedPath {
    pub path: PathBuf,
    pub reason: ExclusionReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExclusionReason {
    User,
    ManagedData,
    Trash,
    Library,
    Hidden,
    Symlink,
    MountBoundary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkReport<T> {
    pub detections: Vec<T>,
    pub excluded: Vec<ExcludedPath>,
    pub visited_directories: u64,
    pub issues: Vec<IssueDetail>,
}

impl<T> WalkReport<T> {
    fn empty() -> Self {
        Self {
            detections: Vec::new(),
            excluded: Vec::new(),
            visited_directories: 0,
            issues: Vec::new(),
        }
    }

    pub fn append(&mut self, other: Self) {
        self.detections.extend(other.detections);
        self.excluded.extend(other.excluded);
        self.visited_directories += other.visited_directories;
        self.issues.extend(other.issues);
    }
}

#[derive(Debug, Clone, Default)]
pub struct WalkConfig {
    pub excludes: crate::scope::PathSet,
    pub home: Option<PathBuf>,
    pub trash_paths: Vec<PathBuf>,
    pub mount_table: Option<MountTable>,
}

pub fn walk_roots<T>(
    roots: &[ScanRoot],
    config: &WalkConfig,
    detect: impl Fn(&Path) -> Option<T>,
) -> WalkReport<T> {
    let mut combined = WalkReport::empty();
    for root in roots {
        combined.append(walk_root(root, config, &detect));
    }
    combined
}

pub fn walk_root<T>(
    root: &ScanRoot,
    config: &WalkConfig,
    detect: impl Fn(&Path) -> Option<T>,
) -> WalkReport<T> {
    walk_root_with_control(root, config, detect, |_| true)
}

pub fn walk_root_with_control<T>(
    root: &ScanRoot,
    config: &WalkConfig,
    detect: impl Fn(&Path) -> Option<T>,
    should_continue: impl Fn(&Path) -> bool,
) -> WalkReport<T> {
    let mut report = WalkReport::empty();
    let mut pending = VecDeque::from([(root.path.clone(), true)]);

    while let Some((path, is_root)) = pending.pop_front() {
        if config.excludes.contains(&path) {
            report.excluded.push(ExcludedPath {
                path,
                reason: ExclusionReason::User,
            });
            continue;
        }
        if !should_continue(&path) {
            break;
        }
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) => {
                report.issues.push(issue_for_path(&path, &error));
                continue;
            }
        };

        if metadata.file_type().is_symlink() {
            report.excluded.push(ExcludedPath {
                path,
                reason: ExclusionReason::Symlink,
            });
            continue;
        }
        if let Some(reason) = permanent_exclusion(&path, config) {
            if !is_root
                || matches!(
                    reason,
                    ExclusionReason::ManagedData | ExclusionReason::Trash
                )
            {
                report.excluded.push(ExcludedPath { path, reason });
                continue;
            }
        }

        if let Some(detection) = detect(&path) {
            report.detections.push(detection);
            continue;
        }

        if !is_root && is_hidden(&path) {
            report.excluded.push(ExcludedPath {
                path,
                reason: ExclusionReason::Hidden,
            });
            continue;
        }

        if !metadata.is_dir() {
            continue;
        }

        let entries = match std::fs::read_dir(&path) {
            Ok(entries) => entries,
            Err(error) => {
                report.issues.push(issue_for_path(&path, &error));
                continue;
            }
        };
        report.visited_directories += 1;

        let mut children = Vec::new();
        for entry in entries {
            match entry {
                Ok(entry) => children.push(entry.path()),
                Err(error) => report.issues.push(issue_for_path(&path, &error)),
            }
        }
        children.sort_by_key(|child| path_key(child));
        for child in children {
            pending.push_back((child, false));
        }
    }

    report
}

fn permanent_exclusion(path: &Path, config: &WalkConfig) -> Option<ExclusionReason> {
    if path.file_name().is_some_and(|name| name == ".git") {
        return Some(ExclusionReason::ManagedData);
    }
    if config
        .trash_paths
        .iter()
        .any(|trash| path.strip_prefix(trash).is_ok())
    {
        return Some(ExclusionReason::Trash);
    }
    if config.home.as_ref().is_some_and(|home| {
        let library = home.join("Library");
        path.strip_prefix(library).is_ok()
    }) {
        return Some(ExclusionReason::Library);
    }
    if config
        .mount_table
        .as_ref()
        .is_some_and(|table| table.is_mount_point(path))
    {
        return Some(ExclusionReason::MountBoundary);
    }
    None
}

fn is_hidden(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        let bytes = name.as_encoded_bytes();
        bytes.len() > 1 && bytes[0] == b'.'
    })
}

fn issue_for_path(path: &Path, error: &io::Error) -> IssueDetail {
    IssueDetail {
        source: IssueSource::Storage,
        operation: "read directory".to_string(),
        subject: IssueSubject::Path(path.to_path_buf()),
        cause: match error.kind() {
            io::ErrorKind::PermissionDenied => IssueCause::PermissionDenied,
            io::ErrorKind::NotFound => IssueCause::NotFound,
            _ => IssueCause::Other(error.to_string()),
        },
        impact: "directory contents were not scanned".to_string(),
    }
}

fn path_key(path: &Path) -> Vec<u8> {
    path.as_os_str().as_encoded_bytes().to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canonical_tempdir() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().canonicalize().expect("canonical tempdir");
        (temp, root)
    }

    fn detector(path: &Path) -> Option<PathBuf> {
        let name = path.file_name()?;
        if name == "node_modules" || name == ".venv" {
            Some(path.to_path_buf())
        } else {
            None
        }
    }

    fn scan_root(path: &Path) -> ScanRoot {
        ScanRoot {
            path: path.to_path_buf(),
            explicit: true,
        }
    }

    fn reason_for(report: &WalkReport<PathBuf>, path: &Path) -> Option<ExclusionReason> {
        report
            .excluded
            .iter()
            .find(|excluded| excluded.path == path)
            .map(|excluded| excluded.reason)
    }

    #[test]
    fn exclusions_are_applied_before_descending() {
        let (_temp, root) = canonical_tempdir();
        let project = root.join("project");
        let paths = [
            project.join("node_modules/inner/node_modules"),
            project.join(".venv"),
            project.join(".git/node_modules"),
            project.join("dist"),
            root.join(".hidden/node_modules"),
            root.join("Library/node_modules"),
            root.join(".Trash/node_modules"),
        ];
        for path in paths {
            std::fs::create_dir_all(path).expect("fixture directory");
        }
        let config = WalkConfig {
            excludes: Default::default(),
            home: Some(root.clone()),
            trash_paths: vec![root.join(".Trash")],
            mount_table: None,
        };

        let report = walk_root(&scan_root(&root), &config, detector);

        assert!(
            report.detections.contains(&project.join("node_modules")),
            "outer dependency is detected"
        );
        assert!(report.detections.contains(&project.join(".venv")));
        assert_eq!(report.detections.len(), 2);
        assert_eq!(
            reason_for(&report, &project.join(".git")),
            Some(ExclusionReason::ManagedData)
        );
        assert_eq!(
            reason_for(&report, &root.join(".Trash")),
            Some(ExclusionReason::Trash)
        );
        assert_eq!(
            reason_for(&report, &root.join("Library")),
            Some(ExclusionReason::Library)
        );
        assert_eq!(
            reason_for(&report, &root.join(".hidden")),
            Some(ExclusionReason::Hidden)
        );
    }

    #[test]
    fn artifact_interior_is_not_scanned_for_nested_artifacts() {
        let (_temp, root) = canonical_tempdir();
        let nested = root.join("node_modules/package/node_modules");
        std::fs::create_dir_all(nested).expect("nested artifact");

        let report = walk_root(&scan_root(&root), &WalkConfig::default(), detector);

        assert_eq!(report.detections, [root.join("node_modules")]);
    }

    #[test]
    fn explicit_hidden_root_can_be_scanned() {
        let (_temp, root) = canonical_tempdir();
        let hidden = root.join(".hidden");
        let artifact = hidden.join("project/node_modules");
        std::fs::create_dir_all(&artifact).expect("artifact");

        let report = walk_root(&scan_root(&hidden), &WalkConfig::default(), detector);

        assert_eq!(report.detections, [artifact]);
    }

    #[test]
    fn explicit_managed_data_and_trash_roots_are_still_excluded() {
        let (_temp, root) = canonical_tempdir();
        let git = root.join("project/.git");
        let trash = root.join(".Trash");
        std::fs::create_dir_all(git.join("node_modules")).expect("managed artifact");
        std::fs::create_dir_all(trash.join("node_modules")).expect("trash artifact");
        let config = WalkConfig {
            trash_paths: vec![trash.clone()],
            ..WalkConfig::default()
        };

        let git_report = walk_root(&scan_root(&git), &config, detector);
        let trash_report = walk_root(&scan_root(&trash), &config, detector);

        assert!(git_report.detections.is_empty());
        assert_eq!(
            reason_for(&git_report, &git),
            Some(ExclusionReason::ManagedData)
        );
        assert!(trash_report.detections.is_empty());
        assert_eq!(
            reason_for(&trash_report, &trash),
            Some(ExclusionReason::Trash)
        );
    }

    #[test]
    fn mount_boundary_is_excluded_without_descending() {
        let (_temp, root) = canonical_tempdir();
        let mount = root.join("project/mount");
        std::fs::create_dir_all(mount.join("node_modules")).expect("mounted artifact");
        let config = WalkConfig {
            mount_table: Some(MountTable::new(vec![crate::platform::MountEntry {
                device: None,
                root: PathBuf::from("/"),
                mount_point: mount.clone(),
                source: b"fixture".to_vec(),
                fs_type: "fixturefs".to_string(),
            }])),
            ..WalkConfig::default()
        };

        let report = walk_root(&scan_root(&root), &config, detector);

        assert!(report.detections.is_empty());
        assert_eq!(
            reason_for(&report, &mount),
            Some(ExclusionReason::MountBoundary)
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_excluded_without_following() {
        use std::os::unix::fs::symlink;

        let (_temp, root) = canonical_tempdir();
        let target = root.join("target");
        let project = root.join("project");
        let link = project.join("link");
        std::fs::create_dir_all(target.join("node_modules")).expect("target artifact");
        std::fs::create_dir_all(&project).expect("scan project");
        symlink(&target, &link).expect("symlink");

        let report = walk_root(&scan_root(&project), &WalkConfig::default(), detector);

        assert!(report.detections.is_empty());
        assert_eq!(reason_for(&report, &link), Some(ExclusionReason::Symlink));
    }

    #[test]
    fn deep_trees_are_scanned_iteratively() {
        let (_temp, root) = canonical_tempdir();
        let mut deep = root.clone();
        for index in 0..100 {
            deep = deep.join(index.to_string());
        }
        std::fs::create_dir_all(deep.join("node_modules")).expect("deep artifact");

        let report = walk_root(&scan_root(&root), &WalkConfig::default(), detector);

        assert_eq!(report.detections, [deep.join("node_modules")]);
        assert!(report.visited_directories >= 100);
        assert!(report.issues.is_empty());
    }
}
