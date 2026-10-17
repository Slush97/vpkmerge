#!/usr/bin/env python3
"""Write a stage's gameinfo.gi from retail's.

usage: stage_gameinfo.py [--perf-only] RETAIL_GAMEINFO OUT_GAMEINFO

Reverts Grimoire's performance preset (a port of removeMarkers in
grimoire/electron/main/services/performanceConfig.ts): lines Grimoire added are
dropped, "// grimoire-perf was X" puts X back as the value, and
"// grimoire-perf removed: LINE" brings LINE back. Unless --perf-only, it also drops
the mod-manager search paths (Grimoire, Deadworks, addons), mounts
citadel/preview right before the first plain "Game citadel", so
preview/pak01_dir.vpk overrides the paks, and adds "AddonRoot citadel_addons"
so -addon NAME mounts game/ and content/citadel_addons/NAME (retail ships none).

Every line is written with the source's line ending (retail is CRLF), inserted ones
included. OUT is replaced, never written through, so a linked copy stays intact.
Exits 1 if a preset marker survives or the "Game citadel" anchor is missing.
"""

import argparse
import os
import re
import sys
from pathlib import Path

MARKER = "grimoire-perf"
DROP = re.compile(rf"// {MARKER} added|\[{MARKER}\]|Grimoire Performance Config (BEGIN|END)")
WAS = re.compile(rf'^(.*?) // {MARKER} was ("[^"]*"|\S+)\s*$')
REMOVED = re.compile(rf"^([ \t]*)// {MARKER} removed: (.*)$")
ENTRY_KEY = re.compile(r'^[ \t]*"?([A-Za-z_]\w*)"?[ \t]+("[^"]*"|[^\s/]+)')
MOD_MANAGER = re.compile(r"^\s*Game\s+citadel/(grimoire|addons|deadworks_addons/vpks)\s*$")
GAME_CITADEL = re.compile(r"^(\s*)Game(\s+)citadel\s*$")
SURVIVOR = re.compile(rf"{MARKER}|Grimoire Performance Config")


def strip_comment(line: str) -> str:
    idx = line.find("//")
    return line if idx < 0 else line[:idx]


def restore_value(line: str, was: str) -> str | None:
    """line with its entry value replaced by was, or None if line is not an entry."""
    key = ENTRY_KEY.match(strip_comment(line))
    if not key:
        return None
    k = re.escape(key.group(1))
    entry = re.match(rf'^([ \t]*"?{k}"?[ \t]+)("[^"]*"|[^\s/]+)(.*)$', line)
    if not entry or not re.search(rf'(^|[ \t"]){k}([ \t"]|$)', strip_comment(line)):
        return None
    return f"{entry.group(1)}{was}{entry.group(3)}"


def strip_perf(lines: list[str]) -> tuple[list[str], int, int]:
    out = []
    dropped = restored = 0
    for line in lines:
        if DROP.search(line):
            dropped += 1
            continue
        if (was := WAS.match(line)) and (entry := restore_value(was.group(1), was.group(2))) is not None:
            out.append(entry)
            restored += 1
            continue
        if removed := REMOVED.match(line):
            out.append(removed.group(1) + removed.group(2))
            restored += 1
            continue
        out.append(line)
    return out, dropped, restored


def stage_search_paths(lines: list[str]) -> tuple[list[str], int]:
    out = [line for line in lines if not MOD_MANAGER.match(line)]
    changed = len(lines) - len(out) + 2
    for i, line in enumerate(out):
        if m := GAME_CITADEL.match(line):
            out.insert(i, f"{m.group(1)}Game{m.group(2)}citadel/preview")
            out.insert(i, f"{m.group(1)}AddonRoot{m.group(2)}citadel_addons")
            return out, changed
    raise LookupError("no plain 'Game citadel' search path")


def write(path: Path, data: bytes) -> None:
    tmp = path.with_name(f".{path.name}.tmp.{os.getpid()}")
    try:
        tmp.write_bytes(data)
        os.replace(tmp, path)
    finally:
        tmp.unlink(missing_ok=True)


def main() -> int:
    ap = argparse.ArgumentParser(description="Write a stage's gameinfo.gi from retail's.")
    ap.add_argument("--perf-only", action="store_true", help="only revert the Grimoire perf preset")
    ap.add_argument("src", type=Path, help="retail gameinfo.gi")
    ap.add_argument("dst", type=Path, help="staged gameinfo.gi")
    args = ap.parse_args()

    text = args.src.read_bytes().decode("utf-8", "surrogateescape")
    nl = "\r\n" if "\r\n" in text else "\n"
    lines = [line.removesuffix("\r") for line in text.split("\n")]
    trailing = lines[-1] == ""
    if trailing:
        lines.pop()

    lines, dropped, restored = strip_perf(lines)
    paths = 0
    if not args.perf_only:
        try:
            lines, paths = stage_search_paths(lines)
        except LookupError as e:
            print(f"stage_gameinfo.py: {args.src}: {e}", file=sys.stderr)
            return 1
    left = [n for n, line in enumerate(lines, 1) if SURVIVOR.search(line)]
    if left:
        print(f"stage_gameinfo.py: {args.src}: preset markers survive on output lines {left}", file=sys.stderr)
        return 1

    out = nl.join(lines) + (nl if trailing else "")
    write(args.dst, out.encode("utf-8", "surrogateescape"))
    if dropped or restored or paths:
        print(f"{args.dst}: {dropped} perf lines dropped, {restored} restored, {paths} search paths changed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
