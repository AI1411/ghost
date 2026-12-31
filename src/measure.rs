use std::{
    collections::{HashMap, VecDeque},
    io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::SystemTime,
};

use crate::{
    domain::{
        ByteCount, Completeness, DirectoryUsage, IssueCause, IssueDetail, IssueSource,
        IssueSubject, Measurement,
    },
    platform::MountTable,
    walk::{ExcludedPath, ExclusionReason},
};

#[derive(Debug, Clone, Default)]
pub struct MeasureConfig {
    pub excludes: crate::scope::PathSet,
    pub mount_table: Option<MountTable>,
}

#[derive(Debug, Default)]
pub struct HardlinkRegistry {
    seen: HashMap<(u64, u64), PathBuf>,
}

impl HardlinkRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn claim(&mut self, device: u64, inode: u64, path: PathBuf) -> bool {
        self.seen.insert((device, inode), path).is_none()
    }

    pub fn contains(&self, device: u64, inode: u64) -> bool {
        self.seen.contains_key(&(device, inode))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeMeasurement {
    pub directories: Vec<DirectoryUsage>,
    pub size: ByteCount,
    pub latest_modified: Measurement<SystemTime>,
    pub shared_files: bool,
    pub issues: Vec<IssueDetail>,
    pub excluded: Vec<ExcludedPath>,
}

pub fn measure_tree(root: &Path, config: &MeasureConfig) -> TreeMeasurement {
    let mut hardlinks = HardlinkRegistry::new();
    measure_tree_with_registry(root, config, &mut hardlinks)
}

pub fn measure_tree_with_registry(
    root: &Path,
    config: &MeasureConfig,
    hardlinks: &mut HardlinkRegistry,
) -> TreeMeasurement {
    measure_tree_with_registry_and_control(root, config, hardlinks, |_| true)
}

pub fn measure_tree_with_registry_and_control(
    root: &Path,
    config: &MeasureConfig,
    hardlinks: &mut HardlinkRegistry,
    should_continue: impl Fn(&Path) -> bool,
) -> TreeMeasurement {
    let mut known_bytes = 0u64;
    let mut size_known = true;
    let mut time_known = true;
    let mut latest = None::<SystemTime>;
    let mut issues = Vec::new();
    let mut excluded = Vec::new();
    let mut shared_files = false;
    let mut directories = Vec::<DirectoryUsage>::new();
    let mut pending = VecDeque::from([(root.to_path_buf(), None::<usize>)]);

    while let Some((path, parent)) = pending.pop_front() {
        let is_root = parent.is_none();
        if !should_continue(&path) {
            size_known = false;
            time_known = false;
            if let Some(first) = directories.first_mut() {
                first.total = first.total + ByteCount::Unknown;
            }
            break;
        }
        if config.excludes.contains(&path) {
            excluded.push(ExcludedPath {
                path,
                reason: ExclusionReason::User,
            });
            continue;
        }
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) => {
                if let Some(index) = parent {
                    directories[index].total = directories[index].total + ByteCount::Unknown;
                }
                size_known = false;
                time_known = false;
                issues.push(issue_for_path(&path, &error));
                continue;
            }
        };

        if metadata.file_type().is_symlink() {
            if !is_root {
                excluded.push(ExcludedPath {
                    path,
                    reason: ExclusionReason::Symlink,
                });
            }
            continue;
        }

        if !is_root && path.file_name() == Some(std::ffi::OsStr::new(".git")) {
            excluded.push(ExcludedPath {
                path,
                reason: ExclusionReason::ManagedData,
            });
            continue;
        }
        if !is_root
            && config
                .mount_table
                .as_ref()
                .is_some_and(|table| table.is_mount_point(&path))
        {
            excluded.push(ExcludedPath {
                path,
                reason: ExclusionReason::MountBoundary,
            });
            continue;
        }

        let count_entry = if metadata.is_file() && metadata.nlink() > 1 {
            shared_files = true;
            hardlinks.claim(metadata.dev(), metadata.ino(), path.clone())
        } else {
            true
        };

        if metadata.is_dir() || metadata.is_file() {
            if count_entry {
                known_bytes =
                    add_blocks(known_bytes, &metadata, &path, &mut issues, &mut size_known);
            }
            match metadata.modified() {
                Ok(modified) => latest = Some(latest.map_or(modified, |old| old.max(modified))),
                Err(error) => {
                    time_known = false;
                    issues.push(issue_for_path(&path, &error));
                }
            }
        }

        if !metadata.is_dir() {
            if let Some(index) = parent.filter(|_| metadata.is_file() && count_entry) {
                let dir = &mut directories[index];
                let bytes = metadata.blocks().saturating_mul(512);
                dir.direct_files = dir.direct_files.saturating_add(bytes);
                dir.total = dir.total + ByteCount::Exact(bytes);
            }
            continue;
        }

        let index = directories.len();
        if let Some(parent) = parent {
            directories[parent].children.push(index);
        }
        directories.push(DirectoryUsage {
            name: path.file_name().map(PathBuf::from).unwrap_or_default(),
            children: Vec::new(),
            direct_files: 0,
            total: ByteCount::Exact(metadata.blocks().saturating_mul(512)),
        });
        let entries = match std::fs::read_dir(&path) {
            Ok(entries) => entries,
            Err(error) => {
                directories[index].total = directories[index].total + ByteCount::Unknown;
                size_known = false;
                time_known = false;
                issues.push(issue_for_path(&path, &error));
                continue;
            }
        };

        let mut children = Vec::new();
        for entry in entries {
            match entry {
                Ok(entry) => children.push(entry.path()),
                Err(error) => {
                    directories[index].total = directories[index].total + ByteCount::Unknown;
                    size_known = false;
                    time_known = false;
                    issues.push(issue_for_path(&path, &error));
                }
            }
        }
        children.sort_by_key(|child| child.as_os_str().as_encoded_bytes().to_vec());
        for child in children {
            pending.push_back((child, Some(index)));
        }
    }

    // Breadth-first indices put all children after their parent.
    for index in (0..directories.len()).rev() {
        let mut children = std::mem::take(&mut directories[index].children);
        children.sort_by_key(|&child| std::cmp::Reverse(directories[child].total.lower_bound()));
        for &child in &children {
            directories[index].total = directories[index].total + directories[child].total;
        }
        directories[index].children = children;
    }

    let size = if size_known {
        ByteCount::Exact(known_bytes)
    } else if known_bytes == 0 {
        ByteCount::Unknown
    } else {
        ByteCount::AtLeast(known_bytes)
    };
    let latest_modified = Measurement {
        value: latest,
        completeness: if time_known {
            Completeness::Complete
        } else {
            Completeness::Partial
        },
    };

    TreeMeasurement {
        directories,
        size,
        latest_modified,
        shared_files,
        issues,
        excluded,
    }
}

fn add_blocks(
    total: u64,
    metadata: &std::fs::Metadata,
    path: &Path,
    issues: &mut Vec<IssueDetail>,
    size_known: &mut bool,
) -> u64 {
    let blocks = metadata.blocks();
    let bytes = blocks.saturating_mul(512);
    match total.checked_add(bytes) {
        Some(total) => total,
        None => {
            *size_known = false;
            issues.push(IssueDetail {
                source: IssueSource::Storage,
                operation: "add allocated blocks".to_string(),
                subject: IssueSubject::Path(path.to_path_buf()),
                cause: IssueCause::Overflow,
                impact: "measured size overflowed".to_string(),
            });
            u64::MAX
        }
    }
}

fn issue_for_path(path: &Path, error: &io::Error) -> IssueDetail {
    IssueDetail {
        source: IssueSource::Storage,
        operation: "measure tree entry".to_string(),
        subject: IssueSubject::Path(path.to_path_buf()),
        cause: match error.kind() {
            io::ErrorKind::PermissionDenied => IssueCause::PermissionDenied,
            io::ErrorKind::NotFound => IssueCause::NotFound,
            _ => IssueCause::Other(error.to_string()),
        },
        impact: "size and modification time may be incomplete for this branch".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Seek, SeekFrom, Write},
        path::PathBuf,
    };

    fn canonical_tempdir() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().canonicalize().expect("canonical tempdir");
        (temp, root)
    }

    fn allocated(path: &Path) -> u64 {
        std::fs::symlink_metadata(path).expect("metadata").blocks() * 512
    }

    #[test]
    fn breakdown_sums_allocations_once_and_sorts_children() {
        let (_temp, root) = canonical_tempdir();
        let nested = root.join("debug/deps");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir(root.join("aaa")).unwrap();
        std::fs::write(root.join("direct"), [0; 4096]).unwrap();
        std::fs::write(nested.join("object"), [1; 65536]).unwrap();
        std::fs::hard_link(root.join("direct"), nested.join("link")).unwrap();
        std::os::unix::fs::symlink(&nested, root.join("alias")).unwrap();
        let report = measure_tree(&root, &MeasureConfig::default());
        let dirs = &report.directories;
        assert_eq!(dirs.len(), 4);
        assert_eq!(dirs[0].total, report.size);
        assert_eq!(dirs[0].direct_files, allocated(&root.join("direct")));
        let largest = &dirs[dirs[0].children[0]];
        assert_eq!(largest.name, Path::new("debug"));
        assert_eq!(
            dirs[largest.children[0]].direct_files,
            allocated(&nested.join("object"))
        );
    }

    #[test]
    fn directories_sparse_files_and_internal_hidden_files_use_allocated_blocks() {
        let (_temp, root) = canonical_tempdir();
        let empty = root.join("empty");
        let hidden = root.join(".hidden");
        std::fs::create_dir_all(&empty).expect("empty directory");
        std::fs::create_dir_all(&hidden).expect("hidden directory");
        let sparse_path = hidden.join("sparse");
        let mut sparse = std::fs::File::create(&sparse_path).expect("sparse file");
        sparse.seek(SeekFrom::Start(1024 * 1024)).expect("seek");
        sparse.write_all(&[1]).expect("write");
        drop(sparse);

        let report = measure_tree(&root, &MeasureConfig::default());
        let expected =
            allocated(&root) + allocated(&empty) + allocated(&hidden) + allocated(&sparse_path);

        assert_eq!(report.size, ByteCount::Exact(expected));
        assert!(report.latest_modified.value.is_some());
        assert_eq!(report.latest_modified.completeness, Completeness::Complete);
        assert!(report.issues.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_and_special_files_are_not_counted() {
        use std::os::unix::fs::symlink;

        let (_temp, root) = canonical_tempdir();
        let file = root.join("file");
        std::fs::write(&file, "content").expect("file");
        symlink(&file, root.join("link")).expect("symlink");
        let fifo = root.join("fifo");
        let fifo_c =
            std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).expect("fifo path");
        assert_eq!(unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) }, 0);

        let report = measure_tree(&root, &MeasureConfig::default());

        assert_eq!(
            report.size,
            ByteCount::Exact(allocated(&root) + allocated(&file))
        );
        assert_eq!(report.excluded.len(), 1);
        assert_eq!(report.excluded[0].reason, ExclusionReason::Symlink);
    }

    #[test]
    fn managed_data_and_nested_mounts_remain_excluded() {
        let (_temp, root) = canonical_tempdir();
        let git = root.join(".git");
        let mount = root.join("mount");
        std::fs::create_dir_all(git.join("objects")).expect("git data");
        std::fs::create_dir_all(&mount).expect("mount");
        let config = MeasureConfig {
            excludes: Default::default(),
            mount_table: Some(MountTable::new(vec![crate::platform::MountEntry {
                device: None,
                root: PathBuf::from("/"),
                mount_point: mount.clone(),
                source: b"fixture".to_vec(),
                fs_type: "fixturefs".to_string(),
            }])),
        };

        let report = measure_tree(&root, &config);

        assert!(report.excluded.iter().any(|entry| entry.path == git));
        assert!(report.excluded.iter().any(|entry| entry.path == mount));
        assert!(report.directories[0].children.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn hardlinks_are_counted_once_within_a_tree() {
        let (_temp, root) = canonical_tempdir();
        let first = root.join("first");
        let second = root.join("second");
        std::fs::write(&first, "content").expect("file");
        std::fs::hard_link(&first, &second).expect("hardlink");

        let report = measure_tree(&root, &MeasureConfig::default());

        assert_eq!(
            report.size,
            ByteCount::Exact(allocated(&root) + allocated(&first))
        );
        assert!(report.shared_files);
    }

    #[cfg(unix)]
    #[test]
    fn hardlinks_are_counted_once_across_trees_in_scan_order() {
        let (_temp, root) = canonical_tempdir();
        let first_tree = root.join("a-target");
        let second_tree = root.join("b-target");
        std::fs::create_dir_all(&first_tree).expect("first tree");
        std::fs::create_dir_all(&second_tree).expect("second tree");
        let first = first_tree.join("shared");
        let second = second_tree.join("shared");
        std::fs::File::create(&first).expect("file");
        std::fs::hard_link(&first, &second).expect("hardlink");
        std::fs::write(&first, "content").expect("write shared content");
        let mut registry = HardlinkRegistry::new();

        let first_report =
            measure_tree_with_registry(&first_tree, &MeasureConfig::default(), &mut registry);
        let second_report =
            measure_tree_with_registry(&second_tree, &MeasureConfig::default(), &mut registry);

        assert_eq!(
            first_report.size,
            ByteCount::Exact(allocated(&first_tree) + allocated(&first))
        );
        assert_eq!(
            second_report.size,
            ByteCount::Exact(allocated(&second_tree))
        );
        assert!(first_report.shared_files);
        assert!(second_report.shared_files);
        assert_eq!(
            first_report.latest_modified.value,
            second_report.latest_modified.value
        );
    }

    #[cfg(unix)]
    #[test]
    fn same_inode_on_another_device_does_not_deduplicate() {
        let (_temp, root) = canonical_tempdir();
        let file = root.join("file");
        std::fs::write(&file, "content").expect("file");
        let metadata = std::fs::symlink_metadata(&file).expect("metadata");
        let mut registry = HardlinkRegistry::new();
        registry.claim(
            metadata.dev() + 1,
            metadata.ino(),
            PathBuf::from("/synthetic"),
        );

        let report = measure_tree_with_registry(&root, &MeasureConfig::default(), &mut registry);

        assert_eq!(
            report.size,
            ByteCount::Exact(allocated(&root) + allocated(&file))
        );
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_branch_returns_lower_bound_and_partial_time() {
        use std::os::unix::fs::PermissionsExt;

        let (_temp, root) = canonical_tempdir();
        let open = root.join("open");
        let closed = root.join("closed");
        std::fs::create_dir_all(&open).expect("open directory");
        std::fs::create_dir_all(&closed).expect("closed directory");
        std::fs::write(open.join("file"), "content").expect("file");
        std::fs::write(closed.join("file"), "hidden").expect("closed file");
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o0)).expect("chmod");

        let report = measure_tree(&root, &MeasureConfig::default());
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o700)).expect("restore");

        let minimum = allocated(&root)
            + allocated(&open)
            + allocated(&open.join("file"))
            + allocated(&closed);
        assert_eq!(report.size, ByteCount::AtLeast(minimum));
        assert_eq!(report.directories[0].total, report.size);
        assert!(report.directories.iter().any(
            |dir| dir.name == Path::new("closed") && matches!(dir.total, ByteCount::AtLeast(_))
        ));
        assert_eq!(report.latest_modified.completeness, Completeness::Partial);
        assert!(report
            .issues
            .iter()
            .any(|issue| issue.cause == IssueCause::PermissionDenied));
    }
}
