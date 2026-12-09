use crate::{
    lan::{self, Event},
    protocol::{self, Kind, Offer},
};
use anyhow::{anyhow, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub const WEB_SHARE_PORT: u16 = 43730;

#[derive(Clone, Debug, Default)]
pub struct SharedItem {
    pub kind: String,
    pub filename: String,
    pub mime: String,
    pub text: Option<String>,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct WebShareInfo {
    pub active: bool,
    pub url: String,
    pub qr_svg: String,
    pub expires_at: u64,
}

#[derive(Clone, Default)]
pub struct WebShareHandle {
    inner: Arc<Mutex<Option<ActiveShare>>>,
}

struct ActiveShare {
    info: WebShareInfo,
    stop: Arc<AtomicBool>,
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn random_token() -> Result<String> {
    let rng = SystemRandom::new();
    let mut buf = [0u8; 9];
    rng.fill(&mut buf).map_err(|_| anyhow!("RNG failed"))?;
    Ok(URL_SAFE_NO_PAD.encode(buf))
}

#[derive(Clone)]
struct FeedEntry {
    id: String,
    direction: &'static str, // "in" = from host, "out" = sent from browser
    kind: String,
    filename: String,
    mime: String,
    text: Option<String>,
    bytes: Vec<u8>,
    disk_path: Option<PathBuf>,
    size: usize,
    time: u64,
}

#[derive(Default)]
struct WebFeed {
    items: VecDeque<FeedEntry>,
    last_host_sig: Option<String>,
    browser_sigs: VecDeque<String>,
    seq: u64,
}

fn content_signature(kind: &str, bytes: &[u8]) -> String {
    let head_len = bytes.len().min(64);
    let tail_start = bytes.len().saturating_sub(32);
    let mut sig = format!("{kind}|{}|", bytes.len());
    for &b in &bytes[..head_len] {
        sig.push_str(&format!("{b:02x}"));
    }
    sig.push('|');
    for &b in &bytes[tail_start..] {
        sig.push_str(&format!("{b:02x}"));
    }
    sig
}

impl WebFeed {
    fn sync_host(&mut self, provider: &Arc<dyn Fn() -> Option<SharedItem> + Send + Sync>) {
        let Some(it) = provider() else { return };
        let sig = content_signature(&it.kind, &it.bytes);
        if self.last_host_sig.as_deref() == Some(&sig) {
            return;
        }
        self.last_host_sig = Some(sig.clone());
        // Skip echo if this exact item was just uploaded from the browser.
        if self.browser_sigs.iter().any(|s| s == &sig) {
            return;
        }
        self.seq += 1;
        let id = format!("h{}", self.seq);
        let size = it.bytes.len();
        self.items.push_front(FeedEntry {
            id,
            direction: "in",
            kind: it.kind,
            filename: it.filename,
            mime: it.mime,
            text: it.text,
            bytes: it.bytes,
            disk_path: None,
            size,
            time: unix_now(),
        });
        while self.items.len() > 30 {
            self.items.pop_back();
        }
    }

    fn push_browser_upload(&mut self, entry: FeedEntry) {
        let sig = if !entry.bytes.is_empty() {
            Some(content_signature(&entry.kind, &entry.bytes))
        } else if let Some(ref dp) = entry.disk_path {
            std::fs::read(dp)
                .ok()
                .map(|b| content_signature(&entry.kind, &b))
        } else {
            None
        };
        if let Some(s) = sig {
            self.last_host_sig = Some(s.clone());
            self.browser_sigs.push_front(s);
            while self.browser_sigs.len() > 20 {
                self.browser_sigs.pop_back();
            }
        }
        self.seq += 1;
        let mut e = entry;
        e.id = format!("b{}", self.seq);
        self.items.push_front(e);
        while self.items.len() > 30 {
            self.items.pop_back();
        }
    }
}

impl WebShareHandle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn status(&self) -> Option<WebShareInfo> {
        let mut guard = self.inner.lock().ok()?;
        let now = unix_now();
        if let Some(active) = guard.as_ref() {
            if now <= active.info.expires_at && !active.stop.load(Ordering::Relaxed) {
                return Some(active.info.clone());
            }
            active.stop.store(true, Ordering::Relaxed);
        }
        *guard = None;
        None
    }

    pub fn stop(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            if let Some(active) = guard.take() {
                active.stop.store(true, Ordering::Relaxed);
            }
        }
    }

    pub fn start(
        &self,
        events: mpsc::SyncSender<Event>,
        provider: Arc<dyn Fn() -> Option<SharedItem> + Send + Sync>,
        ttl_secs: u64,
    ) -> Result<WebShareInfo> {
        self.stop();
        let listener = TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], WEB_SHARE_PORT)))
            .or_else(|_| TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], 0))))
            .context("binding Web Share listener")?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;

        let host_ip = lan::detect_local_ipv4()
            .map(|ip| ip.to_string())
            .unwrap_or_else(|| "127.0.0.1".to_string());
        let token = random_token()?;
        let url = format!("http://{host_ip}:{port}/s/{token}");
        let qr_svg = render_qr_svg(&url);
        let expires_at = unix_now() + ttl_secs.clamp(60, 3600);
        let info = WebShareInfo {
            active: true,
            url,
            qr_svg,
            expires_at,
        };
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let token_bg = token.clone();
        let expires_bg = expires_at;
        let feed = Arc::new(Mutex::new(WebFeed::default()));
        if let Ok(mut f) = feed.lock() {
            f.sync_host(&provider);
        }

        thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) && unix_now() <= expires_bg {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let tok = token_bg.clone();
                        let ev = events.clone();
                        let prov = Arc::clone(&provider);
                        let feed_c = Arc::clone(&feed);
                        thread::spawn(move || {
                            let _ = handle_client(stream, &tok, &ev, &prov, &feed_c, expires_bg);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(60));
                    }
                    Err(_) => break,
                }
            }
            stop_bg.store(true, Ordering::Relaxed);
        });

        if let Ok(mut guard) = self.inner.lock() {
            *guard = Some(ActiveShare {
                info: info.clone(),
                stop,
            });
        }
        Ok(info)
    }
}

fn handle_client(
    stream: TcpStream,
    token: &str,
    events: &mpsc::SyncSender<Event>,
    provider: &Arc<dyn Fn() -> Option<SharedItem> + Send + Sync>,
    feed: &Arc<Mutex<WebFeed>>,
    expires_at: u64,
) -> Result<()> {
    stream.set_nonblocking(false)?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        return Ok(());
    }
    let method = parts[0];
    let full_path = parts[1];
    let (path, query) = full_path.split_once('?').unwrap_or((full_path, ""));

    let mut content_len = 0u64;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse().unwrap_or(0);
            }
        }
    }

    let prefix = format!("/s/{token}");
    let mut sock = reader.get_ref().try_clone()?;

    if method == "GET" && (path == prefix || path == format!("{prefix}/")) {
        let html = build_share_page(token);
        write_http(&mut sock, "200 OK", "text/html; charset=utf-8", html.as_bytes(), None)?;
        return Ok(());
    }

    if method == "GET" && path == format!("{prefix}/state") {
        let mut req_lang: Option<String> = None;
        for pair in query.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k == "lang" && !v.is_empty() {
                    req_lang = Some(percent_decode(v));
                }
            }
        }
        let (lang_info, lang_strings, avail_langs) = if let Some(ref code) = req_lang {
            let mut cat = crate::i18n::Catalog::load(None);
            let info = cat.set_language(code).unwrap_or_else(|_| cat.active());
            let strs = cat.active_strings();
            let avail = cat.available();
            (info, strs, avail)
        } else {
            (
                crate::i18n::current(),
                crate::i18n::active_strings(),
                crate::i18n::available(),
            )
        };
        let avail_json: Vec<serde_json::Value> = avail_langs
            .into_iter()
            .map(|l| serde_json::json!({ "code": l.code, "name": l.name }))
            .collect();

        let mut history_json: Vec<serde_json::Value> = Vec::new();
        let mut front_snap: Option<FeedEntry> = None;
        if let Ok(mut f) = feed.lock() {
            f.sync_host(provider);
            front_snap = f.items.front().cloned();
            for it in &f.items {
                let preview = if let Some(ref txt) = it.text {
                    let mut s = txt.trim().to_string();
                    if s.chars().count() > 160 {
                        s = s.chars().take(160).collect::<String>() + "…";
                    }
                    s
                } else {
                    it.filename.clone()
                };
                let image_data_url = if it.kind == "image" || it.mime.starts_with("image/") {
                    Some(format!("/s/{token}/item?id={}", it.id))
                } else {
                    None
                };
                history_json.push(serde_json::json!({
                    "id": it.id,
                    "direction": it.direction,
                    "kind": it.kind,
                    "preview": preview,
                    "full_text": it.text.as_ref().or(Some(&it.filename)),
                    "image_data_url": image_data_url,
                    "timestamp": it.time,
                    "bytes": it.size,
                }));
            }
        }

        let host_name = lan::local_device_name();
        let latest_id = front_snap.as_ref().map(|x| x.id.clone());
        let latest_kind = front_snap.as_ref().map(|x| match x.kind.as_str() {
            "url" | "handoff" => "Url",
            "image" => "Image",
            "video" => "Video",
            "file" => "File",
            _ => "Text",
        });
        let latest_preview = front_snap
            .as_ref()
            .map(|x| x.text.clone().unwrap_or_else(|| x.filename.clone()));
        let latest_image = front_snap.as_ref().and_then(|x| {
            if x.kind == "image" || x.mime.starts_with("image/") {
                Some(format!("/s/{token}/item?id={}", x.id))
            } else {
                None
            }
        });

        let payload = serde_json::json!({
            "platform": "web",
            "device_name": host_name,
            "identity": { "code": "", "fingerprint": "web-share" },
            "lang": {
                "code": lang_info.code,
                "name": lang_info.name,
                "available": avail_json,
                "strings": lang_strings,
            },
            "peers": [{ "id": "host", "name": host_name }],
            "safari_url": serde_json::Value::Null,
            "live": {
                "background_sync": false,
                "quick_save": true,
                "localsend_active": false,
                "latest_clipboard_id": latest_id,
                "latest_clipboard_kind": latest_kind,
                "latest_clipboard_preview": latest_preview,
                "latest_clipboard_image": latest_image,
                "latest_handoff_url": serde_json::Value::Null,
                "history": history_json,
                "active_pin": serde_json::Value::Null,
                "active_transfers": [],
                "web_share": serde_json::Value::Null,
            },
            "continuity": { "ready": false, "state": "disabled_in_store_build" },
            "account": { "configured": false, "signed_in": false, "online_devices": [], "account_devices": [] },
            "expires_in": expires_at.saturating_sub(unix_now()),
        });
        write_http(
            &mut sock,
            "200 OK",
            "application/json; charset=utf-8",
            payload.to_string().as_bytes(),
            None,
        )?;
        return Ok(());
    }

    if method == "GET" && path == format!("{prefix}/item") {
        let mut item_id = String::new();
        let mut dl = false;
        for pair in query.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k == "id" {
                    item_id = percent_decode(v);
                } else if k == "dl" && v == "1" {
                    dl = true;
                }
            }
        }
        let found = feed
            .lock()
            .ok()
            .and_then(|f| f.items.iter().find(|e| e.id == item_id).cloned());
        if let Some(entry) = found {
            let safe_name = protocol::sanitize_filename(&entry.filename);
            let disp = if dl {
                Some(format!("attachment; filename=\"{safe_name}\""))
            } else {
                None
            };
            if let Some(ref dp) = entry.disk_path {
                if let Ok(bytes) = std::fs::read(dp) {
                    write_http(&mut sock, "200 OK", &entry.mime, &bytes, disp.as_deref())?;
                    return Ok(());
                }
            }
            write_http(
                &mut sock,
                "200 OK",
                &entry.mime,
                &entry.bytes,
                disp.as_deref(),
            )?;
        } else {
            write_http(&mut sock, "404 Not Found", "text/plain", b"Item not found", None)?;
        }
        return Ok(());
    }

    if method == "GET" && path == format!("{prefix}/download") {
        if let Some(item) = provider() {
            let safe_name = protocol::sanitize_filename(&item.filename);
            let disp = format!("attachment; filename=\"{safe_name}\"");
            write_http(&mut sock, "200 OK", &item.mime, &item.bytes, Some(&disp))?;
        } else {
            write_http(&mut sock, "404 Not Found", "text/plain", b"Nothing shared yet", None)?;
        }
        return Ok(());
    }

    if method == "POST" && path == format!("{prefix}/upload") {
        if content_len == 0 {
            write_http(&mut sock, "400 Bad Request", "application/json", br#"{"error":"empty upload"}"#, None)?;
            return Ok(());
        }

        let mut kind = "auto";
        let mut name = String::from("shared.bin");
        for pair in query.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k == "kind" && !v.is_empty() {
                    kind = v;
                } else if k == "name" && !v.is_empty() {
                    name = percent_decode(v);
                }
            }
        }

        let mut feed_entry: Option<FeedEntry> = None;
        let offer_res = if content_len > protocol::STREAM_DISK_THRESHOLD {
            let dest_dir = directories::UserDirs::new()
                .and_then(|u| u.download_dir().map(|p| p.join("ICOPY")))
                .unwrap_or_else(|| std::env::temp_dir().join("ICOPY"));
            let _ = std::fs::create_dir_all(&dest_dir);
            let safe = protocol::sanitize_filename(&name);
            let dst = dest_dir.join(&safe);
            (|| -> Result<Offer> {
                {
                    let mut f = std::io::BufWriter::with_capacity(
                        256 * 1024,
                        std::fs::File::create(&dst)?,
                    );
                    let mut limited = reader.by_ref().take(content_len);
                    std::io::copy(&mut limited, &mut f)?;
                    f.flush()?;
                }
                let mut head = [0u8; 16];
                let n = std::fs::File::open(&dst)
                    .and_then(|mut f| f.read(&mut head))
                    .unwrap_or(0);
                let vid_mime = protocol::video_mime(&head[..n]);
                let k = if vid_mime.is_some() {
                    Kind::Video
                } else {
                    Kind::File
                };
                feed_entry = Some(FeedEntry {
                    id: String::new(),
                    direction: "out",
                    kind: if k == Kind::Video { "video" } else { "file" }.into(),
                    filename: safe.clone(),
                    mime: vid_mime.unwrap_or("application/octet-stream").into(),
                    text: None,
                    bytes: Vec::new(),
                    disk_path: Some(dst.clone()),
                    size: content_len as usize,
                    time: unix_now(),
                });
                Offer::from_disk_file(k, &dst, Some(&safe))
            })()
        } else {
            let mut body = vec![0u8; content_len as usize];
            reader.read_exact(&mut body)?;
            match kind {
                "text" => {
                    let s = std::str::from_utf8(&body).map_err(anyhow::Error::from)?;
                    let tk = protocol::text_kind(s);
                    feed_entry = Some(FeedEntry {
                        id: String::new(),
                        direction: "out",
                        kind: if tk == Kind::Url { "url" } else { "text" }.into(),
                        filename: "icopy-text.txt".into(),
                        mime: "text/plain; charset=utf-8".into(),
                        text: Some(s.to_string()),
                        size: body.len(),
                        bytes: body.clone(),
                        disk_path: None,
                        time: unix_now(),
                    });
                    Offer::new(tk, body)
                }
                _ => {
                    if let Some(vm) = protocol::video_mime(&body).or_else(|| {
                        let lower = name.to_ascii_lowercase();
                        if lower.ends_with(".mp4") || lower.ends_with(".m4v") {
                            Some("video/mp4")
                        } else if lower.ends_with(".mov") {
                            Some("video/quicktime")
                        } else if lower.ends_with(".webm") {
                            Some("video/webm")
                        } else {
                            None
                        }
                    }) {
                        feed_entry = Some(FeedEntry {
                            id: String::new(),
                            direction: "out",
                            kind: "video".into(),
                            filename: name.clone(),
                            mime: vm.into(),
                            text: None,
                            size: body.len(),
                            bytes: body.clone(),
                            disk_path: None,
                            time: unix_now(),
                        });
                        Offer::new(Kind::Video, body)
                    } else if protocol::decode_image(&body).is_ok() {
                        feed_entry = Some(FeedEntry {
                            id: String::new(),
                            direction: "out",
                            kind: "image".into(),
                            filename: name.clone(),
                            mime: "image/png".into(),
                            text: None,
                            size: body.len(),
                            bytes: body.clone(),
                            disk_path: None,
                            time: unix_now(),
                        });
                        Offer::new(Kind::Image, body)
                    } else {
                        feed_entry = Some(FeedEntry {
                            id: String::new(),
                            direction: "out",
                            kind: "file".into(),
                            filename: name.clone(),
                            mime: "application/octet-stream".into(),
                            text: None,
                            size: body.len(),
                            bytes: body.clone(),
                            disk_path: None,
                            time: unix_now(),
                        });
                        Offer::file(&name, &body)
                    }
                }
            }
        };

        match offer_res {
            Ok(offer) => {
                let meta = offer.metadata().clone();
                let (complete, rx) = mpsc::sync_channel(1);
                let _ = events.try_send(Event::Begin(meta));
                let _ = events.try_send(Event::Ready { offer, complete });
                let ok = rx.recv_timeout(Duration::from_secs(5)).unwrap_or(true);
                if ok {
                    if let Some(entry) = feed_entry {
                        if let Ok(mut f) = feed.lock() {
                            f.push_browser_upload(entry);
                        }
                    }
                    write_http(&mut sock, "200 OK", "application/json", br#"{"ok":true}"#, None)?;
                } else {
                    write_http(&mut sock, "409 Conflict", "application/json", br#"{"error":"rejected"}"#, None)?;
                }
            }
            Err(e) => {
                let msg = serde_json::json!({ "error": e.to_string() }).to_string();
                write_http(&mut sock, "400 Bad Request", "application/json", msg.as_bytes(), None)?;
            }
        }
        return Ok(());
    }

    write_http(&mut sock, "404 Not Found", "text/plain", b"Not Found", None)?;
    Ok(())
}

fn write_http(
    sock: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
    disposition: Option<&str>,
) -> Result<()> {
    let mut header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n",
        body.len()
    );
    if let Some(d) = disposition {
        header.push_str(&format!("Content-Disposition: {d}\r\n"));
    }
    header.push_str("\r\n");
    sock.write_all(header.as_bytes())?;
    sock.write_all(body)?;
    sock.flush()?;
    Ok(())
}

fn percent_decode(s: &str) -> String {
    let mut out = Vec::with_capacity(s.len());
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(hex) = std::str::from_utf8(&b[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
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

fn build_share_page(token: &str) -> String {
    let page = include_str!("web_ui.html");
    let tok_json = serde_json::to_string(token).unwrap_or_else(|_| "\"\"".to_string());
    let inject = format!("<script>window.ICOPY_WEB_SHARE_TOKEN={tok_json};</script></head>");
    page.replacen("</head>", &inject, 1)
}

/// Pure-Rust QR Code (Version 4-L, 33x33, Byte mode, up to 78 ASCII bytes) rendered as crisp SVG.
pub fn render_qr_svg(text: &str) -> String {
    let data = text.as_bytes();
    let matrix = encode_qr_v4_l(data);
    let n = matrix.len();
    let quiet = 4;
    let total = n + quiet * 2;
    let mut path = String::with_capacity(n * n * 10);
    for (r, row) in matrix.iter().enumerate() {
        for (c, &dark) in row.iter().enumerate() {
            if dark {
                path.push_str(&format!("M{} {}h1v1h-1z", c + quiet, r + quiet));
            }
        }
    }
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {total} {total}" width="180" height="180" shape-rendering="crispEdges"><rect width="{total}" height="{total}" fill="#fff"/><path d="{path}" fill="#0f172a"/></svg>"##
    )
}

fn encode_qr_v4_l(input: &[u8]) -> Vec<Vec<bool>> {
    // QR Version 4-L: 33x33, 80 data codewords, 20 EC codewords (single RS block).
    const SIZE: usize = 33;
    const DATA_CW: usize = 80;
    const EC_CW: usize = 20;

    let bytes = if input.len() > 78 { &input[..78] } else { input };
    let mut bits = Vec::with_capacity(DATA_CW * 8);
    let push_bits = |bits: &mut Vec<bool>, val: u32, count: usize| {
        for i in (0..count).rev() {
            bits.push(((val >> i) & 1) != 0);
        }
    };
    // Mode indicator: Byte (0100) + 8-bit length
    push_bits(&mut bits, 0b0100, 4);
    push_bits(&mut bits, bytes.len() as u32, 8);
    for &b in bytes {
        push_bits(&mut bits, b as u32, 8);
    }
    // Terminator (up to 4 zero bits)
    for _ in 0..4.min(DATA_CW * 8 - bits.len()) {
        bits.push(false);
    }
    while bits.len() % 8 != 0 {
        bits.push(false);
    }
    let mut codewords = Vec::with_capacity(DATA_CW + EC_CW);
    for chunk in bits.chunks(8) {
        let mut v = 0u8;
        for &b in chunk {
            v = (v << 1) | (b as u8);
        }
        codewords.push(v);
    }
    let pad = [0xECu8, 0x11u8];
    let mut pi = 0;
    while codewords.len() < DATA_CW {
        codewords.push(pad[pi % 2]);
        pi += 1;
    }
    let ec = rs_encode(&codewords, EC_CW);
    codewords.extend_from_slice(&ec);

    let mut grid = vec![vec![false; SIZE]; SIZE];
    let mut reserved = vec![vec![false; SIZE]; SIZE];

    // Finder patterns at (0,0), (0,26), (26,0) + separators
    for (fr, fc) in [(0isize, 0isize), (0, 26), (26, 0)] {
        for dr in -1..=7 {
            for dc in -1..=7 {
                let r = fr + dr;
                let c = fc + dc;
                if r >= 0 && r < SIZE as isize && c >= 0 && c < SIZE as isize {
                    let (ru, cu) = (r as usize, c as usize);
                    reserved[ru][cu] = true;
                    let inside = (0..=6).contains(&dr) && (0..=6).contains(&dc);
                    let dark = inside
                        && (dr == 0
                            || dr == 6
                            || dc == 0
                            || dc == 6
                            || ((2..=4).contains(&dr) && (2..=4).contains(&dc)));
                    grid[ru][cu] = dark;
                }
            }
        }
    }
    // Alignment pattern for Version 4 at (26, 26)
    for dr in -2isize..=2 {
        for dc in -2isize..=2 {
            let r = (26 + dr) as usize;
            let c = (26 + dc) as usize;
            reserved[r][c] = true;
            grid[r][c] = dr.abs() == 2 || dc.abs() == 2 || (dr == 0 && dc == 0);
        }
    }
    // Timing patterns
    for i in 8..(SIZE - 8) {
        reserved[6][i] = true;
        grid[6][i] = i % 2 == 0;
        reserved[i][6] = true;
        grid[i][6] = i % 2 == 0;
    }
    // Dark module + reserve format info areas
    reserved[SIZE - 8][8] = true;
    grid[SIZE - 8][8] = true;
    for i in 0..9 {
        reserved[8][i] = true;
        reserved[i][8] = true;
    }
    for i in (SIZE - 8)..SIZE {
        reserved[8][i] = true;
        reserved[i][8] = true;
    }

    // Place data + EC bits in zigzag columns with Mask 0 ((r + c) % 2 == 0)
    let mut all_bits = Vec::with_capacity(codewords.len() * 8 + 7);
    for cw in codewords {
        for i in (0..8).rev() {
            all_bits.push(((cw >> i) & 1) != 0);
        }
    }
    let mut bit_idx = 0usize;
    let mut col = (SIZE - 1) as isize;
    let mut upward = true;
    while col > 0 {
        if col == 6 {
            col -= 1;
        }
        for step in 0..SIZE {
            let row = if upward { SIZE - 1 - step } else { step };
            for dx in [0isize, -1] {
                let c = (col + dx) as usize;
                if !reserved[row][c] {
                    let b = all_bits.get(bit_idx).copied().unwrap_or(false);
                    bit_idx += 1;
                    let mask = (row + c) % 2 == 0;
                    grid[row][c] = b ^ mask;
                }
            }
        }
        upward = !upward;
        col -= 2;
    }

    // Format info for ECC Level L (01) + Mask 0 (000) -> 0b01000 -> BCH+mask = 0x77C4
    let fmt: u16 = 0x77C4;
    let fmt_bit = |i: usize| ((fmt >> (14 - i)) & 1) != 0;
    let c1 = [
        (8, 0), (8, 1), (8, 2), (8, 3), (8, 4), (8, 5), (8, 7), (8, 8),
        (7, 8), (5, 8), (4, 8), (3, 8), (2, 8), (1, 8), (0, 8),
    ];
    for (i, &(r, c)) in c1.iter().enumerate() {
        grid[r][c] = fmt_bit(i);
    }
    let c2 = [
        (SIZE - 1, 8), (SIZE - 2, 8), (SIZE - 3, 8), (SIZE - 4, 8),
        (SIZE - 5, 8), (SIZE - 6, 8), (SIZE - 7, 8),
        (8, SIZE - 8), (8, SIZE - 7), (8, SIZE - 6), (8, SIZE - 5),
        (8, SIZE - 4), (8, SIZE - 3), (8, SIZE - 2), (8, SIZE - 1),
    ];
    for (i, &(r, c)) in c2.iter().enumerate() {
        grid[r][c] = fmt_bit(i);
    }
    grid
}

fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            p ^= a;
        }
        let hi = (a & 0x80) != 0;
        a <<= 1;
        if hi {
            a ^= 0x1D;
        }
        b >>= 1;
    }
    p
}

fn rs_encode(data: &[u8], ec_len: usize) -> Vec<u8> {
    let mut gen = vec![1u8];
    let mut root = 1u8;
    for _ in 0..ec_len {
        let mut next = vec![0u8; gen.len() + 1];
        for (i, &g) in gen.iter().enumerate() {
            next[i] ^= g;
            next[i + 1] ^= gf_mul(g, root);
        }
        gen = next;
        root = gf_mul(root, 2);
    }
    let mut rem = vec![0u8; ec_len];
    for &b in data {
        let factor = b ^ rem[0];
        rem.rotate_left(1);
        rem[ec_len - 1] = 0;
        for i in 0..ec_len {
            rem[i] ^= gf_mul(gen[i + 1], factor);
        }
    }
    rem
}
