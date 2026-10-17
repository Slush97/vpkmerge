#!/usr/bin/env python3
"""Inspect donor PE imports without executing Windows programs."""

import hashlib
import json
import re
import subprocess
from functools import cache
from pathlib import Path

ROOTS = {
    "retail": Path("/mnt/storage/SteamLibrary/steamapps/common/Deadlock/game/bin/win64"),
    "cs2": Path("/mnt/storage/cs2-tools/game/bin/win64"),
    "csdk12": Path.home() / "csdk12/Reduced_CSDK_12/game/bin_tools/win64",
    "stage": Path("/mnt/storage/csdk-native-wf/game/bin/win64"),
}


def pe(path: Path) -> str:
    return subprocess.check_output(["objdump", "-p", str(path)], text=True)


@cache
def exports(path: Path) -> set[str]:
    text = pe(path).split("[Ordinal/Name Pointer] Table")[-1]
    return {line.split()[-1] for line in text.split("\n\n", 1)[0].splitlines() if re.match(r"\s*\[\s*\d+\]", line)}


def inspect(path: Path) -> dict:
    text = pe(path)
    imports: dict[str, list[str]] = {}
    current = None
    for line in text.splitlines():
        if match := re.search(r"DLL Name: (\S+)", line):
            current = match[1]
            imports[current] = []
        elif current and (match := re.match(r"\s+[0-9a-f]+\s+<none>\s+[0-9a-f]+\s+(\S+)", line)):
            imports[current].append(match[1])
    missing = {}
    for donor, root in ROOTS.items():
        missing[donor] = {}
        for name, symbols in imports.items():
            target = root / name.lower()
            if target.exists():
                missing[donor][name] = sorted(set(symbols) - exports(target))
    return {
        "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
        "delay_import_directory": next(line.strip() for line in text.splitlines() if "Delay Import Directory" in line),
        "imports": imports,
        "missing_exports_in_available_donors": missing,
    }


def main() -> None:
    report = {}
    for donor, root in ROOTS.items():
        report[donor] = {
            name: inspect(root / name) if (root / name).exists() else None
            for name in ("dmxconvert.exe", "modeldoc_utils.dll", "resourcecompiler.dll")
        }
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
