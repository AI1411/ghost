use super::*;

#[cfg(target_os = "macos")]
pub(super) fn platform_process_stop_supported() -> bool {
    macos_audit_token_stop_supported()
}

#[cfg(target_os = "macos")]
pub(super) fn platform_identity_for_pid(pid: u32) -> Option<ProcessIdentity> {
    let unique = macos_unique_info(pid)?;
    Some(ProcessIdentity::Macos {
        unique_id: unique.unique_id,
        id_version: unique.id_version,
    })
}

#[cfg(target_os = "macos")]
pub(super) fn platform_identity_alive(target: &ProcessStopTarget) -> bool {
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

#[cfg(target_os = "macos")]
pub(super) fn platform_validate_and_signal(target: &ProcessStopTarget) -> PlatformSignalOutcome {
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
