# ICOPY Project Standards & Agent Rules

These rules are loaded automatically in every conversation inside this repository and MUST be followed without exception.

## 1. Language & Internationalization (Single Source of Truth)
- **English is the canonical base language** for all source code, comments, default UI strings, CLI output, API error messages, and primary documentation (`README.md`).
- **Vietnamese is maintained as a complete 1:1 translation** — when the user selects Vietnamese (`vi`), **100% of UI labels, placeholders, buttons, status badges, and error toasts MUST appear in Vietnamese**.
- **Never hardcode duplicated inline translations** (such as `ERR_VI` maps or `isVi() ? ... : ...` ternaries in `src/web_ui.html`). Always add keys to `locales/en.json` and `locales/vi.json` with 100% key parity:
  - **Core / CLI / Desktop Web UI**: `locales/en.json` & `locales/vi.json` → served to Web UI via `i18n::active_strings()` (`state.lang.strings`) and rendered with `i18nStr(key)`.
  - **Android & Wear OS**: synced from `locales/*.json` into `res/values/strings.xml` and `res/values-vi/strings.xml` via `python3 scripts/sync-android-locales.py`.
  - **Apple (iOS / iPadOS / macOS)**: English base in `apple/ICOPY/` + Vietnamese in `apple/ICOPY/vi.lproj/`.
  - **Docs**: `README.md` (English) and `README.vi.md` (Vietnamese).
- **Never expose raw developer/HTTP errors** (`http status: 401`, `missing email`, `context(...)`, Rust `format!("{err:#}")` chains, or ANSI escape codes) to end-user UIs.
  - Configure HTTP clients (`ureq`) with `http_status_as_error(false)` so server JSON `{"error": "..."}` messages are extracted cleanly.
  - Backend/Rust returns clean, concise English error messages; UI translates them via `state.lang.strings["err.*"]` (localized globally inside `toast()`).

## 2. Modular Architecture & Store Compliance (Apple App Store / Google Play)
- **License**: `Apache-2.0` across the entire repository (`LICENSE`, `Cargo.toml`, `server/package.json`).
- **Account / Cloud Sync (`cloud` feature) is strictly opt-in**:
  - `default = ["lan", "continuity-experimental"]` (no `cloud` compiled by default).
  - `store = ["lan"]` compiles **zero** account/cloud code or dependencies (`ureq`, `tungstenite`, `zeroize`) and **zero** experimental Continuity code for frictionless App Store & Google Play review.
  - `store-cloud = ["lan", "cloud"]` is only enabled when `ICOPY_SYNC_SERVER` is set in `.env` (or environment).
  - When `ICOPY_SYNC_SERVER` is unset, the Sign-In button stays completely hidden (`account.configured === false`).
- **Cloud Auth UX**:
  - 1-step Email + Password (and optional OAuth: Apple / Google / GitHub) with **server-managed encrypted sync keys** (`users.managed_sync_key`) — no manual Recovery Key friction.
  - Password recovery via 6-digit email OTP (`POST /auth/forgot-password` / `POST /auth/reset-password`).
  - Hardware-backed biometric unlock supported (Apple Keychain `SecAccessControl(.biometryCurrentSet)` for Face ID / Touch ID; Android Keystore + `BiometricPrompt.CryptoObject` for Fingerprint / Face Unlock).
  - Mandatory Store compliance endpoints on Worker: `/privacy`, `/terms`, `/account/delete`, and in-app `DELETE /api/account`.
- **No placeholder/fake domains**: never hardcode non-existent domains (e.g. `sync.icopy.app`). Read `ICOPY_SYNC_SERVER` from `.env` / environment, or configure `PUBLIC_BASE_URL` in `server/wrangler.toml`.
- **Android 15+ Store Builds**: `scripts/build-android.sh --store` enforces 16 KB ELF page alignment (`-Wl,-z,max-page-size=16384`) and builds signed release `.aab` bundles.

## 3. UI & Visual Polish Standards
- Match ICOPY's light frosted-glass identity (`#2563EB → #10B981` gradient, soft `#f8fafc` background, clean rounded cards).
- Use crisp inline SVG icons aligned with `inline-flex; align-items: center` — never use raw Unicode symbols (`⚙`, `🔒`) that render inconsistently across OSes.
- **Every button across all platforms MUST include a crisp icon** (inline `<svg>` on Web UI, vector `R.drawable.ic_btn_*` on Android & Wear OS, SF Symbol `Label(..., systemImage: ...)` on Apple SwiftUI). When updating button text dynamically in JS, always target a child `<span class="btn-lbl">` so the icon is never overwritten.
- Avoid cluttered or intimidating modals (e.g. keep destructive actions like Delete Account collapsed behind a confirmation toggle; hide sign-in marketing headers once signed in).
- On Android (`PhoneActivity.kt`), **always** use the unified rounded `styledModal(...)` helper — never use raw system `AlertDialog.Builder`.

## 4. Editing, Backup & Verification Discipline
- Before overwriting any existing file, create rotating `.bk1` / `.bk2` / `.bk3` backups (never commit `*.bk*`, `.env`, `.dev.vars`, or `account.json`).
- After editing `src/web_ui.html` or Rust code while the local UI (`127.0.0.1:43728`) is being tested, rebuild the release binary (`--features cloud` when `.env` is active) and restart the local server before asking the user to refresh.
- Verify changes with real commands before reporting:
  - `cargo test --locked --all-targets`
  - `cargo test --locked --no-default-features --features store --all-targets`
  - `cargo test --locked --no-default-features --features store-cloud --test cloud_sync`
  - `cargo test --locked --test transfer i18n_locales_complete_and_extensible`
  - `npm --prefix server run typecheck`
  - `swiftc -parse apple/ICOPY/*.swift`
- Report edits concisely with one combined summary table (`Hạng mục / File | Trước khi sửa | Sau khi sửa | Đã thực hiện | Kết quả verify`).
