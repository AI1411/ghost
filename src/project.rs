use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
};

use crate::platform::{inspect_link_free, LinkInspection, MountTable};

const MARKERS: [&str; 5] = [
    "package.json",
    "Cargo.toml",
    "pyproject.toml",
    "go.mod",
    ".git",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundaryOutcome {
    Found(PathBuf),
    NotFound(BoundaryStop),
    Inconclusive(BoundaryProblem),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundaryStop {
    SearchExhausted,
    MountBoundary(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundaryProblem {
    pub path: PathBuf,
    pub reason: BoundaryProblemReason,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundaryProblemReason {
    Link(PathBuf),
    PermissionDenied,
    Inaccessible(io::ErrorKind),
    InvalidMarker(PathBuf),
}

#[derive(Debug, Default)]
pub struct ProjectBoundaryFinder {
    cache: HashMap<PathBuf, BoundaryOutcome>,
}

impl ProjectBoundaryFinder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn find(&mut self, start: &Path, mount_table: Option<&MountTable>) -> BoundaryOutcome {
        if let Some(outcome) = self.cache.get(start) {
            return outcome.clone();
        }
        let outcome = find_project_boundary(start, mount_table);
        self.cache.insert(start.to_path_buf(), outcome.clone());
        outcome
    }
}

pub fn find_project_boundary(start: &Path, mount_table: Option<&MountTable>) -> BoundaryOutcome {
    let initial_mount = mount_table.and_then(|table| table.mount_for(start));
    let mut current = start.to_path_buf();

    loop {
        match inspect_link_free(&current) {
            LinkInspection::Clear => {}
            LinkInspection::Symlink(path) => {
                return BoundaryOutcome::Inconclusive(BoundaryProblem {
                    path: current,
                    reason: BoundaryProblemReason::Link(path),
                });
            }
            LinkInspection::Missing(path) => {
                return BoundaryOutcome::Inconclusive(BoundaryProblem {
                    path,
                    reason: BoundaryProblemReason::Inaccessible(io::ErrorKind::NotFound),
                });
            }
            LinkInspection::Inaccessible { path, kind } => {
                return BoundaryOutcome::Inconclusive(BoundaryProblem {
                    path,
                    reason: if kind == io::ErrorKind::PermissionDenied {
                        BoundaryProblemReason::PermissionDenied
                    } else {
                        BoundaryProblemReason::Inaccessible(kind)
                    },
                });
            }
        }

        match marker_in(&current) {
            MarkerCheck::Found => return BoundaryOutcome::Found(current),
            MarkerCheck::NotFound => {}
            MarkerCheck::Problem(problem) => return BoundaryOutcome::Inconclusive(problem),
        }

        if let Some(mount) = initial_mount {
            if current == mount.mount_point {
                return BoundaryOutcome::NotFound(BoundaryStop::MountBoundary(current));
            }
        }
        if !current.pop() {
            return BoundaryOutcome::NotFound(BoundaryStop::SearchExhausted);
        }
    }
}

enum MarkerCheck {
    Found,
    NotFound,
    Problem(BoundaryProblem),
}

fn marker_in(directory: &Path) -> MarkerCheck {
    for marker in MARKERS {
        let path = directory.join(marker);
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                return MarkerCheck::Problem(BoundaryProblem {
                    path,
                    reason: if error.kind() == io::ErrorKind::PermissionDenied {
                        BoundaryProblemReason::PermissionDenied
                    } else {
                        BoundaryProblemReason::Inaccessible(error.kind())
                    },
                });
            }
        };
        if metadata.file_type().is_symlink() {
            return MarkerCheck::Problem(BoundaryProblem {
                reason: BoundaryProblemReason::InvalidMarker(path),
                path: directory.to_path_buf(),
            });
        }
        let is_marker = if marker == ".git" {
            metadata.is_dir() || metadata.is_file()
        } else {
            metadata.is_file()
        };
        if is_marker {
            return MarkerCheck::Found;
        }
    }
    MarkerCheck::NotFound
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{symlink, PermissionsExt};

    use tempfile::TempDir;

    use crate::platform::{DeviceId, MountEntry};

    use super::*;

    fn canonical(temp: &TempDir) -> PathBuf {
        temp.path().canonicalize().unwrap()
    }

    #[test]
    fn nested_project_uses_nearest_boundary() {
        let temp = TempDir::new().unwrap();
        let root = canonical(&temp);
        let nested = root.join("outer/inner");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(root.join("outer/Cargo.toml"), "").unwrap();
        std::fs::write(nested.join("package.json"), "{}").unwrap();
        let leaf = nested.join("node_modules/pkg");
        std::fs::create_dir_all(&leaf).unwrap();

        let outcome = find_project_boundary(&leaf, None);

        assert_eq!(outcome, BoundaryOutcome::Found(nested));
    }

    #[test]
    fn monorepo_outer_marker_is_used_when_inner_has_none() {
        let temp = TempDir::new().unwrap();
        let root = canonical(&temp);
        let package = root.join("packages/app");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(root.join("package.json"), "{}").unwrap();

        let outcome = find_project_boundary(&package, None);

        assert_eq!(outcome, BoundaryOutcome::Found(root));
    }

    #[test]
    fn git_worktree_file_is_a_boundary_marker() {
        let temp = TempDir::new().unwrap();
        let root = canonical(&temp);
        let worktree = root.join("worktree");
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(worktree.join(".git"), "gitdir: ../actual\n").unwrap();

        std::fs::create_dir_all(worktree.join("src")).unwrap();
        let outcome = find_project_boundary(&worktree.join("src"), None);

        assert_eq!(outcome, BoundaryOutcome::Found(worktree));
    }

    #[test]
    fn markerless_tree_does_not_guess_from_same_names() {
        let temp = TempDir::new().unwrap();
        let root = canonical(&temp);
        let first = root.join("same/one");
        std::fs::create_dir_all(&first).unwrap();

        let outcome = find_project_boundary(&first, None);

        assert_eq!(
            outcome,
            BoundaryOutcome::NotFound(BoundaryStop::SearchExhausted)
        );
    }

    #[test]
    fn symlink_in_search_path_stops_without_following() {
        let temp = TempDir::new().unwrap();
        let root = canonical(&temp);
        let real = root.join("real/project");
        let link = root.join("link");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(root.join("real/package.json"), "{}").unwrap();
        symlink(&real, &link).unwrap();

        let outcome = find_project_boundary(&link, None);

        assert!(matches!(
            outcome,
            BoundaryOutcome::Inconclusive(BoundaryProblem {
                reason: BoundaryProblemReason::Link(_),
                ..
            })
        ));
    }

    #[test]
    fn mount_boundary_stops_before_outer_markers() {
        let temp = TempDir::new().unwrap();
        let root = canonical(&temp);
        let mount = root.join("home");
        let project = mount.join("project");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(root.join("package.json"), "{}").unwrap();
        let table = MountTable::new(vec![
            MountEntry {
                device: Some(DeviceId(1)),
                root: PathBuf::from("/"),
                mount_point: root.clone(),
                source: b"root".to_vec(),
                fs_type: "test".to_string(),
            },
            MountEntry {
                device: Some(DeviceId(2)),
                root: PathBuf::from("/"),
                mount_point: mount.clone(),
                source: b"home".to_vec(),
                fs_type: "test".to_string(),
            },
        ]);

        let outcome = find_project_boundary(&project, Some(&table));

        assert_eq!(
            outcome,
            BoundaryOutcome::NotFound(BoundaryStop::MountBoundary(mount))
        );
    }

    #[test]
    fn permission_denied_branch_is_inconclusive() {
        let temp = TempDir::new().unwrap();
        let root = canonical(&temp);
        let closed = root.join("closed");
        let project = closed.join("project");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();

        let outcome = find_project_boundary(&project, None);

        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(matches!(
            outcome,
            BoundaryOutcome::Inconclusive(BoundaryProblem {
                reason: BoundaryProblemReason::PermissionDenied
                    | BoundaryProblemReason::Inaccessible(_),
                ..
            })
        ));
    }

    #[test]
    fn finder_cache_is_instance_local() {
        let temp = TempDir::new().unwrap();
        let root = canonical(&temp);
        std::fs::write(root.join("package.json"), "{}").unwrap();
        let mut finder = ProjectBoundaryFinder::new();

        assert_eq!(
            finder.find(root.as_path(), None),
            BoundaryOutcome::Found(root.clone())
        );
        std::fs::remove_file(root.join("package.json")).unwrap();
        assert_eq!(
            finder.find(root.as_path(), None),
            BoundaryOutcome::Found(root.clone())
        );

        let mut next_scan_finder = ProjectBoundaryFinder::new();
        assert_eq!(
            next_scan_finder.find(root.as_path(), None),
            BoundaryOutcome::NotFound(BoundaryStop::SearchExhausted)
        );
    }
}
