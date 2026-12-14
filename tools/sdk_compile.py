"""Shared argv-only bridge to the vpkmerge SDK CLI."""

from __future__ import annotations

import argparse
import json
import os
import re
import shlex
import subprocess
import sys
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[1]


def add_arguments(parser: argparse.ArgumentParser, *, hero: bool = False) -> None:
    _ = hero  # Cohort and default SDK root resolution live in `vpkmerge sdk`.
    parser.add_argument(
        "--cohort",
        default=None,
        help="Named cohort from ~/.config/vpkmerge/sdk.toml (also VPKMERGE_SDK_COHORT)",
    )
    parser.add_argument(
        "--sdk-config",
        type=Path,
        default=None,
        help="Override SDK config file path (also VPKMERGE_SDK_CONFIG)",
    )
    for flag in ("csdk-root", "proton", "proton-prefix", "steam-root", "retail-game-dir"):
        parser.add_argument(f"--{flag}", type=Path, default=None)


def cli_command() -> list[str]:
    if binary := os.environ.get("VPKMERGE_BIN"):
        return [str(Path(binary).expanduser())]
    for profile in ("debug", "release"):
        binary = REPO_ROOT / "target" / profile / "vpkmerge"
        if binary.is_file() and os.access(binary, os.X_OK):
            return [str(binary)]
    return ["cargo", "run", "--quiet", "--manifest-path", str(REPO_ROOT / "Cargo.toml"),
            "-p", "vpkmerge-cli", "--bin", "vpkmerge", "--"]


def options(args: argparse.Namespace) -> list[str]:
    result = []
    cohort = getattr(args, "cohort", None)
    if cohort is not None:
        result.extend(["--cohort", str(cohort)])
    for flag in ("sdk-config", "csdk-root", "proton", "proton-prefix", "steam-root", "retail-game-dir"):
        value = getattr(args, flag.replace("-", "_"), None)
        if value is not None:
            result.extend([f"--{flag}", str(value.expanduser().absolute())])
    return result


def invoke(arguments: list[str]) -> dict[str, Any]:
    command = [*cli_command(), "sdk", *arguments, "--json"]
    print("+ " + shlex.join(command), flush=True)
    try:
        result = subprocess.run(command, capture_output=True, text=True, check=False)
    except OSError as error:
        raise SystemExit(f"cannot run SDK CLI: {error}") from error
    if result.stderr:
        print(result.stderr, end="", file=sys.stderr)
    try:
        report = json.loads(result.stdout)
    except ValueError as error:
        raise SystemExit(f"SDK CLI returned invalid JSON (exit {result.returncode}): {result.stdout}") from error
    if not isinstance(report, dict):
        raise SystemExit("SDK CLI returned a non-object report")
    if result.returncode or report.get("exit_code", 0) or "error" in report:
        raise SystemExit(f"SDK failed (exit {result.returncode}): {json.dumps(report)}")
    return report


def require_ready(args: argparse.Namespace) -> dict[str, Any]:
    report = invoke(["status", *options(args)])
    if not report.get("ready"):
        raise SystemExit(f"SDK is not ready: {json.dumps(report)}")
    return report


def resolve_root(args: argparse.Namespace, *, require_ready_check: bool = True) -> Path:
    explicit_root = getattr(args, "csdk_root", None)
    if not require_ready_check and explicit_root is not None:
        return explicit_root.expanduser().resolve()
    report = require_ready(args) if require_ready_check else invoke(["status", *options(args)])
    config = report.get("config")
    root = config.get("root") if isinstance(config, dict) else None
    if not isinstance(root, str) or not root:
        if explicit_root is not None:
            return explicit_root.expanduser().resolve()
        raise SystemExit(f"SDK status report missing config.root: {json.dumps(report)}")
    return Path(root).expanduser().resolve()


def compile_assets(args: argparse.Namespace, sources: list[Path], *, extra_args: tuple[str, ...] = ()) -> dict[str, Any]:
    report = invoke(["rc", args.addon, *map(str, sources), *options(args),
                     *(f"--extra-arg={arg}" for arg in extra_args)])
    summary = report.get("summary")
    if (not report.get("process", {}).get("success") or not summary
            or summary.get("failed") != 0 or not report.get("compiled_paths")):
        raise SystemExit(f"SDK compile has no successful current-run outputs: {json.dumps(report)}")
    print(f"rc: {summary['compiled']} compiled, 0 failed (log: {report['log_path']})")
    return report


def validate_addon(addon: str) -> None:
    if not re.fullmatch(r"[A-Za-z0-9_.-]+", addon) or addon in {".", ".."}:
        raise SystemExit(f"addon name must be file-name safe: {addon!r}")


def relative_path(value: str) -> Path:
    path = Path(value)
    if path.is_absolute() or ".." in path.parts or not path.parts:
        raise SystemExit(f"expected an addon-relative path: {value!r}")
    return path


def check_staging(path: Path) -> None:
    for entry in (path, *path.parents):
        if entry.is_symlink():
            raise SystemExit(f"refusing symlinked staging path: {entry}")
    if path.is_dir():
        for entry in path.rglob("*"):
            if entry.is_symlink():
                raise SystemExit(f"refusing symlinked staging path: {entry}")
