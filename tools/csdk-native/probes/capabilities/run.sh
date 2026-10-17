#!/usr/bin/env bash
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../../../.." && pwd)
export CSDK_ROOT=/mnt/storage/csdk-native-wf
export CSDK_NATIVE_ROOT="$CSDK_ROOT"
export RC_COMPAT_DATA_PATH=/mnt/storage/proton-csdk-wf
export STEAM_COMPAT_DATA_PATH="$RC_COMPAT_DATA_PATH"
CLI=${VPKMERGE_BIN:-$REPO/target/debug/vpkmerge}
logs=${1:-$HERE/evidence/$(date +%Y%m%d-%H%M%S)}
mkdir -p "$logs"
logs=$(realpath "$logs")
export PROTON_LOG=1
export PROTON_LOG_DIR="$logs"
shift "$(( $# > 0 ? 1 : 0 ))"
if (( $# == 0 )); then
  set -- particles/vanilla.vpcf models/control.vmdl models/animgraph.vmdl models/nmskeleton.vmdl models/keep_bones.vmdl models/attachment.vmdl
fi
exec 9</mnt/storage/.csdk-wf-rc.lock
flock -x 9
addon=s2_capabilities
content="$CSDK_ROOT/content/citadel_addons/$addon"
mkdir -p "$content"
cp -r --remove-destination "$HERE/sources/." "$content/"
result=0
for relative in "$@"; do
  case "$relative" in
    particles/vanilla.vpcf|models/control.vmdl|models/animgraph.vmdl|models/nmskeleton.vmdl|models/keep_bones.vmdl|models/attachment.vmdl) ;;
    *) printf 'Unknown probe: %s\n' "$relative" >&2; exit 2 ;;
  esac
  name=$(basename "$relative")
  status=0
  timeout 900 "$CLI" sdk rc "$addon" "$content/$relative" \
    --csdk-root "$CSDK_ROOT" --proton-prefix "$RC_COMPAT_DATA_PATH" \
    --clean --json --log "$logs/$name.rc.log" \
    >"$logs/$name.report.json" 2>"$logs/$name.stderr" || status=$?
  printf '%s\n' "$status" >"$logs/$name.status"
  if [[ -f "$logs/steam-1422450.log" ]]; then
    mv "$logs/steam-1422450.log" "$logs/$name.proton.log"
  fi
  if (( status != 0 )); then result=1; fi
done
if (( result == 0 )) && (( $# == 6 )); then
  python3 "$HERE/check_outputs.py" "$logs"
fi
exit "$result"
