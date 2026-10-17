#!/usr/bin/env bash
# Stage a tools tree that runs the retail Deadlock engine with a tool layer from
# TOOLS_BIN (CS2 depots by default, or CSDK 12's bin_tools/win64) on top.
#   PROFILE=retail (default, /mnt/storage/csdk-native): all retail runtime DLLs plus
#     only the tool DLLs retail lacks, and a stub Asset Browser. Runs Deadlock's own
#     resourcecompiler, and the engine itself in tools mode (console port, no
#     editors).
#   PROFILE=editors (/mnt/storage/csdk-tools): CSDK 12's split for Valve's editors.
#     Every DLL in TOOLS_BIN replaces retail's (CS2 runtime + tools) except
#     KEEP_RETAIL, so Deadlock's engine2, tier0, render/material/scene/Panorama
#     systems and particles stay. Not working yet: CS2's assetpreview calls
#     SceneSystem_002 slot 67, a different method in Deadlock's scenesystem.
# Read-only game files are symlinked so the tree follows Steam updates; anything
# written is a real copy, and targets are unlinked before copying, so nothing
# writes through into the retail install. The last step writes .stage-stamp
# (stamp.sh), which tools.sh and rc.sh check against the retail build.
set -euo pipefail

PROFILE=${PROFILE:-retail}
case "$PROFILE" in
  retail) default_stage=/mnt/storage/csdk-native ;;
  editors) default_stage=/mnt/storage/csdk-tools ;;
  *) echo "PROFILE must be retail or editors" >&2; exit 1 ;;
esac
RETAIL=${DEADLOCK_GAME_DIR:-/mnt/storage/SteamLibrary/steamapps/common/Deadlock/game}
TOOLS=${TOOLS_BIN:-/mnt/storage/cs2-tools/game/bin/win64}
STAGE=${CSDK_NATIVE_ROOT:-$default_stage}
HERE=$(cd "$(dirname "$0")" && pwd)
. "$HERE/stamp.sh"

[ -f "$RETAIL/bin/win64/resourcecompiler.dll" ] || { echo "no retail game at $RETAIL" >&2; exit 1; }
[ -f "$TOOLS/resourcecompiler.exe" ] || { echo "no tool layer at $TOOLS" >&2; exit 1; }
[ -d "$HERE/build/bin" ] || { echo "run shim/build.sh first" >&2; exit 1; }

# An engine or RC running from this stage has game/bin open, which is deleted
# below. Wine and Proton keep the Windows exe path on their command lines.
if [ "${CSDK_FORCE_RESTAGE:-0}" != 1 ]; then
  winbin="Z:$(echo "$STAGE/game/bin/win64/" | tr / '\\')"
  busy=0
  while read -r pid args; do
    if [ "$pid" != $$ ] && [[ "${args,,}" == *"${winbin,,}"* ]]; then
      echo "pid $pid runs from $STAGE: ${args:0:160}" >&2
      busy=1
    fi
  done < <(ps -eww -o pid=,args=)
  [ "$busy" = 0 ] || { echo "stop it first, or set CSDK_FORCE_RESTAGE=1" >&2; exit 1; }
fi
rm -f "$STAGE/.stage-stamp"

link_tree() { # mirror $1 into $2 as real dirs + file symlinks
  mkdir -p "$2"
  cp -as --remove-destination "$1/." "$2/"
}

put() { # copy $1 to $2, replacing (never writing through) whatever is there
  mkdir -p "$(dirname "$2")"
  rm -f "$2"
  cp "$1" "$2"
}

put_tree() { # put every file under $1 into $2
  (cd "$1" && find . -type f -printf '%P\n') | while read -r rel; do put "$1/$rel" "$2/$rel"; done
}
mkdir -p "$STAGE/game" "$STAGE/content/citadel_addons" "$STAGE/game/citadel_addons"

# Engine binaries: retail, linked (minus the crash dumps retail accumulates).
rm -rf "$STAGE/game/bin"
link_tree "$RETAIL/bin" "$STAGE/game/bin"
find "$STAGE/game/bin" -name '*.mdmp' -type l -delete

# core: linked, except the files a tools run writes (gameinfo minus any Grimoire
# perf preset).
link_tree "$RETAIL/core" "$STAGE/game/core"
python3 "$HERE/stage_gameinfo.py" --perf-only "$RETAIL/core/gameinfo.gi" "$STAGE/game/core/gameinfo.gi"
rm -rf "$STAGE/game/core/cfg"; cp -r "$RETAIL/core/cfg" "$STAGE/game/core/cfg"

# citadel: paks, maps, game code, panorama, resource linked; config copied. Links
# to chunks retail dropped are pruned so the asset system never opens a dead one.
C="$STAGE/game/citadel"
mkdir -p "$C"
find "$C" -maxdepth 1 -name 'pak01_*.vpk' -xtype l -delete
retail_paks=0
for f in "$RETAIL"/citadel/pak01_*.vpk; do
  ln -sfn "$f" "$C/$(basename "$f")"
  retail_paks=$((retail_paks + 1))
done
echo "pak01: $(find "$C" -maxdepth 1 -name 'pak01_*.vpk' -xtype f | wc -l) linked, $retail_paks in retail"
for d in bin maps panorama resource; do link_tree "$RETAIL/citadel/$d" "$C/$d"; done
for f in gameinfo_branchspecific.gi steam.inf; do cp "$RETAIL/citadel/$f" "$C/$f"; done
rm -rf "$C/cfg"; cp -r "$RETAIL/citadel/cfg" "$C/cfg"
# Retail gameinfo minus the mod-manager search paths (Grimoire, Deadworks, addons)
# and Grimoire's perf preset, plus citadel/preview mounted ahead of everything.
# Only preview/pak01_dir.vpk overrides the paks: every vpk is searched before any
# loose dir, so loose files dropped there lose.
mkdir -p "$C/preview"
python3 "$HERE/stage_gameinfo.py" "$RETAIL/citadel/gameinfo.gi" "$C/gameinfo.gi"

# Tool layer: donor DLLs (editors under tools/ included), the tool exes, then the
# tier0-shimmed copies and stubs from shim/build.sh on top.
B="$STAGE/game/bin/win64"
# Modules whose CS2 interface has drifted from what Deadlock's code calls: the
# editors profile keeps the retail copy (client.dll crashed calling
# IPulseSystem_001 slot 32 on CS2's pulse_system; CS2's resourcecompiler crashed
# in the engine's tool init).
KEEP_RETAIL=" ${KEEP_RETAIL:-pulse_system resourcecompiler} "
(cd "$TOOLS" && find . -name '*.dll' -printf '%P\n') | while read -r rel; do
  base=$(basename "$rel" .dll)
  if [ -e "$RETAIL/bin/win64/$base.dll" ]; then
    [ "$PROFILE" = retail ] && continue
    [[ "$KEEP_RETAIL" == *" $base "* ]] && continue
  fi
  put "$TOOLS/$rel" "$B/$rel"
done
for exe in resourcecompiler resourceinfo resourcecopy dmxconvert vrad3; do
  [ -f "$TOOLS/$exe.exe" ] && put "$TOOLS/$exe.exe" "$B/$exe.exe"
done
put_tree "$HERE/build/bin" "$B"
[ -d "$HERE/build/gamebin" ] && put_tree "$HERE/build/gamebin" "$C/bin/win64"
[ "$PROFILE" = retail ] && put_tree "$HERE/build/retail" "$B"
# Tool configs beside win64/ (assettypes_common.txt etc.) and the core FGDs. Not
# CS2's readonly_tools_asset_info.bin: it indexes CS2's core files, and the asset
# system then rejects Deadlock's shader packs as corrupt.
for f in "$TOOLS"/../*.txt; do put "$f" "$STAGE/game/bin/$(basename "$f")"; done
python3 "$HERE/patch_toolconfig.py" "$STAGE/game/bin/assettypes_common.txt" "$STAGE/game/bin/sdkenginetools.txt"
for f in "$TOOLS"/../../core/*.fgd; do put "$f" "$STAGE/game/core/$(basename "$f")"; done
# Deadlock's FGDs (fetch_fgd.sh) and the particle bench's map template.
for f in "$HERE"/fgd/*.fgd; do put "$f" "$C/$(basename "$f")"; done
put "$HERE/bench/volumetric_test.vmap" "$STAGE/content/citadel_addons/particle_bench/template/volumetric_test.vmap"
# Shader default inputs (materials/default/*.tga, ...): a material compile reads
# every input its shader falls back to, and retail ships only compiled copies.
# CSDK 12 is the only known source.
DEFAULTS=${CSDK_DEFAULT_MATERIALS:-$HOME/csdk12/Reduced_CSDK_12/content/citadel/materials/default}
if [ -d "$DEFAULTS" ]; then
  put_tree "$DEFAULTS" "$STAGE/content/citadel/materials/default"
else
  echo "warning: no shader default textures at $DEFAULTS, material compiles will fail (set CSDK_DEFAULT_MATERIALS)" >&2
fi

# The tools-mode asset system opens every .vpk under the Game paths and skips
# only pak* chunks, so shaders_*_000.vpk dies as a "corrupt VPK directory".
# Repack each shader pack into a single-file _dir.vpk, cached and rebuilt when
# the size or mtime of retail's _dir or _000 changes. The cache is shared with
# stages whose engine has the old pack open, so a rebuild is renamed over it,
# never written in place.
{
  VPKMERGE="$HERE/../../target/release/vpkmerge"
  [ -x "$VPKMERGE" ] || cargo build --release -q -p vpkmerge-cli --manifest-path "$HERE/../../Cargo.toml"
  CACHE=${CSDK_TOOLS_CACHE:-/mnt/storage/csdk-tools-cache}/shaders
  trap 'rm -f "$CACHE"/*/*.tmp."$$"*' EXIT
  for mod in citadel core; do
    rm -f "$STAGE/game/$mod"/shaders_*.vpk
    for src in "$RETAIL/$mod"/shaders_*_dir.vpk; do
      out="$CACHE/$mod/$(basename "$src")"
      inputs=("$src")
      [ ! -f "${src%_dir.vpk}_000.vpk" ] || inputs+=("${src%_dir.vpk}_000.vpk")
      fp=$(stat -c '%s %Y' "${inputs[@]}")
      if [ ! -f "$out" ] || [ ! -f "$out.fp" ] || [ "$(< "$out.fp")" != "$fp" ]; then
        mkdir -p "$(dirname "$out")"
        tmp="$out.tmp.$$"
        printf '{"outputs":[{"path":"%s","prefixes":[""]}]}' "$tmp" > "$tmp.plan.json"
        "$VPKMERGE" split --plan "$tmp.plan.json" "$src" > /dev/null
        rm -f "$tmp.plan.json"
        mv "$tmp" "$out"
        echo "$fp" > "$out.fp.tmp.$$"
        mv "$out.fp.tmp.$$" "$out.fp"
        echo "repacked $out"
      fi
      ln -sfn "$out" "$STAGE/game/$mod/$(basename "$src")"
    done
  done
}

stamp_write "$STAGE" "$RETAIL" "$PROFILE" "$TOOLS"
echo "staged $STAGE ($PROFILE profile, tools from $TOOLS)"
