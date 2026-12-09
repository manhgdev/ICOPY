#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
APP="$ROOT/dist/ICOPY.app"
BIN="$ROOT/target/release/icopy"
ICON="$ROOT/assets/icons/icopy.icns"

FEATURES_ARGS=()
if [[ -n "${ICOPY_SYNC_SERVER:-}" ]] || { [[ -f "$ROOT/.env" ]] && grep -qE '^ICOPY_SYNC_SERVER=.+' "$ROOT/.env"; }; then
  echo "==> Detected ICOPY_SYNC_SERVER -> enabling Cloud Sync feature"
  FEATURES_ARGS=(--features cloud)
fi

echo "==> Building macOS release daemon..."
(cd "$ROOT" && cargo build --locked --release --bin icopy "${FEATURES_ARGS[@]}")

echo "==> Building native macOS WKWebView app shell..."
SHELL_SRC="$ROOT/apple/macos-desktop/main.swift"
AWDL_SRC="$ROOT/apple/ICOPY/AwdlP2PBridge.swift"
mkdir -p "$ROOT/target/release"
swiftc -O "$SHELL_SRC" "$AWDL_SRC" -framework Cocoa -framework WebKit -framework Network -o "$ROOT/target/release/ICOPY-shell"

echo "==> Packaging $APP ..."
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

cp "$ROOT/target/release/ICOPY-shell" "$APP/Contents/MacOS/ICOPY"
cp "$BIN" "$APP/Contents/MacOS/icopy-daemon"
chmod +x "$APP/Contents/MacOS/ICOPY" "$APP/Contents/MacOS/icopy-daemon"
if [[ -f "$ICON" ]]; then
  cp "$ICON" "$APP/Contents/Resources/icopy.icns"
fi

cat > "$APP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>vi</string>
  <key>CFBundleDisplayName</key>
  <string>ICOPY</string>
  <key>CFBundleExecutable</key>
  <string>ICOPY</string>
  <key>CFBundleIconFile</key>
  <string>icopy</string>
  <key>CFBundleIdentifier</key>
  <string>local.icopy.desktop</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>ICOPY</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>0.1.0</string>
  <key>CFBundleVersion</key>
  <string>1</string>
  <key>LSMinimumSystemVersion</key>
  <string>13.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSAppTransportSecurity</key>
  <dict>
    <key>NSAllowsLocalNetworking</key>
    <true/>
  </dict>
  <key>NSLocalNetworkUsageDescription</key>
  <string>ICOPY requires Local Network access to discover nearby devices and sync clipboards, images, and Safari Handoff across Mac, iPhone, iPad, Windows, Linux, and Android on the same Wi-Fi.</string>
  <key>NSBonjourServices</key>
  <array>
    <string>_icopy._tcp</string>
    <string>_companion-link._tcp</string>
    <string>_apple-mobdev2._tcp</string>
    <string>_remotepairing._tcp</string>
    <string>_airplay._tcp</string>
  </array>
</dict>
</plist>
PLIST

echo "==> Ad-hoc code signing $APP ..."
codesign --force --deep --sign - --identifier "local.icopy.desktop" "$APP"
codesign --verify --deep --strict "$APP"

echo "==> Done: $APP"
