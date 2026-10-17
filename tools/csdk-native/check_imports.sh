#!/usr/bin/env bash
# For each donor tool DLL, list imports the current retail game DLLs no longer export.
#   check_imports.sh [-v] DLL...    (names relative to $TOOLS_BIN, e.g. exportsystem.dll tools/hammer.dll)
set -euo pipefail

RETAIL=${DEADLOCK_GAME_DIR:-/mnt/storage/SteamLibrary/steamapps/common/Deadlock/game}/bin/win64
TOOLS=${TOOLS_BIN:-/mnt/storage/cs2-tools/game/bin/win64}
verbose=0
[ "${1:-}" = -v ] && { verbose=1; shift; }
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

exports() {
  local f="$tmp/exp_$(basename "$1")"
  [ -f "$f" ] || objdump -p "$1" | sed -n '/\[Ordinal\/Name Pointer\] Table/,/^$/p' | awk 'NR>1{print $NF}' | sort -u > "$f"
  echo "$f"
}

for dll in "$@"; do
  src="$TOOLS/$dll"
  objdump -p "$src" | awk '/DLL Name:/{d=$3; next} d && /^\t[0-9a-f]+ +<none> +[0-9a-f]+ +/{print d"\t"$4}' > "$tmp/imp"
  line="$dll:"
  for dep in $(cut -f1 "$tmp/imp" | sort -u); do
    r=$(find "$RETAIL" -maxdepth 1 -iname "$dep" | head -1)
    if [ -z "$r" ]; then
      [ -f "$TOOLS/$dep" ] && line+=" [$dep: not in retail, donor has it]"
      continue
    fi
    grep -i "^$dep	" "$tmp/imp" | cut -f2 | sort -u | comm -23 - "$(exports "$r")" > "$tmp/miss"
    n=$(wc -l < "$tmp/miss")
    if [ "$n" -gt 0 ]; then
      line+=" $dep:$n"
      [ $verbose = 1 ] && sed "s/^/      $dep  /" "$tmp/miss" >> "$tmp/detail"
    fi
  done
  echo "$line"
  [ -f "$tmp/detail" ] && { cat "$tmp/detail"; rm "$tmp/detail"; }
done
