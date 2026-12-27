use std::{path::PathBuf, time::SystemTime};

use crate::{
    domain::{Completeness, EndpointKey, Listener},
    listeners::is_temporary_start_token,
    platform::MountTable,
    ports_poll::PortsOutcome,
    ports_scan::scan_ports_once,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessIdentity {
    Linux { start_ticks: u64 },
    Macos { unique_id: u64, id_version: i32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessStopTarget {
    pub endpoint: EndpointKey,
    pub owner_uid: u32,
    pub process_name: Option<String>,
    pub working_directory: PathBuf,
    pub project_boundary: Option<PathBuf>,
    pub started_at: SystemTime,
    pub identity: ProcessIdentity,
    pub linux_socket_inode: Option<u64>,
    pub linux_exec_image: Option<Vec<u8>>,
    pub selected_at: SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessStopCaptureError {
    NotOwned,
    MissingIdentity(&'static str),
    UnsupportedEnvironment(String),
}

impl ProcessStopCaptureError {
    pub fn message(&self) -> String {
        match self {
            Self::NotOwned => "only processes owned by the current user can be stopped".to_string(),
            Self::MissingIdentity(field) => {
                format!("required process identity is missing: {field}")
            }
            Self::UnsupportedEnvironment(reason) => {
                format!("this environment cannot guarantee the process identity: {reason}")
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessStopHoldReason {
    ScanUnavailable,
    ListenerMissing,
    IdentityMismatch,
    UnsupportedEnvironment,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessStopExecutionStatus {
    Signaled,
    NotExecuted(ProcessStopHoldReason),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessPostState {
    NotChecked,
    Exited,
    StillRunning { pid: u32 },
    EndpointReused { pid: u32 },
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessStopExecutionReport {
    pub target: ProcessStopTarget,
    pub executed_at: SystemTime,
    pub status: ProcessStopExecutionStatus,
    pub post_state: ProcessPostState,
}

pub fn capture_stop_target(
    listener: &Listener,
    selected_at: SystemTime,
) -> Result<ProcessStopTarget, ProcessStopCaptureError> {
    let effective_uid = unsafe { libc::geteuid() };
    let owner_uid = listener
        .owner_uid
        .ok_or(ProcessStopCaptureError::MissingIdentity("owner uid"))?;
    if owner_uid != effective_uid {
        return Err(ProcessStopCaptureError::NotOwned);
    }
    if is_temporary_start_token(&listener.key.start_token) {
        return Err(ProcessStopCaptureError::MissingIdentity(
            "stable start token",
        ));
    }
    if !platform_process_stop_supported() {
        return Err(ProcessStopCaptureError::UnsupportedEnvironment(
            "safe process-stop support is unavailable".to_string(),
        ));
    }
    if listener.working_directory.completeness != Completeness::Complete {
        return Err(ProcessStopCaptureError::MissingIdentity(
            "working directory",
        ));
    }
    let working_directory = listener.working_directory.value.clone().ok_or(
        ProcessStopCaptureError::MissingIdentity("working directory"),
    )?;
    if listener.started_at.completeness != Completeness::Complete {
        return Err(ProcessStopCaptureError::MissingIdentity("start time"));
    }
    let started_at = listener
        .started_at
        .value
        .ok_or(ProcessStopCaptureError::MissingIdentity("start time"))?;
    let identity = platform_identity_for_pid(listener.key.pid).ok_or_else(|| {
        ProcessStopCaptureError::UnsupportedEnvironment(
            "stable process identity is unavailable".to_string(),
        )
    })?;
    let linux_socket_inode = capture_linux_socket_inode(listener.key.pid, &listener.key)?;
    let linux_exec_image = capture_linux_exec_image(listener.key.pid)?;

    Ok(ProcessStopTarget {
        endpoint: listener.key.clone(),
        owner_uid,
        process_name: listener.process_name.clone(),
        working_directory,
        project_boundary: listener.project_boundary.clone(),
        started_at,
        identity,
        linux_socket_inode,
        linux_exec_image,
        selected_at,
    })
}

pub fn execute_process_stop(
    target: &ProcessStopTarget,
    mount_table: Option<&MountTable>,
    executed_at: SystemTime,
) -> ProcessStopExecutionReport {
    execute_process_stop_with_scanner(target, mount_table, executed_at, scan_ports_once)
}

pub fn execute_process_stop_with_scanner(
    target: &ProcessStopTarget,
    mount_table: Option<&MountTable>,
    executed_at: SystemTime,
    scanner: impl Fn(u64, Option<&MountTable>) -> PortsOutcome,
) -> ProcessStopExecutionReport {
    let fresh_outcome = scanner(0, mount_table);
    let PortsOutcome::Success { listeners } = fresh_outcome else {
        return not_executed(
            target,
            executed_at,
            ProcessStopHoldReason::ScanUnavailable,
            ProcessPostState::NotChecked,
        );
    };

    let Some(fresh_listener) = listeners
        .iter()
        .find(|listener| listener.key == target.endpoint)
    else {
        let post_state = reused_endpoint_pid(&listeners, target)
            .map(|pid| ProcessPostState::EndpointReused { pid })
            .unwrap_or(ProcessPostState::NotChecked);
        return not_executed(
            target,
            executed_at,
            ProcessStopHoldReason::ListenerMissing,
            post_state,
        );
    };

    if !common_identity_matches(target, fresh_listener) {
        let post_state = reused_endpoint_pid(&listeners, target)
            .map(|pid| ProcessPostState::EndpointReused { pid })
            .unwrap_or(ProcessPostState::NotChecked);
        return not_executed(
            target,
            executed_at,
            ProcessStopHoldReason::IdentityMismatch,
            post_state,
        );
    }

    match platform_validate_and_signal(target) {
        PlatformSignalOutcome::Delivered => {
            let post_outcome = scanner(0, mount_table);
            let post_state = determine_post_state(target, post_outcome);
            ProcessStopExecutionReport {
                target: target.clone(),
                executed_at,
                status: ProcessStopExecutionStatus::Signaled,
                post_state,
            }
        }
        PlatformSignalOutcome::Unsupported => not_executed(
            target,
            executed_at,
            ProcessStopHoldReason::UnsupportedEnvironment,
            ProcessPostState::NotChecked,
        ),
        PlatformSignalOutcome::IdentityMismatch => not_executed(
            target,
            executed_at,
            ProcessStopHoldReason::IdentityMismatch,
            ProcessPostState::NotChecked,
        ),
        PlatformSignalOutcome::Failed(reason) => ProcessStopExecutionReport {
            target: target.clone(),
            executed_at,
            status: ProcessStopExecutionStatus::Failed(reason),
            post_state: ProcessPostState::Unknown(
                "the process state was not checked after the failed signal request".to_string(),
            ),
        },
    }
}

fn not_executed(
    target: &ProcessStopTarget,
    executed_at: SystemTime,
    reason: ProcessStopHoldReason,
    post_state: ProcessPostState,
) -> ProcessStopExecutionReport {
    ProcessStopExecutionReport {
        target: target.clone(),
        executed_at,
        status: ProcessStopExecutionStatus::NotExecuted(reason),
        post_state,
    }
}

fn common_identity_matches(target: &ProcessStopTarget, listener: &Listener) -> bool {
    if listener.owner_uid != Some(target.owner_uid) {
        return false;
    }
    if listener.working_directory.completeness != Completeness::Complete
        || listener.working_directory.value.as_ref() != Some(&target.working_directory)
    {
        return false;
    }
    listener.project_boundary == target.project_boundary
}

fn reused_endpoint_pid(listeners: &[Listener], target: &ProcessStopTarget) -> Option<u32> {
    listeners
        .iter()
        .find(|listener| {
            listener.key != target.endpoint
                && same_endpoint_except_process(&listener.key, &target.endpoint)
        })
        .map(|listener| listener.key.pid)
}

fn same_endpoint_except_process(left: &EndpointKey, right: &EndpointKey) -> bool {
    left.address_family == right.address_family
        && left.address == right.address
        && left.scope_id == right.scope_id
        && left.port == right.port
}

fn determine_post_state(target: &ProcessStopTarget, outcome: PortsOutcome) -> ProcessPostState {
    let listeners = match &outcome {
        PortsOutcome::Success { listeners } => Some(listeners.as_slice()),
        PortsOutcome::Partial { listeners, .. } => Some(listeners.as_slice()),
        PortsOutcome::Failure { .. } => None,
    };
    if let Some(listeners) = listeners {
        if listeners
            .iter()
            .any(|listener| listener.key == target.endpoint)
        {
            return ProcessPostState::StillRunning {
                pid: target.endpoint.pid,
            };
        }
        if let Some(pid) = reused_endpoint_pid(listeners, target) {
            return ProcessPostState::EndpointReused { pid };
        }
    }
    if platform_identity_alive(target) {
        ProcessPostState::StillRunning {
            pid: target.endpoint.pid,
        }
    } else if listeners.is_some() {
        ProcessPostState::Exited
    } else {
        ProcessPostState::Unknown("the listener rescan failed after the signal request".to_string())
    }
}

#[cfg(target_os = "linux")]
fn capture_linux_socket_inode(
    pid: u32,
    endpoint: &EndpointKey,
) -> Result<Option<u64>, ProcessStopCaptureError> {
    linux_endpoint_inode(pid, endpoint)
        .map(Some)
        .ok_or(ProcessStopCaptureError::MissingIdentity(
            "listener socket inode",
        ))
}

#[cfg(not(target_os = "linux"))]
fn capture_linux_socket_inode(
    _pid: u32,
    _endpoint: &EndpointKey,
) -> Result<Option<u64>, ProcessStopCaptureError> {
    Ok(None)
}

#[cfg(target_os = "linux")]
fn capture_linux_exec_image(pid: u32) -> Result<Option<Vec<u8>>, ProcessStopCaptureError> {
    linux_exec_image(pid)
        .map(Some)
        .ok_or(ProcessStopCaptureError::MissingIdentity("exec image"))
}

#[cfg(not(target_os = "linux"))]
fn capture_linux_exec_image(_pid: u32) -> Result<Option<Vec<u8>>, ProcessStopCaptureError> {
    Ok(None)
}

#[cfg(target_os = "linux")]
fn platform_process_stop_supported() -> bool {
    let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, std::process::id(), 0) };
    if pidfd < 0 {
        return false;
    }
    unsafe {
        libc::close(pidfd as i32);
    }
    true
}

#[cfg(target_os = "macos")]
fn platform_process_stop_supported() -> bool {
    macos_audit_token_stop_supported()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn platform_process_stop_supported() -> bool {
    false
}

#[cfg(target_os = "linux")]
fn platform_identity_for_pid(pid: u32) -> Option<ProcessIdentity> {
    let state = linux_process_state(pid)?;
    Some(ProcessIdentity::Linux {
        start_ticks: state.start_ticks,
    })
}

#[cfg(target_os = "macos")]
fn platform_identity_for_pid(pid: u32) -> Option<ProcessIdentity> {
    let unique = macos_unique_info(pid)?;
    Some(ProcessIdentity::Macos {
        unique_id: unique.unique_id,
        id_version: unique.id_version,
    })
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn platform_identity_for_pid(_pid: u32) -> Option<ProcessIdentity> {
    None
}

#[cfg(target_os = "linux")]
fn platform_identity_alive(target: &ProcessStopTarget) -> bool {
    let ProcessIdentity::Linux { start_ticks } = target.identity else {
        return false;
    };
    linux_process_state(target.endpoint.pid).is_some_and(|state| {
        state.start_ticks == start_ticks && state.state != "Z" && state.state != "X"
    })
}

#[cfg(target_os = "macos")]
fn platform_identity_alive(target: &ProcessStopTarget) -> bool {
    let ProcessIdentity::Macos {
        unique_id,
        id_version,
    } = target.identity
    else {
        return false;
    };
    macos_unique_info(target.endpoint.pid)
        .is_some_and(|info| info.unique_id == unique_id && info.id_version == id_version)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn platform_identity_alive(_target: &ProcessStopTarget) -> bool {
    false
}

#[derive(Debug)]
enum PlatformSignalOutcome {
    Delivered,
    Unsupported,
    IdentityMismatch,
    Failed(String),
}

#[cfg(target_os = "linux")]
fn platform_validate_and_signal(target: &ProcessStopTarget) -> PlatformSignalOutcome {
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

#[cfg(target_os = "macos")]
fn platform_validate_and_signal(target: &ProcessStopTarget) -> PlatformSignalOutcome {
    let ProcessIdentity::Macos {
        unique_id,
        id_version,
    } = target.identity
    else {
        return PlatformSignalOutcome::IdentityMismatch;
    };
    if !macos_audit_token_stop_supported() {
        return PlatformSignalOutcome::Unsupported;
    }
    let Some(info) = macos_unique_info(target.endpoint.pid) else {
        return PlatformSignalOutcome::IdentityMismatch;
    };
    if info.unique_id != unique_id || info.id_version != id_version {
        return PlatformSignalOutcome::IdentityMismatch;
    }
    let Some(bsd) = macos_bsd_info(target.endpoint.pid) else {
        return PlatformSignalOutcome::IdentityMismatch;
    };
    let effective_uid = unsafe { libc::geteuid() };
    if bsd.uid != target.owner_uid || bsd.uid != effective_uid {
        return PlatformSignalOutcome::IdentityMismatch;
    }

    let mut token = [0_u32; 8];
    token[5] = target.endpoint.pid;
    token[7] = id_version as u32;
    let result = unsafe { proc_signal_with_audittoken(token.as_mut_ptr(), libc::SIGTERM) };
    match result {
        0 => PlatformSignalOutcome::Delivered,
        libc::ESRCH => PlatformSignalOutcome::IdentityMismatch,
        libc::EPERM => PlatformSignalOutcome::Failed("SIGTERM was not permitted".to_string()),
        libc::EINVAL => PlatformSignalOutcome::Unsupported,
        error => PlatformSignalOutcome::Failed(format!(
            "proc_signal_with_audittoken(SIGTERM) failed with errno {error}"
        )),
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn platform_validate_and_signal(_target: &ProcessStopTarget) -> PlatformSignalOutcome {
    PlatformSignalOutcome::Unsupported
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
fn linux_exec_image(pid: u32) -> Option<Vec<u8>> {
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

#[cfg(target_os = "macos")]
#[repr(C)]
struct MacosUniqueInfoRaw {
    uuid: [u8; 16],
    unique_id: u64,
    parent_unique_id: u64,
    id_version: i32,
    original_parent_id_version: i32,
    reserve2: u64,
    reserve3: u64,
}

#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy)]
struct MacosUniqueInfo {
    unique_id: u64,
    id_version: i32,
}

#[cfg(target_os = "macos")]
#[repr(C)]
struct MacosBsdInfoRaw {
    flags: u32,
    status: u32,
    xstatus: u32,
    pid: u32,
    ppid: u32,
    uid: u32,
    gid: u32,
    ruid: u32,
    rgid: u32,
    svuid: u32,
    svgid: u32,
    rfu: u32,
    comm: [u8; 16],
    name: [u8; 32],
    nfiles: u32,
    pgid: u32,
    pjobc: u32,
    tdev: u32,
    tpgid: u32,
    nice: i32,
    start_tvsec: u64,
    start_tvusec: u64,
}

#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy)]
struct MacosBsdInfo {
    uid: u32,
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn proc_pidinfo(
        pid: i32,
        flavor: i32,
        arg: u64,
        buffer: *mut std::ffi::c_void,
        buffer_size: i32,
    ) -> i32;
    fn proc_signal_with_audittoken(audit_token: *mut u32, signal: i32) -> i32;
}

#[cfg(target_os = "macos")]
fn macos_unique_info(pid: u32) -> Option<MacosUniqueInfo> {
    let mut raw = MacosUniqueInfoRaw {
        uuid: [0; 16],
        unique_id: 0,
        parent_unique_id: 0,
        id_version: 0,
        original_parent_id_version: 0,
        reserve2: 0,
        reserve3: 0,
    };
    let result = unsafe {
        proc_pidinfo(
            pid as i32,
            17,
            0,
            (&mut raw as *mut MacosUniqueInfoRaw).cast(),
            std::mem::size_of::<MacosUniqueInfoRaw>() as i32,
        )
    };
    if result != std::mem::size_of::<MacosUniqueInfoRaw>() as i32 {
        return None;
    }
    Some(MacosUniqueInfo {
        unique_id: raw.unique_id,
        id_version: raw.id_version,
    })
}

#[cfg(target_os = "macos")]
fn macos_bsd_info(pid: u32) -> Option<MacosBsdInfo> {
    let mut raw = MacosBsdInfoRaw {
        flags: 0,
        status: 0,
        xstatus: 0,
        pid: 0,
        ppid: 0,
        uid: 0,
        gid: 0,
        ruid: 0,
        rgid: 0,
        svuid: 0,
        svgid: 0,
        rfu: 0,
        comm: [0; 16],
        name: [0; 32],
        nfiles: 0,
        pgid: 0,
        pjobc: 0,
        tdev: 0,
        tpgid: 0,
        nice: 0,
        start_tvsec: 0,
        start_tvusec: 0,
    };
    let result = unsafe {
        proc_pidinfo(
            pid as i32,
            3,
            0,
            (&mut raw as *mut MacosBsdInfoRaw).cast(),
            std::mem::size_of::<MacosBsdInfoRaw>() as i32,
        )
    };
    if result != std::mem::size_of::<MacosBsdInfoRaw>() as i32 {
        return None;
    }
    Some(MacosBsdInfo { uid: raw.uid })
}

#[cfg(target_os = "macos")]
fn macos_audit_token_stop_supported() -> bool {
    static SUPPORTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SUPPORTED.get_or_init(macos_audit_token_probe)
}

#[cfg(target_os = "macos")]
fn macos_audit_token_probe() -> bool {
    let Ok(mut child) = std::process::Command::new("sleep")
        .arg("30")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return false;
    };
    let probe_result = (|| {
        let pid = child.id();
        let info = macos_unique_info(pid)?;
        let mut wrong_token = [0_u32; 8];
        wrong_token[5] = pid;
        wrong_token[7] = (info.id_version ^ 1) as u32;
        if unsafe { proc_signal_with_audittoken(wrong_token.as_mut_ptr(), libc::SIGTERM) }
            != libc::ESRCH
        {
            return Some(false);
        }
        if child.try_wait().ok()?.is_some() {
            return Some(false);
        }
        let mut token = [0_u32; 8];
        token[5] = pid;
        token[7] = info.id_version as u32;
        if unsafe { proc_signal_with_audittoken(token.as_mut_ptr(), libc::SIGTERM) } != 0 {
            return Some(false);
        }
        for _ in 0..100 {
            if child.try_wait().ok()?.is_some() {
                return Some(true);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        Some(false)
    })();
    if probe_result != Some(true) {
        let _ = child.kill();
    }
    let _ = child.wait();
    probe_result == Some(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{AddressFamily, Measurement};
    use std::{net::IpAddr, time::UNIX_EPOCH};

    fn listener(pid: u32, port: u16, token: &str, cwd: &std::path::Path) -> Listener {
        Listener {
            key: EndpointKey {
                pid,
                start_token: token.to_string(),
                address_family: AddressFamily::Ipv4,
                address: IpAddr::from([127, 0, 0, 1]),
                scope_id: None,
                port,
            },
            owner_uid: Some(unsafe { libc::geteuid() }),
            process_name: Some("test".to_string()),
            working_directory: Measurement::complete(cwd.to_path_buf()),
            project_boundary: None,
            started_at: Measurement::complete(UNIX_EPOCH),
            has_controlling_terminal: Some(false),
        }
    }

    #[test]
    fn capture_rejects_temporary_start_tokens() {
        let listener = listener(
            123,
            8080,
            &crate::listeners::temporary_start_token(1, 123),
            std::path::Path::new("/tmp"),
        );

        assert!(matches!(
            capture_stop_target(&listener, UNIX_EPOCH),
            Err(ProcessStopCaptureError::MissingIdentity(
                "stable start token"
            ))
        ));
    }

    #[test]
    fn reused_endpoint_detection_ignores_process_identity() {
        let target = ProcessStopTarget {
            endpoint: listener(10, 8080, "a", std::path::Path::new("/tmp")).key,
            owner_uid: unsafe { libc::geteuid() },
            process_name: None,
            working_directory: PathBuf::from("/tmp"),
            project_boundary: None,
            started_at: UNIX_EPOCH,
            identity: ProcessIdentity::Linux { start_ticks: 1 },
            linux_socket_inode: None,
            linux_exec_image: None,
            selected_at: UNIX_EPOCH,
        };
        let replacement = listener(11, 8080, "b", std::path::Path::new("/tmp"));

        assert_eq!(reused_endpoint_pid(&[replacement], &target), Some(11));

        let unchanged = listener(10, 8080, "a", std::path::Path::new("/tmp"));
        assert_eq!(reused_endpoint_pid(&[unchanged], &target), None);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn platform_sigterm_targets_only_the_dedicated_child() {
        use std::io::BufRead;

        let script = r#"
import socket
import time
listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
listener.bind(("127.0.0.1", 0))
listener.listen(1)
print(listener.getsockname()[1], flush=True)
time.sleep(30)
"#;
        let temp = tempfile::TempDir::new().unwrap();
        let cwd = temp.path().canonicalize().unwrap();
        let mut child = std::process::Command::new("python3")
            .arg("-c")
            .arg(script)
            .current_dir(&cwd)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut stdout = std::io::BufReader::new(child.stdout.take().unwrap());
        let mut port_line = String::new();
        stdout.read_line(&mut port_line).unwrap();
        let port = port_line.trim().parse::<u16>().unwrap();
        let target = target_for_dedicated_child(&child, port, &cwd);

        let result = platform_validate_and_signal(&target);

        assert!(
            matches!(result, PlatformSignalOutcome::Delivered),
            "{result:?}"
        );
        for _ in 0..100 {
            if child.try_wait().unwrap().is_some() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("dedicated child did not exit after SIGTERM");
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn spawn_dedicated_listener(
        cwd: &std::path::Path,
        ignore_sigterm: bool,
        fixed_port: Option<u16>,
    ) -> (std::process::Child, u16) {
        use std::io::BufRead;

        let port = fixed_port.unwrap_or(0);
        let ignore = if ignore_sigterm {
            "signal.signal(signal.SIGTERM, signal.SIG_IGN)"
        } else {
            "pass"
        };
        let script = format!(
            r#"
import signal
import socket
import time
listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
listener.bind(("127.0.0.1", {port}))
listener.listen(1)
{ignore}
print(listener.getsockname()[1], flush=True)
while True:
    time.sleep(1)
"#
        );
        let mut child = std::process::Command::new("python3")
            .arg("-c")
            .arg(script)
            .current_dir(cwd)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut stdout = std::io::BufReader::new(child.stdout.take().unwrap());
        let mut port_line = String::new();
        assert!(stdout.read_line(&mut port_line).unwrap() > 0);
        let port = port_line.trim().parse::<u16>().unwrap();
        (child, port)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn target_for_dedicated_child(
        child: &std::process::Child,
        port: u16,
        cwd: &std::path::Path,
    ) -> ProcessStopTarget {
        let pid = child.id();
        let identity = platform_identity_for_pid(pid).unwrap();
        let endpoint = EndpointKey {
            pid,
            start_token: "dedicated-test-start".to_string(),
            address_family: AddressFamily::Ipv4,
            address: IpAddr::from([127, 0, 0, 1]),
            scope_id: None,
            port,
        };
        let linux_socket_inode = capture_linux_socket_inode(pid, &endpoint).unwrap();
        let linux_exec_image = capture_linux_exec_image(pid).unwrap();
        ProcessStopTarget {
            endpoint,
            owner_uid: unsafe { libc::geteuid() },
            process_name: Some("python3".to_string()),
            working_directory: cwd.to_path_buf(),
            project_boundary: None,
            started_at: UNIX_EPOCH,
            identity,
            linux_socket_inode,
            linux_exec_image,
            selected_at: UNIX_EPOCH,
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn scanned_listener(target: &ProcessStopTarget) -> Listener {
        Listener {
            key: target.endpoint.clone(),
            owner_uid: Some(target.owner_uid),
            process_name: target.process_name.clone(),
            working_directory: Measurement::complete(target.working_directory.clone()),
            project_boundary: target.project_boundary.clone(),
            started_at: Measurement::complete(target.started_at),
            has_controlling_terminal: Some(false),
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn execute_with_states(
        target: &ProcessStopTarget,
        before: Vec<Listener>,
        after: Vec<Listener>,
    ) -> ProcessStopExecutionReport {
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        execute_process_stop_with_scanner(target, None, UNIX_EPOCH, move |_, _| {
            let call = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let listeners = if call == 0 { &before } else { &after };
            PortsOutcome::Success {
                listeners: listeners.clone(),
            }
        })
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn process_stop_execution_terminates_only_the_dedicated_child() {
        let temp = tempfile::TempDir::new().unwrap();
        let cwd = temp.path().canonicalize().unwrap();
        let (mut child, port) = spawn_dedicated_listener(&cwd, false, None);
        let target = target_for_dedicated_child(&child, port, &cwd);
        let listener = scanned_listener(&target);

        let report = execute_with_states(&target, vec![listener], Vec::new());

        assert_eq!(
            report.status,
            ProcessStopExecutionStatus::Signaled,
            "{report:?}"
        );
        for _ in 0..100 {
            if child.try_wait().unwrap().is_some() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("dedicated child did not exit after one SIGTERM");
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn process_stop_execution_reports_a_dedicated_child_that_ignores_sigterm() {
        let temp = tempfile::TempDir::new().unwrap();
        let cwd = temp.path().canonicalize().unwrap();
        let (mut child, port) = spawn_dedicated_listener(&cwd, true, None);
        let target = target_for_dedicated_child(&child, port, &cwd);
        let listener = scanned_listener(&target);

        let report = execute_with_states(&target, vec![listener.clone()], vec![listener]);

        assert_eq!(report.status, ProcessStopExecutionStatus::Signaled);
        assert_eq!(
            report.post_state,
            ProcessPostState::StillRunning {
                pid: target.endpoint.pid
            }
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(child.try_wait().unwrap().is_none());
        let _ = child.kill();
        let _ = child.wait();
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn restarted_dedicated_listener_is_not_stopped() {
        let temp = tempfile::TempDir::new().unwrap();
        let cwd = temp.path().canonicalize().unwrap();
        let (mut original, port) = spawn_dedicated_listener(&cwd, false, None);
        let target = target_for_dedicated_child(&original, port, &cwd);
        let _ = original.kill();
        let _ = original.wait();
        let (mut replacement, replacement_port) = spawn_dedicated_listener(&cwd, false, Some(port));
        assert_eq!(replacement_port, port);
        let mut replacement_target = target_for_dedicated_child(&replacement, port, &cwd);
        replacement_target.endpoint.port = port;
        let replacement_listener = scanned_listener(&replacement_target);

        let report = execute_with_states(&target, vec![replacement_listener], Vec::new());

        assert_eq!(
            report.status,
            ProcessStopExecutionStatus::NotExecuted(ProcessStopHoldReason::ListenerMissing)
        );
        assert_eq!(
            report.post_state,
            ProcessPostState::EndpointReused {
                pid: replacement.id()
            }
        );
        assert!(replacement.try_wait().unwrap().is_none());
        let _ = replacement.kill();
        let _ = replacement.wait();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn rebinding_the_same_endpoint_in_the_same_process_is_not_stopped() {
        let pid = std::process::id();
        let original = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = original.local_addr().unwrap().port();
        let endpoint = EndpointKey {
            pid,
            start_token: "linux-rebind-test".to_string(),
            address_family: AddressFamily::Ipv4,
            address: IpAddr::from([127, 0, 0, 1]),
            scope_id: None,
            port,
        };
        let cwd = std::env::current_dir().unwrap().canonicalize().unwrap();
        let linux_socket_inode = capture_linux_socket_inode(pid, &endpoint).unwrap();
        let linux_exec_image = capture_linux_exec_image(pid).unwrap();
        let target = ProcessStopTarget {
            endpoint,
            owner_uid: unsafe { libc::geteuid() },
            process_name: Some("ghost-test".to_string()),
            working_directory: cwd,
            project_boundary: None,
            started_at: UNIX_EPOCH,
            identity: platform_identity_for_pid(pid).unwrap(),
            linux_socket_inode,
            linux_exec_image,
            selected_at: UNIX_EPOCH,
        };
        let listener = scanned_listener(&target);
        drop(original);
        let replacement =
            std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).unwrap();

        let report = execute_with_states(&target, vec![listener], Vec::new());

        assert_eq!(
            report.status,
            ProcessStopExecutionStatus::NotExecuted(ProcessStopHoldReason::IdentityMismatch)
        );
        drop(replacement);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_exec_image_mismatch_is_not_stopped() {
        let temp = tempfile::TempDir::new().unwrap();
        let cwd = temp.path().canonicalize().unwrap();
        let (mut child, port) = spawn_dedicated_listener(&cwd, false, None);
        let mut target = target_for_dedicated_child(&child, port, &cwd);
        target.linux_exec_image = Some(vec![0]);
        let listener = scanned_listener(&target);

        let report = execute_with_states(&target, vec![listener], Vec::new());

        assert_eq!(
            report.status,
            ProcessStopExecutionStatus::NotExecuted(ProcessStopHoldReason::IdentityMismatch)
        );
        assert!(child.try_wait().unwrap().is_none());
        let _ = child.kill();
        let _ = child.wait();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_exec_image_changes_when_a_dedicated_child_execs() {
        use std::io::Write;

        let script = r#"
import os
import sys
sys.stdin.buffer.read(1)
os.execv("/bin/sh", ["/bin/sh", "-c", "while :; do sleep 1; done"])
"#;
        let mut child = std::process::Command::new("python3")
            .arg("-c")
            .arg(script)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let before = linux_exec_image(child.id()).unwrap();
        child.stdin.as_mut().unwrap().write_all(b"x").unwrap();

        for _ in 0..100 {
            assert!(child.try_wait().unwrap().is_none());
            let after = linux_exec_image(child.id()).unwrap();
            if after != before {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let _ = child.kill();
        let _ = child.wait();
        panic!("exec image did not change after exec");
    }
}
