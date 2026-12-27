#![allow(unexpected_cfgs)]

use std::path::{Path, PathBuf};

use crate::{cleanup::FileIdentity, platform::MountTable};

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

fn supported_local_mount(path: &Path, mount_table: Option<&MountTable>) -> bool {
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

#[cfg(target_os = "linux")]
fn linux_home_trash_matches_device(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;

    if !linux_rename_noreplace_supported() {
        return false;
    }
    let Some(home) = linux_xdg_data_home() else {
        return false;
    };
    let user = unsafe { libc::geteuid() };
    if !linux_existing_ancestors_are_safe(&home, user) {
        return false;
    }
    let trash = home.join("Trash");
    let protected = linux_trash_has_private_boundary(&trash, user);
    for component in [&trash, &trash.join("files"), &trash.join("info")] {
        match std::fs::symlink_metadata(component) {
            Ok(metadata)
                if metadata.file_type().is_symlink()
                    || !linux_trash_component_metadata(&metadata, user, protected) =>
            {
                return false;
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return false,
        }
    }
    let Some((nearest, home_metadata)) = nearest_existing_metadata(&home) else {
        return false;
    };
    if !home_metadata.is_dir() {
        return false;
    }
    let Ok(c_path) = std::ffi::CString::new(nearest.as_os_str().as_bytes()) else {
        return false;
    };
    if unsafe { libc::access(c_path.as_ptr(), libc::W_OK | libc::X_OK) } != 0 {
        return false;
    }
    let Some(target_metadata) = std::fs::symlink_metadata(path).ok() else {
        return false;
    };
    home_metadata.dev() == target_metadata.dev()
}

#[cfg(target_os = "linux")]
fn linux_rename_noreplace_supported() -> bool {
    static SUPPORTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        let empty = std::ffi::CString::new([]).expect("empty CString");
        let result = unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                empty.as_ptr(),
                libc::AT_FDCWD,
                empty.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        if result == 0 {
            return true;
        }
        let error = std::io::Error::last_os_error().raw_os_error();
        !matches!(error, Some(libc::ENOSYS) | Some(libc::EINVAL))
    })
}

#[cfg(target_os = "linux")]
fn linux_trash_has_private_boundary(trash: &Path, user: u32) -> bool {
    use std::os::unix::fs::MetadataExt;

    trash.ancestors().any(|ancestor| {
        std::fs::symlink_metadata(ancestor).is_ok_and(|metadata| {
            metadata.is_dir() && metadata.uid() == user && metadata.mode() & 0o077 == 0
        })
    })
}

#[cfg(target_os = "linux")]
fn linux_trash_component_metadata(
    metadata: &std::fs::Metadata,
    user: u32,
    protected: bool,
) -> bool {
    use std::os::unix::fs::MetadataExt;

    metadata.is_dir()
        && metadata.uid() == user
        && metadata.mode() & 0o022 == 0
        && (protected || metadata.mode() & 0o077 == 0)
}

#[cfg(target_os = "linux")]
fn linux_prepare_trash_directory(
    path: &Path,
    user: u32,
    protected: bool,
) -> Result<(), TrashMoveError> {
    use std::os::unix::fs::DirBuilderExt;

    match std::fs::symlink_metadata(path) {
        Ok(metadata) if linux_trash_component_metadata(&metadata, user, protected) => Ok(()),
        Ok(_) => Err(TrashMoveError::Unsupported(format!(
            "trash component is not a private directory: {}",
            path.display()
        ))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            match std::fs::DirBuilder::new().mode(0o700).create(path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    linux_prepare_trash_directory(path, user, protected)
                }
                Err(error) => Err(TrashMoveError::Unsupported(format!(
                    "trash directory cannot be created: {error}"
                ))),
            }
        }
        Err(error) => Err(TrashMoveError::Unsupported(format!(
            "trash component is unavailable: {error}"
        ))),
    }
}

#[cfg(target_os = "linux")]
fn linux_existing_ancestors_are_safe(path: &Path, user: u32) -> bool {
    nearest_existing_metadata(path).is_some_and(|(nearest, _)| {
        nearest
            .ancestors()
            .all(|ancestor| ancestor_is_safe(ancestor, user))
    })
}

#[cfg(target_os = "linux")]
fn nearest_existing_metadata(path: &Path) -> Option<(&Path, std::fs::Metadata)> {
    path.ancestors().find_map(|ancestor| {
        std::fs::symlink_metadata(ancestor)
            .ok()
            .map(|metadata| (ancestor, metadata))
    })
}

#[cfg(target_os = "linux")]
fn linux_xdg_data_home() -> Option<PathBuf> {
    let configured = match std::env::var_os("XDG_DATA_HOME").map(PathBuf::from) {
        Some(path) if path.is_absolute() => path,
        _ => std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"))?,
    };
    linux_resolve_existing_prefix(&configured)
}

#[cfg(target_os = "linux")]
fn linux_resolve_existing_prefix(path: &Path) -> Option<PathBuf> {
    let mut missing = Vec::new();
    for ancestor in path.ancestors() {
        match std::fs::symlink_metadata(ancestor) {
            Ok(_) => {
                let mut resolved = ancestor.canonicalize().ok()?;
                for component in missing.iter().rev() {
                    resolved.push(component);
                }
                return Some(resolved);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                missing.push(ancestor.file_name()?.to_os_string());
            }
            Err(_) => return None,
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn platform_move_to_trash(path: &Path) -> Result<PathBuf, TrashMoveError> {
    linux_move_to_trash(path)
}

#[cfg(target_os = "macos")]
fn platform_move_to_trash(path: &Path) -> Result<PathBuf, TrashMoveError> {
    macos_move_to_trash(path)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn platform_move_to_trash(path: &Path) -> Result<PathBuf, TrashMoveError> {
    let _ = path;
    Err(TrashMoveError::Unsupported(
        "trash moves are supported only on macOS and Linux".to_string(),
    ))
}

#[cfg(target_os = "linux")]
fn linux_move_to_trash(path: &Path) -> Result<PathBuf, TrashMoveError> {
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};

    let Some(data_home) = linux_xdg_data_home() else {
        return Err(TrashMoveError::Unsupported(
            "XDG_DATA_HOME or HOME is unavailable".to_string(),
        ));
    };
    let user = unsafe { libc::geteuid() };
    if !linux_existing_ancestors_are_safe(&data_home, user) {
        return Err(TrashMoveError::Unsupported(
            "trash path has an unsafe shared ancestor".to_string(),
        ));
    }
    let trash = data_home.join("Trash");
    let files = trash.join("files");
    let info = trash.join("info");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(&data_home)
        .map_err(|error| {
            TrashMoveError::Unsupported(format!("XDG data home is unavailable: {error}"))
        })?;
    let protected = linux_trash_has_private_boundary(&trash, user);
    for component in [&trash, &files, &info] {
        linux_prepare_trash_directory(component, user, protected)?;
    }

    let target_metadata = std::fs::symlink_metadata(path).map_err(|error| {
        TrashMoveError::Failed(format!("target metadata is unavailable: {error}"))
    })?;
    let trash_metadata = std::fs::symlink_metadata(&trash).map_err(|error| {
        TrashMoveError::Unsupported(format!("trash metadata is unavailable: {error}"))
    })?;
    if target_metadata.dev() != trash_metadata.dev() {
        return Err(TrashMoveError::Unsupported(
            "target and home trash are on different devices".to_string(),
        ));
    }

    let Some(file_name) = path.file_name() else {
        return Err(TrashMoveError::Failed(
            "target has no final file name".to_string(),
        ));
    };
    for index in 0..1000_u32 {
        let candidate = linux_candidate_name(file_name.as_bytes(), index);
        let destination = files.join(&candidate);
        let mut info_name = candidate.clone().into_encoded_bytes();
        info_name.extend_from_slice(b".trashinfo");
        use std::os::unix::ffi::OsStringExt;
        let info_name = std::ffi::OsString::from_vec(info_name);
        let info_path = info.join(info_name);
        let mut info_file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&info_path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(TrashMoveError::Failed(format!(
                    "trash info reservation failed: {error}"
                )));
            }
        };
        let write_result = (|| -> io::Result<()> {
            use std::io::Write;
            writeln!(info_file, "[Trash Info]")?;
            writeln!(info_file, "Path={}", linux_percent_encode_path(path))?;
            writeln!(info_file, "DeletionDate={}", linux_deletion_date())?;
            info_file.sync_all()
        })();
        if let Err(error) = write_result {
            let _ = std::fs::remove_file(&info_path);
            return Err(TrashMoveError::Failed(format!(
                "trash info write failed: {error}"
            )));
        }
        match linux_rename_noreplace(path, &destination) {
            Ok(()) => return Ok(destination),
            Err(error) if error.raw_os_error() == Some(libc::EEXIST) => {
                let _ = std::fs::remove_file(&info_path);
                continue;
            }
            Err(error) if error.raw_os_error() == Some(libc::ENOSYS) => {
                let _ = std::fs::remove_file(&info_path);
                return Err(TrashMoveError::Unsupported(
                    "renameat2 is unavailable".to_string(),
                ));
            }
            Err(error) if error.raw_os_error() == Some(libc::EINVAL) => {
                let _ = std::fs::remove_file(&info_path);
                return Err(TrashMoveError::Unsupported(
                    "atomic no-replace rename is unsupported".to_string(),
                ));
            }
            Err(error) => {
                let _ = std::fs::remove_file(&info_path);
                return Err(TrashMoveError::Failed(format!(
                    "trash rename failed: {error}"
                )));
            }
        }
    }
    Err(TrashMoveError::Failed(
        "could not allocate a unique trash name".to_string(),
    ))
}

#[cfg(target_os = "linux")]
fn linux_candidate_name(name: &[u8], index: u32) -> std::ffi::OsString {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};

    if index == 0 {
        return std::ffi::OsStr::from_bytes(name).to_os_string();
    }
    let mut value = name.to_vec();
    value.push(b'.');
    value.extend_from_slice(index.to_string().as_bytes());
    std::ffi::OsString::from_vec(value)
}

#[cfg(target_os = "linux")]
fn linux_percent_encode_path(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;

    let mut output = String::new();
    for byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            output.push(char::from(*byte));
        } else {
            output.push_str(&format!("%{byte:02X}"));
        }
    }
    output
}

#[cfg(target_os = "linux")]
fn linux_deletion_date() -> String {
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut local: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&now, &mut local).is_null() {
            return "1970-01-01T00:00:00".to_string();
        }
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            local.tm_year + 1900,
            local.tm_mon + 1,
            local.tm_mday,
            local.tm_hour,
            local.tm_min,
            local.tm_sec
        )
    }
}

#[cfg(target_os = "linux")]
fn linux_rename_noreplace(source: &Path, destination: &Path) -> std::io::Result<()> {
    use std::io;
    use std::os::unix::ffi::OsStrExt;

    let source = std::ffi::CString::new(source.as_os_str().as_bytes()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "source path contains a NUL byte",
        )
    })?;
    let destination = std::ffi::CString::new(destination.as_os_str().as_bytes()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "destination path contains a NUL byte",
        )
    })?;
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            source.as_ptr(),
            libc::AT_FDCWD,
            destination.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(target_os = "macos")]
fn macos_move_to_trash(path: &Path) -> Result<PathBuf, TrashMoveError> {
    use objc::{
        class, msg_send,
        runtime::{Object, BOOL, YES},
        sel, sel_impl,
    };
    use std::os::unix::ffi::OsStrExt;

    #[link(name = "Foundation", kind = "framework")]
    extern "C" {}

    type Id = *mut Object;
    let nil: Id = std::ptr::null_mut();

    unsafe {
        let pool: Id = msg_send![class!(NSAutoreleasePool), alloc];
        let pool: Id = msg_send![pool, init];
        let result = (|| {
            let manager: Id = msg_send![class!(NSFileManager), defaultManager];
            let bytes = path.as_os_str().as_bytes();
            if bytes.is_empty() {
                return Err(TrashMoveError::Failed("empty target path".to_string()));
            }
            let path_string: Id = msg_send![
                manager,
                stringWithFileSystemRepresentation: bytes.as_ptr()
                length: bytes.len()
            ];
            if path_string == nil {
                return Err(TrashMoveError::Failed(
                    "target path cannot be represented by Foundation".to_string(),
                ));
            }
            let url: Id = msg_send![class!(NSURL), fileURLWithPath: path_string];
            if url == nil {
                return Err(TrashMoveError::Failed(
                    "target path cannot be converted to a file URL".to_string(),
                ));
            }
            let mut resulting_url: Id = nil;
            let mut error: Id = nil;
            let success: BOOL = msg_send![
                manager,
                trashItemAtURL: url
                resultingItemURL: &mut resulting_url
                error: &mut error
            ];
            if success == YES && resulting_url != nil {
                let result_path: Id = msg_send![resulting_url, path];
                if result_path != nil {
                    let representation: *const std::ffi::c_char =
                        msg_send![result_path, fileSystemRepresentation];
                    if !representation.is_null() {
                        let bytes = std::ffi::CStr::from_ptr(representation).to_bytes();
                        use std::os::unix::ffi::OsStrExt as _;
                        return Ok(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)));
                    }
                }
                return Err(TrashMoveError::Failed(
                    "trash result URL has no file system path".to_string(),
                ));
            }
            let message = if error == nil {
                "trashItemAtURL failed without an error object".to_string()
            } else {
                let description: Id = msg_send![error, localizedDescription];
                let utf8: *const std::ffi::c_char = msg_send![description, UTF8String];
                if utf8.is_null() {
                    "trashItemAtURL failed".to_string()
                } else {
                    std::ffi::CStr::from_ptr(utf8)
                        .to_string_lossy()
                        .into_owned()
                }
            };
            Err(TrashMoveError::Failed(message))
        })();
        let _: () = msg_send![pool, drain];
        result
    }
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
            shared_files: false,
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
