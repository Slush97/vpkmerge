#!/usr/bin/env bash
# Run the staged resourcecompiler under Proton.
#   rc.sh <addon> <source>...    sources are Linux paths under content/citadel_addons/<addon>
# RC writes its log to RC_LOG (default game/citadel/logs/rc_<time>_<pid>.log), never
# the engine's console.log. Prints "rc: N compiled, N failed (log: PATH)" to stderr.
# Exit 0: all compiled; 1: compile failures or RC exited non-zero; 2: no summary.
# RC_CLEAN=1 deletes each source's expected output before compiling.
set -euo pipefail

STAGE=${CSDK_NATIVE_ROOT:-/mnt/storage/csdk-native}
RETAIL=${DEADLOCK_GAME_DIR:-/mnt/storage/SteamLibrary/steamapps/common/Deadlock/game}
HERE=$(cd "$(dirname "$0")" && pwd)
. "$HERE/stamp.sh"
stamp_check "$STAGE" "$RETAIL" || exit 1

PROTON=${PROTON:-$HOME/.local/share/Steam/steamapps/common/Proton - Experimental/proton}
PREFIX=${RC_COMPAT_DATA_PATH:-${STEAM_COMPAT_DATA_PATH:-/tmp/proton-csdk-rc}}
if [ "$(realpath -m "$PREFIX")" = /tmp/proton-csdk-native ]; then
  echo "warning: $PREFIX is the tools engine's prefix; RC there hangs the launcher while the engine runs (set RC_COMPAT_DATA_PATH)" >&2
fi
LOG=$(realpath -m "${RC_LOG:-$STAGE/game/citadel/logs/rc_$(date +%Y%m%d-%H%M%S)_$$.log}")
addon=$1; shift

B="$STAGE/game/bin/win64"
content="$STAGE/content/citadel_addons/$addon"
content_real=$(realpath -m "$content")
list=$(mktemp --suffix=.txt)
trap 'rm -f "$list"' EXIT
outs=()
for f in "$@"; do
  # RC derives the output path from the source path as written, so a symlinked
  # addon dir must stay unresolved. A path that only reaches the stage through a
  # symlink outside it is resolved and put back under the addon dir.
  src=$(realpath -s "$f")
  if [[ $src != "$STAGE"/content/* ]]; then
    src=$(realpath "$f")
    [[ $src == "$content_real"/* ]] && src=$content/${src#"$content_real"/}
  fi
  if [ "${RC_CLEAN:-0}" = 1 ]; then
    [[ $src == "$content"/* ]] || { echo "RC_CLEAN: $src is outside $content" >&2; exit 1; }
    rel=${src#"$content"/}
    # RC writes lowercased output paths.
    rel=${rel,,}
    case $rel in
      *.vmap) outs+=("$STAGE/game/citadel_addons/${addon,,}/${rel%.vmap}.vpk") ;;
      *) outs+=("$STAGE/game/citadel_addons/${addon,,}/${rel}_c") ;;
    esac
  fi
  printf 'Z:%s\r\n' "$src" | tr / '\\' >> "$list"
done
if [ ${#outs[@]} -gt 0 ]; then
  n=0
  for o in "${outs[@]}"; do [ -e "$o" ] && n=$((n + 1)); rm -f "$o"; done
  echo "rc: RC_CLEAN removed $n of ${#outs[@]} outputs" >&2
fi
mkdir -p "$PREFIX" "$(dirname "$LOG")"
rm -f "$LOG"

cd "$B"
status=0
# -con_logfile takes an absolute Z: path (relative ones land under game/citadel) and
# is ignored when -consolelog is given, which would truncate console.log instead.
STEAM_COMPAT_DATA_PATH="$PREFIX" \
STEAM_COMPAT_CLIENT_INSTALL_PATH="$HOME/.local/share/Steam" \
SteamAppId=1422450 SteamGameId=1422450 VPROJECT=1 \
WINEDEBUG=${WINEDEBUG:-err+module,fixme-all} \
"$PROTON" run "Z:$(echo "$B/resourcecompiler.exe" | tr / '\\')" \
  -game citadel -addon "$addon" -fshallow -nop4 -v -consoleapp \
  -con_logfile "Z:$(echo "$LOG" | tr / '\\')" \
  -toconsole -danger_mode_ignore_schema_mismatches \
  ${RC_EXTRA:-} -filelist "Z:$(echo "$list" | tr / '\\')" || status=$?

text=$(tr -d '\r' 2>/dev/null < "$LOG") || echo "rc: resourcecompiler wrote no log" >&2
summary=$(grep -a -oE '[0-9]+ compiled, [0-9]+ failed' <<< "$text" | tail -n 1) || true
code=0
if [ -z "$summary" ]; then
  code=2
elif [ "${summary#*compiled, }" != "0 failed" ] || [ "$status" != 0 ]; then
  code=1
fi
if [ "$code" != 0 ]; then
  grep -a -E 'ERROR|Failed to' <<< "$text" | grep -v -E 'Failed loading resource|Look for "' | tail -n 20 >&2 || true
  [ "$status" != 0 ] && echo "rc: resourcecompiler exited $status" >&2
fi
echo "rc: ${summary:-no summary} (log: $LOG)" >&2
exit "$code"
