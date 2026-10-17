#!/usr/bin/env python3
"""Make Wine watch a whole content tree, so the tools engine sees edits inside it.

usage: rearm_watch.py [--prefix PFX] DIR...

Source 2 watches each content root with bWatchSubtree, but wineserver only puts
inotify watches on subdirectories the process opened after the watch started, or
that were created after it (server/change.c: inode_check_dir runs on IN_CREATE,
one level at a time, not on IN_MOVED_TO). The engine scans its content before it
starts watching, so every existing subdirectory stays unwatched and edits in them
never reach it. This moves DIR's subdirectories aside, recreates them top-down
with mkdir, waiting for wineserver to watch each one before making its children,
and moves the files back. tools.sh runs it once the engine logs "AssetSystem initialized".
On failure, files still in the stash are moved back before exiting.
"""

import argparse
import os
import re
import sys
import tempfile
import time
from pathlib import Path

INOTIFY_INO = re.compile(r"^inotify .*?\bino:([0-9a-f]+)", re.MULTILINE)


def wineserver(prefix: Path) -> int:
    want = os.path.realpath(prefix)
    for proc in Path("/proc").iterdir():
        if not proc.name.isdigit():
            continue
        try:
            if (proc / "comm").read_text().strip() != "wineserver":
                continue
            env = (proc / "environ").read_bytes().split(b"\0")
        except OSError:
            continue
        for entry in env:
            if (
                entry.startswith(b"WINEPREFIX=")
                and os.path.realpath(entry[11:].decode()) == want
            ):
                return int(proc.name)
    raise SystemExit(f"rearm_watch.py: no wineserver running for {prefix}")


def watched(pid: int) -> set[int]:
    inodes: set[int] = set()
    for fd in Path(f"/proc/{pid}/fd").iterdir():
        try:
            if os.readlink(fd) != "anon_inode:inotify":
                continue
            text = Path(f"/proc/{pid}/fdinfo/{fd.name}").read_text()
        except OSError:
            continue
        inodes.update(int(h, 16) for h in INOTIFY_INO.findall(text))
    return inodes


def wait_watched(pid: int, path: Path, timeout: float = 2.0) -> None:
    ino = path.stat().st_ino
    end = time.monotonic() + timeout
    while ino not in watched(pid):
        if time.monotonic() > end:
            raise RuntimeError(f"wineserver never watched {path}")
        time.sleep(0.01)


def tree(stash: Path) -> tuple[list[Path], list[Path]]:
    """Real directories (parents first) and everything else, relative to stash."""
    dirs: list[Path] = []
    files: list[Path] = []
    for top, dirnames, filenames in os.walk(stash):
        base = Path(top).relative_to(stash)
        for name in dirnames:
            (files if os.path.islink(Path(top, name)) else dirs).append(base / name)
        files.extend(base / name for name in filenames)
    dirs.sort(key=lambda p: len(p.parts))
    return dirs, files


def move_back(stash: Path, root: Path, files: list[Path]) -> None:
    for rel in files:
        src = stash / rel
        if os.path.lexists(src):
            (root / rel).parent.mkdir(parents=True, exist_ok=True)
            src.rename(root / rel)


def remove_dirs(stash: Path, dirs: list[Path]) -> None:
    for rel in reversed(dirs):
        (stash / rel).rmdir()
    stash.rmdir()


def rearm(pid: int, root: Path) -> tuple[int, int]:
    try:
        wait_watched(pid, root, timeout=10)
    except RuntimeError:
        raise SystemExit(
            f"rearm_watch.py: the engine is not watching {root} (running with -addon?)"
        ) from None
    children = [c for c in root.iterdir() if c.is_dir() and not c.is_symlink()]
    if not children:
        return 0, 0
    stash = Path(tempfile.mkdtemp(prefix=f".rearm.{root.name}.", dir=root.parent))
    for child in children:
        child.rename(stash / child.name)
    dirs, files = tree(stash)
    try:
        for rel in dirs:
            (root / rel).mkdir()
            wait_watched(pid, root / rel)
    finally:
        move_back(stash, root, files)
        remove_dirs(stash, dirs)
    return len(dirs), len(files)


def main() -> int:
    ap = argparse.ArgumentParser(description="Make Wine watch a whole content tree.")
    ap.add_argument(
        "--prefix",
        type=Path,
        default=Path("/tmp/proton-csdk-native/pfx"),
        help="the engine's WINEPREFIX",
    )
    ap.add_argument(
        "dirs",
        nargs="+",
        type=Path,
        help="content or game addon directories the engine watches",
    )
    args = ap.parse_args()
    pid = wineserver(args.prefix)
    for root in args.dirs:
        try:
            dirs, files = rearm(pid, root.resolve())
        except RuntimeError as e:
            print(f"rearm_watch.py: {root}: {e}", file=sys.stderr)
            return 1
        print(f"{root}: {dirs} directories watched, {files} files moved back")
    return 0


if __name__ == "__main__":
    sys.exit(main())
