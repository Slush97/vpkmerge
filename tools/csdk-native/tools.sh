#!/usr/bin/env bash
# Launch a stage.sh tree (default: the retail profile) in tools mode under Proton.
# Refuses a stage that stamp_check calls stale (CSDK_SKIP_STAMP_CHECK=1 overrides).
# Valve's editors only exist in the editors profile. -insecure keeps anti-cheat
# off while tool DLLs are loaded. The console accepts commands on port
# $NETCON_PORT, bound on every interface like VConsole and the game port;
# output goes to game/citadel/console.log.
# HOST=1 drops -clientonly so the engine can host a local map (map new_player_basics).
# Untested opt-ins (from static analysis of the engine DLLs, build 6793):
#   CSDK_USRLOCAL=DIR  user settings go to DIR, not Steam userdata: engine2 reads
#                      the env var USRLOCAL<mod> before asking Steam.
#   CSDK_LAN_ONLY=1    -ip 127.0.0.1 +sv_lan 1: a HOST=1 server reports 127.0.0.1
#                      and drops heartbeat, auth and non-LAN clients. It does not
#                      move the listeners off 0.0.0.0 (no argument can).
#   VCON_PORT=N        -vconport N (VConsole, default 29000).
set -euo pipefail

STAGE=${CSDK_NATIVE_ROOT:-/mnt/storage/csdk-native}
RETAIL=${DEADLOCK_GAME_DIR:-/mnt/storage/SteamLibrary/steamapps/common/Deadlock/game}
PROTON=${PROTON:-$HOME/.local/share/Steam/steamapps/common/Proton - Experimental/proton}
PREFIX=${STEAM_COMPAT_DATA_PATH:-/tmp/proton-csdk-native}
NETCON_PORT=${NETCON_PORT:-29009}
HERE=$(cd "$(dirname "$0")" && pwd)
. "$HERE/stamp.sh"
stamp_check "$STAGE" "$RETAIL" || exit 1
clientonly=-clientonly
[ "${HOST:-0}" = 1 ] && clientonly=

extra=()
if [ -n "${CSDK_USRLOCAL:-}" ]; then
  mkdir -p "$CSDK_USRLOCAL"
  # deadlock.exe hands engine2 the mod name "citadel"
  USRLOCALcitadel="Z:$(cd "$CSDK_USRLOCAL" && pwd | tr / '\\')"
  export USRLOCALcitadel
fi
[ "${CSDK_LAN_ONLY:-0}" = 1 ] && extra+=(-ip 127.0.0.1 +sv_lan 1)
[ -n "${VCON_PORT:-}" ] && extra+=(-vconport "$VCON_PORT")

# Wine only watches content subdirectories created after the engine starts
# watching, so once the asset system is up, rebuild the -addon tree (rearm_watch.py)
# or edits inside it never reach the engine. CSDK_REARM=0 skips it.
addon='' prev=''
for a in "$@"; do [ "$prev" = -addon ] && addon=$a; prev=$a; done
if [ -n "$addon" ] && [ -d "$STAGE/content/citadel_addons/$addon" ] && [ "${CSDK_REARM:-1}" = 1 ]; then
  log="$STAGE/game/citadel/console.log" start=$(date +%s)
  (
    for _ in $(seq 1 300); do
      if [ -f "$log" ] && [ "$(stat -c %Y "$log")" -ge "$start" ] && grep -aq "AssetSystem initialized" "$log"; then
        exec python3 "$HERE/rearm_watch.py" --prefix "$PREFIX/pfx" "$STAGE/content/citadel_addons/$addon"
      fi
      sleep 1
    done
  ) &
fi

B="$STAGE/game/bin/win64"
mkdir -p "$PREFIX"
cd "$B"
STEAM_COMPAT_DATA_PATH="$PREFIX" \
STEAM_COMPAT_CLIENT_INSTALL_PATH="$HOME/.local/share/Steam" \
SteamAppId=1422450 SteamGameId=1422450 VPROJECT=1 \
exec "$PROTON" run "Z:$(echo "$B/deadlock.exe" | tr / '\\')" \
  -tools -multiple_tools_instances -allowmultiple -insecure $clientonly \
  -toconsole -condebug -conclearlog -netconport "$NETCON_PORT" \
  -danger_mode_ignore_schema_mismatches "${extra[@]}" "$@"
