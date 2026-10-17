#!/usr/bin/env bash
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
STAGE=/mnt/storage/csdk-native-wf
export CSDK_ROOT="$STAGE" CSDK_NATIVE_ROOT="$STAGE"
export RC_COMPAT_DATA_PATH=/mnt/storage/proton-csdk-wf
export STEAM_COMPAT_DATA_PATH=/mnt/storage/proton-csdk-wf
logs=${1:-$HERE/evidence/$(date +%Y%m%d-%H%M%S)}
mkdir -p "$logs"
logs=$(realpath "$logs")
exec 9</mnt/storage/.csdk-wf-rc.lock
flock -x 9
content="$STAGE/content/citadel_addons/s2_dmx/models/clothprobe"
mkdir -p "$content"
for name in proxy.dmx clothprobe.vmdl; do
  rm -f "$content/$name"
  cp "$HERE/models/clothprobe/$name" "$content/$name"
done
status=0
timeout 900 env RC_CLEAN=1 RC_LOG="$logs/rc.log" \
  WINEDEBUG="${WINEDEBUG:-+process,+loaddll,err+module,fixme-all}" \
  "$HERE/../../rc.sh" s2_dmx "$content/clothprobe.vmdl" \
  >"$logs/stdout" 2>"$logs/stderr" || status=$?
printf '%s\n' "$status" > "$logs/status"
exit "$status"
