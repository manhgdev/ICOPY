# ICOPY

ICOPY truyền văn bản, URL và ảnh giữa các thiết bị đã ghép nối trong cùng mạng LAN. Lõi xử lý dữ liệu và kết nối viết bằng Rust. Android dùng một lớp Kotlin cho menu Chia sẻ, clipboard và Wear OS.

## Giao diện

| Desktop (macOS / Windows / Linux) | Android |
| :---: | :---: |
| <img src="assets/screenshots/desktop.png" alt="ICOPY Desktop Web UI" width="600" /> | <img src="assets/screenshots/android.png" alt="ICOPY Android App" width="240" /> |

| Nền tảng | Có trong mã nguồn hiện tại |
|---|---|
| macOS (Apple Silicon / Intel) | **Native Continuity Bridge**: đồng bộ clipboard 2 chiều với iPhone/iPad qua Apple Universal Clipboard (`NSPasteboard`, lọc mật khẩu nhạy cảm) + chuyển trang Safari Handoff (`osascript` đọc tab Safari & phát `NSUserActivity` sang iPhone/iPad, **không cần cài app trên iOS/iPadOS**). |
| Windows 10/11 x64 | Ứng dụng khay đa ngôn ngữ (EN/VI), đồng bộ clipboard với peer ICOPY, mở/gửi trang Safari Handoff, kèm khung Direct Continuity (`src/continuity/`: BLE `0x0C` + OPACK + Rapport `_companion-link._tcp` discovery). |
| Linux x64 | Đồng bộ clipboard qua arboard trên X11 hoặc phiên Wayland có data-control, hỗ trợ nhận/gửi Safari Handoff và CLI đa ngôn ngữ. |
| Android | Nhận từ menu Chia sẻ, chọn peer, sao chép văn bản, mở trang Safari Handoff hoặc chia sẻ ảnh đã nhận. Hỗ trợ chuyển ngôn ngữ Anh/Việt trong app. |
| Wear OS | Xem bản rút gọn và chuyển tiếp nội dung gốc qua ứng dụng điện thoại Android ghép đôi. Hỗ trợ đa ngôn ngữ EN/VI. |
| iPhone, iPad | Copy–paste 2 chiều & chuyển trang Safari qua **macOS Native Continuity Bridge** (không cần cài app). Luồng Direct Windows ↔ iPhone (không qua Mac) đang có khung BLE `0x0C` / OPACK / Rapport trong `src/continuity/` chờ xác minh khóa Apple IDS trên máy thật. |
| Apple Watch | Chưa hỗ trợ. Chưa có đường nhận và chuyển tiếp qua ICOPY được xác minh mà không cài ứng dụng. |

## Ghép nối và sử dụng

1. Cho hai thiết bị vào cùng mạng LAN. ICOPY nghe TCP 43727 và dùng mDNS để tìm thiết bị.
2. Trên Windows và Linux, chạy `icopy identity`. Trên Android, mở **Mã ghép nối**. Mỗi thiết bị hiển thị chứng chỉ công khai dưới dạng mã và dấu vân tay SHA-256.
3. Xác nhận hai chiều. Chạy `icopy pair CODE SHA256` hoặc bấm **Ghép thiết bị** trên Android. Nhập SHA-256 đang hiển thị trên màn hình thiết bị bên kia để xác thực mã. Xem danh sách bằng `icopy peers`. Gỡ quyền bằng `icopy revoke PEER`.
4. Chạy `icopy listen` trên desktop. Trên Windows cũng có thể mở tệp EXE để vào chế độ chạy khay, sau đó bấm chuột phải vào biểu tượng để mở URL đã nhận. Mở ICOPY trên Android khi dùng để nhận. Nếu Android có đồng hồ Wear OS ghép đôi, cài APK đồng hồ cùng bộ APK với điện thoại, mở ICOPY trên cả hai thiết bị rồi thử chuyển tiếp từ đồng hồ.

Chế độ thủ công dùng `icopy listen --manual`. Lệnh `show` hiện văn bản cho phép chọn và sao chép bằng terminal; `save FILE` lưu ảnh gốc; `copy` ghi clipboard khi backend clipboard khả dụng; `open` mở URL đã nhận; `handoff` mở trang Safari Handoff đã nhận.

### Safari Handoff & macOS Continuity Bridge

- Trên **macOS**: chạy `icopy listen --watch-safari` (hoặc thêm `--auto-open-handoff`) để tự động đồng bộ Universal Clipboard với iPhone/iPad và đẩy tab Safari sang Windows/Linux/Android; khi nhận `handoff` từ Windows, Mac tự phát `NSUserActivity` để iPhone/iPad hiện biểu tượng mở trang ngay trong Safari.
- Gửi thủ công trang đang mở: `icopy handoff PEER [URL]` (trên macOS tự lấy tab Safari đang mở; trên Windows/Linux lấy link từ clipboard nếu bỏ trống `URL`).
- Quét thiết bị Apple Continuity trên LAN: `icopy continuity status` và `icopy continuity scan`.

### Đa ngôn ngữ (Anh – Việt & thêm ngôn ngữ mới)

- Chuyển ngôn ngữ trên Desktop: `icopy lang vi`, `icopy lang en`, `icopy lang auto`, `icopy lang list`, hoặc truyền cờ `--lang vi` / biến môi trường `ICOPY_LANG=vi`. Trên Windows Tray có menu **Ngôn ngữ / Language**.
- **Thêm ngôn ngữ mới cực dễ (1 bước)**:
  1. Copy `locales/en.json` thành `locales/<code>.json` (ví dụ `ja.json`) và dịch các chuỗi.
  2. Trên Desktop: thả file `<code>.json` vào thư mục `<app_data_dir>/locales/` là dùng được ngay không cần biên dịch lại.
  3. Trên Android/Wear OS: chạy `python3 scripts/sync-android-locales.py` để tự sinh `res/values-<code>/strings.xml`.

## Build và kiểm thử

- **Windows hoặc Linux** dùng `cargo build --locked --release`. Binary ở `target/release/`.
- **Android và Wear OS** cần JDK 17, Gradle 8.11.1, Android SDK 35, Build Tools 35 và NDK r28c. Cài target Rust `aarch64-linux-android`, `armv7-linux-androideabi`, `x86_64-linux-android`. Đặt `ANDROID_HOME`, rồi chạy `scripts/build-android.sh`. APK thử nghiệm ở `dist/` và dùng cùng khóa debug. Điện thoại và đồng hồ cần hỗ trợ Wear OS Data Layer.
- **Kiểm thử lõi** dùng `cargo test --locked --all-targets`. Các ca test bao gồm mTLS loopback và thu hồi peer, Unicode tới 3 MiB, ảnh Full HD, chunk sai ID hoặc offset, stream lỗi và bảo vệ clipboard trước ticket cũ.

## Trạng thái tích hợp Apple

README công khai của iLink chứa hướng dẫn và thông tin bộ cài. Tài liệu Apple mô tả Universal Clipboard trên các thiết bị Apple và Handoff từ Apple Watch sang thiết bị Apple tương thích. Để triển khai luồng Windows cần xác minh đầu cuối việc tạo phiên tin cậy với thiết bị Apple, quảng bá IDS, trao đổi Rapport và hỗ trợ Handoff web trên máy thật. Các APK và bản desktop hiện tại trao đổi qua giao thức ICOPY. Watch Connectivity yêu cầu ứng dụng watchOS và ứng dụng trên iPhone ghép đôi, nên bản này không dùng đường đó.

- [Thiết bị hỗ trợ Apple Continuity](https://support.apple.com/en-gb/108046)
- [Handoff từ Apple Watch](https://support.apple.com/en-sg/guide/watch/apdc40081790/watchos)
- [Watch Connectivity](https://developer.apple.com/documentation/WatchConnectivity)

## Giấy phép

Dự án này được phát hành theo giấy phép **GNU Affero General Public License v3.0 (AGPL-3.0-or-later)**. Xem toàn văn tại tệp [LICENSE](LICENSE).
