#!/usr/bin/env python3
"""Adapt a staged copy of CS2's tool configs to Deadlock.

usage: patch_toolconfig.py ASSETTYPES_COMMON_TXT SDKENGINETOOLS_TXT

assettypes_common.txt: every block in toolconfig/assettypes_citadel.kv3 (CSDK 12's
Deadlock asset types) whose m_Ext the file lacks goes in at the end of the
top-level assettypes object, and vdata_asset's m_HideForRetailMods is emptied.
sdkenginetools.txt: each tool named in toolconfig/sdkenginetools_citadel.txt gets
"citadel" in its m_LimitToMods (an absent or empty list already allows every mod).

Both files are edited as text, tracking brackets outside strings and comments, so
everything else stays byte-identical, line endings included. Prints one line per
change; a second run prints nothing. Exits 1 naming the anchor it cannot find.
"""

import argparse
import os
import re
import stat
import sys
import tempfile
from collections.abc import Iterator
from pathlib import Path

HERE = Path(__file__).resolve().parent
BLOCKS = HERE / "toolconfig/assettypes_citadel.kv3"
TOOLS = HERE / "toolconfig/sdkenginetools_citadel.txt"
MOD = "citadel"

NOISE = re.compile(r'"""[\s\S]*?"""|"(?:\\.|[^"\\])*"|//[^\n]*|/\*[\s\S]*?\*/|<!--[\s\S]*?-->')
BRACKET = re.compile(r"[{}\[\]]")
OPEN = re.compile(r"[{\[]")
KEYED = re.compile(r"([A-Za-z_][\w.]*)\s*=\s*$")

Edit = tuple[int, int, str]


class AnchorError(Exception):
    pass


def mask(text: str) -> str:
    """text with strings, comments and the <!-- kv3 --> header blanked (newlines
    kept), so brackets and keys found in it are structural. Offsets match text."""
    return NOISE.sub(lambda m: re.sub(r"[^\r\n]", " ", m.group()), text)


def close_of(masked: str, open_: int) -> int:
    depth = 0
    for m in BRACKET.finditer(masked, open_):
        depth += 1 if m.group() in "{[" else -1
        if depth == 0:
            return m.start()
    raise AnchorError(f"bracket closing offset {open_}")


def children(masked: str, open_: int) -> Iterator[tuple[str | None, int, int, int]]:
    """(key, start, open, close) of each object or array directly inside the
    container opened at open_. key is None and start == open for array items."""
    close = close_of(masked, open_)
    pos = open_ + 1
    while m := OPEN.search(masked, pos, close):
        key = KEYED.search(masked, pos, m.start())
        end = close_of(masked, m.start())
        if key:
            yield key.group(1), key.start(), m.start(), end
        else:
            yield None, m.start(), m.start(), end
        pos = end + 1


def find(masked: str, open_: int, key: str) -> tuple[int, int] | None:
    for k, _, o, c in children(masked, open_):
        if k == key:
            return o, c
    return None


def scalar(text: str, masked: str, open_: int, close: int, key: str) -> str | None:
    for m in re.compile(rf'\b{key}\s*=\s*"([^"]*)"').finditer(text, open_ + 1, close):
        if masked[m.start()] != " ":
            return m.group(1)
    return None


def root(masked: str, anchor: str) -> int:
    open_ = masked.find("{")
    if open_ < 0:
        raise AnchorError(anchor)
    return open_


def line_start(text: str, pos: int) -> int:
    return text.rfind("\n", 0, pos) + 1


def newline(text: str) -> str:
    return "\r\n" if "\r\n" in text else "\n"


def apply(text: str, edits: list[Edit]) -> str:
    for start, end, new in sorted(edits, reverse=True):
        text = text[:start] + new + text[end:]
    return text


def source_blocks() -> list[tuple[str | None, str | None, str]]:
    """(key, m_Ext, block text with LF endings) for each block in BLOCKS."""
    text = BLOCKS.read_text().replace("\r\n", "\n")
    masked = mask(text)
    span = find(masked, root(masked, "assettypes ="), "assettypes")
    if span is None:
        raise AnchorError(f"assettypes = in {BLOCKS}")
    return [
        (key, scalar(text, masked, o, c, "m_Ext"), text[line_start(text, start) : text.index("\n", c) + 1])
        for key, start, o, c in children(masked, span[0])
    ]


def patch_assettypes(text: str) -> tuple[str, list[str]]:
    nl = newline(text)
    masked = mask(text)
    span = find(masked, root(masked, "assettypes ="), "assettypes")
    if span is None:
        raise AnchorError("assettypes =")
    edits: list[Edit] = []
    changes = []

    vdata = find(masked, span[0], "vdata_asset")
    if vdata is None:
        raise AnchorError("vdata_asset")
    hide = find(masked, vdata[0], "m_HideForRetailMods")
    if hide and text[hide[0] + 1 : hide[1]].strip():
        inner = text[hide[0] + 1 : hide[1]]
        indent = inner[inner.rfind("\n") + 1 :]
        multiline = "\n" in inner and not indent.strip()
        edits.append((hide[0] + 1, hide[1], nl + indent if multiline else " "))
        changes.append("emptied vdata_asset m_HideForRetailMods")

    have = {scalar(text, masked, o, c, "m_Ext") for _, _, o, c in children(masked, span[0])}
    added = []
    for key, ext, block in source_blocks():
        if ext not in have:
            added.append(block.replace("\n", nl))
            changes.append(f"added {key} (m_Ext {ext})")
    if added:
        at = line_start(text, span[1])
        edits.append((at, at, "".join(added)))
    return apply(text, edits), changes


def patch_sdkenginetools(text: str, names: list[str]) -> tuple[str, list[str]]:
    nl = newline(text)
    masked = mask(text)
    tools = find(masked, root(masked, "m_EngineTools ="), "m_EngineTools")
    if tools is None:
        raise AnchorError("m_EngineTools =")
    by_name = {scalar(text, masked, o, c, "m_Name"): o for _, _, o, c in children(masked, tools[0])}
    edits: list[Edit] = []
    changes = []
    for name in names:
        if name not in by_name:
            raise AnchorError(f'm_EngineTools m_Name = "{name}"')
        limit = find(masked, by_name[name], "m_LimitToMods")
        if limit is None:
            continue
        inner = text[limit[0] + 1 : limit[1]]
        if not inner.strip() or f'"{MOD}"' in inner:
            continue
        last = limit[0] + 1 + len(inner.rstrip())
        sep = "" if text[last - 1] == "," else ","
        if text.rfind("\n", 0, last) > limit[0]:
            line = text[line_start(text, last) : last]
            new = f'{sep}{nl}{line[: len(line) - len(line.lstrip())]}"{MOD}",'
        else:
            new = f'{sep} "{MOD}",'
        edits.append((last, last, new))
        changes.append(f"added {MOD} to {name} m_LimitToMods")
    return apply(text, edits), changes


def tool_names() -> list[str]:
    lines = (line.strip() for line in TOOLS.read_text().splitlines())
    return [line for line in lines if line and not line.startswith("#")]


def write(path: Path, text: str) -> None:
    # Replace instead of writing in place: a staged file that is still a link
    # would otherwise write through into the donor or retail tree.
    fd, tmp = tempfile.mkstemp(dir=path.parent, prefix=f".{path.name}.")
    with os.fdopen(fd, "wb") as f:
        f.write(text.encode())
    os.chmod(tmp, stat.S_IMODE(path.stat().st_mode))
    os.replace(tmp, path)


def main() -> int:
    ap = argparse.ArgumentParser(description="Adapt a staged copy of CS2's tool configs to Deadlock.")
    ap.add_argument("assettypes", type=Path, help="staged assettypes_common.txt")
    ap.add_argument("sdkenginetools", type=Path, help="staged sdkenginetools.txt")
    args = ap.parse_args()

    jobs = [
        (args.assettypes, patch_assettypes),
        (args.sdkenginetools, lambda text: patch_sdkenginetools(text, tool_names())),
    ]
    results = []
    for path, patch in jobs:
        text = path.read_bytes().decode()
        try:
            new, changes = patch(text)
        except AnchorError as e:
            print(f"patch_toolconfig.py: {path}: missing anchor: {e}", file=sys.stderr)
            return 1
        results.append((path, text, new, changes))
    for path, text, new, changes in results:
        if new != text:
            write(path, new)
        for change in changes:
            print(f"{path}: {change}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
