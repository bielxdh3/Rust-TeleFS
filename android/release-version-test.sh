#!/usr/bin/env bash
# Checks release-version.sh.
set -euo pipefail
script="$(dirname "$0")/release-version.sh"
is() { local want="$1" got; shift; got="$(bash "$script" "$@")" || got=rejected; [ "$got" = "$want" ] || { echo "::error::$*: got '$got', want '$want'"; exit 1; }; }

is "2.0.0 2000000" v2.0.0 v1.0.1 v2.0.0
is "2.10.3 2010003" v2.10.3 v2.9.9 v2.10.3
is rejected v2.0.0 v2.0.0 v2.0.1
is rejected v2.0.0-rc1
is rejected v2.0
is rejected 2.0.0
is rejected v02.0.0
is rejected v2.1000.0
is rejected v2.0.1000
is rejected v2100.0.0
echo "release-version.sh is fine"
