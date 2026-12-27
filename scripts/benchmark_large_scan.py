#!/usr/bin/env python3
"""Measure ghost's first render, input reflection, and shutdown during a 100k-file scan."""

import argparse
import json
import os
import platform
import pty
import select
import shutil
import struct
import subprocess
import tempfile
import time
from pathlib import Path

if os.name == "posix":
    import fcntl
    import termios
else:
    raise SystemExit("this benchmark requires a POSIX pseudo-terminal")

ROOT = Path(__file__).resolve().parents[1]
GHOST = ROOT / "target" / "release" / "ghost"


def create_fixture(root: Path, targets: int, files_per_target: int) -> Path:
    scan_root = root / "scan-root"
    scan_root.mkdir()
    for index in range(targets):
        node_modules = scan_root / f"project-{index:04d}" / "node_modules"
        node_modules.mkdir(parents=True)
        (node_modules.parent / "package.json").write_text("{}\n")
        for file_index in range(files_per_target):
            (node_modules / f"file-{file_index:03d}").write_bytes(b"x")
    return scan_root


def count_regular_files(root: Path) -> int:
    return sum(1 for path in root.rglob("*") if path.is_file())


def percentile_95(values):
    ordered = sorted(values)
    if not ordered:
        return None
    index = min(len(ordered) - 1, int((len(ordered) * 95 + 99) // 100) - 1)
    return ordered[index]


def read_available(master, output):
    while True:
        ready, _, _ = select.select([master], [], [], 0)
        if not ready:
            return
        try:
            chunk = os.read(master, 65536)
        except (BlockingIOError, OSError):
            return
        if not chunk:
            return
        output.extend(chunk)


def run_trial(scan_root: Path, trial: int) -> dict:
    master, slave = pty.openpty()
    os.set_blocking(master, False)
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 80, 0, 0))
    started = time.monotonic()
    process = subprocess.Popen(
        [str(GHOST), "scan", str(scan_root)],
        stdin=slave,
        stdout=slave,
        stderr=slave,
        close_fds=True,
        env={**os.environ, "TERM": os.environ.get("TERM", "xterm")},
    )
    os.close(slave)

    output = bytearray()
    first_output_ms = None
    operations = []
    keys = []
    for _ in range(5):
        keys.extend([(b"\x1b[B", "move down"), (b"\x1b[A", "move up")])
    keys.extend(
        [
            (b"2", "open storage"),
            (b"/", "start search"),
            (b"o", "narrow o"),
            (b"d", "narrow od"),
            (b"\r", "confirm search"),
            (b"\x1b", "clear search"),
            (b"3", "open ports"),
        ]
    )
    key_index = 0
    key_started_at = None
    first_key_at = 0.2
    key_interval = 0.035
    quit_sent_at = None
    quit_ms = None

    while process.poll() is None:
        now = time.monotonic() - started
        ready, _, _ = select.select([master], [], [], 0.005)
        if ready:
            before = len(output)
            read_available(master, output)
            if len(output) > before and first_output_ms is None:
                first_output_ms = (time.monotonic() - started) * 1000
            if key_started_at is not None and len(output) > before:
                operations.append(
                    {
                        "operation": keys[key_index - 1][1],
                        "latency_ms": (time.monotonic() - key_started_at) * 1000,
                    }
                )
                key_started_at = None
        now = time.monotonic() - started
        if first_output_ms is not None and key_index < len(keys) and now >= first_key_at + key_index * key_interval:
            read_available(master, output)
            key_started_at = time.monotonic()
            os.write(master, keys[key_index][0])
            key_index += 1
        if key_index >= len(keys) and quit_sent_at is None and now >= first_key_at + len(keys) * key_interval + 0.1:
            quit_sent_at = time.monotonic()
            os.write(master, b"q")
        if now > 8:
            process.kill()
            process.wait()
            os.close(master)
            return {"trial": trial, "unmeasured": "timed out", "ok": False}

    exited_at = time.monotonic()
    if quit_sent_at is not None:
        quit_ms = (exited_at - quit_sent_at) * 1000
    while True:
        ready, _, _ = select.select([master], [], [], 0)
        if not ready:
            break
        try:
            chunk = os.read(master, 65536)
        except (BlockingIOError, OSError):
            break
        if not chunk:
            break
        output.extend(chunk)
    os.close(master)

    latencies = [item["latency_ms"] for item in operations]
    return {
        "trial": trial,
        "first_output_ms": first_output_ms,
        "quit_ms": quit_ms,
        "operation_count": len(operations),
        "operation_p95_ms": percentile_95(latencies),
        "operation_max_ms": max(latencies) if latencies else None,
        "operations": operations,
        "scan_in_progress_during_input": b"scanning" in bytes(output),
        "ok": first_output_ms is not None
        and first_output_ms <= 1000
        and quit_ms is not None
        and quit_ms <= 1000
        and len(operations) == len(keys)
        and percentile_95(latencies) is not None
        and percentile_95(latencies) <= 100,
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--targets", type=int, default=1000)
    parser.add_argument("--files-per-target", type=int, default=99)
    parser.add_argument("--trials", type=int, default=3)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()

    if not GHOST.exists():
        raise SystemExit("run cargo build --release before scripts/benchmark_large_scan.py")

    base = Path(tempfile.mkdtemp(prefix="ghost-q05-"))
    try:
        scan_root = create_fixture(base, args.targets, args.files_per_target)
        regular_files = count_regular_files(scan_root)
        trials = [run_trial(scan_root, index + 1) for index in range(args.trials)]
        measured = [trial for trial in trials if "unmeasured" not in trial]
        first_outputs = [trial["first_output_ms"] for trial in measured if trial["first_output_ms"] is not None]
        quits = [trial["quit_ms"] for trial in measured if trial["quit_ms"] is not None]
        operation_latencies = [
            operation["latency_ms"]
            for trial in measured
            for operation in trial["operations"]
        ]
        result = {
            "platform": platform.system(),
            "machine": platform.machine(),
            "processor": platform.processor() or "unknown",
            "python": platform.python_version(),
            "targets": args.targets,
            "files_per_target": args.files_per_target,
            "regular_files": regular_files,
            "build": "cargo build --release",
            "cache_condition": "fixture reused across trials; filesystem cache warm after fixture creation",
            "trials": trials,
            "summary": {
                "first_output_p95_ms": percentile_95(first_outputs),
                "quit_p95_ms": percentile_95(quits),
                "operation_p95_ms": percentile_95(operation_latencies),
                "operation_samples": len(operation_latencies),
            },
        }
        summary = result["summary"]
        result["evaluation"] = {
            "startup_within_1s": summary["first_output_p95_ms"] is not None
            and summary["first_output_p95_ms"] <= 1000,
            "quit_within_1s": summary["quit_p95_ms"] is not None
            and summary["quit_p95_ms"] <= 1000,
            "operations_p95_within_100ms": summary["operation_p95_ms"] is not None
            and summary["operation_p95_ms"] <= 100,
            "unmeasured_trials": len(trials) - len(measured),
        }
        result["ok"] = (
            result["evaluation"]["startup_within_1s"]
            and result["evaluation"]["quit_within_1s"]
            and result["evaluation"]["operations_p95_within_100ms"]
            and result["evaluation"]["unmeasured_trials"] == 0
        )
        text = json.dumps(result, indent=2, sort_keys=True)
        print(text)
        if args.output:
            args.output.write_text(text + "\n")
        return 0 if result["ok"] else 1
    finally:
        shutil.rmtree(base, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
