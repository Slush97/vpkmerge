# Soul Container Compiler Tool

Builds a real Source 2-compiled soul-container override VPK from a custom GLB.

This is a dev-time Linux/Proton wrapper around Valve's `resourcecompiler.exe`.
It does not try to hand-write `.vmdl_c`, `.vmat_c`, or `.vtex_c`; it generates
source content and lets the Source 2 compiler produce the compiled resources.

## Prerequisites

- Blender on `PATH`, or set `BLENDER=/path/to/blender`.
- A staged SDK, default `/mnt/storage/csdk-native`. Override with `--csdk-root`,
  then `CSDK_ROOT`, then `CSDK_NATIVE_ROOT`. Native `game/bin/win64` and legacy
  `game/bin_tools/win64` are recognized; legacy CSDK12 is unverified by this runner.
- Proton at
  `~/.local/share/Steam/steamapps/common/Proton - Experimental/proton`,
  or set `PROTON=/path/to/proton` / `--proton`.
- Steam root at `~/.local/share/Steam`, overridden by `STEAM_ROOT` / `--steam-root`.
- Prefix: `--proton-prefix`, then `RC_COMPAT_DATA_PATH`, then
  `STEAM_COMPAT_DATA_PATH`, then `/tmp/proton-csdk-rc`. Keep it separate from a
  running tools engine's prefix.
- Build `cargo build -p vpkmerge-cli`. The shared bridge uses `VPKMERGE_BIN` when
  set, else executable `target/debug/vpkmerge`, then release, then `cargo run`.

Run `target/debug/vpkmerge sdk status --json` first. Native freshness checks block
stale stages; status never restages. Compilation retains a per-run log/filelist,
checks the process, summary and fresh outputs, and stops before packing on failure.
Historical CSDK12 oracle results in [the pipeline notes](../../docs/soul-container-resourcecompiler.md)
remain historical evidence. Real execution of the migrated soul path on the retail
stage is still pending; fake-launcher tests are not retail compiler acceptance.
Equivalent host RC commands also leave the actual wrapper launch unverified.
See the [host acceptance record](../csdk-native/probes/integration/RESULTS.md).

## Build A VPK

From the repo root:

```sh
tools/soul-container-compiler/build_soul_container.py \
  /home/esoc/Downloads/piplup.glb \
  --addon piplup_probe \
  --output /tmp/piplup_resourcecompiled_soul_container_dir.vpk \
  --force
```

The pipeline is:

```text
GLB
-> Blender import, center, scale, FBX export, VMAT/PNG/VMDL source generation
-> shared vpkmerge sdk runner -> absolute resourcecompiler.exe path through Proton
-> game/citadel_addons/<addon> compiled output
-> pack_tree dir VPK
```

## Install Into A Specific Addon Slot

```sh
tools/soul-container-compiler/build_soul_container.py \
  /home/esoc/Downloads/piplup.glb \
  --addon piplup_probe \
  --output /tmp/piplup_resourcecompiled_soul_container_dir.vpk \
  --install-to /home/esoc/.steam/steam/steamapps/common/Deadlock/game/citadel/addons/pak06_dir.vpk \
  --metadata /home/esoc/.config/grimoire/mod-metadata.json \
  --force
```

When `--metadata` is passed, the tool updates only the installed VPK's SHA in
Grimoire metadata. It preserves any existing title and thumbnail for that VPK
key.

## Scale Defaults

The stock soul container's largest axis is `12.65` Source units. The Blender
stage recenters imported world-space mesh bounds at the origin and scales the
largest axis to that target after accounting for the observed `100x` FBX to
Source unit conversion:

```text
target_largest_axis = 12.65
source_units_per_blender = 100
```

Override with `--target-largest-axis` or `--source-units-per-blender` only after
checking the compiled model bounds in game or with a model inspection tool.

## Material Limits

The current Blender stage preserves material slots and base-color textures. It
does not yet map every GLB PBR channel into a Deadlock-grade material stack.
That is intentionally separate from the compiler path: the important bit is
that material names in the FBX are Source-relative VMAT paths before
`resourcecompiler.exe` runs.
