#!/usr/bin/env bash
# Put a model build into the stage's preview pak (merged over the preview pak's
# baseline) and restart the tools engine on a local map. Loose files under
# citadel/preview lose to the paks, so the build goes into preview/pak01_dir.vpk.
#   preview_model.sh <baseline_dir.vpk> <build_dir.vpk>
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
STAGE=${CSDK_NATIVE_ROOT:-/mnt/storage/csdk-native}
pak="$STAGE/game/citadel/preview/pak01_dir.vpk"
pids=$(pgrep -f "csdk-native\\\\game\\\\bin\\\\win64\\\\deadlock.exe" || true)
if [ -n "$pids" ]; then
  timeout 20 python3 "$here/vconsole.py" --wait 1 quit > /dev/null 2>&1 || true
  for _ in $(seq 1 30); do pgrep -f "csdk-native\\\\game\\\\bin\\\\win64\\\\deadlock.exe" > /dev/null || break; sleep 1; done
fi
tmp="$(dirname "$pak")/.preview_tmp_dir.vpk"
"$repo/target/release/vpkmerge" "$tmp" "$1" "$2" > /dev/null
mv "$tmp" "$pak"
echo "preview pak: $(sha256sum "$pak" | cut -c1-8)"
