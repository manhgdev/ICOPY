use anyhow::{anyhow, Context, Result};
use arboard::{Clipboard, ImageData};
use base64::{engine::general_purpose::STANDARD, Engine};
use icopy::{
    i18n,
    lan::Store,
    protocol::{self, Kind, Offer},
};
#[cfg(feature = "continuity-experimental")]
use icopy::continuity;
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    borrow::Cow,
    collections::VecDeque,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const MAX_HISTORY: usize = 100;
const MAX_HISTORY_IMAGE_BYTES: usize = 48 * 1024 * 1024;

#[derive(Clone, Debug, Serialize)]
pub struct HistoryItem {
    pub id: String,
    pub kind: String,
    pub direction: String,
    pub preview: String,
    pub full_text: Option<String>,
    pub image_data_url: Option<String>,
    pub timestamp: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saved_path: Option<String>,
    #[serde(skip)]
    pub raw_image: Option<Vec<u8>>,
}

#[derive(Clone, Default)]
pub struct LiveState {
    pub background_sync: bool,
    pub quick_save: bool,
    pub localsend_active: bool,
    pub latest_clipboard_id: Option<String>,
    pub latest_clipboard_kind: Option<String>,
    pub latest_clipboard_preview: Option<String>,
    pub latest_clipboard_image: Option<String>,
    pub latest_handoff_url: Option<String>,
    pub history: VecDeque<HistoryItem>,
    pub pin_slot: icopy::lan::PinSlot,
    pub web_share: icopy::web_share::WebShareHandle,
    pub events_tx: Option<std::sync::mpsc::SyncSender<icopy::lan::Event>>,
    #[cfg(feature = "cloud")]
    pub relay: Option<icopy::cloud::RelayHandle>,
    #[cfg(feature = "cloud")]
    pub pending_oauth: Option<icopy::cloud::AuthStartInfo>,
    pub ui_port: u16,
}

fn quick_save_dir() -> Option<std::path::PathBuf> {
    let base = directories::UserDirs::new()
        .and_then(|u| u.download_dir().map(|p| p.to_path_buf()))
        .or_else(|| directories::UserDirs::new().map(|u| u.home_dir().join("Downloads")))?;
    let dir = base.join("ICOPY");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

fn write_quick_save(filename: &str, bytes: &[u8]) -> Option<String> {
    let dir = quick_save_dir()?;
    let safe = protocol::sanitize_filename(filename);
    let mut candidate = dir.join(&safe);
    if candidate.exists() {
        let stem = candidate
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("file")
            .to_string();
        let ext = candidate
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{e}"))
            .unwrap_or_default();
        for idx in 1..1000u32 {
            let next = dir.join(format!("{stem} ({idx}){ext}"));
            if !next.exists() {
                candidate = next;
                break;
            }
        }
    }
    std::fs::write(&candidate, bytes).ok()?;
    Some(candidate.to_string_lossy().into_owned())
}

impl LiveState {
    pub fn record(&mut self, offer: &Offer, direction: &str) {
        let kind_str = match offer.metadata().kind {
            Kind::Text => "text",
            Kind::Url => "url",
            Kind::Image => "image",
            Kind::Video => "video",
            Kind::File => "file",
            Kind::Handoff => "handoff",
        };
        let (preview, full_text, image_data_url, large_preview_url, raw_image) =
            match offer.metadata().kind {
                Kind::Image => {
                    let payload = offer.payload();
                    let kb = (payload.len() + 1023) / 1024;
                    let is_gif = payload.starts_with(b"GIF87a") || payload.starts_with(b"GIF89a");
                    let (dims, thumb, large) = match protocol::decode_image(payload) {
                        Ok(img) => {
                            let d = if is_gif {
                                format!("GIF {}×{} · {kb} KiB", img.width(), img.height())
                            } else {
                                format!("{}×{} · {kb} KiB", img.width(), img.height())
                            };
                            if is_gif && payload.len() <= 4 * 1024 * 1024 {
                                let gif_url = format!(
                                    "data:image/gif;base64,{}",
                                    STANDARD.encode(payload)
                                );
                                (d, Some(gif_url.clone()), Some(gif_url))
                            } else {
                                let mut tbuf = std::io::Cursor::new(Vec::new());
                                let t = img
                                    .thumbnail(120, 120)
                                    .write_to(&mut tbuf, image::ImageFormat::Png)
                                    .ok()
                                    .map(|_| {
                                        format!(
                                            "data:image/png;base64,{}",
                                            STANDARD.encode(tbuf.into_inner())
                                        )
                                    });
                                let mut lbuf = std::io::Cursor::new(Vec::new());
                                let l = img
                                    .thumbnail(480, 320)
                                    .write_to(&mut lbuf, image::ImageFormat::Png)
                                    .ok()
                                    .map(|_| {
                                        format!(
                                            "data:image/png;base64,{}",
                                            STANDARD.encode(lbuf.into_inner())
                                        )
                                    });
                                (d, t, l)
                            }
                        }
                        Err(_) => (format!("Image ({kb} KiB)"), None, None),
                    };
                    (dims, None, thumb, large, Some(payload.to_vec()))
                }
                Kind::Video => {
                    let bytes_len = offer.metadata().bytes();
                    let label = format!("Video · {}", fmt_size_u64(bytes_len));
                    let raw = if offer.disk_path().is_some() {
                        None
                    } else {
                        Some(offer.payload().to_vec())
                    };
                    (label, offer.disk_filename().map(str::to_string), None, None, raw)
                }
                Kind::File => {
                    if let Some(name) = offer.disk_filename() {
                        let size = fmt_size_u64(offer.metadata().bytes());
                        (
                            format!("{name} · {size}"),
                            Some(name.to_string()),
                            None,
                            None,
                            None,
                        )
                    } else {
                        let (name, data) =
                            protocol::unpack_file(offer.payload()).unwrap_or(("file.bin", &[]));
                        let size = fmt_size_u64(data.len() as u64);
                        (
                            format!("{name} · {size}"),
                            Some(name.to_string()),
                            None,
                            None,
                            Some(data.to_vec()),
                        )
                    }
                }
                _ => {
                    let text = std::str::from_utf8(offer.payload())
                        .unwrap_or("")
                        .to_string();
                    let short: String = text.chars().take(240).collect();
                    (short, Some(text), None, None, None)
                }
            };

        if offer.metadata().kind == Kind::Handoff {
            if let Some(url) = &full_text {
                self.latest_handoff_url = Some(url.clone());
            }
        } else {
            self.latest_clipboard_id = Some(offer.metadata().id.to_string());
            self.latest_clipboard_kind = Some(format!("{:?}", offer.metadata().kind));
            self.latest_clipboard_preview = Some(preview.clone());
            self.latest_clipboard_image = large_preview_url;
        }

        // Avoid duplicate consecutive entries with identical kind + preview.
        if let Some(front) = self.history.front() {
            if front.kind == kind_str && front.preview == preview && front.full_text == full_text {
                return;
            }
        }

        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let saved_path = if let Some(dp) = offer.disk_path() {
            Some(dp.to_string_lossy().into_owned())
        } else if self.quick_save && direction == "in" {
            match offer.metadata().kind {
                Kind::File => {
                    let (name, data) =
                        protocol::unpack_file(offer.payload()).unwrap_or(("file.bin", &[]));
                    write_quick_save(name, data)
                }
                Kind::Video => {
                    let ext = match protocol::video_mime(offer.payload()) {
                        Some("video/webm") => "webm",
                        Some("video/quicktime") => "mov",
                        Some("video/x-msvideo") => "avi",
                        _ => "mp4",
                    };
                    write_quick_save(&format!("icopy-video-{timestamp}.{ext}"), offer.payload())
                }
                _ => None,
            }
        } else {
            None
        };
        // Avoid holding giant (>16 MiB) Quick-Saved files/videos in RAM once persisted on disk.
        let keep_in_ram = match (&saved_path, &raw_image) {
            (Some(_), Some(b)) if b.len() > 16 * 1024 * 1024 => None,
            _ => raw_image,
        };
        self.history.push_front(HistoryItem {
            id: offer.metadata().id.to_string(),
            kind: kind_str.to_string(),
            direction: direction.to_string(),
            preview,
            full_text,
            image_data_url,
            timestamp,
            saved_path,
            raw_image: keep_in_ram,
        });
        while self.history.len() > MAX_HISTORY {
            self.history.pop_back();
        }
        // Keep in-memory raw image payloads within a 24 MiB RAM budget (evict oldest image bytes first).
        let mut total_img_bytes: usize = self
            .history
            .iter()
            .filter_map(|e| e.raw_image.as_ref().map(Vec::len))
            .sum();
        if total_img_bytes > MAX_HISTORY_IMAGE_BYTES {
            for entry in self.history.iter_mut().rev() {
                if total_img_bytes <= MAX_HISTORY_IMAGE_BYTES {
                    break;
                }
                if let Some(raw) = entry.raw_image.take() {
                    total_img_bytes = total_img_bytes.saturating_sub(raw.len());
                }
            }
        }
    }
}

#[cfg(windows)]
fn focus_existing_icopy_window() -> bool {
    use windows_sys::{
        core::BOOL,
        Win32::{
            Foundation::{HWND, LPARAM, RECT},
            UI::WindowsAndMessaging::{
                EnumWindows, GetWindowRect, GetWindowTextW, IsIconic, IsWindowVisible,
                SetForegroundWindow, ShowWindow, SW_RESTORE,
            },
        },
    };
    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let mut buf = [0u16; 256];
        let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if len > 0 {
            let title = String::from_utf16_lossy(&buf[..len as usize]);
            if title.starts_with("ICOPY —") {
                let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                if GetWindowRect(hwnd, &mut rc) != 0
                    && (rc.right - rc.left) >= 400
                    && (rc.bottom - rc.top) >= 300
                {
                    if IsIconic(hwnd) != 0 {
                        ShowWindow(hwnd, SW_RESTORE);
                    }
                    SetForegroundWindow(hwnd);
                    *(lparam as *mut bool) = true;
                    return 0;
                }
            }
        }
        1
    }
    let mut found = false;
    unsafe {
        EnumWindows(Some(enum_proc), (&mut found as *mut bool) as LPARAM);
    }
    found
}

/// Opens the ICOPY dashboard as a clean standalone desktop app window on Windows
/// (via Edge/Chrome `--app=` mode without browser tabs or address bar), focusing
/// an existing ICOPY window if one is already open so duplicates never spawn.
#[cfg(target_os = "macos")]
fn focus_existing_icopy_window_macos(url: &str) -> bool {
    // Only query browsers that are actually installed so macOS never prompts "Where is ...?".
    let installed: Vec<String> = [
        ("Google Chrome", "/Applications/Google Chrome.app"),
        ("Microsoft Edge", "/Applications/Microsoft Edge.app"),
        ("Brave Browser", "/Applications/Brave Browser.app"),
    ]
    .into_iter()
    .filter(|(_, path)| std::path::Path::new(path).exists())
    .map(|(name, _)| format!("\"{name}\""))
    .collect();
    if installed.is_empty() {
        return false;
    }
    let browsers_list = installed.join(", ");
    let host_port = url
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .trim_end_matches('/');
    let script = format!(
        r#"
        set targetUrl to "{host_port}"
        repeat with appName in {{{browsers_list}}}
            if application appName is running then
                try
                    tell application appName
                        repeat with w in windows
                            repeat with t in tabs of w
                                if (URL of t contains targetUrl) or (name of w starts with "ICOPY —") then
                                    set index of w to 1
                                    activate
                                    return "FOUND"
                                end if
                            end repeat
                        end repeat
                    end tell
                end try
            end if
        end repeat
        return "NONE"
        "#
    );
    std::process::Command::new("osascript")
        .args(["-e", &script])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "FOUND")
        .unwrap_or(false)
}

pub fn open_app_window(url: &str) {
    #[cfg(windows)]
    {
        if focus_existing_icopy_window() {
            return;
        }
        use std::path::Path;
        let app_arg = format!("--app={url}");
        let candidates = [
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
            "msedge.exe",
            "chrome.exe",
        ];
        for bin in candidates {
            if bin.contains('\\') && !Path::new(bin).exists() {
                continue;
            }
            if std::process::Command::new(bin)
                .arg(&app_arg)
                .arg("--window-size=1080,780")
                .arg("--disable-features=Translate")
                .spawn()
                .is_ok()
            {
                return;
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        // Prefer the native single-instance macOS app bundle so we never spawn duplicate Chrome windows.
        if std::path::Path::new("/Applications/ICOPY.app/Contents/MacOS/ICOPY").exists() {
            let _ = std::process::Command::new("open")
                .args(["-a", "/Applications/ICOPY.app"])
                .spawn();
            return;
        }
        if focus_existing_icopy_window_macos(url) {
            return;
        }
        use std::path::Path;
        let app_arg = format!("--app={url}");
        let candidates = [
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        ];
        for bin in candidates {
            if !Path::new(bin).exists() {
                continue;
            }
            if std::process::Command::new(bin)
                .arg(&app_arg)
                .arg("--window-size=1080,780")
                .arg("--disable-features=Translate")
                .spawn()
                .is_ok()
            {
                return;
            }
        }
    }
    let _ = open::that(url);
}

pub fn spawn(store: Store, port: u16, open_browser: bool, live: Arc<Mutex<LiveState>>) -> Result<String> {
    live.lock().unwrap().ui_port = port;
    let pin_slot = live.lock().unwrap().pin_slot.clone();
    let _ = icopy::lan::spawn_pin_service(store.clone(), pin_slot);
    // Periodically check whether paired LAN peers still trust this device;
    // if a peer explicitly reports `not_trusted`, auto-remove it locally.
    let trust_store = store.clone();
    thread::spawn(move || loop {
        thread::sleep(Duration::from_secs(5));
        let _ = icopy::lan::sync_peer_trust(&trust_store);
    });
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = TcpListener::bind(addr).with_context(|| format!("binding UI on {addr}"))?;
    let url = format!("http://127.0.0.1:{port}");
    println!("ICOPY UI: {url}");
    if open_browser {
        open_app_window(&url);
    }
    thread::spawn(move || {
        for incoming in listener.incoming() {
            let Ok(stream) = incoming else {
                continue;
            };
            let store = store.clone();
            let live = live.clone();
            thread::spawn(move || {
                let _ = handle_client(stream, &store, &live);
            });
        }
    });
    Ok(url)
}

fn handle_client(mut stream: TcpStream, store: &Store, live: &Arc<Mutex<LiveState>>) -> Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(75)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(75)));

    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let path = parts.next().unwrap_or("/");

    let mut content_length = 0u64;
    let mut range_header: Option<String> = None;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse().unwrap_or(0);
            } else if k.eq_ignore_ascii_case("range") {
                range_header = Some(v.trim().to_string());
            }
        }
    }

    // Unlimited-size LAN media upload: stream bodies > 24 MiB straight to a temp file while
    // computing SHA-256 on the fly so Offer creation needs ZERO second disk read pass!
    if method == "POST"
        && path.starts_with("/api/send-media")
        && content_length > protocol::STREAM_DISK_THRESHOLD
    {
        let tmp_path = std::env::temp_dir().join(format!("icopy-upload-{}.tmp", uuid::Uuid::new_v4()));
        let stream_res = (|| -> Result<Value> {
            let query = path.split_once('?').map(|(_, q)| q).unwrap_or("");
            let mut peer = "__ALL__";
            let mut kind_str = "auto";
            let mut filename = String::from("file.bin");
            for pair in query.split('&') {
                if let Some((k, v)) = pair.split_once('=') {
                    if k == "peer" && !v.is_empty() {
                        peer = v;
                    } else if k == "kind" && !v.is_empty() {
                        kind_str = v;
                    } else if k == "name" && !v.is_empty() {
                        filename = url_decode_param(v);
                    }
                }
            }
            let safe_name = protocol::sanitize_filename(&filename);
            let name_bytes = safe_name.as_bytes();
            anyhow::ensure!(name_bytes.len() <= 255, "filename too long");

            // Compute both file-prefixed and raw SHA-256 on the fly when kind=="auto" so
            // we can pick Kind::Video vs Kind::File from the first 16 bytes with ZERO extra read!
            let mut raw_hasher = ring::digest::Context::new(&ring::digest::SHA256);
            let mut file_hasher = ring::digest::Context::new(&ring::digest::SHA256);
            file_hasher.update(&(name_bytes.len() as u16).to_be_bytes());
            file_hasher.update(name_bytes);
            let mut head16 = Vec::with_capacity(16);
            let mut copied = 0u64;
            {
                let mut f = std::io::BufWriter::with_capacity(
                    2 * 1024 * 1024,
                    std::fs::File::create(&tmp_path)?,
                );
                let mut buf = vec![0u8; 2 * 1024 * 1024];
                let mut remaining = content_length;
                while remaining > 0 {
                    let want = (remaining as usize).min(buf.len());
                    let n = reader.read(&mut buf[..want])?;
                    if n == 0 {
                        break;
                    }
                    if head16.len() < 16 {
                        let take = (16 - head16.len()).min(n);
                        head16.extend_from_slice(&buf[..take]);
                    }
                    raw_hasher.update(&buf[..n]);
                    file_hasher.update(&buf[..n]);
                    f.write_all(&buf[..n])?;
                    copied += n as u64;
                    remaining -= n as u64;
                }
                anyhow::ensure!(copied == content_length, "incomplete upload body");
                f.flush()?;
            }
            let kind = match kind_str {
                "video" => Kind::Video,
                "file" => Kind::File,
                _ => {
                    if protocol::video_mime(&head16).is_some() {
                        Kind::Video
                    } else {
                        Kind::File
                    }
                }
            };
            let (total_bytes, digest) = if kind == Kind::File {
                (
                    2u64 + name_bytes.len() as u64 + copied,
                    file_hasher.finish().as_ref().try_into().unwrap(),
                )
            } else {
                (copied, raw_hasher.finish().as_ref().try_into().unwrap())
            };
            let offer = Offer::from_disk_file_prehashed(
                kind,
                &tmp_path,
                Some(&safe_name),
                total_bytes,
                digest,
                &head16,
            )?;
            live.lock().unwrap().record(&offer, "out");
            if peer == "__ALL__" || peer.eq_ignore_ascii_case("all") {
                let (sent, total) = push_to_all(store, live, &offer)?;
                return Ok(json!({ "ok": true, "kind": kind, "sent": sent, "total": total }));
            }
            push_to_peer(store, live, peer, &offer)?;
            Ok(json!({ "ok": true, "kind": kind, "sent": 1, "total": 1 }))
        })();
        let _ = std::fs::remove_file(&tmp_path);
        let (status, content_type, payload) = json_response(stream_res);
        let header = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
            payload.len()
        );
        stream.write_all(header.as_bytes())?;
        stream.write_all(&payload)?;
        stream.flush()?;
        return Ok(());
    }

    let capped_len = content_length.min(protocol::STREAM_DISK_THRESHOLD + 1024 * 1024) as usize;
    let mut body = vec![0u8; capped_len];
    if capped_len > 0 {
        reader.read_exact(&mut body)?;
    }

    // Serve media with full HTTP 206 Partial Content (Range) support so <video> plays & scrubs cleanly.
    if (method == "GET" || method == "HEAD")
        && (path.starts_with("/api/history/image?id=") || path.starts_with("/api/history/media?id="))
    {
        let raw_id = path.split_once("?id=").map(|(_, v)| v).unwrap_or("");
        let id = raw_id.split('&').next().unwrap_or(raw_id);
        let download = path.contains("download=1");
        if let Some((mime, filename, bytes)) = api_history_media(live, id) {
            let total = bytes.len();
            let safe = protocol::sanitize_filename(&filename).replace('"', "_");
            let disp = if download || mime == "application/octet-stream" {
                format!("Content-Disposition: attachment; filename=\"{safe}\"\r\n")
            } else {
                format!("Content-Disposition: inline; filename=\"{safe}\"\r\n")
            };
            if let Some((start, end)) = range_header
                .as_deref()
                .and_then(|r| parse_byte_range(r, total))
            {
                let slice = &bytes[start..=end];
                let header = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Type: {mime}\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\n{disp}Cache-Control: private, max-age=60\r\nConnection: close\r\n\r\n",
                    slice.len()
                );
                stream.write_all(header.as_bytes())?;
                if method != "HEAD" {
                    stream.write_all(slice)?;
                }
                stream.flush()?;
                return Ok(());
            }
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nAccept-Ranges: bytes\r\nContent-Length: {total}\r\n{disp}Cache-Control: private, max-age=60\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(header.as_bytes())?;
            if method != "HEAD" {
                stream.write_all(&bytes)?;
            }
            stream.flush()?;
            return Ok(());
        }
        let err_body = json!({ "error": "media not found" }).to_string();
        let header = format!(
            "HTTP/1.1 404 Not Found\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
            err_body.len()
        );
        stream.write_all(header.as_bytes())?;
        stream.write_all(err_body.as_bytes())?;
        stream.flush()?;
        return Ok(());
    }

    let (status, content_type, payload) = match (method, path) {
        ("GET", "/") | ("GET", "/index.html") => {
            ("200 OK", "text/html; charset=utf-8", INDEX_HTML.as_bytes().to_vec())
        }
        ("GET", "/favicon.ico") => {
            ("200 OK", "image/x-icon", FAVICON_ICO.to_vec())
        }
        ("GET", "/api/state") => match api_state(store, live) {
            Ok(v) => ("200 OK", "application/json; charset=utf-8", v.to_string().into_bytes()),
            Err(e) => (
                "500 Internal Server Error",
                "application/json; charset=utf-8",
                json!({ "error": format!("{e:#}") }).to_string().into_bytes(),
            ),
        },
        ("GET", p) if p.starts_with("/api/history/image?id=") || p.starts_with("/api/history/media?id=") => {
            let id = p.split_once("?id=").map(|(_, v)| v).unwrap_or("");
            match api_history_image(live, id) {
                Some((mime, bytes)) => ("200 OK", mime, bytes),
                None => (
                    "404 Not Found",
                    "application/json; charset=utf-8",
                    json!({ "error": "media not found" }).to_string().into_bytes(),
                ),
            }
        }
        ("POST", p) if p.starts_with("/api/send-media") => {
            json_response(api_send_media(store, live, p, &body))
        }
        ("POST", "/api/lang") => json_response(api_lang(store, &body)),
        ("POST", "/api/pair") => json_response(api_pair(store, &body)),
        ("POST", "/api/revoke") => json_response(api_revoke(store, &body)),
        ("POST", "/api/lan/scan") => json_response(api_lan_scan(store)),
        ("POST", "/api/lan/register-peer") => json_response(api_lan_register_peer(store, &body)),
        ("GET", "/api/direct-wifi/status") => json_response(Ok(serde_json::to_value(icopy::direct_hotspot::status()).unwrap_or_default())),
        ("POST", "/api/direct-wifi/start") => json_response(api_direct_wifi_start(&body)),
        ("POST", "/api/direct-wifi/stop") => json_response(Ok(serde_json::to_value(icopy::direct_hotspot::stop()).unwrap_or_default())),
        ("POST", "/api/pin/start") => json_response(api_pin_start(live)),
        ("POST", "/api/pin/request") => json_response(api_pin_request(&body)),
        ("POST", "/api/pin/cancel") => json_response(api_pin_cancel(live)),
        ("POST", "/api/pin/cancel-remote") => json_response(api_pin_cancel_remote(&body)),
        ("POST", "/api/pin/connect") => json_response(api_pin_connect(store, &body)),
        ("POST", "/api/pair/request-direct") => json_response(api_pair_request_direct(store, &body)),
        ("POST", "/api/pair/respond") => json_response(api_pair_respond(live, &body)),
        ("POST", "/api/pair/qr") => json_response(api_pair_qr(store, &body)),
        ("POST", "/api/send") => json_response(api_send(store, live, &body)),
        ("POST", "/api/handoff") => json_response(api_handoff(store, live, &body)),
        ("POST", "/api/open-handoff") => json_response(api_open_handoff(live)),
        ("POST", "/api/history/clear") => json_response(api_history_clear(live)),
        ("POST", "/api/history/delete") => json_response(api_history_delete(live, &body)),
        ("POST", "/api/history/copy") => json_response(api_history_copy(live, &body)),
        ("POST", "/api/history/open") => json_response(api_history_open(live, &body)),
        ("POST", "/api/history/reveal") => json_response(api_history_reveal(live, &body)),
        ("POST", "/api/transfer/cancel") => json_response(api_transfer_cancel(&body)),
        ("POST", "/api/settings/quick-save") => json_response(api_set_quick_save(live, &body)),
        ("POST", "/api/web-share/start") => json_response(api_web_share_start(live)),
        ("POST", "/api/web-share/stop") => json_response(api_web_share_stop(live)),
        ("POST", "/api/continuity/scan") => json_response(api_continuity_scan(store)),
        #[cfg(feature = "continuity-experimental")]
        ("POST", "/api/continuity/keygen") => json_response(api_continuity_keygen(store)),
        #[cfg(feature = "continuity-experimental")]
        ("POST", "/api/continuity/import-keys") => {
            json_response(api_continuity_import(store, &body))
        }
        #[cfg(feature = "continuity-experimental")]
        ("POST", "/api/continuity/advertise") => json_response(api_continuity_advertise(store)),
        #[cfg(feature = "cloud")]
        ("GET", p) if p.starts_with("/api/auth/callback?") => {
            match api_auth_callback(store, live, p) {
                Ok(msg) => (
                    "200 OK",
                    "text/html; charset=utf-8",
                    format!("<!doctype html><html><body style='font-family:sans-serif;padding:40px;text-align:center'><h2>{msg}</h2><p>You can close this tab and return to ICOPY.</p></body></html>").into_bytes(),
                ),
                Err(err) => (
                    "400 Bad Request",
                    "text/html; charset=utf-8",
                    format!("<!doctype html><html><body style='font-family:sans-serif;padding:40px;text-align:center'><h2>Sign-in failed</h2><p>{err:#}</p></body></html>").into_bytes(),
                ),
            }
        }
        #[cfg(feature = "cloud")]
        ("POST", "/api/auth/login") => json_response(api_auth_login(store, live, &body)),
        #[cfg(feature = "cloud")]
        ("POST", "/api/auth/register") => json_response(api_auth_password(store, &body, true)),
        #[cfg(feature = "cloud")]
        ("POST", "/api/auth/password-login") => json_response(api_auth_password(store, &body, false)),
        #[cfg(feature = "cloud")]
        ("POST", "/api/auth/forgot-password") => json_response(api_auth_forgot_password(store, &body)),
        #[cfg(feature = "cloud")]
        ("POST", "/api/auth/reset-password") => json_response(api_auth_reset_password(store, &body)),
        #[cfg(feature = "cloud")]
        ("POST", "/api/auth/setup-vault") => json_response(api_auth_setup_vault(store, &body)),
        #[cfg(feature = "cloud")]
        ("POST", "/api/auth/unlock") => json_response(api_auth_unlock(store, &body)),
        #[cfg(feature = "cloud")]
        ("POST", "/api/auth/sync-devices") => json_response(api_auth_sync_devices(store)),
        #[cfg(feature = "cloud")]
        ("POST", "/api/auth/server-url") => json_response(api_auth_server_url(store, &body)),
        #[cfg(feature = "cloud")]
        ("POST", "/api/auth/sync-mode") => json_response(api_auth_sync_mode(store, &body)),
        #[cfg(feature = "cloud")]
        ("POST", "/api/auth/logout") => json_response(api_auth_logout(store, live)),
        #[cfg(feature = "cloud")]
        ("POST", "/api/auth/delete-account") => json_response(api_auth_delete_account(store, live)),
        _ => (
            "404 Not Found",
            "application/json; charset=utf-8",
            json!({ "error": "not found" }).to_string().into_bytes(),
        ),
    };

    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(&payload)?;
    stream.flush()?;
    Ok(())
}

fn json_response(result: Result<Value>) -> (&'static str, &'static str, Vec<u8>) {
    match result {
        Ok(value) => (
            "200 OK",
            "application/json; charset=utf-8",
            value.to_string().into_bytes(),
        ),
        Err(err) => (
            "400 Bad Request",
            "application/json; charset=utf-8",
            json!({ "error": err.to_string() }).to_string().into_bytes(),
        ),
    }
}

fn parse_body(body: &[u8]) -> Result<Value> {
    if body.is_empty() {
        return Ok(json!({}));
    }
    Ok(serde_json::from_slice(body)?)
}

fn api_state(store: &Store, live: &Arc<Mutex<LiveState>>) -> Result<Value> {
    let active = i18n::current();
    let locales: Vec<_> = i18n::available()
        .into_iter()
        .map(|l| json!({ "code": l.code, "name": l.name }))
        .collect();
    #[cfg(feature = "continuity-experimental")]
    let continuity_json = {
        let (cont_state, bridge, keystore) = continuity::status(store.root_dir());
        let keys = continuity::ContinuityKeyStore::load(store.root_dir()).unwrap_or_default();
        json!({
            "state": cont_state.label(),
            "ready": keys.has_keys(),
            "bridge": bridge,
            "keystore": keystore.to_string_lossy(),
            "rapport_id": keys.rapport_id,
        })
    };
    #[cfg(not(feature = "continuity-experimental"))]
    let continuity_json = json!({
        "state": "disabled_in_store_build",
        "ready": false,
        "bridge": "none",
        "keystore": "",
        "rapport_id": null,
    });
    let live_snap = live.lock().unwrap().clone();

    #[cfg(all(target_os = "macos", feature = "continuity-experimental"))]
    let safari_url = icopy::macos_continuity::active_safari_url()
        .ok()
        .flatten();
    #[cfg(not(all(target_os = "macos", feature = "continuity-experimental")))]
    let safari_url: Option<String> = None;

    #[cfg(feature = "cloud")]
    let account_json = {
        let acc = icopy::cloud::AccountState::load(store.root_dir()).unwrap_or_default();
        let signed_in = acc.is_signed_in();
        let relay_status = if signed_in {
            live_snap
                .relay
                .as_ref()
                .map(|r| r.status())
                .unwrap_or_default()
        } else {
            icopy::cloud::RelayStatus::Disabled
        };
        let online_devices = if signed_in {
            live_snap
                .relay
                .as_ref()
                .map(|r| r.online_devices())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        json!({
            "configured": acc.is_cloud_configured(),
            "signed_in": acc.is_signed_in(),
            "unlocked": acc.is_unlocked(),
            "email": acc.email,
            "provider": acc.provider,
            "server_url": acc.server_url,
            "sync_mode": acc.sync_mode,
            "has_vault": acc.vault.is_some(),
            "relay_status": relay_status,
            "online_devices": online_devices,
            "account_devices": acc.account_devices,
        })
    };
    #[cfg(not(feature = "cloud"))]
    let account_json = json!({ "enabled": false });

    let peers: Vec<_> = store
        .peers()?
        .into_iter()
        .map(|id| json!({ "id": id, "name": store.peer_name(&id) }))
        .collect();

    let active_pin = {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let mut guard = live_snap.pin_slot.lock().unwrap();
        match guard.as_ref() {
            Some(ap) if now < ap.expires_at => Some(json!({
                "mode": if ap.is_approval() { "approval" } else { "pin" },
                "pin": ap.pin,
                "requester_name": ap.requester_name,
                "expires_in": ap.expires_at.saturating_sub(now),
            })),
            Some(_) => {
                *guard = None;
                None
            }
            None => None,
        }
    };

    Ok(json!({
        "platform": std::env::consts::OS,
        "device_name": icopy::lan::local_device_name(),
        "lang": {
            "code": active.code,
            "name": active.name,
            "available": locales,
            "external_dir": i18n::external_dir().to_string_lossy(),
            "strings": i18n::active_strings(),
        },
        "identity": {
            "fingerprint": store.fingerprint()?,
            "code": store.pairing_code()?,
        },
        "peers": peers,
        "safari_url": safari_url,
        "live": {
            "background_sync": live_snap.background_sync,
            "quick_save": live_snap.quick_save,
            "localsend_active": live_snap.localsend_active,
            "latest_clipboard_id": live_snap.latest_clipboard_id,
            "latest_clipboard_kind": live_snap.latest_clipboard_kind,
            "latest_clipboard_preview": live_snap.latest_clipboard_preview,
            "latest_clipboard_image": live_snap.latest_clipboard_image,
            "latest_handoff_url": live_snap.latest_handoff_url,
            "history": live_snap.history,
            "active_pin": active_pin,
            "active_transfers": icopy::lan::active_transfers(),
            "web_share": live_snap.web_share.status(),
        },
        "continuity": continuity_json,
        "account": account_json,
    }))
}

fn api_lang(store: &Store, body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let code = data["code"]
        .as_str()
        .ok_or_else(|| anyhow!("missing code"))?;
    let info = if code == "auto" {
        i18n::set_auto(store.root_dir())?
    } else {
        i18n::set_language(store.root_dir(), code)?
    };
    Ok(json!({ "code": info.code, "name": info.name }))
}

fn api_pair(store: &Store, body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let code = data["code"].as_str().ok_or_else(|| anyhow!("missing code"))?;
    let fp = data["fingerprint"]
        .as_str()
        .ok_or_else(|| anyhow!("missing fingerprint"))?;
    let id = store.trust(code, fp)?;
    Ok(json!({ "id": id }))
}

fn api_revoke(store: &Store, body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let peer = data["peer"].as_str().ok_or_else(|| anyhow!("missing peer"))?;
    icopy::lan::notify_peer_revoke(store, peer);
    store.revoke(peer)?;
    Ok(json!({ "ok": true }))
}

fn api_lan_register_peer(store: &Store, body: &[u8]) -> Result<Value> {
    let data: Value = serde_json::from_slice(body)?;
    let peer = data["peer"].as_str().context("missing peer")?;
    let addr: SocketAddr = data["addr"].as_str().context("missing addr")?.parse()?;
    let name = data["name"].as_str().filter(|s| !s.trim().is_empty());
    let _ = store.set_peer_address(peer, addr);
    if let Some(n) = name {
        let _ = store.set_peer_name(peer, n);
    }
    icopy::lan::peer_registry().upsert(peer, name, addr);
    Ok(json!({ "ok": true }))
}

fn api_direct_wifi_start(body: &[u8]) -> Result<Value> {
    let data: Value = if body.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(body).unwrap_or_else(|_| json!({}))
    };
    let ssid = data["ssid"].as_str();
    let pass = data["password"].as_str();
    let st = icopy::direct_hotspot::start(ssid, pass)?;
    Ok(serde_json::to_value(st)?)
}

fn api_lan_scan(store: &Store) -> Result<Value> {
    let self_id = store.fingerprint()?;
    let peers = icopy::lan::scan_lan(&self_id, Duration::from_secs(2))?;
    let list: Vec<_> = peers
        .into_iter()
        .map(|p| {
            json!({
                "id": p.id,
                "name": p.name,
                "ip": p.address.ip().to_string(),
                "port": p.address.port(),
            })
        })
        .collect();
    Ok(json!({ "devices": list }))
}

fn api_pin_start(live: &Arc<Mutex<LiveState>>) -> Result<Value> {
    let slot = live.lock().unwrap().pin_slot.clone();
    let active = icopy::lan::activate_pin(&slot, None)?;
    let local_ip = icopy::lan::detect_local_ipv4()
        .map(std::net::IpAddr::V4)
        .unwrap_or_else(|| std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
    let name = icopy::lan::local_device_name();
    let qr_payload = icopy::lan::build_pair_qr_uri(local_ip, &active.pin, &name);
    let qr_svg = icopy::web_share::render_qr_svg(&qr_payload);
    Ok(json!({
        "pin": active.pin,
        "ip": local_ip.to_string(),
        "port": icopy::lan::PIN_PORT,
        "expires_secs": 120,
        "qr_payload": qr_payload,
        "qr_svg": qr_svg,
    }))
}

fn api_pair_qr(store: &Store, body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let payload = data["payload"]
        .as_str()
        .ok_or_else(|| anyhow!("missing QR payload"))?;
    let id = icopy::lan::pair_with_qr(store, payload)?;
    let device_name = store.peer_name(&id);
    Ok(json!({ "ok": true, "id": id, "device_name": device_name }))
}

fn api_pin_request(body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let ip_str = data["ip"].as_str().ok_or_else(|| anyhow!("missing ip"))?;
    let ip: std::net::IpAddr = ip_str.trim().parse().context("invalid IP address")?;
    let device_name = icopy::lan::request_pin_on_peer(ip)?;
    Ok(json!({ "ok": true, "device_name": device_name }))
}

fn api_pin_cancel(live: &Arc<Mutex<LiveState>>) -> Result<Value> {
    let slot = live.lock().unwrap().pin_slot.clone();
    *slot.lock().unwrap() = None;
    Ok(json!({ "ok": true }))
}

fn api_pin_cancel_remote(body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let ip_str = data["ip"].as_str().ok_or_else(|| anyhow!("missing ip"))?;
    let ip: std::net::IpAddr = ip_str.trim().parse().context("invalid IP address")?;
    icopy::lan::cancel_pin_on_peer(ip);
    Ok(json!({ "ok": true }))
}

fn api_pin_connect(store: &Store, body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let ip_str = data["ip"].as_str().ok_or_else(|| anyhow!("missing ip"))?;
    let pin = data["pin"].as_str().ok_or_else(|| anyhow!("missing pin"))?;
    let ip: std::net::IpAddr = ip_str.trim().parse().context("invalid IP address")?;
    let id = icopy::lan::pair_with_pin(store, ip, pin)?;
    Ok(json!({ "ok": true, "id": id }))
}

fn api_pair_request_direct(store: &Store, body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let ip_str = data["ip"].as_str().ok_or_else(|| anyhow!("missing ip"))?;
    let ip: std::net::IpAddr = ip_str.trim().parse().context("invalid IP address")?;
    let id = icopy::lan::request_direct_pair(store, ip)?;
    let name = store.peer_name(&id);
    Ok(json!({ "ok": true, "id": id, "device_name": name }))
}

fn api_pair_respond(live: &Arc<Mutex<LiveState>>, body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let accept = data["accept"]
        .as_bool()
        .ok_or_else(|| anyhow!("missing accept"))?;
    let slot = live.lock().unwrap().pin_slot.clone();
    let handled = icopy::lan::respond_pair_request(&slot, accept);
    Ok(json!({ "ok": true, "handled": handled, "accepted": accept }))
}

fn push_to_peer(store: &Store, live: &Arc<Mutex<LiveState>>, peer: &str, offer: &Offer) -> Result<()> {
    #[cfg(feature = "cloud")]
    {
        let relay = live.lock().unwrap().relay.clone();
        return store.push_smart(peer, None, offer, relay.as_ref());
    }
    #[cfg(not(feature = "cloud"))]
    {
        let _ = live;
        store.push(peer, None, offer)
    }
}

fn push_to_all(store: &Store, live: &Arc<Mutex<LiveState>>, offer: &Offer) -> Result<(usize, usize)> {
    #[cfg(feature = "cloud")]
    {
        let relay = live.lock().unwrap().relay.clone();
        let results = store.push_all_smart(offer, relay.as_ref())?;
        if results.is_empty() {
            return Err(anyhow!("no paired devices"));
        }
        let total = results.len();
        let mut sent = 0usize;
        let mut last_err = None;
        for (_, res) in results {
            match res {
                Ok(()) => sent += 1,
                Err(e) => last_err = Some(e),
            }
        }
        if sent == 0 {
            return Err(last_err.unwrap_or_else(|| anyhow!("failed to send to any device")));
        }
        return Ok((sent, total));
    }
    #[cfg(not(feature = "cloud"))]
    {
        let peers = store.peers()?;
        if peers.is_empty() {
            return Err(anyhow!("no paired devices"));
        }
        let total = peers.len();
        let results: Vec<Result<()>> = thread::scope(|scope| {
            let handles: Vec<_> = peers
                .into_iter()
                .map(|id| scope.spawn(move || push_to_peer(store, live, &id, offer)))
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap_or_else(|_| Err(anyhow!("peer send thread panicked"))))
                .collect()
        });
        let mut sent = 0usize;
        let mut last_err = None;
        for res in results {
            match res {
                Ok(()) => sent += 1,
                Err(e) => last_err = Some(e),
            }
        }
        if sent == 0 {
            return Err(last_err.unwrap_or_else(|| anyhow!("failed to send to any device")));
        }
        Ok((sent, total))
    }
}

fn fmt_size_u64(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.2} GiB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KiB", (bytes + 1023) / 1024)
    }
}

#[allow(dead_code)]
fn api_send_media_disk(
    store: &Store,
    live: &Arc<Mutex<LiveState>>,
    path: &str,
    tmp_path: &std::path::Path,
) -> Result<Value> {
    let query = path.split_once('?').map(|(_, q)| q).unwrap_or("");
    let mut peer = "__ALL__";
    let mut kind_str = "auto";
    let mut filename = String::from("file.bin");
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == "peer" && !v.is_empty() {
                peer = v;
            } else if k == "kind" && !v.is_empty() {
                kind_str = v;
            } else if (k == "name" || k == "filename") && !v.is_empty() {
                filename = url_decode_param(v);
            }
        }
    }
    let kind = match kind_str {
        "video" => Kind::Video,
        "file" => Kind::File,
        _ => {
            let mut head = [0u8; 16];
            let n = std::fs::File::open(tmp_path)
                .and_then(|mut f| f.read(&mut head))
                .unwrap_or(0);
            if protocol::video_mime(&head[..n]).is_some() {
                Kind::Video
            } else {
                Kind::File
            }
        }
    };
    let offer = Offer::from_disk_file(kind, tmp_path, Some(&filename))?;
    live.lock().unwrap().record(&offer, "out");
    if peer == "__ALL__" || peer.eq_ignore_ascii_case("all") {
        let (sent, total) = push_to_all(store, live, &offer)?;
        return Ok(json!({ "ok": true, "kind": kind, "sent": sent, "total": total }));
    }
    push_to_peer(store, live, peer, &offer)?;
    Ok(json!({ "ok": true, "kind": kind, "sent": 1, "total": 1 }))
}

fn api_send_media(store: &Store, live: &Arc<Mutex<LiveState>>, path: &str, body: &[u8]) -> Result<Value> {
    let query = path.split_once('?').map(|(_, q)| q).unwrap_or("");
    let mut peer = "__ALL__";
    let mut kind_str = "auto";
    let mut filename = String::from("file.bin");
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == "peer" && !v.is_empty() {
                peer = v;
            } else if k == "kind" && !v.is_empty() {
                kind_str = v;
            } else if (k == "name" || k == "filename") && !v.is_empty() {
                filename = url_decode_param(v);
            }
        }
    }
    let offer = match kind_str {
        "video" => Offer::new(Kind::Video, body.to_vec())?,
        "image" => Offer::new(Kind::Image, body.to_vec())?,
        "file" => Offer::file(&filename, body)?,
        _ => {
            if protocol::video_mime(body).is_some() {
                Offer::new(Kind::Video, body.to_vec())?
            } else if protocol::decode_image(body).is_ok() {
                Offer::new(Kind::Image, body.to_vec())?
            } else {
                Offer::file(&filename, body)?
            }
        }
    };
    let kind = offer.metadata().kind;
    live.lock().unwrap().record(&offer, "out");
    if peer == "__ALL__" || peer.eq_ignore_ascii_case("all") {
        let (sent, total) = push_to_all(store, live, &offer)?;
        return Ok(json!({ "ok": true, "kind": kind, "sent": sent, "total": total }));
    }
    push_to_peer(store, live, peer, &offer)?;
    Ok(json!({ "ok": true, "kind": kind, "sent": 1, "total": 1 }))
}

fn url_decode_param(s: &str) -> String {
    let mut out = Vec::with_capacity(s.len());
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(hex) = std::str::from_utf8(&b[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        } else if b[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn api_send(store: &Store, live: &Arc<Mutex<LiveState>>, body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let peer = data["peer"].as_str().ok_or_else(|| anyhow!("missing peer"))?;
    let text = data["text"].as_str().ok_or_else(|| anyhow!("missing text"))?;
    let offer = Offer::new(protocol::text_kind(text), text.as_bytes().to_vec())?;
    if peer == "__ALL__" || peer.eq_ignore_ascii_case("all") {
        let (sent, total) = push_to_all(store, live, &offer)?;
        return Ok(json!({ "ok": true, "sent": sent, "total": total }));
    }
    push_to_peer(store, live, peer, &offer)?;
    Ok(json!({ "ok": true, "sent": 1, "total": 1 }))
}

fn api_handoff(store: &Store, live: &Arc<Mutex<LiveState>>, body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let peer = data["peer"].as_str().ok_or_else(|| anyhow!("missing peer"))?;
    let url = data["url"].as_str().ok_or_else(|| anyhow!("missing url"))?;
    let offer = Offer::handoff(url)?;
    if peer == "__ALL__" || peer.eq_ignore_ascii_case("all") {
        let (sent, total) = push_to_all(store, live, &offer)?;
        return Ok(json!({ "ok": true, "url": url, "sent": sent, "total": total }));
    }
    push_to_peer(store, live, peer, &offer)?;
    Ok(json!({ "ok": true, "url": url, "sent": 1, "total": 1 }))
}

fn api_open_handoff(live: &Arc<Mutex<LiveState>>) -> Result<Value> {
    let url = live
        .lock()
        .unwrap()
        .latest_handoff_url
        .clone()
        .ok_or_else(|| anyhow!("no received Safari Handoff URL"))?;
    open::that(&url)?;
    Ok(json!({ "ok": true, "url": url }))
}

fn api_history_clear(live: &Arc<Mutex<LiveState>>) -> Result<Value> {
    live.lock().unwrap().history.clear();
    Ok(json!({ "ok": true }))
}

fn api_history_delete(live: &Arc<Mutex<LiveState>>, body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let id = data["id"].as_str().ok_or_else(|| anyhow!("missing id"))?;
    live.lock().unwrap().history.retain(|item| item.id != id);
    Ok(json!({ "ok": true }))
}

fn api_history_media(live: &Arc<Mutex<LiveState>>, id: &str) -> Option<(&'static str, String, Vec<u8>)> {
    let entry = live
        .lock()
        .ok()?
        .history
        .iter()
        .find(|entry| entry.id == id)
        .cloned()?;
    let bytes = entry
        .raw_image
        .or_else(|| entry.saved_path.as_deref().and_then(|p| std::fs::read(p).ok()))?;
    if entry.kind == "file" {
        let name = entry.full_text.unwrap_or_else(|| "file.bin".to_string());
        let ext = name
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        let mime = match ext.as_str() {
            "pdf" => "application/pdf",
            "txt" | "md" | "json" | "csv" | "log" | "xml" | "yaml" | "yml" | "toml"
            | "js" | "mjs" | "ts" | "tsx" | "jsx" | "rs" | "py" | "kt" | "swift"
            | "java" | "c" | "cpp" | "h" | "hpp" | "sh" | "zsh" | "bash" | "sql"
            | "css" | "ini" | "conf" | "env" => "text/plain; charset=utf-8",
            "html" | "htm" => "text/plain; charset=utf-8",
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "webp" => "image/webp",
            "gif" => "image/gif",
            "bmp" => "image/bmp",
            "ico" => "image/x-icon",
            "svg" => "image/svg+xml",
            "mp4" | "m4v" => "video/mp4",
            "mov" => "video/quicktime",
            "webm" => "video/webm",
            "mp3" => "audio/mpeg",
            "m4a" => "audio/mp4",
            "wav" => "audio/wav",
            "ogg" => "audio/ogg",
            "aac" => "audio/aac",
            "flac" => "audio/flac",
            _ => "application/octet-stream",
        };
        return Some((mime, name, bytes));
    }
    let mime = if let Some(vmime) = protocol::video_mime(&bytes) {
        vmime
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif"
    } else if bytes.starts_with(b"\xFF\xD8\xFF") {
        "image/jpeg"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        "image/webp"
    } else if bytes.starts_with(&[0x00, 0x00, 0x01, 0x00]) {
        "image/x-icon"
    } else if bytes.starts_with(b"BM") {
        "image/bmp"
    } else {
        "image/png"
    };
    let ext = match mime {
        "video/quicktime" => "mov",
        "video/webm" => "webm",
        "video/mp4" => "mp4",
        "image/gif" => "gif",
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        _ => "png",
    };
    let name = format!("icopy_{}.{ext}", &id[..id.len().min(8)]);
    Some((mime, name, bytes))
}

fn api_history_image(live: &Arc<Mutex<LiveState>>, id: &str) -> Option<(&'static str, Vec<u8>)> {
    api_history_media(live, id).map(|(m, _, b)| (m, b))
}

fn materialize_history_file(live: &Arc<Mutex<LiveState>>, id: &str) -> Result<(String, std::path::PathBuf)> {
    if let Some(existing) = live
        .lock()
        .unwrap()
        .history
        .iter()
        .find(|e| e.id == id)
        .and_then(|e| e.saved_path.clone())
    {
        let p = std::path::PathBuf::from(&existing);
        if p.exists() {
            let safe = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file.bin")
                .to_string();
            return Ok((safe, p));
        }
    }
    let (_, filename, bytes) =
        api_history_media(live, id).ok_or_else(|| anyhow!("file not found in history"))?;
    let safe = protocol::sanitize_filename(&filename);
    let dir = directories::UserDirs::new()
        .and_then(|u| u.download_dir().map(|d| d.join("ICOPY")))
        .unwrap_or_else(|| std::env::temp_dir().join("ICOPY"));
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(&safe);
    std::fs::write(&path, &bytes)?;
    Ok((safe, path))
}

fn api_transfer_cancel(body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let id = data["id"].as_str().ok_or_else(|| anyhow!("missing id"))?;
    let cancelled = icopy::lan::cancel_transfer(id);
    Ok(json!({ "ok": true, "cancelled": cancelled }))
}

fn api_set_quick_save(live: &Arc<Mutex<LiveState>>, body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let enabled = data["enabled"]
        .as_bool()
        .ok_or_else(|| anyhow!("missing enabled"))?;
    live.lock().unwrap().quick_save = enabled;
    Ok(json!({ "ok": true, "quick_save": enabled }))
}

fn api_web_share_start(live: &Arc<Mutex<LiveState>>) -> Result<Value> {
    let (handle, events_tx) = {
        let g = live.lock().unwrap();
        let tx = g
            .events_tx
            .clone()
            .ok_or_else(|| anyhow!("event loop not ready"))?;
        (g.web_share.clone(), tx)
    };
    let live_ref = Arc::clone(live);
    let provider: Arc<dyn Fn() -> Option<icopy::web_share::SharedItem> + Send + Sync> =
        Arc::new(move || {
            let g = live_ref.lock().unwrap();
            let front = g.history.front()?.clone();
            drop(g);
            if front.kind == "text" || front.kind == "url" || front.kind == "handoff" {
                let txt = front.full_text.unwrap_or(front.preview);
                return Some(icopy::web_share::SharedItem {
                    kind: front.kind,
                    filename: "icopy-clipboard.txt".to_string(),
                    mime: "text/plain; charset=utf-8".to_string(),
                    bytes: txt.as_bytes().to_vec(),
                    text: Some(txt),
                });
            }
            let (mime, filename, bytes) = api_history_media(&live_ref, &front.id)?;
            Some(icopy::web_share::SharedItem {
                kind: front.kind,
                filename,
                mime: mime.to_string(),
                text: None,
                bytes,
            })
        });
    let info = handle.start(events_tx, provider, 900)?;
    Ok(serde_json::to_value(info)?)
}

fn api_web_share_stop(live: &Arc<Mutex<LiveState>>) -> Result<Value> {
    live.lock().unwrap().web_share.stop();
    Ok(json!({ "ok": true }))
}

fn api_history_open(live: &Arc<Mutex<LiveState>>, body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let id = data["id"].as_str().ok_or_else(|| anyhow!("missing id"))?;
    let (safe, path) = materialize_history_file(live, id)?;
    open::that(&path).context("could not open file with system app")?;
    Ok(json!({ "ok": true, "filename": safe, "path": path.display().to_string() }))
}

fn api_history_reveal(live: &Arc<Mutex<LiveState>>, body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let id = data["id"].as_str().ok_or_else(|| anyhow!("missing id"))?;
    let (safe, path) = materialize_history_file(live, id)?;
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("-R")
            .arg(&path)
            .spawn()
            .context("could not reveal file in Finder")?;
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer.exe")
            .arg(format!("/select,{}", path.display()))
            .spawn()
            .context("could not reveal file in Explorer")?;
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        if let Some(parent) = path.parent() {
            open::that(parent).context("could not open folder")?;
        }
    }
    Ok(json!({ "ok": true, "filename": safe, "path": path.display().to_string() }))
}

fn api_history_copy(live: &Arc<Mutex<LiveState>>, body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let id = data["id"].as_str().ok_or_else(|| anyhow!("missing id"))?;
    let item = live
        .lock()
        .unwrap()
        .history
        .iter()
        .find(|entry| entry.id == id)
        .cloned()
        .ok_or_else(|| anyhow!("history item not found"))?;
    let mut clipboard = Clipboard::new()?;
    if item.kind == "video" {
        let raw = item.raw_image.ok_or_else(|| anyhow!("video no longer in memory"))?;
        let ext = match protocol::video_mime(&raw) {
            Some("video/quicktime") => "mov",
            Some("video/webm") => "webm",
            _ => "mp4",
        };
        let path = std::env::temp_dir().join(format!("icopy_{}.{ext}", &id[..id.len().min(8)]));
        std::fs::write(&path, &raw)?;
        copy_file_to_os_clipboard(&path)?;
    } else if item.kind == "file" {
        let raw = item.raw_image.ok_or_else(|| anyhow!("file no longer in memory"))?;
        let safe = protocol::sanitize_filename(item.full_text.as_deref().unwrap_or("file.bin"));
        let path = std::env::temp_dir().join(safe);
        std::fs::write(&path, &raw)?;
        copy_file_to_os_clipboard(&path)?;
    } else if let Some(raw) = item.raw_image {
        let rgba = protocol::decode_image(&raw)?.into_rgba8();
        clipboard.set_image(ImageData {
            width: rgba.width() as usize,
            height: rgba.height() as usize,
            bytes: Cow::Owned(rgba.into_raw()),
        })?;
    } else if let Some(text) = item.full_text {
        clipboard.set_text(text)?;
    } else {
        return Err(anyhow!("nothing to copy"));
    }
    Ok(json!({ "ok": true }))
}

fn parse_byte_range(header: &str, total: usize) -> Option<(usize, usize)> {
    if total == 0 {
        return None;
    }
    let spec = header.strip_prefix("bytes=")?;
    let first = spec.split(',').next()?.trim();
    let (s, e) = first.split_once('-')?;
    if s.is_empty() {
        let suffix: usize = e.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total.saturating_sub(suffix);
        return Some((start, total - 1));
    }
    let start: usize = s.parse().ok()?;
    if start >= total {
        return None;
    }
    let end = if e.is_empty() {
        total - 1
    } else {
        e.parse::<usize>().ok()?.min(total - 1)
    };
    (start <= end).then_some((start, end))
}

fn copy_file_to_os_clipboard(path: &std::path::Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let escaped = path.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
        let status = std::process::Command::new("osascript")
            .args([
                "-e",
                &format!("set the clipboard to (POSIX file \"{escaped}\")"),
            ])
            .status()?;
        if status.success() {
            return Ok(());
        }
    }
    #[cfg(windows)]
    {
        let escaped = path.to_string_lossy().replace('\'', "''");
        let status = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &format!("Set-Clipboard -LiteralPath '{escaped}'")])
            .status()?;
        if status.success() {
            return Ok(());
        }
    }
    let mut clipboard = Clipboard::new()?;
    clipboard.set_text(path.to_string_lossy().to_string())?;
    Ok(())
}

fn api_continuity_scan(store: &Store) -> Result<Value> {
    let mut list: Vec<Value> = Vec::new();
    let mut seen_icopy_ips = std::collections::BTreeSet::<String>::new();
    let paired_set: std::collections::BTreeSet<String> = store
        .peers()
        .unwrap_or_default()
        .into_iter()
        .collect();
    let self_id = store.fingerprint().unwrap_or_default();

    // 1. All nearby ICOPY devices via mDNS (Android, Windows, Mac, Linux)
    if let Ok(icopy_peers) = icopy::lan::scan_lan(&self_id, Duration::from_secs(2)) {
        for p in icopy_peers {
            let ip_str = p.address.ip().to_string();
            seen_icopy_ips.insert(ip_str.clone());
            let friendly = if p.name.starts_with("Device ") {
                store.peer_name(&p.id)
            } else {
                p.name
            };
            let is_paired = paired_set.contains(&p.id);
            list.push(json!({
                "kind": "ICOPY",
                "id": p.id,
                "paired": is_paired,
                "name": friendly,
                "model": "ICOPY LAN",
                "ip": ip_str,
                "addr": p.address.to_string(),
            }));
        }
    }

    // 1b. Also include known saved peers reachable over direct TCP (helps behind NAT / Wi-Fi multicast isolation)
    for id in &paired_set {
        if let Some(addr) = store.peer_address(id) {
            let ip_str = addr.ip().to_string();
            if seen_icopy_ips.contains(&ip_str) || addr.ip().is_loopback() {
                continue;
            }
            let pin_addr = SocketAddr::new(addr.ip(), icopy::lan::PIN_PORT);
            let reachable = TcpStream::connect_timeout(&addr, Duration::from_millis(350)).is_ok()
                || TcpStream::connect_timeout(&pin_addr, Duration::from_millis(350)).is_ok();
            if reachable {
                seen_icopy_ips.insert(ip_str.clone());
                list.push(json!({
                    "kind": "ICOPY",
                    "id": id,
                    "paired": true,
                    "name": store.peer_name(id),
                    "model": "ICOPY LAN",
                    "ip": ip_str,
                    "addr": addr.to_string(),
                }));
            }
        }
    }

    // 2. All nearby Apple Continuity / AirPlay / iPhone devices (skip self loopback)
    #[cfg(feature = "continuity-experimental")]
    if let Ok(apple_devices) = continuity::rapport::discover(Duration::from_secs(2)) {
        for d in apple_devices {
            if d.address.ip().is_loopback() {
                continue;
            }
            list.push(json!({
                "kind": "Apple",
                "name": d.name,
                "model": d.model,
                "ip": d.address.ip().to_string(),
                "addr": d.address.to_string(),
                "rpVr": d.rp_vr,
                "rpFl": d.rp_fl,
            }));
        }
    }

    Ok(json!({ "devices": list }))
}

#[cfg(feature = "continuity-experimental")]
fn api_continuity_keygen(store: &Store) -> Result<Value> {
    let keys = continuity::ContinuityKeyStore::generate_local(store.root_dir())?;
    Ok(json!({ "ok": true, "rapport_id": keys.rapport_id }))
}

#[cfg(feature = "continuity-experimental")]
fn api_continuity_import(store: &Store, body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let irk = data["irk"].as_str().ok_or_else(|| anyhow!("missing irk"))?;
    let key = data["key"].as_str().ok_or_else(|| anyhow!("missing key"))?;
    let rid = data["rapport_id"]
        .as_str()
        .filter(|s| !s.trim().is_empty());
    let keys = continuity::ContinuityKeyStore::import_keys(store.root_dir(), irk, key, rid)?;
    Ok(json!({ "ok": true, "rapport_id": keys.rapport_id }))
}

#[cfg(feature = "continuity-experimental")]
fn api_continuity_advertise(store: &Store) -> Result<Value> {
    let (adv, sent) =
        continuity::advertise_ble_handoff(store.root_dir(), true, 0, Duration::from_secs(3))?;
    Ok(json!({
        "ok": true,
        "broadcasted": sent,
        "platform": std::env::consts::OS,
        "hex": continuity::encode_hex(&adv.to_manufacturer_data()),
    }))
}

#[cfg(feature = "cloud")]
fn api_auth_password(store: &Store, body: &[u8], register: bool) -> Result<Value> {
    let data = parse_body(body)?;
    let email = data["email"]
        .as_str()
        .ok_or_else(|| anyhow!("Please enter your email address."))?;
    let password = data["password"]
        .as_str()
        .ok_or_else(|| anyhow!("Please enter your password."))?;
    let client = icopy::cloud::CloudClient::from_store(store)?;
    let acc = if register {
        client.register_with_password(store, email, password)?
    } else {
        client.login_with_password(store, email, password)?
    };
    Ok(json!({
        "ok": true,
        "signed_in": acc.is_signed_in(),
        "email": acc.email,
        "has_vault": acc.vault.is_some(),
    }))
}

#[cfg(feature = "cloud")]
fn api_auth_forgot_password(store: &Store, body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let email = data["email"]
        .as_str()
        .ok_or_else(|| anyhow!("Please enter your email address."))?;
    let client = icopy::cloud::CloudClient::from_store(store)?;
    client.forgot_password(email)?;
    Ok(json!({ "ok": true }))
}

#[cfg(feature = "cloud")]
fn api_auth_reset_password(store: &Store, body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let email = data["email"]
        .as_str()
        .ok_or_else(|| anyhow!("Please enter your email address."))?;
    let code = data["code"]
        .as_str()
        .ok_or_else(|| anyhow!("Please enter the 6-digit verification code."))?;
    let new_password = data["new_password"]
        .as_str()
        .ok_or_else(|| anyhow!("Please enter a new password."))?;
    let client = icopy::cloud::CloudClient::from_store(store)?;
    client.reset_password(email, code, new_password)?;
    Ok(json!({ "ok": true }))
}

#[cfg(feature = "cloud")]
fn api_auth_login(store: &Store, live: &Arc<Mutex<LiveState>>, body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let provider = data["provider"].as_str().unwrap_or("google");
    let port = live.lock().unwrap().ui_port;
    let redirect_uri = format!("http://127.0.0.1:{port}/api/auth/callback");
    let client = icopy::cloud::CloudClient::from_store(store)?;
    let info = client.build_oauth_start(provider, &redirect_uri)?;
    let url = info.authorize_url.clone();
    live.lock().unwrap().pending_oauth = Some(info);
    let _ = open::that(&url);
    Ok(json!({ "ok": true, "authorize_url": url }))
}

#[cfg(feature = "cloud")]
fn api_auth_callback(store: &Store, live: &Arc<Mutex<LiveState>>, raw_path: &str) -> Result<String> {
    let parsed = url::Url::parse(&format!("http://127.0.0.1{raw_path}"))?;
    let mut code = None;
    let mut state = None;
    for (k, v) in parsed.query_pairs() {
        if k == "code" {
            code = Some(v.into_owned());
        } else if k == "state" {
            state = Some(v.into_owned());
        }
    }
    let code = code.ok_or_else(|| anyhow!("missing authorization code"))?;
    let state = state.ok_or_else(|| anyhow!("missing OAuth state"))?;
    let pending = live
        .lock()
        .unwrap()
        .pending_oauth
        .take()
        .ok_or_else(|| anyhow!("no pending OAuth sign-in"))?;
    anyhow::ensure!(pending.state == state, "OAuth state mismatch");
    let client = icopy::cloud::CloudClient::from_store(store)?;
    let acc = client.exchange_code(store, &pending.provider, &code, &pending.code_verifier)?;
    Ok(format!(
        "Signed in as {}",
        acc.email.as_deref().unwrap_or("ICOPY User")
    ))
}

#[cfg(feature = "cloud")]
fn api_auth_setup_vault(store: &Store, body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let client = icopy::cloud::CloudClient::from_store(store)?;
    let (recovery_key, _) = client.setup_new_vault(store, data["passphrase"].as_str())?;
    let sync = client.sync_devices(store).ok();
    Ok(json!({ "ok": true, "recovery_key": recovery_key, "sync": sync }))
}

#[cfg(feature = "cloud")]
fn api_auth_unlock(store: &Store, body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let client = icopy::cloud::CloudClient::from_store(store)?;
    client.unlock_vault(store, data["passphrase"].as_str(), data["recovery_key"].as_str())?;
    let sync = client.sync_devices(store)?;
    Ok(json!({ "ok": true, "sync": sync }))
}

#[cfg(feature = "cloud")]
fn api_auth_sync_devices(store: &Store) -> Result<Value> {
    let client = icopy::cloud::CloudClient::from_store(store)?;
    Ok(serde_json::to_value(client.sync_devices(store)?)?)
}

#[cfg(feature = "cloud")]
fn api_auth_server_url(store: &Store, body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let url = data["server_url"]
        .as_str()
        .ok_or_else(|| anyhow!("missing server_url"))?;
    let mut acc = icopy::cloud::AccountState::load(store.root_dir())?;
    acc.set_server_url(url)?;
    acc.save(store.root_dir())?;
    Ok(json!({ "ok": true, "server_url": acc.server_url }))
}

#[cfg(feature = "cloud")]
fn api_auth_sync_mode(store: &Store, body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let mode: icopy::cloud::SyncMode = serde_json::from_value(data["sync_mode"].clone())?;
    let mut acc = icopy::cloud::AccountState::load(store.root_dir())?;
    acc.sync_mode = mode;
    acc.save(store.root_dir())?;
    Ok(json!({ "ok": true, "sync_mode": acc.sync_mode }))
}

#[cfg(feature = "cloud")]
fn api_auth_logout(store: &Store, live: &Arc<Mutex<LiveState>>) -> Result<Value> {
    let client = icopy::cloud::CloudClient::from_store(store)?;
    client.logout(store)?;
    if let Some(r) = live.lock().unwrap().relay.as_ref() {
        r.clear_presence();
    }
    Ok(json!({ "ok": true }))
}

#[cfg(feature = "cloud")]
fn api_auth_delete_account(store: &Store, live: &Arc<Mutex<LiveState>>) -> Result<Value> {
    let client = icopy::cloud::CloudClient::from_store(store)?;
    client.delete_account(store)?;
    if let Some(r) = live.lock().unwrap().relay.as_ref() {
        r.clear_presence();
    }
    Ok(json!({ "deleted": true }))
}

const INDEX_HTML: &str = include_str!("web_ui.html");
const FAVICON_ICO: &[u8] = include_bytes!("../assets/icons/icopy.ico");
