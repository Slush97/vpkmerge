# shellcheck shell=bash
# Stage stamp: what a stage.sh tree was built from, checked against the current
# retail build before tools.sh or rc.sh use the tree. Sourced by stage.sh,
# tools.sh and rc.sh. The stamp is key=value, read with grep/cut (never sourced).
#   stamp_write STAGE RETAIL PROFILE TOOLS   writes STAGE/.stage-stamp
#   stamp_check STAGE RETAIL                 returns 1 when the stage is stale
# CSDK_SKIP_STAMP_CHECK=1 makes stamp_check warn and return 0. Stages staged
# before the stamp existed are checked through their copied citadel/steam.inf.

stamp_get() { # stamp_get FILE KEY: value of KEY= in a stamp or steam.inf
  grep -m1 "^$2=" "$1" 2>/dev/null | cut -d= -f2- | tr -d '\r'
}

stamp_write() {
  local stage=$1 retail=$2 profile=$3 tools=$4
  local inf="$retail/citadel/steam.inf" dir="$retail/citadel/pak01_dir.vpk"
  local tmp="$stage/.stage-stamp.tmp.$$" m manifests=
  for m in "$tools"/../../../.DepotDownloader/*.manifest; do
    [ -f "$m" ] && manifests+="${manifests:+ }$(basename "$m" .manifest)"
  done
  {
    echo STAMP_VERSION=1
    echo "CLIENT_VERSION=$(stamp_get "$inf" ClientVersion)"
    echo "SOURCE_REVISION=$(stamp_get "$inf" SourceRevision)"
    echo "PAK01_DIR_SIZE=$(stat -c %s "$dir")"
    echo "PAK01_DIR_MTIME=$(stat -c %Y "$dir")"
    echo "PAK01_CHUNKS=$(find "$retail/citadel" -maxdepth 1 -name 'pak01_*.vpk' | wc -l)"
    echo "PROFILE=$profile"
    echo "TOOLS_BIN=$tools"
    echo "DONOR_MANIFESTS=$manifests"
    echo "STAGED_AT=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  } > "$tmp" || { rm -f "$tmp"; return 1; }
  mv "$tmp" "$stage/.stage-stamp"
}

stamp_check() {
  local stage=$1 retail=$2 stamp="$1/.stage-stamp" inf="$2/citadel/steam.inf"
  if [ "${CSDK_SKIP_STAMP_CHECK:-0}" = 1 ]; then
    echo "warning: CSDK_SKIP_STAMP_CHECK=1, not checking $stage against retail" >&2
    return 0
  fi
  local version revision profile
  if [ -f "$stamp" ]; then
    version=$(stamp_get "$stamp" CLIENT_VERSION)
    revision=$(stamp_get "$stamp" SOURCE_REVISION)
    profile=$(stamp_get "$stamp" PROFILE)
  else
    version=$(stamp_get "$stage/game/citadel/steam.inf" ClientVersion)
    revision=$(stamp_get "$stage/game/citadel/steam.inf" SourceRevision)
    profile=retail
    [ "$stage" = /mnt/storage/csdk-tools ] && profile=editors
  fi
  local restage="restage: CSDK_NATIVE_ROOT=$stage PROFILE=$profile tools/csdk-native/stage.sh (or CSDK_SKIP_STAMP_CHECK=1 to use it anyway)"
  local rversion rrevision
  rversion=$(stamp_get "$inf" ClientVersion)
  rrevision=$(stamp_get "$inf" SourceRevision)
  if [ "$version" != "$rversion" ] || [ "$revision" != "$rrevision" ]; then
    echo "stale stage $stage: stage ${version:-?} (rev ${revision:-?}), retail ${rversion:-?} (rev ${rrevision:-?})" >&2
    echo "$restage" >&2
    return 1
  fi

  local f missing=() dangling
  for f in "$retail"/citadel/pak01_*.vpk; do
    [ -L "$stage/game/citadel/${f##*/}" ] || missing+=("${f##*/}")
  done
  dangling=$(find "$stage/game/citadel" -maxdepth 1 -name 'pak01_*.vpk' -xtype l -printf '%f ')
  if [ ${#missing[@]} -gt 0 ] || [ -n "$dangling" ]; then
    [ ${#missing[@]} -gt 0 ] && echo "stage $stage has no link for ${#missing[@]} retail pak01 chunks: ${missing[*]:0:5}" >&2
    [ -n "$dangling" ] && echo "stage $stage has dangling pak01 links: ${dangling% }" >&2
    echo "$restage" >&2
    return 1
  fi

  if [ -f "$stamp" ]; then
    local dir="$retail/citadel/pak01_dir.vpk"
    if [ "$(stamp_get "$stamp" PAK01_DIR_SIZE) $(stamp_get "$stamp" PAK01_DIR_MTIME)" != "$(stat -c '%s %Y' "$dir")" ]; then
      echo "warning: retail pak01_dir.vpk changed since $stage was staged (build $version both times)" >&2
    fi
  fi
  return 0
}
