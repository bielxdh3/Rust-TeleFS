#!/usr/bin/env bash
# Checks the unsigned release APKs and reports their sizes. Usage: check-apks.sh <apk dir>
set -euo pipefail

budget=30000000 # bytes per ABI
tools="$ANDROID_HOME/build-tools/36.0.0"
readelf="$ANDROID_HOME/ndk/30.0.16248370/toolchains/llvm/prebuilt/linux-x86_64/bin/llvm-readelf"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
fail() { echo "::error::$1"; exit 1; }

summary="${GITHUB_STEP_SUMMARY:-/dev/stdout}"
{
  echo "| ABI | APK bytes | budget |"
  echo "|---|---|---|"
} >> "$summary"

for abi in armeabi-v7a arm64-v8a; do
  apk="$1/app-$abi-release-unsigned.apk"
  [ -f "$apk" ] || fail "missing $apk"
  size="$(stat -c %s "$apk")"
  echo "| $abi | $size | $budget |" >> "$summary"
  echo "$abi: $size bytes"
  unzip -lv "$apk"

  badging="$("$tools/aapt2" dump badging "$apk")"
  grep -Eq "^(sdkVersion|minSdkVersion):'29'" <<< "$badging" || fail "$abi: minSdk is not 29"
  # The app's own permissions and no other.
  permissions="$(sed -n "s/^uses-permission[^:]*: name='\([^']*\)'.*/\1/p" <<< "$badging" | sort | tr '\n' ' ')"
  [ "$permissions" = "android.permission.ACCESS_NETWORK_STATE android.permission.FOREGROUND_SERVICE android.permission.FOREGROUND_SERVICE_DATA_SYNC android.permission.INTERNET android.permission.POST_NOTIFICATIONS android.permission.RECEIVE_BOOT_COMPLETED android.permission.REQUEST_IGNORE_BATTERY_OPTIMIZATIONS android.permission.REQUEST_INSTALL_PACKAGES android.permission.USE_BIOMETRIC " ] \
    || fail "$abi: unexpected permissions: $permissions"
  if "$tools/apksigner" verify "$apk" > /dev/null 2>&1; then fail "$abi: the APK is signed"; fi

  libs="$(unzip -Z1 "$apk" 'lib/*' | sort | tr '\n' ' ')"
  # libandroidx.graphics.path.so comes with Compose.
  [ "$libs" = "lib/$abi/libandroidx.graphics.path.so lib/$abi/libjnidispatch.so lib/$abi/libtelefs_android_bridge.so " ] \
    || fail "$abi: unexpected native libraries: $libs"
  grep -qa 'uniffi/telefs_android_bridge' <(unzip -p "$apk" 'classes*.dex') \
    || fail "$abi: the bindings are not in the DEX"

  "$tools/zipalign" -c -P 16 4 "$apk" || fail "$abi: not aligned for 16 KB pages"
  unzip -q "$apk" 'lib/*' -d "$work"
  # A release library has no export of the smoke test. bridge_version shows the symbols were read.
  symbols="$("$readelf" --dyn-syms -W "$work/lib/$abi/libtelefs_android_bridge.so")"
  grep -q '_fn_func_bridge_version' <<< "$symbols" || fail "$abi: cannot read the bridge's exports"
  if grep -E '_(fn|checksum)_func_(probe_error|smoke_)' <<< "$symbols"; then
    fail "$abi: the library exports test functions"
  fi

  # 16 KB pages only exist on 64-bit devices; the libraries themselves must be linked for them.
  if [ "$abi" = arm64-v8a ]; then
    for so in "$work/lib/$abi"/*.so; do
      "$readelf" -lW "$so" | awk '$1 == "LOAD" && strtonum($NF) < 16384 { bad = 1 } END { exit bad }' \
        || fail "$abi: ${so##*/} has a segment aligned below 16 KB"
    done
  fi

  [ "$size" -le "$budget" ] || fail "$abi: $size bytes is over the budget of $budget"
done
