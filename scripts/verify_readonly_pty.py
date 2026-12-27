#!/usr/bin/env python3
"""Audit ghost's read-only behavior and terminal restoration in an 80x24 pseudo-terminal."""

import codecs
import hashlib
import json
import os
import platform
import re
import select
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from terminal_screen import TerminalScreen

if os.name == "posix":
    import fcntl
    import pty
    import termios
else:
    raise SystemExit("this audit requires a POSIX pseudo-terminal")

SENTINEL = "GHOST_Q04_SENTINEL_7f3a9c51"
ROOT = Path(__file__).resolve().parents[1]
GHOST = ROOT / "target" / "debug" / "ghost"


def manifest(root: Path) -> dict:
    entries = {}
    for path in sorted(root.rglob("*")):
        relative = str(path.relative_to(root))
        stat = path.lstat()
        if path.is_file():
            digest = hashlib.sha256(path.read_bytes()).hexdigest()
            entries[relative] = ["file", stat.st_mode, stat.st_size, digest]
        elif path.is_dir():
            entries[relative] = ["dir", stat.st_mode]
        else:
            entries[relative] = ["other", stat.st_mode]
    return entries


def create_fixture(base: Path) -> Path:
    project = base / "fixture" / "audit-project"
    node_modules = project / "node_modules"
    node_modules.mkdir(parents=True)
    (project / "package.json").write_text("{}\n")
    (node_modules / "payload.bin").write_bytes(b"readonly audit\n" * 64)
    return project


def ghost_child_of(shell_pid: int):
    output = subprocess.run(
        ["ps", "-eo", "pid=,ppid=,comm="],
        check=True,
        stdout=subprocess.PIPE,
        text=True,
    ).stdout
    for line in output.splitlines():
        parts = line.split(None, 2)
        if len(parts) == 3 and int(parts[1]) == shell_pid and Path(parts[2]).name == "ghost":
            return int(parts[0])
    return None


def linux_network_socket_inodes() -> set:
    inodes = set()
    for table in ("tcp", "tcp6", "udp", "udp6"):
        try:
            lines = Path(f"/proc/net/{table}").read_text().splitlines()[1:]
        except OSError:
            continue
        for line in lines:
            fields = line.split()
            if len(fields) > 9:
                inodes.add(fields[9])
    return inodes


def socket_fds_linux(pid: int):
    fd_dir = Path(f"/proc/{pid}/fd")
    if not fd_dir.exists():
        return [], []
    sockets = []
    network = []
    network_inodes = linux_network_socket_inodes()
    for fd in fd_dir.iterdir():
        try:
            target = os.readlink(fd)
        except OSError:
            continue
        if target.startswith("socket:["):
            inode = target.removeprefix("socket:[").removesuffix("]")
            sockets.append({"fd": fd.name, "inode": inode})
            if inode in network_inodes:
                network.append({"fd": fd.name, "inode": inode})
    return sockets, network


def network_audit(pid: int) -> dict:
    if platform.system() == "Linux":
        sockets, network = socket_fds_linux(pid)
        return {
            "method": "/proc/pid/fd with /proc/net tcp/udp tables",
            "sockets": sockets,
            "network_sockets": network,
            "ok": not network,
        }
    output = subprocess.run(
        ["lsof", "-nP", "-a", "-p", str(pid), "-i"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    lines = [line for line in output.stdout.splitlines() if line.strip()]
    return {"method": "lsof -i", "sockets": lines, "ok": not lines}


def run_case(base: Path, project: Path, mode: str) -> dict:
    wrapper = base / f"wrapper-{mode}.sh"
    wrapper.write_text(
        "#!/bin/sh\n"
        'printf "BEFORE:%s\\n" "$(stty -g)"\n'
        f'"{GHOST}" scan "{project}"\n'
        "status=$?\n"
        'printf "AFTER:%s\\n" "$(stty -g)"\n'
        'printf "STATUS:%s\\n" "$status"\n'
    )
    wrapper.chmod(0o755)

    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 80, 0, 0))
    process = subprocess.Popen(
        [str(wrapper)], stdin=slave, stdout=slave, stderr=slave, close_fds=True
    )
    os.close(slave)

    output = bytearray()
    decoder = codecs.getincrementaldecoder("utf-8")("replace")
    screen = TerminalScreen()
    seen = {"storage": False, "ports": False, "artifact": False, "detail": False, "diagnostics": False}
    key = b"q" if mode == "normal" else b"\x03"
    sequence = [
        (0.35, b"2"),
        (0.08, b"/"),
        (0.08, b"node"),
        (0.08, b"\r"),
        (0.08, b"\r"),
        (0.08, b"\x1b"),
        (0.08, b"3"),
        (0.08, b"\r"),
        (0.08, b"\x1b"),
        (0.08, b"i"),
        (0.08, b"\x1b"),
        (0.12, key),
    ]
    started = time.monotonic()
    next_index = 0
    network = None
    while process.poll() is None or time.monotonic() - started < 4:
        now = time.monotonic() - started
        while next_index < len(sequence) and now >= sequence[next_index][0]:
            os.write(master, sequence[next_index][1])
            next_index += 1
        if network is None and now >= 0.25:
            child = ghost_child_of(process.pid)
            if child is not None:
                network = network_audit(child)
        ready, _, _ = select.select([master], [], [], 0.05)
        if ready:
            try:
                chunk = os.read(master, 65536)
                output.extend(chunk)
                screen.feed(decoder.decode(chunk))
                current = screen.text()
                seen["storage"] = seen["storage"] or "STORAGE" in current
                seen["ports"] = seen["ports"] or "PORTS" in current
                seen["artifact"] = seen["artifact"] or (
                    "audit-project" in current and "node_modules" in current
                )
                seen["detail"] = seen["detail"] or "STORAGE DETAIL" in current
                seen["diagnostics"] = seen["diagnostics"] or "DIAGNOSTICS" in current
            except OSError:
                break
        if process.poll() is not None and next_index >= len(sequence) and now > 2:
            break
    if process.poll() is None:
        process.terminate()
        process.wait(timeout=2)
    os.close(master)

    text = output.decode("utf-8", "replace")
    before = re.search(r"BEFORE:([^\r\n]+)", text)
    after = re.search(r"AFTER:([^\r\n]+)", text)
    status = re.search(r"STATUS:(\d+)", text)
    return {
        "mode": mode,
        "terminal_before": before.group(1) if before else None,
        "terminal_after": after.group(1) if after else None,
        "terminal_restored": bool(before and after and before.group(1) == after.group(1)),
        "exit_status": int(status.group(1)) if status else None,
        "sentinel_in_output": SENTINEL in text,
        "ports_screen": seen["ports"],
        "storage_screen": seen["storage"],
        "artifact_visible": seen["artifact"],
        "storage_detail": seen["detail"],
        "diagnostics_screen": seen["diagnostics"],
        "network": network or {"ok": False, "error": "ghost child was not found"},
    }


def main() -> int:
    if not GHOST.exists():
        raise SystemExit("run cargo build before scripts/verify_readonly_pty.py")

    if platform.system() == "Darwin" and Path("/private/tmp").is_dir():
        base = Path(tempfile.mkdtemp(prefix="ghost-q04-", dir="/private/tmp")).resolve()
    else:
        base = Path(tempfile.mkdtemp(prefix="ghost-q04-")).resolve()
    sleeper = subprocess.Popen(
        [sys.executable, "-c", "import time; time.sleep(20)", SENTINEL],
        env={**os.environ, "GHOST_Q04_ENV": SENTINEL},
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        project = create_fixture(base)
        before_manifest = manifest(base / "fixture")
        cases = [run_case(base, project, "normal"), run_case(base, project, "interrupt")]
        after_manifest = manifest(base / "fixture")
        result = {
            "platform": platform.system(),
            "terminal": "80x24 pseudo-terminal, TERM inherited",
            "sentinel_exposed": any(case["sentinel_in_output"] for case in cases),
            "fixture_unchanged": before_manifest == after_manifest,
            "cases": cases,
        }
        result["ok"] = (
            not result["sentinel_exposed"]
            and result["fixture_unchanged"]
            and all(
                case["terminal_restored"]
                and case["exit_status"] == 0
                and case["storage_screen"]
                and case["artifact_visible"]
                and case["storage_detail"]
                and case["diagnostics_screen"]
                and case["ports_screen"]
                and case["network"]["ok"]
                for case in cases
            )
        )
        print(json.dumps(result, indent=2, sort_keys=True))
        return 0 if result["ok"] else 1
    finally:
        sleeper.terminate()
        sleeper.wait()
        shutil.rmtree(base, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
