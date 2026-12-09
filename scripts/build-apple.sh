#!/usr/bin/env bash
set -euo pipefail

# Builds App Store compliant `ICopyCore.xcframework` (`--no-default-features --features store`)
# for iOS (arm64), iOS Simulator (arm64), and macOS (arm64 + x86_64).

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

targets=(
  aarch64-apple-ios
  aarch64-apple-ios-sim
  aarch64-apple-darwin
  x86_64-apple-darwin
)

# Auto-load ICOPY_SYNC_SERVER from .env if present; only compile `cloud` account module when configured.
if [[ -z "${ICOPY_SYNC_SERVER:-}" && -f "$root/.env" ]]; then
  ICOPY_SYNC_SERVER="$(sed -n 's/^[[:space:]]*\(export[[:space:]]*\)\{0,1\}ICOPY_SYNC_SERVER[[:space:]]*=[[:space:]]*//p' "$root/.env" | head -n 1 | tr -d "\"'" | xargs)"
  export ICOPY_SYNC_SERVER
fi

store_feature="store"
if [[ -n "${ICOPY_SYNC_SERVER:-}" ]]; then
  store_feature="store-cloud"
fi
echo "==> Apple Store build profile: $store_feature (ICOPY_SYNC_SERVER=${ICOPY_SYNC_SERVER:-<unset: pure LAN>})"

for t in "${targets[@]}"; do
  echo "==> Building Rust staticlib for $t ($store_feature)..."
  cargo build --locked --release --lib --target "$t" --no-default-features --features "$store_feature"
done

mkdir -p target/apple-universal
lipo -create \
  target/aarch64-apple-darwin/release/libicopy.a \
  target/x86_64-apple-darwin/release/libicopy.a \
  -output target/apple-universal/libicopy-macos.a

rm -rf apple/Frameworks/ICopyCore.xcframework
mkdir -p apple/Frameworks

xcodebuild -create-xcframework \
  -library target/aarch64-apple-ios/release/libicopy.a -headers apple/ICOPY \
  -library target/aarch64-apple-ios-sim/release/libicopy.a -headers apple/ICOPY \
  -library target/apple-universal/libicopy-macos.a -headers apple/ICOPY \
  -output apple/Frameworks/ICopyCore.xcframework

echo "Done: apple/Frameworks/ICopyCore.xcframework"
