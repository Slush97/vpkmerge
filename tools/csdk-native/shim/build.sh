#!/usr/bin/env bash
# Build tshim.dll (tier0 proxy) and copies of the donor tool DLLs that import
# it instead of tier0.dll. Symbols retail tier0 still exports are forwarded,
# IMPL symbols are implemented in tshim.c, anything else is left unbound so Wine
# names it if a code path ever calls it.
# Needs clang-cl, lld-link, llvm-dlltool, objdump. Output: ../build/
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
OUT="$HERE/../build"
TOOLS=${TOOLS_BIN:-/mnt/storage/cs2-tools/game/bin/win64}
RETAIL=${DEADLOCK_GAME_DIR:-/mnt/storage/SteamLibrary/steamapps/common/Deadlock/game}/bin/win64
rm -rf "$OUT"
mkdir -p "$OUT/bin"

declare -A IMPL=(
  ['??0CThreadMutex@@QEAA@PEBD@Z']=shim_mutex_ctor
  ['??1CThreadMutex@@QEAA@XZ']=shim_mutex_dtor
  ['??_FCThreadMutex@@QEAAXXZ']=shim_mutex_default_ctor
  ['?Lock@CThreadMutex@@QEAAXPEBDH@Z']=shim_mutex_lock
  ['?TryLock@CThreadMutex@@QEAA_NPEBDH@Z']=shim_mutex_trylock
  ['?Unlock@CThreadMutex@@QEAAXPEBDH@Z']=shim_mutex_unlock
  ['?LoadKV3FromFile@@YA_NPEAVCKeyValues3Context@@PEAVCUtlString@@PEBD2AEBUKV3ID_t@@I@Z']=shim_load_kv3_from_file
  ['g_bUpdateStringTokenDatabase']=DATA
)

tier0_imports() {
  objdump -p "$1" | awk '/DLL Name:/{d=tolower($3); next} d=="tier0.dll" && /^\t[0-9a-f]+ +<none> +[0-9a-f]+ +/{print $4}'
}

objdump -p "$RETAIL/tier0.dll" | sed -n '/\[Ordinal\/Name Pointer\] Table/,/^$/p' | awk 'NR>1{print $NF}' | sort -u > "$OUT/retail_tier0.txt"

# Tool-layer DLLs: in the donor, absent from retail, and importing something retail tier0 lacks.
patch=()
while read -r rel; do
  [ -e "$RETAIL/$(basename "$rel")" ] && continue
  tier0_imports "$TOOLS/$rel" | sort -u > "$OUT/imp"
  [ -s "$OUT/imp" ] || continue
  comm -23 "$OUT/imp" "$OUT/retail_tier0.txt" | grep -q . && patch+=("$rel")
done < <(cd "$TOOLS" && find . -name '*.dll' -printf '%P\n' | sort)

for rel in "${patch[@]}"; do tier0_imports "$TOOLS/$rel"; done | sort -u > "$OUT/union.txt"

missing=()
{
  echo "LIBRARY tshim.dll"
  echo "EXPORTS"
  while read -r sym; do
    impl=${IMPL[$sym]:-}
    if grep -qxF -- "$sym" "$OUT/retail_tier0.txt"; then echo "  $sym=tier0.$sym"
    elif [ "$impl" = DATA ]; then echo "  $sym DATA"
    elif [ -n "$impl" ]; then echo "  $sym=$impl"
    else missing+=("$sym")
    fi
  done < "$OUT/union.txt"
} > "$OUT/tshim.def"
printf '%s\n' "${missing[@]}" > "$OUT/unimplemented.txt"

{
  printf 'LIBRARY KERNEL32.dll\nEXPORTS\n'
  printf '  %s\n' InitializeCriticalSectionAndSpinCount EnterCriticalSection LeaveCriticalSection \
    TryEnterCriticalSection DeleteCriticalSection GetCurrentThreadId OutputDebugStringA
} > "$OUT/kernel32.def"
llvm-dlltool -m i386:x86-64 -d "$OUT/kernel32.def" -l "$OUT/kernel32.lib"

dll() { # name: build shim/<name>.c with $OUT/<name>.def into bin/<name>.dll
  clang-cl --target=x86_64-pc-windows-msvc /c /O2 /GS- /Zl /Fo"$OUT/$1.obj" "$HERE/$1.c"
  lld-link /dll /noentry /nodefaultlib /machine:x64 /def:"$OUT/$1.def" \
    /out:"$OUT/bin/$1.dll" "$OUT/$1.obj" "$OUT/kernel32.lib"
}
if [ ${#patch[@]} -gt 0 ]; then
  dll tshim
  for rel in "${patch[@]}"; do
    mkdir -p "$OUT/bin/$(dirname "$rel")"
    python3 "$HERE/patch_import.py" "$TOOLS/$rel" "$OUT/bin/$rel" tier0.dll tshim.dll
  done
  echo "tshim: $(grep -c '=tier0\.' "$OUT/tshim.def") forwarded, ${#IMPL[@]} implemented, ${#missing[@]} unimplemented (build/unimplemented.txt)"
fi
echo "patched ${#patch[@]} tool DLLs"

stub() { # name interface tier outdir: app-system stand-in from appsystem_stub.c
  printf 'LIBRARY %s.dll\nEXPORTS\n' "$1" > "$OUT/$1.def"
  printf '  %s\n' CreateInterface InstallSchemaBindings GetResourceManifestCount GetResourceManifests \
    BinaryProperties_GetValue=pulse_system.BinaryProperties_GetValue >> "$OUT/$1.def"
  clang-cl --target=x86_64-pc-windows-msvc /c /O2 /GS- /Zl -DSTUB_NAME="\"$1\"" \
    -DSTUB_INTERFACE="\"$2\"" -DSTUB_TIER="$3" /Fo"$OUT/$1.obj" "$HERE/appsystem_stub.c"
  mkdir -p "$4"
  lld-link /dll /noentry /nodefaultlib /machine:x64 /def:"$OUT/$1.def" \
    /out:"$4/$1.dll" "$OUT/$1.obj" "$OUT/kernel32.lib"
  echo "$1: stub ($2, tier $3)"
}

# Engine modules nobody ships. Game-side ones load from GAMEBIN (citadel/bin/win64),
# staged from build/gamebin/.
if [ ! -f "$TOOLS/smartprops.dll" ] && [ ! -f "$RETAIL/smartprops.dll" ]; then
  stub smartprops SmartPropsSystem_001 2 "$OUT/bin"
fi
if [ ! -f "$RETAIL/../../citadel/bin/win64/modtools.dll" ]; then
  stub modtools Source2ModTools001 2 "$OUT/gamebin"
fi
# The retail profile runs Deadlock's own toolframework2, which CS2's Asset Browser
# crashes against; tools mode only needs the module to exist.
stub assetbrowser AssetBrowserSystem_001 2 "$OUT/retail"
