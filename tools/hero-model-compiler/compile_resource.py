#!/usr/bin/env python3
"""Compile a single Source 2 source file (.vpcf / .vmat / ...) to its compiled
form via Valve's resourcecompiler under Proton, reusing the CSDK/Proton setup
from build_hero_model.py.

Stages <source> at content/citadel_addons/<addon>/<content_rel>, runs RC, and
reports the compiled output under game/citadel_addons/<addon>/<content_rel>_c.

Usage:
  compile_resource.py <source> <content_rel> [--addon NAME]
  e.g. compile_resource.py heart.vpcf particles/abilities/wraith/wraith_card_trick_heart.vpcf
"""
from __future__ import annotations

import argparse
import shutil
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import sdk_compile


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("source", type=Path)
    ap.add_argument("content_rel")
    ap.add_argument("--addon", default="shadow_wraith_cards")
    sdk_compile.add_arguments(ap, hero=True)
    args = ap.parse_args()

    sdk_compile.validate_addon(args.addon)
    relative = sdk_compile.relative_path(args.content_rel)
    csdk = args.csdk_root.expanduser().resolve()
    content_addon = csdk / "content" / "citadel_addons" / args.addon
    game_addon = csdk / "game" / "citadel_addons" / args.addon
    sdk_compile.check_staging(content_addon)
    sdk_compile.check_staging(game_addon)
    sdk_compile.require_ready(args)

    dest = content_addon / relative
    dest.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy(args.source.resolve(), dest)
    print(f"staged {args.source} -> {dest}")

    report = sdk_compile.compile_assets(args, [dest])
    for compiled in map(Path, report["compiled_paths"]):
        print(f"COMPILED OK: {compiled} ({compiled.stat().st_size} bytes)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
