# ICOPY

[English](README.md) | Tiếng Việt

ICOPY đồng bộ văn bản, URL, ảnh và trang Safari Handoff giữa các thiết bị đã ghép nối trong cùng mạng LAN qua mTLS, kèm tùy chọn Cloud Relay mã hóa đầu cuối (zero-knowledge E2EE) khi đi ra ngoài mạng LAN. Lõi xử lý dữ liệu và kết nối viết bằng Rust, hỗ trợ macOS, iOS, Windows, Linux, Android và Wear OS.

## Giao diện

| Desktop (macOS / Windows / Linux) | Android |
| :---: | :---: |
| <img src="assets/screenshots/desktop-vi.png" alt="ICOPY Desktop Web UI" width="600" /> | <img src="assets/screenshots/android-vi.png" alt="ICOPY Android App" width="240" /> |

## Hỗ trợ nền tảng

| Nền tảng | Có trong mã nguồn hiện tại |
|---|---|
| macOS (Apple Silicon / Intel) | **Native Continuity Bridge**: đồng bộ clipboard 2 chiều với iPhone/iPad qua Apple Universal Clipboard (`NSPasteboard`, lọc mật khẩu nhạy cảm) + chuyển trang Safari Handoff (`osascript` đọc tab Safari & phát `NSUserActivity` sang iPhone/iPad, **không cần cài app trên iOS/iPadOS**). |
| Windows 10/11 x64 | Ứng dụng khay đa ngôn ngữ (EN/VI), đồng bộ clipboard tự động với peer ICOPY, mở/gửi trang Safari Handoff, kèm khung Direct Continuity (`src/continuity/`: BLE `0x0C` + OPACK + Rapport `_companion-link._tcp`). |
| Linux x64 | Đồng bộ clipboard qua `arboard` trên X11 hoặc phiên Wayland có `data-control`, hỗ trợ nhận/gửi Safari Handoff và CLI/Web UI đa ngôn ngữ. |
| Android | Nhận từ menu Chia sẻ, chọn peer, sao chép văn bản, mở trang Safari Handoff hoặc chia sẻ ảnh đã nhận. Hỗ trợ tiếng Anh (mặc định) và tiếng Việt trong app. |
| Wear OS | Xem bản rút gọn và chuyển tiếp nội dung gốc qua ứng dụng điện thoại Android ghép đôi. Hỗ trợ đa ngôn ngữ EN/VI. |
| iPhone, iPad | Ứng dụng SwiftUI gốc (`apple/ICOPY/`) hỗ trợ LAN & tùy chọn Cloud E2EE, cùng luồng copy–paste 2 chiều & Safari Handoff không cần cài app qua **macOS Native Continuity Bridge**. |
| Apple Watch | Chưa hỗ trợ. Chưa có đường nhận và chuyển tiếp được xác minh mà không cài ứng dụng watchOS. |

## Kiến trúc mạng LAN & Tối ưu

- **Khám phá LAN 3 lớp**: Kết hợp `PeerRegistry` sống trong RAM (TTL cache), UDP Multicast (`224.0.0.168:43727`), mDNS (`_icopy._tcp.local.` + macOS `dns-sd`), và cơ chế quét dự phòng `/24` song song (`TCP 43729`) khi router hoặc tường lửa chặn multicast.
- **Truyền tải mTLS Fast-Path**: Cache `Identity` và `ServerConfig` trong RAM, ưu tiên kết nối thẳng IP đã lưu/đã học trước khi chạy discovery, bật `TCP_NODELAY` và dùng buffered TLS stream 64 KiB.
- **Phát sóng song song (Parallel Fan-Out)**: Đẩy clipboard đồng thời tới tất cả thiết bị đã ghép để máy offline không làm trễ các máy đang online.

## Ghép nối và sử dụng

1. Cho hai thiết bị vào cùng mạng LAN. ICOPY lắng nghe TCP `43727` (truyền mTLS), TCP `43729` (ghép mã PIN 6 số & `info` probe) và tìm thiết bị qua mDNS + UDP Multicast.
2. **Ghép nhanh bằng mã PIN 6 số** (khuyên dùng): Mở giao diện Desktop (`icopy ui`), chọn **Cài đặt & Kết nối → Hiện mã 6 số**, sau đó nhập IP + mã 6 số trên máy kia.
3. **Ghép thủ công SHA-256**: Chạy `icopy identity` trên desktop (hoặc mở **Mã ghép nối** trên Android) để xem mã chứng chỉ công khai và SHA-256. Ghép hai chiều bằng `icopy pair CODE SHA256`. Xem danh sách bằng `icopy peers`, gỡ quyền bằng `icopy revoke PEER`.
4. Chạy `icopy listen` (hoặc `icopy ui` để mở cửa sổ desktop). Trên Windows, mở tệp EXE để chạy ở khay hệ thống. Mở ICOPY trên Android khi dùng để nhận.

Chế độ thủ công dùng `icopy listen --manual`. Các lệnh khả dụng: `show`, `save FILE`, `copy`, `open`, `handoff`, `quit`.

### Safari Handoff & macOS Continuity Bridge

- Trên **macOS**: chạy `icopy listen --watch-safari` (hoặc thêm `--auto-open-handoff`) để tự động đồng bộ Universal Clipboard với iPhone/iPad và đẩy tab Safari sang Windows/Linux/Android; khi nhận `handoff` từ máy khác, Mac tự phát `NSUserActivity` để iPhone/iPad mở ngay trong Safari.
- Gửi thủ công trang đang mở: `icopy handoff PEER [URL]` (trên macOS tự lấy tab Safari đang mở; trên Windows/Linux lấy link từ clipboard nếu bỏ trống `URL`).
- Quét thiết bị Apple Continuity trên LAN: `icopy continuity status` và `icopy continuity scan`.

### Đa ngôn ngữ (Tiếng Anh mặc định + Tiếng Việt & mở rộng)

- Tiếng Anh (`en`) là ngôn ngữ chuẩn gốc cho toàn bộ CLI, Web UI, macOS/iOS, Android và Wear OS; Tiếng Việt (`vi`) được đóng gói sẵn đầy đủ.
- Chuyển ngôn ngữ trên Desktop: `icopy lang en`, `icopy lang vi`, `icopy lang auto`, `icopy lang list`, hoặc cờ `--lang CODE` / biến môi trường `ICOPY_LANG=CODE`.
- **Thêm ngôn ngữ mới (1 bước)**:
  1. Copy `locales/en.json` thành `locales/<code>.json` (ví dụ `ja.json`) và dịch các chuỗi.
  2. Trên Desktop: thả file `<code>.json` vào `<app_data_dir>/locales/` là dùng được ngay không cần biên dịch lại.
  3. Trên Android/Wear OS: chạy `python3 scripts/sync-android-locales.py` để tự sinh `res/values-<code>/strings.xml`.

## Build và kiểm thử

- **macOS, Windows hoặc Linux**: `cargo build --locked --release` (binary tại `target/release/`).
- **Android và Wear OS**: cần JDK 17, Gradle 8.11.1, Android SDK 35, Build Tools 35, NDK r28c và các target Rust `aarch64-linux-android`, `armv7-linux-androideabi`, `x86_64-linux-android`. Đặt `ANDROID_HOME` rồi chạy `scripts/build-android.sh`.
- **Kiểm thử lõi**: `cargo test --locked --all-targets`.

## Giấy phép

Dự án này được phát hành theo giấy phép **GNU Affero General Public License v3.0 (AGPL-3.0-or-later)**. Xem toàn văn tại [LICENSE](LICENSE).
