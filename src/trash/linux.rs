use super::*;

#[cfg(target_os = "linux")]
pub(super) fn linux_home_trash_matches_device(path: &Path) -> bool {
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
pub(super) fn platform_move_to_trash(path: &Path) -> Result<PathBuf, TrashMoveError> {
    linux_move_to_trash(path)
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
pub(super) fn linux_percent_encode_path(path: &Path) -> String {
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
