#!/usr/bin/env python3
"""Validate macOS audit-token process-stop primitives with disposable child processes."""

import ctypes
import ctypes.util
import os
import signal
import subprocess
import tempfile
import time

MAXCOMLEN = 16
PROC_PIDTBSDINFO = 3
PROC_PIDUNIQIDENTIFIERINFO = 17
ESRCH = 3


class ProcBsdInfo(ctypes.Structure):
    _fields_ = [
        ("pbi_flags", ctypes.c_uint32),
        ("pbi_status", ctypes.c_uint32),
        ("pbi_xstatus", ctypes.c_uint32),
        ("pbi_pid", ctypes.c_uint32),
        ("pbi_ppid", ctypes.c_uint32),
        ("pbi_uid", ctypes.c_uint32),
        ("pbi_gid", ctypes.c_uint32),
        ("pbi_ruid", ctypes.c_uint32),
        ("pbi_rgid", ctypes.c_uint32),
        ("pbi_svuid", ctypes.c_uint32),
        ("pbi_svgid", ctypes.c_uint32),
        ("rfu_1", ctypes.c_uint32),
        ("pbi_comm", ctypes.c_char * MAXCOMLEN),
        ("pbi_name", ctypes.c_char * (2 * MAXCOMLEN)),
        ("pbi_nfiles", ctypes.c_uint32),
        ("pbi_pgid", ctypes.c_uint32),
        ("pbi_pjobc", ctypes.c_uint32),
        ("e_tdev", ctypes.c_uint32),
        ("e_tpgid", ctypes.c_uint32),
        ("pbi_nice", ctypes.c_int32),
        ("pbi_start_tvsec", ctypes.c_uint64),
        ("pbi_start_tvusec", ctypes.c_uint64),
    ]


class ProcUniqIdentifierInfo(ctypes.Structure):
    _fields_ = [
        ("p_uuid", ctypes.c_ubyte * 16),
        ("p_uniqueid", ctypes.c_uint64),
        ("p_puniqueid", ctypes.c_uint64),
        ("p_idversion", ctypes.c_int32),
        ("p_orig_ppidversion", ctypes.c_int32),
        ("p_reserve2", ctypes.c_uint64),
        ("p_reserve3", ctypes.c_uint64),
    ]


AuditToken = ctypes.c_uint32 * 8


def library():
    return ctypes.CDLL(ctypes.util.find_library("c"), use_errno=True)


def proc_pidinfo(pid, flavor, buffer):
    lib = library()
    return lib.proc_pidinfo(pid, flavor, 0, ctypes.byref(buffer), ctypes.sizeof(buffer))


def bsd_info(pid):
    info = ProcBsdInfo()
    if proc_pidinfo(pid, PROC_PIDTBSDINFO, info) != ctypes.sizeof(info):
        return None
    return info


def unique_info(pid):
    info = ProcUniqIdentifierInfo()
    if proc_pidinfo(pid, PROC_PIDUNIQIDENTIFIERINFO, info) != ctypes.sizeof(info):
        return None
    return info


def audit_token(pid, idversion):
    token = AuditToken()
    token[5] = pid
    token[7] = idversion & 0xFFFFFFFF
    return token


def signal_with_token(token, sig):
    lib = library()
    lib.proc_signal_with_audittoken.argtypes = [ctypes.POINTER(AuditToken), ctypes.c_int]
    lib.proc_signal_with_audittoken.restype = ctypes.c_int
    return lib.proc_signal_with_audittoken(ctypes.byref(token), sig)


def identity_tuple(info):
    return (info.p_uniqueid, info.p_idversion)


def start_child(directory):
    return subprocess.Popen(["sleep", "30"], cwd=directory)


def stop_child(child):
    if child.poll() is None:
        child.terminate()
    child.wait(timeout=5)


def main():
    if ctypes.sizeof(ProcUniqIdentifierInfo) != 56:
        raise RuntimeError("unexpected proc_uniqidentifierinfo layout")
    results = []
    with tempfile.TemporaryDirectory(prefix="ghost-c06-macos-") as directory:
        # Normal case: a wrong idversion is rejected, then the matching token delivers one SIGTERM.
        child = start_child(directory)
        info = unique_info(child.pid)
        bsd = bsd_info(child.pid)
        if info is None or bsd is None:
            raise RuntimeError("proc_pidinfo could not read child identity")
        if bsd.pbi_uid != os.geteuid() or bsd.pbi_pid != child.pid:
            raise RuntimeError("proc_bsdinfo returned inconsistent owner or pid")
        original_identity = identity_tuple(info)
        stale_token = audit_token(child.pid, info.p_idversion + 1)
        stale_result = signal_with_token(stale_token, signal.SIGTERM)
        if stale_result != ESRCH or child.poll() is not None:
            raise RuntimeError(f"mismatched audit token result was {stale_result}")
        token = audit_token(child.pid, info.p_idversion)
        result = signal_with_token(token, signal.SIGTERM)
        if result != 0:
            raise RuntimeError(f"matching audit token signal failed with errno {result}")
        child.wait(timeout=5)
        if child.returncode != -signal.SIGTERM:
            raise RuntimeError(f"child exit status was {child.returncode}")
        results.append("audit_token_sigterm_once=pass")
        results.append("audit_token_version_mismatch_rejected=pass")

        # Disappearance: the same token cannot signal anything after the original process is reaped.
        gone = start_child(directory)
        gone_info = unique_info(gone.pid)
        if gone_info is None:
            stop_child(gone)
            raise RuntimeError("proc_pidinfo could not read disappearance child")
        gone_token = audit_token(gone.pid, gone_info.p_idversion)
        stop_child(gone)
        disappeared_result = signal_with_token(gone_token, signal.SIGTERM)
        if disappeared_result != ESRCH:
            raise RuntimeError(f"disappeared process token result was {disappeared_result}")
        replacement = start_child(directory)
        try:
            time.sleep(0.05)
            if replacement.poll() is not None:
                raise RuntimeError("replacement process was signaled by the old token")
            results.append("disappeared_process_not_signaled=pass")
        finally:
            stop_child(replacement)

        # Restart: a replacement has a different unique/idversion pair even before considering its pid.
        first = start_child(directory)
        first_info = unique_info(first.pid)
        stop_child(first)
        restarted = start_child(directory)
        try:
            restarted_info = unique_info(restarted.pid)
            if first_info is None or restarted_info is None:
                raise RuntimeError("proc_pidinfo could not compare restart identities")
            if identity_tuple(first_info) == identity_tuple(restarted_info):
                raise RuntimeError("restart child has indistinguishable process identity")
            results.append("restart_identity_differs=pass")
        finally:
            stop_child(restarted)

        # Missing identity is refused before any signal request.
        if unique_info(99999999) is not None:
            raise RuntimeError("nonexistent pid unexpectedly returned unique identity")
        missing_token = audit_token(99999999, 1)
        if signal_with_token(missing_token, signal.SIGTERM) != ESRCH:
            raise RuntimeError("nonexistent pid token did not return ESRCH")
        results.append("missing_identity_refused=pass")

    for result in results:
        print(result)
    print("probe completed")


if __name__ == "__main__":
    main()
