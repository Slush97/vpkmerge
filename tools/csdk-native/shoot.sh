#!/usr/bin/env bash
# Boot the tools engine on its local map, get past the title screen, and take
# screenshots of the local hero.
#   [ENGINE_ARGS="-addon NAME ..."] shoot.sh <name> [count=2] [console commands run before the shots...]
# Shots land in $STAGE/game/citadel/screenshots/<name>_NNNN.png. The title screen
# only takes real keyboard input, so the engine window gets focus for one keypress
# and the previously focused window gets it back.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
STAGE=${CSDK_NATIVE_ROOT:-/mnt/storage/csdk-native}
log="$STAGE/game/citadel/console.log"
name=$1; count=${2:-2}; shift $(( $# >= 2 ? 2 : 1 ))
if ! pgrep -f "csdk-native\\\\game\\\\bin\\\\win64\\\\deadlock.exe" > /dev/null; then
  rm -f "$log"
  read -ra engine_args <<< "${ENGINE_ARGS:-}"
  (cd "$here" && HOST=1 setsid ./tools.sh -vconmax 4 "${engine_args[@]}" > /dev/null 2>&1 &)
  for _ in $(seq 1 120); do grep -q "hero_.* respawned" "$log" 2>/dev/null && break; sleep 1; done
  sleep 8
  win=$(hyprctl clients -j | jq -r '.[] | select(.class=="steam_app_1422450" and .title=="Deadlock") | .address' | head -1)
  prev=$(hyprctl activewindow -j | jq -r '.address')
  hyprctl dispatch focuswindow "address:$win" > /dev/null; sleep 0.4; wtype -k space; sleep 0.3
  [ "$prev" != "$win" ] && [ "$prev" != "null" ] && hyprctl dispatch focuswindow "address:$prev" > /dev/null
  sleep 3
fi
grep -E "Bad KV3|ERROR.*heroes_wip/artist|Failed loading resource \"models/heroes_wip/artist" "$log" | tail -3 || true
[ $# -gt 0 ] && timeout 30 python3 "$here/vconsole.py" --wait 2 "$@" > /dev/null 2>&1 || true
for i in $(seq 1 "$count"); do
  timeout 30 python3 "$here/vconsole.py" --wait 2 "png_screenshot $name" 2>&1 | grep -o 'screenshots.*png' || true
  sleep 1
done
