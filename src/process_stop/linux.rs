use super::*;

#[cfg(target_os = "linux")]
pub(super) fn capture_linux_socket_inode(
    pid: u32,
    endpoint: &EndpointKey,
) -> Result<Option<u64>, ProcessStopCaptureError> {
    linux_endpoint_inode(pid, endpoint)
        .map(Some)
        .ok_or(ProcessStopCaptureError::MissingIdentity(
            "listener socket inode",
        ))
}

#[cfg(target_os = "linux")]
pub(super) fn capture_linux_exec_image(
    pid: u32,
) -> Result<Option<Vec<u8>>, ProcessStopCaptureError> {
    linux_exec_image(pid)
        .map(Some)
        .ok_or(ProcessStopCaptureError::MissingIdentity("exec image"))
}

#[cfg(target_os = "linux")]
pub(super) fn platform_process_stop_supported() -> bool {
    let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, std::process::id(), 0) };
    if pidfd < 0 {
        return false;
    }
    unsafe {
        libc::close(pidfd as i32);
    }
    true
}

#[cfg(target_os = "linux")]
pub(super) fn platform_identity_for_pid(pid: u32) -> Option<ProcessIdentity> {
    let state = linux_process_state(pid)?;
    Some(ProcessIdentity::Linux {
        start_ticks: state.start_ticks,
    })
}

#[cfg(target_os = "linux")]
pub(super) fn platform_identity_alive(target: &ProcessStopTarget) -> bool {
    let ProcessIdentity::Linux { start_ticks } = target.identity else {
        return false;
    };
    linux_process_state(target.endpoint.pid).is_some_and(|state| {
        state.start_ticks == start_ticks && state.state != "Z" && state.state != "X"
    })
}

#[cfg(target_os = "linux")]
pub(super) fn platform_validate_and_signal(target: &ProcessStopTarget) -> PlatformSignalOutcome {
    let ProcessIdentity::Linux { start_ticks } = target.identity else {
        return PlatformSignalOutcome::IdentityMismatch;
    };
    if !linux_pidfd_supported() {
        return PlatformSignalOutcome::Unsupported;
    }
    let Some(before_inode) = linux_endpoint_inode(target.endpoint.pid, &target.endpoint) else {
        return PlatformSignalOutcome::IdentityMismatch;
    };
    if target.linux_socket_inode != Some(before_inode) {
        return PlatformSignalOutcome::IdentityMismatch;
    }
    let pidfd = linux_pidfd_open(target.endpoint.pid);
    if pidfd < 0 {
        let error = std::io::Error::last_os_error();
        return if matches!(
            error.raw_os_error(),
            Some(libc::ENOSYS) | Some(libc::EINVAL)
        ) {
            PlatformSignalOutcome::Unsupported
        } else {
            PlatformSignalOutcome::IdentityMismatch
        };
    }
    let result = (|| {
        let state = linux_process_state(target.endpoint.pid)
            .ok_or_else(|| "process identity cannot be reread after pidfd_open".to_string())?;
        let after_inode = linux_endpoint_inode(target.endpoint.pid, &target.endpoint)
            .ok_or_else(|| "listener socket inode changed or disappeared".to_string())?;
        let exec_image = linux_exec_image(target.endpoint.pid)
            .ok_or_else(|| "exec image cannot be reread".to_string())?;
        let effective_uid = unsafe { libc::geteuid() };
        if state.start_ticks != start_ticks
            || state.effective_uid != target.owner_uid
            || state.effective_uid != effective_uid
            || state.cwd.as_ref() != Some(&target.working_directory)
            || before_inode != after_inode
            || target.linux_socket_inode != Some(after_inode)
            || target.linux_exec_image.as_deref() != Some(exec_image.as_slice())
        {
            return Err("process identity changed during verification".to_string());
        }
        Ok(())
    })();
    if result.is_err() {
        unsafe { libc::close(pidfd) };
        return PlatformSignalOutcome::IdentityMismatch;
    }

    let signal_result = linux_pidfd_send_signal(pidfd, libc::SIGTERM);
    let signal_error = std::io::Error::last_os_error();
    unsafe { libc::close(pidfd) };
    if signal_result == 0 {
        PlatformSignalOutcome::Delivered
    } else {
        match signal_error.raw_os_error() {
            Some(libc::ESRCH) => PlatformSignalOutcome::IdentityMismatch,
            Some(libc::ENOSYS) | Some(libc::EINVAL) => PlatformSignalOutcome::Unsupported,
            _ => PlatformSignalOutcome::Failed(format!(
                "pidfd_send_signal(SIGTERM) failed: {signal_error}"
            )),
        }
    }
}

#[cfg(target_os = "linux")]
#[derive(Debug)]
struct LinuxProcessState {
    start_ticks: u64,
    state: String,
    effective_uid: u32,
    cwd: Option<PathBuf>,
}

#[cfg(target_os = "linux")]
fn linux_process_state(pid: u32) -> Option<LinuxProcessState> {
    let directory = PathBuf::from("/proc").join(pid.to_string());
    let stat = std::fs::read(directory.join("stat")).ok()?;
    let close = stat.iter().rposition(|byte| *byte == b')')?;
    let after_comm = std::str::from_utf8(stat.get(close + 2..)?).ok()?;
    let fields = after_comm.split_whitespace().collect::<Vec<_>>();
    if fields.len() <= 19 {
        return None;
    }
    let mut effective_uid = None;
    for line in std::fs::read_to_string(directory.join("status"))
        .ok()?
        .lines()
    {
        if let Some(rest) = line.strip_prefix("Uid:") {
            effective_uid = rest
                .split_whitespace()
                .nth(1)
                .and_then(|value| value.parse().ok());
            break;
        }
    }
    Some(LinuxProcessState {
        start_ticks: fields[19].parse().ok()?,
        state: fields[0].to_string(),
        effective_uid: effective_uid?,
        cwd: std::fs::read_link(directory.join("cwd")).ok(),
    })
}

#[cfg(target_os = "linux")]
fn linux_endpoint_inode(pid: u32, endpoint: &EndpointKey) -> Option<u64> {
    let fd_directory = PathBuf::from("/proc").join(pid.to_string()).join("fd");
    let mut socket_inodes = Vec::new();
    for fd in std::fs::read_dir(fd_directory).ok()?.filter_map(Result::ok) {
        if let Ok(target) = std::fs::read_link(fd.path()) {
            if let Some(text) = target.to_str() {
                if let Some(inode) = text
                    .strip_prefix("socket:[")
                    .and_then(|value| value.strip_suffix(']'))
                    .and_then(|value| value.parse::<u64>().ok())
                {
                    socket_inodes.push(inode);
                }
            }
        }
    }
    let effective_uid = unsafe { libc::geteuid() };
    let mut matches = Vec::new();
    for (table, address_family) in [
        ("/proc/net/tcp", crate::domain::AddressFamily::Ipv4),
        ("/proc/net/tcp6", crate::domain::AddressFamily::Ipv6),
    ] {
        let Ok(contents) = std::fs::read_to_string(table) else {
            continue;
        };
        for entry in crate::tcp_table::parse_proc_net_tcp(&contents, address_family).entries {
            if entry.address_family == endpoint.address_family
                && entry.address == endpoint.address
                && entry.port == endpoint.port
                && entry.uid == effective_uid
                && socket_inodes.contains(&entry.inode)
                && !matches.contains(&entry.inode)
            {
                matches.push(entry.inode);
            }
        }
    }
    if matches.len() == 1 {
        Some(matches[0])
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
pub(super) fn linux_exec_image(pid: u32) -> Option<Vec<u8>> {
    let image = std::fs::read(PathBuf::from("/proc").join(pid.to_string()).join("auxv")).ok()?;
    if image.is_empty() {
        None
    } else {
        Some(image)
    }
}

#[cfg(target_os = "linux")]
fn linux_pidfd_supported() -> bool {
    static SUPPORTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        let pidfd = linux_pidfd_open(unsafe { libc::getpid() } as u32);
        if pidfd >= 0 {
            unsafe { libc::close(pidfd) };
            true
        } else {
            false
        }
    })
}

#[cfg(target_os = "linux")]
fn linux_pidfd_open(pid: u32) -> i32 {
    unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) as i32 }
}

#[cfg(target_os = "linux")]
fn linux_pidfd_send_signal(pidfd: i32, signal: i32) -> i32 {
    unsafe { libc::syscall(libc::SYS_pidfd_send_signal, pidfd, signal, 0, 0) as i32 }
}
