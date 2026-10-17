#!/usr/bin/env python3
"""Parse DumpSource2 schema headers into one JSON file per module plus an index.

    parse_schemas.py SCHEMAS_DIR OUT_DIR [--build N] [--sha SHA]

SCHEMAS_DIR is GameTracking-Deadlock's DumpSource2/schemas (one subdirectory per
schema scope, one declaration per .h). Lines the parser can't classify are
counted and sampled in index.json instead of failing the run.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from collections import Counter
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

META_RE = re.compile(r"^\t?// (M\w+)(?: = (.*))?$")
CLASS_RE = re.compile(r"^class (\S+?)(?: : (.+))?$")
ENUM_RE = re.compile(r"^enum (\S+?)(?: : (\S+))?$")
FIELD_RE = re.compile(r"^\t(.+?) (\w+);(?: // = (.*))?$")
MEMBER_RE = re.compile(r"^\t(\w+) = (-?\d+),$")
NUMBER_RE = re.compile(r"^-?\d+(?:\.\d+)?(?:[eE][-+]?\d+)?$")

Metadata = dict[str, Any]


@dataclass
class Unclassified:
    count: int = 0
    samples: list[str] = field(default_factory=list)

    def add(self, where: str, line: str) -> None:
        self.count += 1
        if len(self.samples) < 20:
            self.samples.append(f"{where}: {line[:200]}")


def meta_value(raw: str | None) -> Any:
    if raw is None:
        return True
    if len(raw) >= 2 and raw.startswith('"') and raw.endswith('"'):
        return raw[1:-1]
    if raw in ("true", "false"):
        return raw == "true"
    if NUMBER_RE.match(raw):
        return float(raw) if any(c in raw for c in ".eE") else int(raw)
    return raw


def add_meta(meta: Metadata, key: str, value: Any) -> None:
    if key not in meta:
        meta[key] = value
    elif isinstance(meta[key], list):
        meta[key].append(value)
    else:
        meta[key] = [meta[key], value]


def parse_default(raw: str) -> tuple[Any, bool]:
    try:
        return json.loads(raw), True
    except json.JSONDecodeError:
        return raw, False


def parse_file(
    path: Path, unclassified: Unclassified, stats: Counter[str]
) -> tuple[str, str, dict[str, Any]] | None:
    lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
    where = f"{path.parent.name}/{path.name}"
    pending: Metadata = {}
    decl: dict[str, Any] | None = None
    kind = ""
    name = ""
    i = 0
    while i < len(lines):
        line = lines[i]
        i += 1
        if not line.strip() or line in ("{", "};"):
            continue
        if m := META_RE.match(line):
            key, raw = m.group(1), m.group(2)
            if (
                raw is not None
                and raw.startswith('"')
                and (len(raw) == 1 or not raw.endswith('"'))
            ):
                parts = [raw]
                while (
                    i < len(lines)
                    and lines[i].startswith("//")
                    and not META_RE.match(lines[i])
                ):
                    parts.append(lines[i][2:])
                    i += 1
                    if parts[-1].endswith('"'):
                        break
                raw = "\n".join(parts)
            add_meta(pending, key, meta_value(raw))
            continue
        if decl is None:
            if m := CLASS_RE.match(line):
                kind, name = "class", m.group(1)
                parents = (
                    [
                        p.strip().removeprefix("public ").strip()
                        for p in m.group(2).split(",")
                    ]
                    if m.group(2)
                    else []
                )
                decl = {"parents": parents, "metadata": pending, "fields": []}
                pending = {}
                continue
            if m := ENUM_RE.match(line):
                kind, name = "enum", m.group(1)
                decl = {"base": m.group(2), "metadata": pending, "members": []}
                pending = {}
                continue
        elif kind == "class" and (m := FIELD_RE.match(line)):
            entry: dict[str, Any] = {
                "name": m.group(2),
                "type": m.group(1),
                "metadata": pending,
            }
            if m.group(3) is not None:
                value, ok = parse_default(m.group(3))
                entry["default"] = value
                if not ok:
                    entry["default_unparsed"] = True
                    stats["defaults_unparsed"] += 1
            decl["fields"].append(entry)
            pending = {}
            continue
        elif kind == "enum" and (m := MEMBER_RE.match(line)):
            decl["members"].append(
                {"name": m.group(1), "value": int(m.group(2)), "metadata": pending}
            )
            pending = {}
            continue
        unclassified.add(where, line)
    if decl is None:
        unclassified.add(where, "<no declaration>")
        return None
    if pending:
        decl["trailing_metadata"] = pending
        stats["trailing_metadata"] += 1
    return kind, name, decl


def module_stats(classes: dict[str, Any], enums: dict[str, Any]) -> dict[str, Any]:
    fields = [f for c in classes.values() for f in c["fields"]]
    members = [m for e in enums.values() for m in e["members"]]

    def share(items: list[dict[str, Any]], pred: Any) -> float:
        return (
            round(100 * sum(1 for x in items if pred(x)) / len(items), 1)
            if items
            else 0.0
        )

    class_keys: Counter[str] = Counter(
        k for c in classes.values() for k in c["metadata"]
    )
    field_keys: Counter[str] = Counter(k for f in fields for k in f["metadata"])
    enum_keys: Counter[str] = Counter(k for m in members for k in m["metadata"])
    return {
        "classes": len(classes),
        "fields": len(fields),
        "enums": len(enums),
        "enum_members": len(members),
        "pct_fields_friendly_name": share(
            fields, lambda f: "MPropertyFriendlyName" in f["metadata"]
        ),
        "pct_fields_description": share(
            fields, lambda f: "MPropertyDescription" in f["metadata"]
        ),
        "pct_fields_default": share(fields, lambda f: "default" in f),
        "pct_fields_any_metadata": share(fields, lambda f: bool(f["metadata"])),
        "pct_classes_friendly_name": share(
            list(classes.values()), lambda c: "MPropertyFriendlyName" in c["metadata"]
        ),
        "pct_enum_members_friendly_name": share(
            members, lambda m: "MPropertyFriendlyName" in m["metadata"]
        ),
        "class_metadata_keys": dict(class_keys.most_common()),
        "field_metadata_keys": dict(field_keys.most_common()),
        "enum_member_metadata_keys": dict(enum_keys.most_common()),
    }


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    ap.add_argument("schemas_dir", type=Path)
    ap.add_argument("out_dir", type=Path)
    ap.add_argument("--build")
    ap.add_argument("--sha")
    args = ap.parse_args(argv)

    modules = sorted(p for p in args.schemas_dir.iterdir() if p.is_dir())
    if not modules:
        print(f"no module directories under {args.schemas_dir}", file=sys.stderr)
        return 1
    args.out_dir.mkdir(parents=True, exist_ok=True)
    unclassified = Unclassified()
    stats: Counter[str] = Counter()
    index: dict[str, Any] = {"build": args.build, "sha": args.sha, "modules": {}}
    for module in modules:
        classes: dict[str, Any] = {}
        enums: dict[str, Any] = {}
        for path in sorted(module.glob("*.h")):
            parsed = parse_file(path, unclassified, stats)
            if parsed is None:
                continue
            kind, name, decl = parsed
            target = classes if kind == "class" else enums
            if name in target:
                stats["duplicate_names"] += 1
            target[name] = decl
        doc = {
            "module": module.name,
            "build": args.build,
            "sha": args.sha,
            "classes": classes,
            "enums": enums,
        }
        (args.out_dir / f"{module.name}.json").write_text(
            json.dumps(doc, indent=1, ensure_ascii=False) + "\n", encoding="utf-8"
        )
        index["modules"][module.name] = module_stats(classes, enums)

    totals: Counter[str] = Counter()
    for s in index["modules"].values():
        for key in ("classes", "fields", "enums", "enum_members"):
            totals[key] += s[key]
    index["totals"] = dict(totals)
    index["parser"] = {
        **dict(stats),
        "unclassified_lines": unclassified.count,
        "unclassified_samples": unclassified.samples,
    }
    (args.out_dir / "index.json").write_text(
        json.dumps(index, indent=1, ensure_ascii=False) + "\n", encoding="utf-8"
    )
    print(
        f"{len(modules)} modules, {totals['classes']} classes, {totals['fields']} fields, {totals['enums']} enums; unclassified lines: {unclassified.count}"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
