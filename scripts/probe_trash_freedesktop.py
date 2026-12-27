#!/usr/bin/env python3
"""Validate the POSIX/freedesktop trash primitives ghost relies on.

The probe uses only disposable directories. It does not empty or inspect the user's real Trash.
"""

import os
import ctypes
import shutil
import stat
import sys
import tempfile
import time
from pathlib import Path
from urllib.parse import quote_from_bytes


def identity(path):
    value = path.lstat()
    return value.st_dev, value.st_ino


def ensure_trash(xdg_data_home):
    trash = xdg_data_home / "Trash"
    files = trash / "files"
    info = trash / "info"
    os.makedirs(files, mode=0o700, exist_ok=True)
    os.makedirs(info, mode=0o700, exist_ok=True)
    for path in (trash, files, info):
        metadata = path.lstat()
        if stat.S_ISLNK(metadata.st_mode) or not stat.S_ISDIR(metadata.st_mode):
            raise RuntimeError(f"unsupported trash component: {path}")
    return trash


def unique_destination(trash, name):
    files = trash / "files"
    info = trash / "info"
    for index in range(1000):
        candidate = name if index == 0 else f"{name}.{index}"
        info_path = info / f"{candidate}.trashinfo"
        try:
            descriptor = os.open(info_path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        except FileExistsError:
            continue
        if not os.path.lexists(files / candidate):
            return files / candidate, info_path, descriptor
        os.close(descriptor)
        info_path.unlink()
    raise RuntimeError("could not allocate a unique trash name")


def rename_noreplace(source, destination):
    if sys.platform.startswith("linux"):
        library = ctypes.CDLL(None, use_errno=True)
        renameat2 = getattr(library, "renameat2", None)
        if renameat2 is None:
            raise RuntimeError("renameat2 is unavailable")
        renameat2.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_int, ctypes.c_char_p, ctypes.c_uint]
        renameat2.restype = ctypes.c_int
        at_fdcwd = -100
        rename_noreplace_flag = 1
        result = renameat2(
            at_fdcwd,
            os.fsencode(source),
            at_fdcwd,
            os.fsencode(destination),
            rename_noreplace_flag,
        )
        if result != 0:
            error = ctypes.get_errno()
            raise OSError(error, os.strerror(error), str(source))
        return
    os.rename(source, destination)


def move_reference(target, xdg_data_home):
    trash = ensure_trash(xdg_data_home)
    before = identity(target)
    if target.lstat().st_dev != trash.lstat().st_dev:
        raise RuntimeError("cross-device trash move is disabled")
    destination, info_path, descriptor = unique_destination(trash, target.name)
    try:
        with os.fdopen(descriptor, "w") as info:
            info.write("[Trash Info]\n")
            info.write(f"Path={quote_from_bytes(os.fsencode(target), safe='/')}\n")
            info.write("DeletionDate=" + time.strftime("%Y-%m-%dT%H:%M:%S") + "\n")
        rename_noreplace(target, destination)
    except Exception:
        info_path.unlink(missing_ok=True)
        raise
    after = identity(destination)
    if before != after:
        raise RuntimeError("trash destination identity mismatch")
    return destination, info_path


def make_target(parent):
    target = parent / "node_modules"
    target.mkdir(parents=True)
    (target / "index.js").write_text("x")
    return target


def main():
    base = Path(tempfile.mkdtemp(prefix="ghost-c04-linux-", dir="/tmp")).resolve()
    results = []
    try:
        xdg = base / "xdg"
        # Successful moves and name collisions.
        destinations = []
        for index in (1, 2):
            target = make_target(base / f"case{index}")
            destination, _ = move_reference(target, xdg)
            destinations.append(destination)
        assert len(set(destinations)) == 2
        assert all((path / "index.js").read_text() == "x" for path in destinations)
        results.append("success_collision=pass")

        # Trash Info paths use filesystem bytes with URL-style escaping.
        weird_parent = base / "weird"
        weird_target = weird_parent / "生成物 with space"
        weird_target.mkdir(parents=True)
        _, weird_info = move_reference(weird_target, xdg)
        expected_path = quote_from_bytes(os.fsencode(weird_target), safe="/")
        assert f"Path={expected_path}" in weird_info.read_text(encoding="ascii")
        results.append("path_encoding=pass")

        # Permission failure leaves the target in place.
        denied_parent = base / "denied"
        denied_target = make_target(denied_parent)
        denied_parent.chmod(0o500)
        try:
            try:
                move_reference(denied_target, xdg)
                raise AssertionError("permission-protected target unexpectedly moved")
            except PermissionError:
                pass
            assert denied_target.is_dir()
            results.append("permission=pass")
        finally:
            denied_parent.chmod(0o700)

        # POSIX rename moves a symlink itself, not the linked directory.
        trash = ensure_trash(xdg)
        link_parent = base / "linkcase"
        link_parent.mkdir()
        link = link_parent / "node_modules"
        real = base / "real-target"
        real.mkdir()
        link.symlink_to(real, target_is_directory=True)
        link_identity = identity(link)
        destination = trash / "files" / "probe-link"
        os.rename(link, destination)
        assert identity(destination) == link_identity
        assert real.is_dir()
        assert destination.is_symlink()
        results.append("symlink_moves_link_itself=pass")

        # A device mismatch is refused before rename.
        shm = Path("/dev/shm")
        if os.name == "posix" and shm.is_dir() and os.access(shm, os.W_OK | os.X_OK):
            other = Path(tempfile.mkdtemp(prefix="ghost-c04-other-", dir=shm)).resolve()
            other_target = make_target(other / "project")
            try:
                if other_target.lstat().st_dev == trash.lstat().st_dev:
                    results.append("cross_mount=skipped-same-device")
                else:
                    try:
                        move_reference(other_target, xdg)
                        raise AssertionError("cross-device target unexpectedly moved")
                    except RuntimeError as error:
                        assert "cross-device" in str(error)
                    assert other_target.is_dir()
                    results.append("cross_mount=pass")
            finally:
                shutil.rmtree(other, ignore_errors=True)
        else:
            results.append("cross_mount=skipped-no-/dev/shm")
            if os.environ.get("REQUIRE_CROSS_MOUNT") == "1":
                raise RuntimeError("cross-mount validation requires a writable /dev/shm")

        # An unusable trash location is reported as unsupported before moving.
        bad_xdg = base / "bad-xdg"
        bad_xdg.write_text("not a directory")
        unsupported_target = make_target(base / "unsupported")
        try:
            move_reference(unsupported_target, bad_xdg)
            raise AssertionError("unsupported trash unexpectedly accepted")
        except (NotADirectoryError, PermissionError, RuntimeError, FileExistsError):
            pass
        assert unsupported_target.is_dir()
        results.append("trash_unsupported=pass")
    finally:
        shutil.rmtree(base, ignore_errors=True)

    if os.environ.get("REQUIRE_CROSS_MOUNT") == "1" and any(
        result.startswith("cross_mount=skipped") for result in results
    ):
        raise RuntimeError("cross-mount validation was skipped")

    for result in results:
        print(result)
    if any("skipped" in result for result in results if result.startswith("cross_mount")):
        print("probe completed with a skipped cross-mount case")
    else:
        print("probe completed")


if __name__ == "__main__":
    main()
