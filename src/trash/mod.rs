#![allow(unexpected_cfgs)]

use std::path::{Path, PathBuf};

use crate::{cleanup::FileIdentity, platform::MountTable};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux::*;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashMove {
    pub destination: PathBuf,
    pub identity: FileIdentity,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrashMoveError {
    Unsupported(String),
    Failed(String),
    IdentityMismatch { destination: Option<PathBuf> },
}

pub fn move_to_trash(
    path: &Path,
    expected_identity: FileIdentity,
) -> Result<TrashMove, TrashMoveError> {
    let destination = platform_move_to_trash(path)?;
    let identity = file_identity(&destination);
    if identity != Some(expected_identity) {
        return Err(TrashMoveError::IdentityMismatch {
            destination: Some(destination),
        });
    }
    Ok(TrashMove {
        destination,
        identity: expected_identity,
    })
}

pub fn cleanup_environment_supported(
    path: &Path,
    parent: &Path,
    project_boundary: Option<&Path>,
    mount_table: Option<&MountTable>,
) -> bool {
    if !ownership_and_modes_are_safe(path, parent, project_boundary) {
        return false;
    }
    let Some(target_metadata) = std::fs::symlink_metadata(path).ok() else {
        return false;
    };
    let Some(parent_metadata) = std::fs::symlink_metadata(parent).ok() else {
        return false;
    };
    use std::os::unix::fs::MetadataExt;
    if target_metadata.dev() != parent_metadata.dev() {
        return false;
    }
    if !supported_local_mount(path, mount_table) {
        return false;
    }
    #[cfg(target_os = "linux")]
    if !linux_home_trash_matches_device(path) {
        return false;
    }
    true
}

fn ownership_and_modes_are_safe(
    path: &Path,
    parent: &Path,
    project_boundary: Option<&Path>,
) -> bool {
    use std::os::unix::fs::MetadataExt;

    let user = unsafe { libc::geteuid() };
    let mut paths = vec![path, parent];
    if let Some(boundary) = project_boundary {
        paths.push(boundary);
    }
    let exact_paths_are_safe = paths.into_iter().all(|path| {
        std::fs::symlink_metadata(path)
            .is_ok_and(|metadata| metadata.uid() == user && metadata.mode() & 0o022 == 0)
    });
    exact_paths_are_safe
        && parent
            .ancestors()
            .all(|ancestor| ancestor_is_safe(ancestor, user))
}

fn ancestor_is_safe(path: &Path, user: u32) -> bool {
    use std::os::unix::fs::MetadataExt;

    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if !metadata.is_dir() {
        return false;
    }
    let trusted_owner = metadata.uid() == user || metadata.uid() == 0;
    if metadata.mode() & 0o022 != 0 {
        return trusted_owner && metadata.mode() & 0o1000 != 0;
    }
    trusted_owner
}

pub(crate) fn supported_local_mount(path: &Path, mount_table: Option<&MountTable>) -> bool {
    let Some(entry) = mount_table.and_then(|table| table.mount_for(path)) else {
        return false;
    };
    let fs_type = entry.fs_type.as_str();
    #[cfg(target_os = "macos")]
    {
        matches!(fs_type, "apfs" | "hfs" | "exfat" | "msdos" | "ntfs" | "ufs")
    }
    #[cfg(target_os = "linux")]
    {
        matches!(
            fs_type,
            "ext2" | "ext3" | "ext4" | "xfs" | "btrfs" | "tmpfs" | "zfs" | "overlay" | "f2fs"
        )
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        false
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

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn platform_move_to_trash(path: &Path) -> Result<PathBuf, TrashMoveError> {
    let _ = path;
    Err(TrashMoveError::Unsupported(
        "trash moves are supported only on macOS and Linux".to_string(),
    ))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::{os::unix::fs::PermissionsExt, sync::Mutex};

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    struct XdgGuard {
        previous: Option<std::ffi::OsString>,
    }

    impl XdgGuard {
        fn set(path: &Path) -> Self {
            let previous = std::env::var_os("XDG_DATA_HOME");
            std::env::set_var("XDG_DATA_HOME", path);
            Self { previous }
        }
    }

    impl Drop for XdgGuard {
        fn drop(&mut self) {
            if let Some(previous) = &self.previous {
                std::env::set_var("XDG_DATA_HOME", previous);
            } else {
                std::env::remove_var("XDG_DATA_HOME");
            }
        }
    }

    fn target(parent: &Path) -> PathBuf {
        let target = parent.join("node_modules");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("index.js"), "x").unwrap();
        target
    }

    #[test]
    fn linux_trash_moves_directories_and_keeps_collision_copies() {
        let _lock = ENV_LOCK.lock().unwrap();
        let temp = tempfile::TempDir::new().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let _xdg = XdgGuard::set(&root.join("xdg"));
        let first = target(&root.join("first"));
        let second = target(&root.join("second"));
        let first_identity = file_identity(&first).unwrap();
        let second_identity = file_identity(&second).unwrap();

        let first_move = move_to_trash(&first, first_identity).unwrap();
        let second_move = move_to_trash(&second, second_identity).unwrap();

        assert_ne!(first_move.destination, second_move.destination);
        assert!(!first.exists());
        assert!(!second.exists());
        assert_eq!(
            std::fs::read_to_string(first_move.destination.join("index.js")).unwrap(),
            "x"
        );
        assert_eq!(
            std::fs::read_to_string(second_move.destination.join("index.js")).unwrap(),
            "x"
        );
        let info = root.join("xdg/Trash/info");
        for directory in [
            root.join("xdg/Trash"),
            root.join("xdg/Trash/files"),
            info.clone(),
        ] {
            assert_eq!(
                std::fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        for destination in [first_move.destination, second_move.destination] {
            let mut info_name = destination.file_name().unwrap().to_os_string();
            info_name.push(".trashinfo");
            let contents = std::fs::read_to_string(info.join(info_name)).unwrap();
            assert!(contents.contains("[Trash Info]\nPath=/"));
            assert!(contents.contains("DeletionDate="));
        }
    }

    #[test]
    fn sticky_shared_roots_are_safe_ancestors() {
        let user = unsafe { libc::geteuid() };

        assert!(ancestor_is_safe(Path::new("/tmp"), user));
    }

    #[test]
    fn linux_existing_readable_trash_is_allowed_behind_a_private_parent() {
        let _lock = ENV_LOCK.lock().unwrap();
        let temp = tempfile::TempDir::new().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let xdg = root.join("xdg");
        for directory in [
            xdg.join("Trash"),
            xdg.join("Trash/files"),
            xdg.join("Trash/info"),
        ] {
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let _xdg = XdgGuard::set(&xdg);
        let target = target(&root.join("project"));
        let identity = file_identity(&target).unwrap();

        let moved = move_to_trash(&target, identity).unwrap();

        assert!(moved.destination.join("index.js").is_file());
        assert!(!target.exists());
    }

    #[test]
    fn linux_trash_symlinked_to_a_public_area_is_rejected() {
        let _lock = ENV_LOCK.lock().unwrap();
        let temp = tempfile::TempDir::new().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let public = std::env::temp_dir().join(format!("ghost-c05-public-{}", std::process::id()));
        std::fs::create_dir(&public).unwrap();
        for directory in [
            public.join("Trash"),
            public.join("Trash/files"),
            public.join("Trash/info"),
        ] {
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::set_permissions(&public, std::fs::Permissions::from_mode(0o755)).unwrap();
        let xdg_link = root.join("xdg-link");
        std::os::unix::fs::symlink(&public, &xdg_link).unwrap();
        let _xdg = XdgGuard::set(&xdg_link);
        let target = target(&root.join("project"));
        let identity = file_identity(&target).unwrap();

        let result = move_to_trash(&target, identity);

        assert!(matches!(result, Err(TrashMoveError::Unsupported(_))));
        assert!(target.is_dir());
        std::fs::remove_dir_all(&public).unwrap();
    }

    #[test]
    fn group_writable_ancestors_make_the_environment_unsupported() {
        let temp = tempfile::TempDir::new().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let project = root.join("project");
        let artifact = target(&project);
        let parent = artifact.parent().unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o770)).unwrap();

        assert!(!ownership_and_modes_are_safe(
            &artifact,
            parent,
            Some(&project),
        ));
    }

    #[test]
    fn linux_trash_percent_encodes_filesystem_bytes() {
        assert_eq!(
            linux_percent_encode_path(Path::new("/tmp/生成物 with space")),
            "/tmp/%E7%94%9F%E6%88%90%E7%89%A9%20with%20space"
        );
    }

    #[test]
    fn linux_trash_permission_failure_leaves_the_target() {
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let _lock = ENV_LOCK.lock().unwrap();
        let temp = tempfile::TempDir::new().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let _xdg = XdgGuard::set(&root.join("xdg"));
        let parent = root.join("denied");
        let target = target(&parent);
        let identity = file_identity(&target).unwrap();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o500)).unwrap();

        let result = move_to_trash(&target, identity);

        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(matches!(result, Err(TrashMoveError::Failed(_))));
        assert!(target.is_dir());
    }
    #[test]
    fn cleanup_execution_moves_a_reverified_target() {
        let _lock = ENV_LOCK.lock().unwrap();
        let temp = tempfile::TempDir::new().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let _xdg = XdgGuard::set(&root.join("xdg"));
        let project = root.join("project");
        let artifact_path = target(&project);
        std::fs::write(project.join("package.json"), "{}").unwrap();
        let artifact = crate::domain::Artifact {
            path: artifact_path.clone(),
            kind: crate::domain::ArtifactKind::Dependencies,
            detection_reason: crate::domain::DetectionReason::NodeModulesWithPackageJson,
            size: crate::domain::ByteCount::Exact(1),
            latest_modified: crate::domain::Measurement::unknown(),
            directories: Default::default(),
            shared_files: false,
            cleanup_protected: false,
            project_boundary: Some(project.clone()),
        };
        let selection =
            crate::cleanup::capture_selection(&artifact, std::time::SystemTime::UNIX_EPOCH);
        let ports = crate::domain::Observation::Success {
            value: Vec::new(),
            observed_at: std::time::SystemTime::UNIX_EPOCH,
        };
        let mount_table = crate::platform::test_mount_table();
        let verification = crate::cleanup::verify_cleanup_selections(
            std::slice::from_ref(&selection),
            &ports,
            Some(&mount_table),
            std::time::SystemTime::UNIX_EPOCH,
        );
        assert_eq!(verification.movable_count(), 1);

        let execution = crate::cleanup::execute_cleanup_report_with_scanner(
            &verification,
            Some(&mount_table),
            std::time::SystemTime::UNIX_EPOCH,
            |_, observed_at| crate::domain::Observation::Success {
                value: Vec::new(),
                observed_at,
            },
        );

        assert_eq!(execution.moved_count(), 1);
        assert!(!artifact_path.exists());
        let crate::cleanup::CleanupExecutionStatus::Moved { destination } =
            &execution.items[0].status
        else {
            panic!("expected a moved item");
        };
        assert!(destination.join("index.js").is_file());
    }
}
