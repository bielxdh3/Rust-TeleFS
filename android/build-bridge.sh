#!/usr/bin/env bash
# Builds the bridge for both ABIs and generates its Kotlin bindings, where Gradle expects them.
# Usage: build-bridge.sh [cargo feature]
set -euo pipefail

features="${1:-}"
bin="$ANDROID_HOME/ndk/$NDK_VERSION/toolchains/llvm/prebuilt/linux-x86_64/bin"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$bin/aarch64-linux-android29-clang"
export CC_aarch64_linux_android="$bin/aarch64-linux-android29-clang"
export AR_aarch64_linux_android="$bin/llvm-ar"
export CARGO_TARGET_ARMV7_LINUX_ANDROIDEABI_LINKER="$bin/armv7a-linux-androideabi29-clang"
export CC_armv7_linux_androideabi="$bin/armv7a-linux-androideabi29-clang"
export AR_armv7_linux_androideabi="$bin/llvm-ar"

CARGO_PROFILE_RELEASE_STRIP=true cargo build --release --locked -p telefs-android-bridge \
  --features "$features" --target aarch64-linux-android --target armv7-linux-androideabi
for pair in aarch64-linux-android:arm64-v8a armv7-linux-androideabi:armeabi-v7a; do
  install -D "target/${pair%:*}/release/libtelefs_android_bridge.so" \
    "android/app/build/rustJniLibs/${pair#*:}/libtelefs_android_bridge.so"
done

# From an unstripped host build, which the unit tests also load.
# Without the Telegram keys: a unit test must never be able to reach Telegram.
env -u TELEFS_API_ID -u TELEFS_API_HASH cargo build --locked -p telefs-android-bridge --features "$features"
rm -rf android/app/build/generated/uniffi
env -u TELEFS_API_ID -u TELEFS_API_HASH cargo run --locked -p telefs-android-bridge --features "bindgen,$features" --bin uniffi-bindgen -- \
  generate target/debug/libtelefs_android_bridge.so --language kotlin --no-format \
  --out-dir android/app/build/generated/uniffi
