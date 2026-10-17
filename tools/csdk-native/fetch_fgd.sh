#!/usr/bin/env bash
# Refresh fgd/server.fgd (DumpSource2's dump of Deadlock's server entity classes,
# committed per game build by GameTracking-Deadlock) and rewrite fgd/SOURCES.
#   fetch_fgd.sh [SHA]    default: the latest commit that touched server.fgd
set -euo pipefail

REPO=SteamTracking/GameTracking-Deadlock
FILE=DumpSource2/entities/server.fgd
CORE=$(realpath -ms "${TOOLS_BIN:-/mnt/storage/cs2-tools/game/bin/win64}/../../core")
HERE=$(cd "$(dirname "$0")" && pwd)
OUT="$HERE/fgd"

mkdir -p "$OUT"
# Same filesystem as $OUT, so the final mv is a rename.
tmp=$(mktemp -d -p "$OUT" .fetch.XXXXXX)
trap 'rm -rf "$tmp"' EXIT

if [ $# -gt 0 ]; then q="commits/$1"; else q="commits?path=$FILE&per_page=1"; fi
curl -fsSL -H 'Accept: application/vnd.github+json' -o "$tmp/commit.json" "https://api.github.com/repos/$REPO/$q"
pick='if type == "array" then .[0] else . end'
sha=$(jq -r "$pick | .sha // empty" "$tmp/commit.json")
[[ $sha =~ ^[0-9a-f]{40}$ ]] || { echo "no commit found for $FILE${1:+ at $1}" >&2; exit 1; }
date=$(jq -r "$pick | .commit.committer.date" "$tmp/commit.json")
build=$(jq -r "$pick | .commit.message | split(\"\n\")[0] | split(\" | \")[0]" "$tmp/commit.json")

curl -fsSL -o "$tmp/server.fgd" "https://raw.githubusercontent.com/$REPO/$sha/$FILE"
[ "$(head -c 12 "$tmp/server.fgd")" = "// Dumped by" ] || { echo "$FILE at $sha is not a DumpSource2 dump" >&2; exit 1; }

classes() { # FILE...: "<file index>\t<file>\t<class>" per @...Class; headers can span lines
  awk '
    FNR == 1 { idx++ }
    /^[ \t]*@[A-Za-z]+Class/ { pending = 1; depth = 0 }
    pending {
      line = $0
      gsub(/"[^"]*"/, "", line)
      for (i = 1; i <= length(line); i++) {
        c = substr(line, i, 1)
        if (c == "{" || c == "(") depth++
        else if (c == "}" || c == ")") depth--
        else if (c == "=" && !depth && match(substr(line, i + 1), /^[ \t]*[A-Za-z_][A-Za-z0-9_]*/)) {
          name = substr(line, i + 1, RLENGTH)
          gsub(/[ \t]/, "", name)
          print idx "\t" FILENAME "\t" name
          pending = 0
          break
        }
      }
    }' "$@"
}

shared() {
  if ! compgen -G "$CORE/*.fgd" > /dev/null; then
    echo "  donor core FGDs not found at $CORE (set TOOLS_BIN and rerun)"
    return
  fi
  classes "$tmp/server.fgd" | cut -f3 > "$tmp/server.classes"
  classes "$CORE"/*.fgd "$OUT/models_gamedata.fgd" "$OUT/postprocessing.fgd" \
    | awk -F'\t' 'NR == FNR { s[tolower($1)]; next } tolower($3) in s' "$tmp/server.classes" - \
    | sort -t$'\t' -k1,1n -k3,3f \
    | awk -F'\t' -v core="$CORE/" -v out="$OUT/" '
        $2 != f {
          if (f != "") printf "%s (%d)\n %s\n", label, n, names
          f = $2; n = 0; names = ""
          label = index(f, core) == 1 ? "core/" substr(f, length(core) + 1) : "citadel/" substr(f, length(out) + 1)
        }
        { n++; names = names " " $3 }
        END { if (f != "") printf "%s (%d)\n %s\n", label, n, names }' \
    | fmt -w 98 | sed 's/^/  /'
}

{
  cat <<EOF
Provenance for tools/csdk-native/fgd/. Every *.fgd here is staged to
<stage>/game/citadel/. Written by ../fetch_fgd.sh: rerun it instead of editing.

server.fgd
  Deadlock's server entity classes as dumped by DumpSource2
  (https://github.com/ValveResourceFormat/DumpSource2), committed per game build to
  https://github.com/$REPO at $FILE.
  commit:      $sha
  commit date: $date
  build:       $build (first field of the commit subject)
  fetched:     $(date -u +%Y-%m-%dT%H:%M:%SZ)
  classes:     $(classes "$tmp/server.fgd" | wc -l)
  $(cd "$tmp" && sha256sum server.fgd)

models_gamedata.fgd, postprocessing.fgd
  Byte-identical (CRLF) copies of CSDK 12's ~/csdk12/Reduced_CSDK_12/game/citadel/
  files, the same bytes the live stage had hand-placed in
  /mnt/storage/csdk-native/game/citadel/. Not fetched: copy again by hand if they change.
$(cd "$OUT" && sha256sum models_gamedata.fgd postprocessing.fgd | sed 's/^/  /')

citadel.fgd
  The live stage's hand-placed 5-line stub: includes base, lights, lights2,
  markup_volumes and postprocessing (stage.sh supplies the core FGDs from the CS2
  donor), not server.fgd. Takes the place of CSDK 12's own 114 KB citadel.fgd.
  server.fgd is staged to <stage>/game/citadel/ for reference only: with
  @include "server.fgd" in citadel.fgd, RC fails with "Failed to load FGD file
  'citadel.fgd'", which fits the tool FGD loader's duplicate-class error
  ("Use @OverrideClass to add keys to an existing class").

Classes server.fgd shares with other FGDs
  Compared case-insensitively against the donor core FGDs in $CORE
  (staged to <stage>/game/core/) and the CSDK 12 copies above. citadel.fgd loads base,
  lights (which includes lights_base), lights2, markup_volumes and postprocessing, so
  including server.fgd defines the classes listed under those files twice. Using
  server.fgd needs a filtered copy that drops those classes or turns them into
  @OverrideClass; this list is the input for that filter. Every entity class in
  server.fgd is @PointClass (the rest are @BaseClass, none @SolidClass), so its brush
  entities (trigger_*, func_*) would show up as point entities in Hammer.

EOF
  shared
} > "$tmp/SOURCES"

mv "$tmp/server.fgd" "$OUT/server.fgd"
mv "$tmp/SOURCES" "$OUT/SOURCES"
