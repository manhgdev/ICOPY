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
store_mode=false
if [[ "${1:-}" == "--store" ]]; then
  store_mode=true
fi
# Auto-load ICOPY_SYNC_SERVER from .env if present; only compile `cloud` account module when configured.
if [[ -z "${ICOPY_SYNC_SERVER:-}" && -f "$root/.env" ]]; then
  ICOPY_SYNC_SERVER="$(sed -n 's/^[[:space:]]*\(export[[:space:]]*\)\{0,1\}ICOPY_SYNC_SERVER[[:space:]]*=[[:space:]]*//p' "$root/.env" | head -n 1 | tr -d "\"'" | xargs)"
  export ICOPY_SYNC_SERVER
fi
build_native() {
  local target=$1 abi=$2 compiler=$3
  local key=${target//-/_}
  local linker_key
  linker_key=$(printf '%s' "$key" | tr '[:lower:]' '[:upper:]')
  local extra_flags=()
  local rustflags="${RUSTFLAGS:-}"
  if [[ "$abi" == "arm64-v8a" || "$abi" == "x86_64" ]]; then
    # Google Play mandatory 16 KB ELF page size alignment for Android 15+
    rustflags="$rustflags -C link-arg=-Wl,-z,max-page-size=16384"
  fi
  if [[ "$store_mode" == true ]]; then
    if [[ -n "${ICOPY_SYNC_SERVER:-}" ]]; then
      extra_flags=(--no-default-features --features store-cloud)
    else
      extra_flags=(--no-default-features --features store)
    fi
  elif [[ -n "${ICOPY_SYNC_SERVER:-}" ]]; then
    extra_flags=(--features cloud)
  fi
  env "CARGO_TARGET_${linker_key}_LINKER=$tools/$compiler" \
    "CC_$key=$tools/$compiler" \
    "AR_$key=$tools/llvm-ar" \
    "RUSTFLAGS=$rustflags" \
    cargo build --locked --release --lib --target "$target" ${extra_flags[@]+"${extra_flags[@]}"}
  mkdir -p "android/phone/src/main/jniLibs/$abi"
  install -m 644 "target/$target/release/libicopy.so" "android/phone/src/main/jniLibs/$abi/libicopy.so"
}
build_native aarch64-linux-android arm64-v8a aarch64-linux-android29-clang
build_native armv7-linux-androideabi armeabi-v7a armv7a-linux-androideabi29-clang
build_native x86_64-linux-android x86_64 x86_64-linux-android29-clang
mkdir -p dist
if [[ "$store_mode" == true ]]; then
  "$gradle_command" -p android :phone:bundleRelease :watch:bundleRelease --no-daemon \
    "-PICOPY_APP_ID=${ICOPY_APP_ID:-app.icopy.client}"
  install -m 644 android/phone/build/outputs/bundle/release/phone-release.aab dist/icopy-android-release.aab
  install -m 644 android/watch/build/outputs/bundle/release/watch-release.aab dist/icopy-wear-os-release.aab
else
  "$gradle_command" -p android :phone:assembleDebug :watch:assembleDebug --no-daemon
  install -m 644 android/phone/build/outputs/apk/debug/phone-debug.apk dist/icopy-android-debug.apk
  install -m 644 android/watch/build/outputs/apk/debug/watch-debug.apk dist/icopy-wear-os-debug.apk
fi
