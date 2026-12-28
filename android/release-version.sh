#!/usr/bin/env bash
# Prints "versionName versionCode" for a release tag. Usage: release-version.sh <tag> [every v* tag]
# The code is major*1000000 + minor*1000 + patch, so it grows with the version. A tag that is not
# above every other release tag is refused.
set -euo pipefail

code() { # prints the code of a vX.Y.Z tag, or fails
  local n='(0|[1-9][0-9]{0,2})'
  [[ $1 =~ ^v(0|[1-9][0-9]{0,3})\.$n\.$n$ ]] || return 1
  [ "${BASH_REMATCH[1]}" -lt 2100 ] || return 1 # Android's highest versionCode is 2100000000
  echo $((BASH_REMATCH[1] * 1000000 + BASH_REMATCH[2] * 1000 + BASH_REMATCH[3]))
}

tag="$1"
shift
mine="$(code "$tag")" || { echo "::error::$tag is not a vX.Y.Z release tag" >&2; exit 1; }
for other in "$@"; do
  theirs="$(code "$other")" || continue
  [ "$theirs" -le "$mine" ] || { echo "::error::$tag is older than $other" >&2; exit 1; }
done
echo "${tag#v} $mine"
