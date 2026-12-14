# CSDK 13 workflow for Deadlock model particles

## Configure a separate SDK stage

Point a cohort in `~/.config/vpkmerge/sdk.toml` at your unpacked CSDK 13
root (containing both `content` and `game`). Adapt these example paths.

```toml
default = "csdk13"

[cohorts.csdk13]
root = "~/sdk/Reduced_CSDK_13"
steam_root = "~/.local/share/Steam"
retail_game_dir = "~/.local/share/Steam/steamapps/common/Deadlock/game"
proton = "~/.local/share/Steam/steamapps/common/Proton - Experimental/proton"
compat_data_path = "~/.cache/vpkmerge/rc-csdk13"
```

Run `vpkmerge sdk status` (MCP `sdk_status`). Check the resolved paths,
layout and diagnostics. `VPKMERGE_SDK_COHORT` selects a named cohort and
environment path overrides can change the effective configuration.
After a Steam patch, run `vpkmerge sdk sync` (MCP `sdk_sync`) to refresh
retail VPK links, then check status again. Sync applies only to CSDK 13.
Community build compatibility still needs an in-engine check.

Use a dedicated Proton prefix for compilation. Compiles sharing a prefix
serialize on `.vpkmerge-rc.lock`. Keep capture and the Steam client on
separate prefixes. With MCP `compile_assets`, give each run a fresh name,
an absolute sourceTree and relative sources. Save dependencies under that
tree. The temporary SDK addons disappear after compilation. Check the staged
compiler.log and report.json, then use `inspect_mod` on the packed VPK.

## Avoid a cloth compiler crash

For `resourcecompiler.dll+0x113079`, check every `ClothProxyMeshFile`
block in the source `.vmdl`. **Each block must have its own explicit,
nonempty `name = "cape_proxy"` field.** Give each mesh a descriptive name.
Naming only the parent element leaves the child unnamed.

## Keep an upright model readable inside a VFX dome

These starting values come from Paradox's Pulse Grenade. Walk the child
systems to find the model renderer and its initializers before tuning.

- **Wrong material.** Vanilla `m_hOverrideMaterial` takes precedence over
  the model's custom `.vmat`. Remove the override or replace it with the
  intended material before adjusting the shader.
- **Flipping or tumbling.** Narrow random roll (`m_nOutputField = 4`,
  often 0–360°) to a slight cant. Neutralize the [180, 0, 0] flip in
  `C_INIT_RemapTransformOrientationToRotations`. Use yaw spin to keep an
  architectural model upright.
- **Screen-door stipple.** On `pbr.vfx` models, an early drop in the
  `.vpcf` alpha spline (`m_nOutputField = 7`) can cause visible dithering.
  Keep `y = 1.0` through peak visibility and dissolve near the end.
- **Buried base.** A ground effect resting at `z = 0` can clip the bottom
  of the mesh. Try `Z_LIFT` around 2.2–2.4 model units and check the pivot.
- **Blown highlights.** Try `g_flSelfIllumScale1` around 1.4–1.6. Judge
  bloom with the additive dome active at full brightness.

## CSDK 13 compile checks

The smoke tests checked generated files. Verify rendering and playback in-game.

- In ModelDoc36, put remaps in a `DefaultMaterialGroup` inside
  `MaterialGroupList`. The compiler fails to allocate `MaterialRemapList`.
- Use `m_textureOutputChannelArray` in `.vtex`. The shorter
  `m_outputChannelArray` caused a reflectivity error.
- Stage `sounds/encoding.txt` alongside audio. Compile `.wav` or `.mp3`
  directly to `.vsnd_c` and reference the logical `.vsnd` path in `.vsndevts`.
- Panorama `.css` and `.vcss` both produce `.vcss_c`. Likewise `.xml` and
  `.vxml` produce `.vxml_c`. Choose one source per output.
- List images in a `panorama_image_list` manifest at
  `panorama/image_compiler.vdata` and compile that manifest. A standalone
  PNG has no compiler. The manifest also emits textures such as
  `panorama/images/listed_png.vtex_c`.

## Verify headlessly

With gamescope, PipeWire, GStreamer, Proton Experimental and FFmpeg
(including ffprobe) available, call MCP `capture_ability` with a new run name.
Before launch, `gst-inspect-1.0` checks for `nvh264enc`, then `vaapih264enc`,
then low-latency software `x264enc`. Install at least one of these encoders.
MCP allows 180 seconds per capture by default. Set `VPKMERGE_CAPTURE_TIMEOUT_SECS`
to a positive integer to change the limit.

```json
{"hero":"chrono","ability":1,"name":"pulse-v2","mods":["/absolute/pulse_dir.vpk"],"contactSheet":true}
```

Run the helper directly from the repository root.

```sh
python3 tools/ability_capture.py --hero chrono --ability 1 --mod /absolute/pulse_dir.vpk \
  --out-mp4 pulse.mp4 --out-gif pulse.gif --contact-sheet pulse.png --json
```

For MCP, set `VPKMERGE_CAPTURE_SCRIPT` to the absolute path of
`tools/ability_capture.py` in the server environment. To use the shorter
command in the examples below, optionally install a symlink on your PATH.

```sh
mkdir -p "$HOME/.local/bin"
ln -s "$PWD/tools/ability_capture.py" "$HOME/.local/bin/deadlock-capture-ability"
```

Capture defaults to `$XDG_CACHE_HOME/vpkmerge/deadlock-capture` (under
`~/.cache` when unset). Its `game`, `prefix` and `studios` directories can be
overridden with `DEADLOCK_CAPTURE_STAGE`, `DEADLOCK_CAPTURE_PREFIX` and
`DEADLOCK_CAPTURE_STUDIOS`, respectively. Choose an empty stage or one
already marked with `.vpkmerge-capture-stage` by the helper. When changing
the stage, set the studios override if your maps live elsewhere.

Repeat `--mod` to mount dependencies. For targeted abilities try
`--spawn-dummy` (MCP `spawnDummy`) and verify placement in the clip.
Capture runs sharing a stage queue on `.capture.lock`. Compare against a
vanilla run with the same camera angles. Check the six frames for landing,
peak opacity and fade, then watch the MP4 for transient flips or flicker.

### Fast hot-load iteration

Use `--hotload` on each run to keep one headless game running across captures.
The first run boots normally and mounts both available studios. Later runs
switch staged addons via VConsole2 in about 1.2 seconds, plus time for hero
setup, recording and encoding. Omit `--mod` to return to vanilla.

```sh
deadlock-capture-ability --hotload --hero chrono --mod /absolute/pulse_dir.vpk --out-mp4 pulse.mp4
deadlock-capture-ability --hotload --hero chrono --out-mp4 vanilla.mp4
deadlock-capture-ability --stop-session
```

For MCP `capture_ability`, pass `{"hero":"chrono","name":"pulse-v3","hotload":true}`
with a fresh name per run. In both interfaces, `hotloaded` is true only when
a live session was reused. A one-shot capture stops the session first.

The session shuts down after 600 idle seconds. Set `--idle-timeout SECS`
on a hot-load capture to change that interval, or use `--stop-session` with
the same `--stage` to stop immediately. Session reuse requires `pw-dump`
to verify the gamescope stream.

### Blank studio

Use `--studio gray` for a neutral skin turntable or `--studio dark` for
glowing effects. The equivalent MCP field is `"studio": "gray"` or
`"studio": "dark"`. Omit it to keep the default map. The CLI accepts
either `--studio` or `--map`.

```sh
deadlock-capture-ability --hero yamato --turntable --studio gray --mod /absolute/skin_dir.vpk --out-mp4 skin.mp4
deadlock-capture-ability --hero chrono --studio dark --pitch 24 --yaw 44 --mod /absolute/pulse_dir.vpk --out-mp4 pulse.mp4
```

Run `python3 tools/build_studios.py` from the repository root with CSDK 13,
Proton and Pillow installed. Set `PROTON` to override the builder’s Proton executable. Append `gray` or `dark` to build one preset.
The default output is `$XDG_CACHE_HOME/vpkmerge/deadlock-capture/studios`
(`~/.cache/vpkmerge/deadlock-capture/studios`). Override it with `--out-dir`
or set `DEADLOCK_CAPTURE_STUDIOS` for both build and capture. Set `CSDK_ROOT`
to your unpacked CSDK 13 directory (default `~/sdk/Reduced_CSDK_13`). The
builder locks `.vpkmerge-rc.lock` in the Proton prefix selected by
`RC_COMPAT_DATA_PATH`, then `STEAM_COMPAT_DATA_PATH`, defaulting to
`$XDG_CACHE_HOME/vpkmerge/rc-csdk13`.

Each preset needs both `studio_<preset>_dir.vpk`
and `maps/capture_studio_<preset>.vpk`. The helper looks in `studios` beside
the stage directory, or in `DEADLOCK_CAPTURE_STUDIOS` when set. User mods
retain their mount order and are listed separately from the studio in JSON.

### Hero skin turntable

Call `capture_ability` with `{"hero":"chrono","name":"skin-v1","turntable":true}`
or run `deadlock-capture-ability --turntable --hero chrono --out-mp4 skin.mp4`.
After a short walk, `citadel_camera_inspect_mode 1` sweeps 360° from the
front. Mode 2 locks a front three-quarter view for the selected ability.
For the orbit alone, add `--no-ability` (MCP `"noAbility": true`). This requires
turntable mode and returns `"ability": null`. For a cast that needs no confirmation
click, use `--no-confirm` (MCP `"noConfirm": true`).
