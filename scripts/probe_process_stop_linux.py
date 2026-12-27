#!/usr/bin/env python3
"""Validate Linux pidfd process-stop primitives with disposable child processes."""

import ctypes
import os
import platform
import signal
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

SIGTERM = signal.SIGTERM
ESRCH = 3

CHILD_SOURCE = r'''
import socket
import sys
import time

listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
listener.bind(("127.0.0.1", int(sys.argv[1])))
listener.listen(1)
time.sleep(60)
'''


def libc_call(name, syscall_number, *arguments):
    library = ctypes.CDLL(None, use_errno=True)
    if hasattr(library, name):
        function = getattr(library, name)
        function.restype = ctypes.c_int
        result = function(*arguments)
    else:
        if platform.machine() not in {"x86_64", "aarch64"}:
            raise RuntimeError(f"{name}: unsupported probe architecture {platform.machine()}")
        syscall = library.syscall
        syscall.restype = ctypes.c_long
        result = syscall(syscall_number, *arguments)
    return result, ctypes.get_errno()


def pidfd_open(pid):
    return libc_call("pidfd_open", 434, pid, 0)


def pidfd_send_signal(pidfd, sig):
    return libc_call("pidfd_send_signal", 424, pidfd, sig, None, 0)


def choose_port():
    probe = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    probe.bind(("127.0.0.1", 0))
    port = probe.getsockname()[1]
    probe.close()
    return port


def start_listener(port, cwd):
    process = subprocess.Popen(
        [sys.executable, "-c", CHILD_SOURCE, str(port)],
        cwd=cwd,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
    )
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        if process.poll() is not None:
            stderr = process.stderr.read().decode(errors="replace") if process.stderr else ""
            raise RuntimeError(f"listener child exited: {stderr}")
        try:
            identity = collect_identity(process.pid, port)
            if identity["listener"] is not None:
                return process, identity
        except (FileNotFoundError, ProcessLookupError, PermissionError):
            pass
        time.sleep(0.02)
    raise RuntimeError("listener child did not start listening")


def read_start_ticks(pid):
    contents = Path(f"/proc/{pid}/stat").read_text()
    close = contents.rindex(")")
    fields = contents[close + 2 :].split()
    return int(fields[19])


def read_effective_uid(pid):
    for line in Path(f"/proc/{pid}/status").read_text().splitlines():
        if line.startswith("Uid:"):
            return int(line.split()[2])
    raise RuntimeError(f"/proc/{pid}/status has no Uid line")


def listener_for(pid, port):
    rows = []
    for table in (Path("/proc/net/tcp"), Path("/proc/net/tcp6")):
        if not table.exists():
            continue
        for line in table.read_text().splitlines()[1:]:
            fields = line.split()
            if len(fields) < 10 or fields[3] != "0A":
                continue
            local_port = int(fields[1].rsplit(":", 1)[1], 16)
            if local_port != port:
                continue
            inode = int(fields[9])
            fd_matches = False
            try:
                for fd in Path(f"/proc/{pid}/fd").iterdir():
                    try:
                        if os.readlink(fd) == f"socket:[{inode}]":
                            fd_matches = True
                            break
                    except (FileNotFoundError, PermissionError):
                        continue
            except (FileNotFoundError, PermissionError):
                pass
            if fd_matches:
                rows.append(
                    {
                        "port": local_port,
                        "inode": inode,
                        "uid": int(fields[7]),
                        "state": fields[3],
                    }
                )
    return rows[0] if len(rows) == 1 else None


def collect_identity(pid, port):
    try:
        cwd = os.readlink(f"/proc/{pid}/cwd")
    except (FileNotFoundError, PermissionError):
        cwd = None
    return {
        "pid": pid,
        "owner_uid": read_effective_uid(pid),
        "start_ticks": read_start_ticks(pid),
        "cwd": cwd,
        "listener": listener_for(pid, port),
    }


def identity_matches(expected, current):
    if current is None:
        return False
    if expected["owner_uid"] is None or expected["owner_uid"] != os.geteuid():
        return False
    if current["owner_uid"] != expected["owner_uid"]:
        return False
    if expected["start_ticks"] is None or current["start_ticks"] != expected["start_ticks"]:
        return False
    if not expected["cwd"] or current["cwd"] != expected["cwd"]:
        return False
    expected_listener = expected["listener"]
    current_listener = current["listener"]
    if expected_listener is None or current_listener is None:
        return False
    return (
        current_listener["port"] == expected_listener["port"]
        and current_listener["inode"] == expected_listener["inode"]
        and current_listener["uid"] == expected_listener["uid"]
    )


def authenticated_pidfd(target):
    pidfd, open_error = pidfd_open(target["pid"])
    if pidfd < 0:
        raise RuntimeError(f"pidfd_open failed: errno {open_error}")
    try:
        current = collect_identity(target["pid"], target["listener"]["port"])
        if not identity_matches(target, current):
            os.close(pidfd)
            return None
        return pidfd
    except (FileNotFoundError, ProcessLookupError):
        os.close(pidfd)
        return None


def terminate_children(children):
    for child in children:
        if child.poll() is None:
            child.terminate()
    for child in children:
        try:
            child.wait(timeout=2)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait(timeout=2)


def main():
    if not sys.platform.startswith("linux"):
        raise RuntimeError("this probe requires Linux")
    base = Path(tempfile.mkdtemp(prefix="ghost-c06-linux-", dir="/tmp")).resolve()
    children = []
    results = []
    try:
        # Normal case: identity is rechecked after pidfd_open, then one SIGTERM stops that process.
        port = choose_port()
        child, target = start_listener(port, base)
        children.append(child)
        pidfd = authenticated_pidfd(target)
        if pidfd is None:
            raise RuntimeError("fresh child identity did not authenticate")
        result, error = pidfd_send_signal(pidfd, SIGTERM)
        os.close(pidfd)
        if result != 0:
            raise RuntimeError(f"pidfd_send_signal failed: errno {error}")
        child.wait(timeout=5)
        results.append("sigterm_once=pass")

        # Disappearance: a pidfd for a reaped process reports ESRCH instead of naming a numeric PID.
        port = choose_port()
        gone, _ = start_listener(port, base)
        children.append(gone)
        gone_pidfd, open_error = pidfd_open(gone.pid)
        if gone_pidfd < 0:
            raise RuntimeError(f"pidfd_open for disappearance case failed: errno {open_error}")
        gone.terminate()
        gone.wait(timeout=5)
        result, error = pidfd_send_signal(gone_pidfd, SIGTERM)
        os.close(gone_pidfd)
        if result != -1 or error != ESRCH:
            raise RuntimeError(f"stale pidfd result was {result}/errno {error}, expected ESRCH")
        replacement, _ = start_listener(port, base)
        children.append(replacement)
        time.sleep(0.05)
        if replacement.poll() is not None:
            raise RuntimeError("replacement process was terminated by a stale pidfd")
        results.append("disappeared_stale_pidfd=pass")

        # Restart: a replacement listener on the same port has different identity and is not stopped.
        restart_port = choose_port()
        first, first_identity = start_listener(restart_port, base)
        children.append(first)
        first_pidfd, open_error = pidfd_open(first.pid)
        if first_pidfd < 0:
            raise RuntimeError(f"pidfd_open for restart case failed: errno {open_error}")
        first.terminate()
        first.wait(timeout=5)
        restarted, restarted_identity = start_listener(restart_port, base)
        children.append(restarted)
        if identity_matches(first_identity, restarted_identity):
            raise RuntimeError("replacement listener unexpectedly matched the original identity")
        result, error = pidfd_send_signal(first_pidfd, SIGTERM)
        os.close(first_pidfd)
        if result != -1 or error != ESRCH:
            raise RuntimeError(f"original pidfd result was {result}/errno {error}, expected ESRCH")
        time.sleep(0.05)
        if restarted.poll() is not None:
            raise RuntimeError("restarted process was terminated")
        results.append("restart_identity_mismatch=pass")

        # Missing identity fields are refused by the reference policy.
        missing_cwd = dict(restarted_identity)
        missing_cwd["cwd"] = None
        missing_uid = dict(restarted_identity)
        missing_uid["owner_uid"] = None
        missing_listener = dict(restarted_identity)
        missing_listener["listener"] = None
        current = collect_identity(restarted.pid, restarted_identity["listener"]["port"])
        if identity_matches(missing_cwd, current) or identity_matches(missing_uid, current) or identity_matches(missing_listener, current):
            raise RuntimeError("reference policy accepted missing identity information")
        results.append("missing_identity_refused=pass")
    finally:
        terminate_children(children)
        import shutil

        shutil.rmtree(base, ignore_errors=True)

    for result in results:
        print(result)
    print("probe completed")


if __name__ == "__main__":
    main()
