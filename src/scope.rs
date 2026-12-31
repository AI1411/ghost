use std::{
    io,
    path::{Component, Path, PathBuf},
};

use crate::{
    cli::{ScanOrigin, ScanRequest},
    platform::LinkInspection,
};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PathSet(Vec<PathBuf>);

impl PathSet {
    pub fn new(paths: &[PathBuf], cwd: &Path) -> Self {
        Self(paths.iter().map(|p| absolute_lexical(p, cwd)).collect())
    }
    pub fn contains(&self, path: &Path) -> bool {
        self.0.iter().any(|root| within(path, root))
    }
    pub fn overlaps(&self, path: &Path) -> bool {
        self.contains(path) || self.0.iter().any(|root| within(root, path))
    }
}

fn within(path: &Path, root: &Path) -> bool {
    if path.starts_with(root) {
        return true;
    }
    if !cfg!(target_os = "macos") {
        return false;
    }
    use std::os::unix::fs::MetadataExt;
    let prefix: PathBuf = path.components().take(root.components().count()).collect();
    if prefix.components().count() != root.components().count()
        || (prefix.as_os_str().is_ascii()
            && root.as_os_str().is_ascii()
            && !prefix.as_os_str().eq_ignore_ascii_case(root.as_os_str()))
    {
        return false;
    }
    if !matches!(
        crate::platform::inspect_link_free(root),
        LinkInspection::Clear
    ) || !matches!(
        crate::platform::inspect_link_free(&prefix),
        LinkInspection::Clear
    ) {
        return false;
    }
    let (Ok(a), Ok(b)) = (prefix.symlink_metadata(), root.symlink_metadata()) else {
        return false;
    };
    if (a.dev(), a.ino()) != (b.dev(), b.ino()) {
        return false;
    }
    // Different hard-link names share an inode, not an exclusion.
    a.is_dir()
        || a.nlink() == 1
        || matches!((prefix.canonicalize(), root.canonicalize()), (Ok(left), Ok(right)) if left == right)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanRoot {
    pub path: PathBuf,
    pub explicit: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedRoot {
    pub input: PathBuf,
    pub resolved: PathBuf,
    pub reason: RootRejectionReason,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootRejectionReason {
    Empty,
    Missing,
    NotDirectory,
    ContainsLink,
    Inaccessible(io::ErrorKind),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeResolution {
    pub roots: Vec<ScanRoot>,
    pub rejected: Vec<RejectedRoot>,
}

impl ScopeResolution {
    pub fn scan_failed(&self) -> bool {
        self.roots.is_empty()
    }
}

#[derive(Debug, Clone)]
struct ValidRoot {
    path: PathBuf,
    explicit: bool,
}

pub fn absolute_lexical(path: &Path, cwd: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    let mut normalized = PathBuf::new();

    for component in joined.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Normal(part) => normalized.push(part),
        }
    }

    normalized
}

pub fn resolve_scope(request: &ScanRequest, cwd: &Path, home: &Path) -> ScopeResolution {
    let inputs: Vec<(PathBuf, bool)> = match request.origin {
        ScanOrigin::DefaultHome => vec![(home.to_path_buf(), false)],
        ScanOrigin::ExplicitPaths => request
            .paths
            .iter()
            .map(|path| (path.clone(), true))
            .collect(),
    };

    let mut valid = Vec::new();
    let mut rejected = Vec::new();

    let excludes = PathSet::new(&request.excludes, cwd);
    for (input, explicit) in inputs {
        let resolved = absolute_lexical(&input, cwd);
        if excludes.contains(&resolved) {
            continue;
        }
        if input.as_os_str().is_empty() {
            rejected.push(RejectedRoot {
                input,
                resolved,
                reason: RootRejectionReason::Empty,
            });
            continue;
        }

        match crate::platform::inspect_link_free(&resolved) {
            LinkInspection::Clear => {}
            LinkInspection::Symlink(path) => {
                rejected.push(RejectedRoot {
                    input,
                    resolved: path,
                    reason: RootRejectionReason::ContainsLink,
                });
                continue;
            }
            LinkInspection::Missing(path) => {
                rejected.push(RejectedRoot {
                    input,
                    resolved: path,
                    reason: RootRejectionReason::Missing,
                });
                continue;
            }
            LinkInspection::Inaccessible { path, kind } => {
                rejected.push(RejectedRoot {
                    input,
                    resolved: path,
                    reason: RootRejectionReason::Inaccessible(kind),
                });
                continue;
            }
        }

        let metadata = match std::fs::symlink_metadata(&resolved) {
            Ok(metadata) => metadata,
            Err(error) => {
                rejected.push(RejectedRoot {
                    input,
                    resolved,
                    reason: RootRejectionReason::Inaccessible(error.kind()),
                });
                continue;
            }
        };
        if !metadata.is_dir() {
            rejected.push(RejectedRoot {
                input,
                resolved,
                reason: RootRejectionReason::NotDirectory,
            });
            continue;
        }

        valid.push(ValidRoot {
            path: resolved,
            explicit,
        });
    }

    valid.sort_by_key(|root| path_key(&root.path));
    valid.dedup_by(|next, previous| next.path == previous.path);

    let mut retained: Vec<ValidRoot> = Vec::new();
    'candidates: for candidate in valid {
        for existing in &retained {
            if candidate.path == existing.path {
                continue 'candidates;
            }
            if let Ok(relative) = candidate.path.strip_prefix(&existing.path) {
                if !has_hidden_component(relative) {
                    continue 'candidates;
                }
            }
        }
        retained.push(candidate);
    }

    retained.sort_by_key(|root| path_key(&root.path));
    rejected.sort_by_key(|root| path_key(&root.resolved));

    ScopeResolution {
        roots: retained
            .into_iter()
            .map(|root| ScanRoot {
                path: root.path,
                explicit: root.explicit,
            })
            .collect(),
        rejected,
    }
}

fn has_hidden_component(path: &Path) -> bool {
    path.components().any(|component| {
        let Component::Normal(name) = component else {
            return false;
        };
        let bytes = name.as_encoded_bytes();
        bytes.len() > 1 && bytes[0] == b'.'
    })
}

fn path_key(path: &Path) -> Vec<u8> {
    path.as_os_str().as_encoded_bytes().to_vec()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::cli::ScanOrigin;

    fn request(paths: &[&str]) -> ScanRequest {
        if paths.is_empty() {
            ScanRequest {
                excludes: vec![],
                protected: vec![],
                origin: ScanOrigin::DefaultHome,
                paths: Vec::new(),
            }
        } else {
            ScanRequest {
                excludes: vec![],
                protected: vec![],
                origin: ScanOrigin::ExplicitPaths,
                paths: paths.iter().map(PathBuf::from).collect(),
            }
        }
    }

    fn canonical_tempdir() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().canonicalize().expect("canonical tempdir");
        (temp, root)
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn unicode_aliases_follow_the_volume_case_rules() {
        let (_temp, root) = canonical_tempdir();
        let folder = root.join("Äpp");
        std::fs::create_dir_all(folder.join("target/tmp")).unwrap();
        let alias = root.join("äpp");
        let set = PathSet::new(&[alias.join("target/tmp")], &root);
        assert_eq!(set.contains(&folder.join("target/tmp")), alias.exists());
        assert_eq!(set.overlaps(&folder.join("target")), alias.exists());
    }

    #[test]
    fn excluding_one_hardlink_keeps_the_other_name() {
        let (_temp, root) = canonical_tempdir();
        let excluded = root.join("除外");
        let kept = root.join("残す");
        std::fs::write(&excluded, b"data").unwrap();
        std::fs::hard_link(&excluded, &kept).unwrap();
        let set = PathSet::new(&[excluded], &root);
        assert!(!set.contains(&kept));
    }

    #[test]
    fn missing_excluded_explicit_root_is_not_an_error() {
        let (_temp, root) = canonical_tempdir();
        let request = crate::cli::Cli::parse_from([
            "ghost",
            "scan",
            ".",
            "missing/path",
            "--exclude",
            "missing",
            "--exclude",
            "other",
        ])
        .scan_request();
        let scope = resolve_scope(&request, &root, &root);
        assert_eq!(scope.roots.len(), 1);
        assert!(scope.rejected.is_empty());
    }

    #[test]
    fn default_home_does_not_depend_on_startup_directory() {
        let (_temp, root) = canonical_tempdir();
        let home = root.join("home");
        let cwd = root.join("elsewhere");
        std::fs::create_dir_all(&home).expect("home");
        std::fs::create_dir_all(&cwd).expect("cwd");
        let request = request(&[]);

        let first = resolve_scope(&request, &cwd, &home);
        let second = resolve_scope(&request, &home, &home);

        assert_eq!(first, second);
        assert_eq!(first.roots[0].path, home);
        assert!(!first.roots[0].explicit);
    }

    #[test]
    fn relative_explicit_paths_resolve_from_startup_directory() {
        let (_temp, root) = canonical_tempdir();
        let cwd = root.join("cwd");
        let project = cwd.join("project");
        std::fs::create_dir_all(&project).expect("project");
        let request = request(&["project"]);

        let scope = resolve_scope(&request, &cwd, &root.join("home"));

        assert_eq!(scope.roots[0].path, project);
        assert!(scope.roots[0].explicit);
    }

    #[test]
    fn duplicate_and_plain_child_roots_are_removed_but_hidden_explicit_child_survives() {
        let (_temp, root) = canonical_tempdir();
        let parent = root.join("parent");
        let child = parent.join("child");
        let hidden = parent.join(".hidden");
        std::fs::create_dir_all(&child).expect("child");
        std::fs::create_dir_all(&hidden).expect("hidden");
        let parent_text = parent.to_string_lossy().into_owned();
        let child_text = child.to_string_lossy().into_owned();
        let hidden_text = hidden.to_string_lossy().into_owned();
        let forward = request(&[&parent_text, &child_text, &hidden_text, &parent_text]);
        let reverse = request(&[&parent_text, &hidden_text, &child_text, &parent_text]);

        let forward_scope = resolve_scope(&forward, &root, &root);
        let reverse_scope = resolve_scope(&reverse, &root, &root);

        assert_eq!(forward_scope, reverse_scope);
        assert_eq!(
            forward_scope
                .roots
                .iter()
                .map(|root| root.path.as_path())
                .collect::<Vec<_>>(),
            [parent.as_path(), hidden.as_path()]
        );
    }

    #[test]
    fn invalid_roots_are_reported_and_valid_roots_are_retained() {
        let (_temp, root) = canonical_tempdir();
        let valid = root.join("valid");
        let missing = root.join("missing");
        std::fs::create_dir(&valid).expect("valid");
        let valid_text = valid.to_string_lossy().into_owned();
        let missing_text = missing.to_string_lossy().into_owned();
        let request = request(&[&missing_text, &valid_text]);

        let scope = resolve_scope(&request, &root, &root);

        assert!(!scope.scan_failed());
        assert_eq!(scope.roots.len(), 1);
        assert_eq!(scope.rejected.len(), 1);
        assert_eq!(scope.rejected[0].reason, RootRejectionReason::Missing);
    }

    #[test]
    fn all_invalid_roots_are_scan_failed() {
        let (_temp, root) = canonical_tempdir();
        let missing = root.join("missing").to_string_lossy().into_owned();
        let request = request(&[&missing]);

        let scope = resolve_scope(&request, &root, &root);

        assert!(scope.scan_failed());
    }

    #[cfg(unix)]
    #[test]
    fn roots_containing_links_are_rejected() {
        use std::os::unix::fs::symlink;

        let (_temp, root) = canonical_tempdir();
        let target = root.join("target");
        let link = root.join("link");
        std::fs::create_dir(&target).expect("target");
        symlink(&target, &link).expect("link");
        let link_text = link.to_string_lossy().into_owned();
        let request = request(&[&link_text]);

        let scope = resolve_scope(&request, &root, &root);

        assert!(scope.scan_failed());
        assert_eq!(scope.rejected[0].reason, RootRejectionReason::ContainsLink);
    }

    #[test]
    fn lexical_parent_components_are_normalized_without_resolving_links() {
        let cwd = Path::new("/tmp/work");
        assert_eq!(
            absolute_lexical(Path::new("../project/./child"), cwd),
            PathBuf::from("/tmp/project/child")
        );
    }
}
