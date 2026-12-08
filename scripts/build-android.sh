#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
: "${ANDROID_HOME:?Set ANDROID_HOME to the Android SDK}"
ndk=${ANDROID_NDK_HOME:-"$ANDROID_HOME/ndk/28.2.13676358"}
gradle_command=${GRADLE:-gradle}
case "$(uname -s)" in
  Darwin) host=darwin-x86_64 ;;
  Linux) host=linux-x86_64 ;;
  *) echo 'Use macOS or Linux to build both APKs' >&2; exit 1 ;;
esac
tools="$ndk/toolchains/llvm/prebuilt/$host/bin"
test -x "$tools/llvm-ar"
build_native() {
  local target=$1 abi=$2 compiler=$3
  local key=${target//-/_}
  local linker_key
  linker_key=$(printf '%s' "$key" | tr '[:lower:]' '[:upper:]')
  env "CARGO_TARGET_${linker_key}_LINKER=$tools/$compiler" "CC_$key=$tools/$compiler" "AR_$key=$tools/llvm-ar" \
    cargo build --locked --release --lib --target "$target"
  mkdir -p "android/phone/src/main/jniLibs/$abi"
  install -m 644 "target/$target/release/libicopy.so" "android/phone/src/main/jniLibs/$abi/libicopy.so"
}
build_native aarch64-linux-android arm64-v8a aarch64-linux-android29-clang
build_native armv7-linux-androideabi armeabi-v7a armv7a-linux-androideabi29-clang
build_native x86_64-linux-android x86_64 x86_64-linux-android29-clang
"$gradle_command" -p android :phone:assembleDebug :watch:assembleDebug --no-daemon
mkdir -p dist
install -m 644 android/phone/build/outputs/apk/debug/phone-debug.apk dist/icopy-android-debug.apk
install -m 644 android/watch/build/outputs/apk/debug/watch-debug.apk dist/icopy-wear-os-debug.apk
