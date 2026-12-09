# ICOPY

English | [Tiếng Việt](README.vi.md)

ICOPY syncs text, URLs, images, and Safari Handoff pages between paired devices over your local network (LAN) with mutual TLS (mTLS), plus optional zero-knowledge E2EE Cloud Relay when away from LAN. The core networking and crypto engine is written in Rust, with native apps/bridges for macOS, iOS, Windows, Linux, Android, and Wear OS.

## Screenshots

| Desktop (macOS / Windows / Linux) | iOS (iPhone / iPad) | Android |
| :---: | :---: | :---: |
| <img src="assets/screenshots/desktop.png" alt="ICOPY Desktop Web UI" width="520" /> | <img src="assets/screenshots/ios.png" alt="ICOPY iOS App" width="220" /> | <img src="assets/screenshots/android.png" alt="ICOPY Android App" width="220" /> |

## Platform Support

| Platform | Included in this repository |
|---|---|
| macOS (Apple Silicon / Intel) | **Native Continuity Bridge**: two-way clipboard sync with iPhone/iPad via Apple Universal Clipboard (`NSPasteboard`, with sensitive/password filtering) + Safari Handoff (`osascript` reads active Safari tab & advertises `NSUserActivity` to iPhone/iPad — **no iOS/iPadOS app required**). |
| Windows 10/11 x64 | Multi-language tray app (EN/VI), automatic clipboard sync with paired ICOPY peers, send/open Safari Handoff pages, plus Direct Continuity scaffolding (`src/continuity/`: BLE `0x0C` + OPACK + Rapport `_companion-link._tcp` discovery). |
| Linux x64 | Clipboard sync via `arboard` on X11 or Wayland sessions with `data-control`, Safari Handoff send/receive, and multi-language CLI/Web UI. |
| Android | Share menu receiver, peer picker, copy text, open Safari Handoff URLs, or share received images. Supports English and Vietnamese in-app. |
| Wear OS | Compact preview and forwarding of original clipboard content via paired Android phone. Supports English and Vietnamese. |
| iPhone, iPad | Native SwiftUI app (`apple/ICOPY/`) with LAN discovery & optional E2EE Cloud Sync, plus zero-app copy-paste & Safari Handoff via the **macOS Native Continuity Bridge**. |
| Apple Watch | Not yet supported. No verified receive/forward path without an installed watchOS app. |

## LAN Architecture & Optimizations

- **3-Layer LAN Discovery**: Combines a live in-memory `PeerRegistry` (TTL cache), UDP Multicast announcements (`224.0.0.168:43727`), mDNS (`_icopy._tcp.local.` + macOS `dns-sd`), and a bounded parallel `/24` subnet info probe fallback (`TCP 43729`) when routers or firewalls block multicast.
- **Fast-Path mTLS Transport**: Reuses cached TLS `Identity` and `ServerConfig`, prioritizes cached/learned peer IPs with a short connect timeout before running discovery, enables `TCP_NODELAY`, and uses 64 KiB buffered TLS streams.
- **Parallel Multi-Peer Fan-Out**: Broadcasts clipboard updates to all paired devices concurrently so an offline peer never delays online devices.

## Pairing & Usage

1. Connect both devices to the same LAN. ICOPY listens on TCP `43727` (mTLS transfer), TCP `43729` (6-digit PIN pairing & info probe), and discovers peers via mDNS + UDP Multicast.
2. **Quick 6-Digit PIN Pairing** (recommended): Open the Desktop Web UI (`icopy ui`), click **Settings & Devices → Show 6-digit PIN**, and enter the IP + 6-digit PIN on the other device.
3. **Manual SHA-256 Pairing**: Run `icopy identity` on desktop (or open **Pairing code** on Android) to display your public certificate code and SHA-256 fingerprint. Pair mutually with `icopy pair CODE SHA256`. List peers with `icopy peers` and revoke with `icopy revoke PEER`.
4. Run `icopy listen` (or `icopy ui` for the desktop window). On Windows, launching the EXE starts in the system tray. Open ICOPY on Android when receiving.

For manual terminal control, run `icopy listen --manual`. Available commands: `show` (display received text), `save FILE` (save received image), `copy` (write to clipboard), `open` (open received URL), `handoff` (open received Safari Handoff page), `quit`.

### Safari Handoff & macOS Continuity Bridge

- On **macOS**: run `icopy listen --watch-safari` (optionally add `--auto-open-handoff`) to sync Universal Clipboard with iPhone/iPad and push active Safari tabs to Windows/Linux/Android. When receiving a `handoff` offer from Windows/Linux/Android, macOS advertises `NSUserActivity` so iPhone/iPad can open the page directly in Safari.
- Manually send a page: `icopy handoff PEER [URL]` (on macOS automatically reads the active Safari tab; on Windows/Linux reads a URL from the clipboard if `URL` is omitted).
- Scan Apple Continuity devices on LAN: `icopy continuity status` and `icopy continuity scan`.

### Internationalization (English default + Vietnamese & custom locales)

- English (`en`) is the canonical base language across CLI, Web UI, macOS/iOS, Android, and Wear OS; Vietnamese (`vi`) is bundled as a full translation.
- Switch language on Desktop: `icopy lang en`, `icopy lang vi`, `icopy lang auto`, `icopy lang list`, or pass `--lang CODE` / `ICOPY_LANG=CODE`.
- **Add a new language in 1 step**:
  1. Copy `locales/en.json` to `locales/<code>.json` (e.g., `ja.json`) and translate the strings.
  2. On Desktop: drop `<code>.json` into `<app_data_dir>/locales/` — loaded automatically without recompiling.
  3. On Android/Wear OS: run `python3 scripts/sync-android-locales.py` to generate `res/values-<code>/strings.xml`.

## Build & Testing

- **macOS, Windows, or Linux**: `cargo build --locked --release` (binary at `target/release/`).
- **Android & Wear OS**: requires JDK 17, Gradle 8.11.1, Android SDK 35, Build Tools 35, and NDK r28c, plus Rust targets `aarch64-linux-android`, `armv7-linux-androideabi`, `x86_64-linux-android`. Set `ANDROID_HOME` and run `scripts/build-android.sh`.
- **Core test suite**: `cargo test --locked --all-targets`. Tests cover mTLS loopback & immediate revocation cache invalidation, fast-path push, parallel multi-peer fan-out, concurrent PIN/info service, `PeerRegistry` TTL & multicast packet round-trip, 10 MiB Unicode text, Full HD images, corrupt/out-of-order chunks, clipboard ticket race protection, and E2EE cloud sync.

## Apple Integration Status

Apple documents Universal Clipboard across Apple devices and Handoff from Apple Watch to compatible Apple devices. Direct Windows ↔ iPhone Continuity without a Mac requires end-to-end verification of Apple IDS trust establishment, Rapport session exchange, and web Handoff on physical hardware. The current Android, Wear OS, Apple, and desktop builds exchange data over the ICOPY protocol.

- [System requirements for Continuity on Apple devices](https://support.apple.com/en-gb/108046)
- [Handoff from Apple Watch](https://support.apple.com/en-sg/guide/watch/apdc40081790/watchos)
- [Watch Connectivity](https://developer.apple.com/documentation/WatchConnectivity)

## License

This project is licensed under the **GNU Affero General Public License v3.0 (AGPL-3.0-or-later)**. See [LICENSE](LICENSE) for the full text.
