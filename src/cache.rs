use std::{
    io,
    path::{Path, PathBuf},
};

use crate::{
    platform::{inspect_link_free, LinkInspection, MountTable},
    scope::ScanRoot,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CachePlatform {
    MacOs,
    Linux,
}

impl CachePlatform {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Linux
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CacheKind {
    Npm,
    Cargo,
    Pip,
    Homebrew,
    Pnpm,
    Yarn,
    Uv,
    Gradle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheProbe {
    pub kind: CacheKind,
    pub path: PathBuf,
    pub platform: CachePlatform,
    pub status: CacheStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheStatus {
    Present,
    Missing,
    NotDirectory,
    Rejected(CacheRejection),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheRejection {
    ContainsLink(PathBuf),
    MountBoundary(PathBuf),
    Inaccessible(io::ErrorKind),
}

pub fn standard_cache_paths(home: &Path, platform: CachePlatform) -> Vec<(CacheKind, PathBuf)> {
    let mut paths = vec![
        (CacheKind::Npm, home.join(".npm/_cacache")),
        (CacheKind::Cargo, home.join(".cargo/registry/cache")),
    ];
    match platform {
        CachePlatform::MacOs => {
            paths.push((CacheKind::Pip, home.join("Library/Caches/pip")));
            paths.push((CacheKind::Homebrew, home.join("Library/Caches/Homebrew")));
            paths.push((CacheKind::Pnpm, home.join("Library/pnpm/store")));
            paths.push((CacheKind::Yarn, home.join("Library/Caches/Yarn")));
        }
        CachePlatform::Linux => {
            paths.push((CacheKind::Pip, home.join(".cache/pip")));
            paths.push((CacheKind::Homebrew, home.join(".cache/Homebrew")));
            paths.push((CacheKind::Pnpm, home.join(".local/share/pnpm/store")));
            paths.push((CacheKind::Yarn, home.join(".cache/yarn")));
        }
    }
    paths.push((CacheKind::Uv, home.join(".cache/uv")));
    paths.push((CacheKind::Gradle, home.join(".gradle/caches")));
    paths
}

pub(crate) fn cache_kind(path: &Path) -> Option<CacheKind> {
    [CachePlatform::Linux, CachePlatform::MacOs]
        .into_iter()
        .flat_map(|platform| standard_cache_paths(Path::new(""), platform))
        .find_map(|(kind, suffix)| path.ends_with(suffix).then_some(kind))
}

pub fn probe_standard_caches(
    home: &Path,
    platform: CachePlatform,
    roots: &[ScanRoot],
    mount_table: Option<&MountTable>,
) -> Vec<CacheProbe> {
    probe_in_scope(home, platform, roots, mount_table, &Default::default())
}

pub(crate) fn probe_in_scope(
    home: &Path,
    platform: CachePlatform,
    roots: &[ScanRoot],
    mount_table: Option<&MountTable>,
    excludes: &crate::scope::PathSet,
) -> Vec<CacheProbe> {
    standard_cache_paths(home, platform)
        .into_iter()
        .filter(|(_, p)| !excludes.contains(p))
        .filter(|(_, path)| {
            roots
                .iter()
                .any(|root| path.strip_prefix(&root.path).is_ok())
        })
        .map(|(kind, path)| {
            let status = probe_cache_path(&path, roots, mount_table);
            CacheProbe {
                kind,
                path,
                platform,
                status,
            }
        })
        .collect()
}

fn probe_cache_path(
    path: &Path,
    roots: &[ScanRoot],
    mount_table: Option<&MountTable>,
) -> CacheStatus {
    if let Some(mount) = mount_boundary(path, roots, mount_table) {
        return CacheStatus::Rejected(CacheRejection::MountBoundary(mount));
    }

    match inspect_link_free(path) {
        LinkInspection::Clear => {}
        LinkInspection::Symlink(link) => {
            return CacheStatus::Rejected(CacheRejection::ContainsLink(link));
        }
        LinkInspection::Missing(_) => return CacheStatus::Missing,
        LinkInspection::Inaccessible { kind, .. } => {
            return CacheStatus::Rejected(CacheRejection::Inaccessible(kind));
        }
    }

    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => CacheStatus::Present,
        Ok(_) => CacheStatus::NotDirectory,
        Err(error) if error.kind() == io::ErrorKind::NotFound => CacheStatus::Missing,
        Err(error) => CacheStatus::Rejected(CacheRejection::Inaccessible(error.kind())),
    }
}

fn mount_boundary(
    path: &Path,
    roots: &[ScanRoot],
    mount_table: Option<&MountTable>,
) -> Option<PathBuf> {
    let table = mount_table?;
    let root = roots
        .iter()
        .map(|root| root.path.as_path())
        .filter(|root| path.strip_prefix(root).is_ok())
        .max_by_key(|root| root.as_os_str().as_encoded_bytes().len())?;
    let relative = path.strip_prefix(root).ok()?;
    let mut current = root.to_path_buf();
    for component in relative.components() {
        current.push(component.as_os_str());
        if table.is_mount_point(&current) {
            return Some(current);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::MountEntry;

    fn canonical_tempdir() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().canonicalize().expect("canonical tempdir");
        (temp, root)
    }

    fn scan_root(path: &Path) -> ScanRoot {
        ScanRoot {
            path: path.to_path_buf(),
            explicit: true,
        }
    }

    fn probe(probes: &[CacheProbe], kind: CacheKind) -> &CacheProbe {
        probes
            .iter()
            .find(|probe| probe.kind == kind)
            .expect("cache probe")
    }

    #[test]
    fn macos_and_linux_standard_paths_cover_eight_tools() {
        let home = Path::new("/home/example");
        for (platform, pip, homebrew) in [
            (
                CachePlatform::MacOs,
                "Library/Caches/pip",
                "Library/Caches/Homebrew",
            ),
            (CachePlatform::Linux, ".cache/pip", ".cache/Homebrew"),
        ] {
            let paths = standard_cache_paths(home, platform);
            assert_eq!(paths.len(), 8);
            for (kind, path) in &paths {
                assert_eq!(cache_kind(path), Some(*kind));
            }
            assert_eq!(paths[0].1, home.join(".npm/_cacache"));
            assert_eq!(paths[1].1, home.join(".cargo/registry/cache"));
            assert_eq!(paths[2].1, home.join(pip));
            assert_eq!(paths[3].1, home.join(homebrew));
        }
    }

    #[test]
    fn present_and_missing_caches_are_distinguished() {
        let (_temp, home) = canonical_tempdir();
        std::fs::create_dir_all(home.join(".npm/_cacache")).expect("npm cache");
        let roots = [scan_root(&home)];

        let probes = probe_standard_caches(&home, CachePlatform::MacOs, &roots, None);

        assert_eq!(probe(&probes, CacheKind::Npm).status, CacheStatus::Present);
        assert_eq!(
            probe(&probes, CacheKind::Cargo).status,
            CacheStatus::Missing
        );
        assert_eq!(probe(&probes, CacheKind::Pip).status, CacheStatus::Missing);
        assert_eq!(
            probe(&probes, CacheKind::Homebrew).status,
            CacheStatus::Missing
        );
    }

    #[test]
    fn explicit_scope_outside_home_is_not_read() {
        let (_temp, home) = canonical_tempdir();
        std::fs::create_dir_all(home.join(".npm/_cacache")).expect("npm cache");
        let elsewhere = home.join("project");
        std::fs::create_dir_all(&elsewhere).expect("project");
        let roots = [scan_root(&elsewhere)];

        let probes = probe_standard_caches(&home, CachePlatform::MacOs, &roots, None);

        assert!(probes.is_empty());
    }

    #[test]
    fn explicit_cache_ancestor_scope_is_probed() {
        let (_temp, home) = canonical_tempdir();
        let npm = home.join(".npm");
        std::fs::create_dir_all(npm.join("_cacache")).expect("npm cache");
        let roots = [scan_root(&npm)];

        let probes = probe_standard_caches(&home, CachePlatform::MacOs, &roots, None);

        assert_eq!(probes.len(), 1);
        assert_eq!(probes[0].kind, CacheKind::Npm);
        assert_eq!(probes[0].status, CacheStatus::Present);
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_cache_paths_are_rejected_without_following() {
        use std::os::unix::fs::symlink;

        let (_temp, home) = canonical_tempdir();
        let outside = home.join("outside-cache");
        std::fs::create_dir_all(&outside).expect("outside cache");
        std::fs::create_dir_all(home.join(".npm")).expect("npm parent");
        symlink(&outside, home.join(".npm/_cacache")).expect("cache symlink");
        let roots = [scan_root(&home)];

        let probes = probe_standard_caches(&home, CachePlatform::MacOs, &roots, None);

        assert_eq!(
            probe(&probes, CacheKind::Npm).status,
            CacheStatus::Rejected(CacheRejection::ContainsLink(home.join(".npm/_cacache")))
        );
    }

    #[test]
    fn cache_on_nested_mount_is_rejected() {
        let (_temp, home) = canonical_tempdir();
        let npm_cache = home.join(".npm/_cacache");
        std::fs::create_dir_all(&npm_cache).expect("npm cache");
        let table = MountTable::new(vec![MountEntry {
            device: None,
            root: PathBuf::from("/"),
            mount_point: npm_cache.clone(),
            source: b"fixture".to_vec(),
            fs_type: "fixturefs".to_string(),
        }]);
        let roots = [scan_root(&home)];

        let probes = probe_standard_caches(&home, CachePlatform::MacOs, &roots, Some(&table));

        assert_eq!(
            probe(&probes, CacheKind::Npm).status,
            CacheStatus::Rejected(CacheRejection::MountBoundary(npm_cache))
        );
    }

    #[test]
    fn missing_path_inside_nested_mount_is_still_mount_boundary() {
        let (_temp, home) = canonical_tempdir();
        let npm = home.join(".npm");
        std::fs::create_dir_all(&npm).expect("npm parent");
        let table = MountTable::new(vec![MountEntry {
            device: None,
            root: PathBuf::from("/"),
            mount_point: npm.clone(),
            source: b"fixture".to_vec(),
            fs_type: "fixturefs".to_string(),
        }]);
        let roots = [scan_root(&home)];

        let probes = probe_standard_caches(&home, CachePlatform::MacOs, &roots, Some(&table));

        assert_eq!(
            probe(&probes, CacheKind::Npm).status,
            CacheStatus::Rejected(CacheRejection::MountBoundary(npm))
        );
    }

    #[cfg(unix)]
    #[test]
    fn inaccessible_cache_path_is_distinguished_from_missing() {
        use std::os::unix::fs::PermissionsExt;

        let (_temp, home) = canonical_tempdir();
        let npm = home.join(".npm");
        std::fs::create_dir_all(npm.join("_cacache")).expect("npm cache");
        std::fs::set_permissions(&npm, std::fs::Permissions::from_mode(0o0)).expect("chmod");
        let roots = [scan_root(&home)];

        let probes = probe_standard_caches(&home, CachePlatform::MacOs, &roots, None);
        std::fs::set_permissions(&npm, std::fs::Permissions::from_mode(0o700)).expect("restore");

        assert_eq!(
            probe(&probes, CacheKind::Npm).status,
            CacheStatus::Rejected(CacheRejection::Inaccessible(
                io::ErrorKind::PermissionDenied
            ))
        );
    }

    #[test]
    fn non_directory_at_cache_path_is_not_a_cache() {
        let (_temp, home) = canonical_tempdir();
        std::fs::create_dir_all(home.join(".npm")).expect("npm parent");
        std::fs::write(home.join(".npm/_cacache"), "not a directory").expect("file");
        let roots = [scan_root(&home)];

        let probes = probe_standard_caches(&home, CachePlatform::MacOs, &roots, None);

        assert_eq!(
            probe(&probes, CacheKind::Npm).status,
            CacheStatus::NotDirectory
        );
    }
}
