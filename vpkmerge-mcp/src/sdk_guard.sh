#!/bin/bash
set -eu
{
    IFS= read -r -d '' proton
    IFS= read -r -d '' game
} < "$0.paths"
"$proton" "$@"

# Reject symlinks in any parent as well as the addon directory itself.
if [[ $(cd -P -- "$game" && pwd -P) != "$game" ]]; then
    echo "symlink destination or source: $game" >&2
    exit 1
fi
# Do not follow symlinks. Check dependencies as well as selected outputs.
problem=$(find -P "$game" -mindepth 1 \
    \( -type l -printf 'file tree contains a symlink: %p' -quit \) -o \
    \( -name '*[\\:]*' -o -name $'*[\n\r]*' \) -printf 'unsafe source filename: %p' -quit)
if [[ -n $problem ]]; then
    echo "$problem" >&2
    exit 1
fi
