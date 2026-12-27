#!/usr/bin/env python3
"""Measure ghost's first render, input reflection, and shutdown during a 100k-file scan."""

import argparse
import codecs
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
import unicodedata
from pathlib import Path

if os.name == "posix":
    import fcntl
    import termios
else:
    raise SystemExit("this benchmark requires a POSIX pseudo-terminal")

ROOT = Path(__file__).resolve().parents[1]
GHOST = ROOT / "target" / "release" / "ghost"


class TerminalScreen:
    def __init__(self, width=80, height=24):
        self.width = width
        self.height = height
        self.grid = [[" "] * width for _ in range(height)]
        self.row = 0
        self.col = 0
        self.csi = None

    def feed(self, text):
        for char in text:
            if self.csi is not None:
                if self.csi == "" and char == "[":
                    self.csi = "["
                elif self.csi and "@" <= char <= "~":
                    self.finish_csi(self.csi, char)
                    self.csi = None
                else:
                    self.csi += char
                continue
            if char == "\x1b":
                self.csi = ""
            elif char == "\r":
                self.col = 0
            elif char == "\n":
                self.row = min(self.height - 1, self.row + 1)
            elif char == "\b":
                self.col = max(0, self.col - 1)
            elif char >= " " and not unicodedata.combining(char):
                if self.row < self.height and self.col < self.width:
                    self.grid[self.row][self.col] = char
                width = 2 if unicodedata.east_asian_width(char) in ("W", "F") else 1
                self.col += width

    def finish_csi(self, params, final):
        if params.startswith("["):
            params = params[1:]
        if params.startswith("?"):
            return
        values = [part for part in params.split(";") if part and not part.startswith("?")]
        def number(index, default):
            try:
                return int(values[index])
            except (IndexError, ValueError):
                return default
        if final in ("H", "f"):
            self.row = max(0, min(self.height - 1, number(0, 1) - 1))
            self.col = max(0, min(self.width - 1, number(1, 1) - 1))
        elif final == "A":
            self.row = max(0, self.row - number(0, 1))
        elif final == "B":
            self.row = min(self.height - 1, self.row + number(0, 1))
        elif final == "C":
            self.col = min(self.width - 1, self.col + number(0, 1))
        elif final == "D":
            self.col = max(0, self.col - number(0, 1))
        elif final == "J" and number(0, 0) == 2:
            self.grid = [[" "] * self.width for _ in range(self.height)]
            self.row = self.col = 0
        elif final == "K":
            mode = number(0, 0)
            if mode == 0:
                for col in range(self.col, self.width):
                    self.grid[self.row][col] = " "
            elif mode == 2:
                self.grid[self.row] = [" "] * self.width

    def lines(self):
        return ["".join(row).rstrip() for row in self.grid]

    def text(self):
        return "\n".join(self.lines())

    def selection_row(self):
        for index, line in enumerate(self.lines(), start=1):
            if line.startswith(">"):
                return index
        return None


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


def read_available(master, decoder, screen):
    received = False
    while True:
        try:
            chunk = os.read(master, 65536)
        except (BlockingIOError, OSError):
            return received
        if not chunk:
            return received
        received = True
        screen.feed(decoder.decode(chunk))


def contains(screen, needle):
    return needle in screen.text()


def screen_without(screen, needle):
    return needle not in screen.text()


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

    decoder = codecs.getincrementaldecoder("utf-8")("replace")
    screen = TerminalScreen()
    first_output_ms = None
    operations = []
    missed = []
    quit_sent_at = None
    quit_ms = None
    scan_states = []

    def pump(duration):
        end = time.monotonic() + duration
        while time.monotonic() < end:
            ready, _, _ = select.select([master], [], [], max(0, end - time.monotonic()))
            if ready and read_available(master, decoder, screen):
                return

    while process.poll() is None and time.monotonic() - started < 5:
        pump(0.05)
        if "ghost - Overview" in screen.text() and "MACHINE" in screen.text():
            first_output_ms = (time.monotonic() - started) * 1000
            break
    if first_output_ms is None:
        process.kill()
        process.wait()
        os.close(master)
        return {"trial": trial, "unmeasured": "first render was not visible", "ok": False}

    movement = []
    for _ in range(5):
        movement.extend(
            [
                (b"\x1b[B", "move down", lambda s: s.selection_row() == 13),
                (b"\x1b[A", "move up", lambda s: s.selection_row() == 12),
            ]
        )
    keys = movement + [
        (b"2", "open storage", lambda s: contains(s, "ghost - Storage")),
        (b"f", "open filter", lambda s: contains(s, "FILTER 1[ ] dep")),
        (b"1", "narrow to dependencies", lambda s: contains(s, "FILTER 1[x] dep")),
        (b"\r", "close filter", lambda s: contains(s, "ghost - Storage") and screen_without(s, "FILTER")),
    ]
    for key, name, predicate in keys:
        scan_states.append("disk: scanning" in screen.text())
        sent_at = time.monotonic()
        os.write(master, key)
        deadline = sent_at + 0.5
        reflected = False
        while time.monotonic() < deadline and process.poll() is None:
            pump(0.005)
            if predicate(screen):
                operations.append(
                    {"operation": name, "latency_ms": (time.monotonic() - sent_at) * 1000}
                )
                reflected = True
                break
        if not reflected:
            missed.append(name)
            break

    if not missed:
        prepare_deadline = time.monotonic() + 2
        prepared = False
        while time.monotonic() < prepare_deadline and process.poll() is None:
            pump(0.01)
            if contains(screen, "0001/node_modules") and contains(screen, "0002/node_modules"):
                prepared = True
                break
        if not prepared:
            missed.append("prepare narrowing search")
        else:
            for key in (b"/", b"000"):
                os.write(master, key)
                pump(0.01)
            scan_states.append("disk: scanning" in screen.text())
            sent_at = time.monotonic()
            os.write(master, b"1")
            deadline = sent_at + 0.5
            reflected = False
            while time.monotonic() < deadline and process.poll() is None:
                pump(0.005)
                if contains(screen, "0001/node_modules") and screen_without(screen, "0002/node_modules"):
                    operations.append(
                        {"operation": "narrow search input", "latency_ms": (time.monotonic() - sent_at) * 1000}
                    )
                    reflected = True
                    break
            if not reflected:
                missed.append("narrow search input")

    if not missed:
        scan_states.append("disk: scanning" in screen.text())
        sent_at = time.monotonic()
        os.write(master, b"\r")
        deadline = sent_at + 0.5
        reflected = False
        while time.monotonic() < deadline and process.poll() is None:
            pump(0.005)
            if contains(screen, "search: 0001"):
                operations.append(
                    {"operation": "confirm narrowing search", "latency_ms": (time.monotonic() - sent_at) * 1000}
                )
                reflected = True
                break
        if not reflected:
            missed.append("confirm narrowing search")

    if not missed:
        scan_states.append("disk: scanning" in screen.text())
        sent_at = time.monotonic()
        os.write(master, b"\x1b")
        deadline = sent_at + 0.5
        reflected = False
        while time.monotonic() < deadline and process.poll() is None:
            pump(0.005)
            if contains(screen, "ghost - Storage") and screen_without(screen, "search: 0001"):
                operations.append(
                    {"operation": "clear search", "latency_ms": (time.monotonic() - sent_at) * 1000}
                )
                reflected = True
                break
        if not reflected:
            missed.append("clear search")

    if not missed:
        scan_states.append("disk: scanning" in screen.text())
        sent_at = time.monotonic()
        os.write(master, b"3")
        deadline = sent_at + 0.5
        reflected = False
        while time.monotonic() < deadline and process.poll() is None:
            pump(0.005)
            if contains(screen, "ghost - Ports"):
                operations.append(
                    {"operation": "open ports", "latency_ms": (time.monotonic() - sent_at) * 1000}
                )
                reflected = True
                break
        if not reflected:
            missed.append("open ports")

    if process.poll() is None:
        quit_sent_at = time.monotonic()
        try:
            os.write(master, b"q")
        except OSError:
            pass
        deadline = quit_sent_at + 1
        while process.poll() is None and time.monotonic() < deadline:
            pump(0.005)
        if process.poll() is None:
            process.kill()
            process.wait()
        quit_ms = (time.monotonic() - quit_sent_at) * 1000
    pump(0.05)
    os.close(master)

    latencies = [item["latency_ms"] for item in operations]
    expected_count = len(keys) + 4
    return {
        "trial": trial,
        "first_output_ms": first_output_ms,
        "quit_ms": quit_ms,
        "operation_count": len(operations),
        "expected_operation_count": expected_count,
        "operation_p95_ms": percentile_95(latencies),
        "operation_max_ms": max(latencies) if latencies else None,
        "operations": operations,
        "missed_operations": missed,
        "missed_screen": screen.lines() if missed else [],
        "scan_in_progress_during_input": bool(scan_states) and all(scan_states),
        "ok": first_output_ms is not None
        and first_output_ms <= 1000
        and quit_ms is not None
        and quit_ms <= 1000
        and not missed
        and bool(scan_states)
        and all(scan_states)
        and len(operations) == expected_count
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

    base = Path(tempfile.mkdtemp(prefix="ghost-q05-")).resolve()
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
            "measurement_note": "input latency waits for the operation-specific terminal state, not merely any scan progress output",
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
            "all_trials_measured": len(trials) == len(measured),
            "all_trials_passed": all(trial.get("ok") for trial in trials),
            "unmeasured_trials": len(trials) - len(measured),
        }
        result["ok"] = (
            result["evaluation"]["startup_within_1s"]
            and result["evaluation"]["quit_within_1s"]
            and result["evaluation"]["operations_p95_within_100ms"]
            and result["evaluation"]["all_trials_measured"]
            and result["evaluation"]["all_trials_passed"]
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
