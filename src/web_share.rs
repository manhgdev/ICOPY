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
    seq: u64,
}

fn item_signature(it: &SharedItem) -> String {
    let head_len = it.bytes.len().min(64);
    let tail_start = it.bytes.len().saturating_sub(32);
    let mut sig = format!(
        "{}|{}|{}|{}|",
        it.kind,
        it.filename,
        it.mime,
        it.bytes.len()
    );
    for &b in &it.bytes[..head_len] {
        sig.push_str(&format!("{b:02x}"));
    }
    sig.push('|');
    for &b in &it.bytes[tail_start..] {
        sig.push_str(&format!("{b:02x}"));
    }
    sig
}

impl WebFeed {
    fn sync_host(&mut self, provider: &Arc<dyn Fn() -> Option<SharedItem> + Send + Sync>) {
        let Some(it) = provider() else { return };
        let sig = item_signature(&it);
        if self.last_host_sig.as_deref() == Some(&sig) {
            return;
        }
        self.last_host_sig = Some(sig);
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
        let items_json: Vec<serde_json::Value> = if let Ok(mut f) = feed.lock() {
            f.sync_host(provider);
            f.items
                .iter()
                .map(|it| {
                    serde_json::json!({
                        "id": it.id,
                        "direction": it.direction,
                        "kind": it.kind,
                        "filename": it.filename,
                        "mime": it.mime,
                        "size": it.size,
                        "text": it.text,
                        "time": it.time,
                    })
                })
                .collect()
        } else {
            Vec::new()
        };
        let payload = serde_json::json!({
            "host_name": lan::local_device_name(),
            "expires_in": expires_at.saturating_sub(unix_now()),
            "items": items_json,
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
                    if let Some(vm) = protocol::video_mime(&body) {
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
    format!(
        r##"<!doctype html><html lang="vi"><head><meta charset="utf-8"/>
<meta name="viewport" content="width=device-width,initial-scale=1,viewport-fit=cover"/>
<meta name="theme-color" content="#f8fafc"/>
<title>ICOPY — Drop anything. Sync everywhere.</title>
<style>
:root{{
  --bg:#f8fafc; --surface:rgba(255,255,255,.88); --surface-solid:#ffffff;
  --ink:#0f172a; --muted:#64748b; --border:rgba(15,23,42,.08);
  --blue:#2563eb; --blue-soft:#eff6ff; --mint:#10b981; --mint-soft:#ecfdf5;
  --shadow:0 10px 30px rgba(15,23,42,.06);
}}
*{{box-sizing:border-box;-webkit-tap-highlight-color:transparent}}
body{{
  margin:0; min-height:100vh; color:var(--ink);
  font-family:-apple-system,BlinkMacSystemFont,"SF Pro Display","Segoe UI",Roboto,sans-serif;
  background:
    radial-gradient(900px 480px at 10% -5%, rgba(37,99,235,.10), transparent 60%),
    radial-gradient(760px 440px at 95% 5%, rgba(16,185,129,.10), transparent 55%),
    var(--bg);
  padding:max(14px,env(safe-area-inset-top)) 16px max(28px,env(safe-area-inset-bottom));
}}
.wrap{{max-width:680px;margin:0 auto}}
.topbar{{display:flex;align-items:center;justify-content:space-between;gap:10px;padding:6px 0 14px}}
.brand{{display:flex;align-items:center;gap:10px;font-weight:800;font-size:19px;letter-spacing:-.02em}}
.logo{{width:36px;height:36px;border-radius:11px;background:linear-gradient(135deg,var(--blue),var(--mint));display:grid;place-items:center;color:#fff;box-shadow:0 8px 18px rgba(37,99,235,.25);flex-shrink:0}}
.top-pills{{display:flex;align-items:center;gap:8px}}
.pill{{display:inline-flex;align-items:center;gap:6px;padding:6px 11px;border-radius:999px;font-size:12px;font-weight:700;background:var(--surface-solid);border:1px solid var(--border);color:var(--ink);cursor:pointer;box-shadow:0 2px 8px rgba(15,23,42,.04)}}
.pill.live{{background:var(--mint-soft);color:#047857;border-color:rgba(16,185,129,.28);cursor:default}}
.dot{{width:7px;height:7px;border-radius:50%;background:var(--mint);box-shadow:0 0 0 3px rgba(16,185,129,.22)}}
.hero{{text-align:center;margin:2px 0 16px}}
.hero h1{{margin:0 0 5px;font-size:24px;font-weight:800;letter-spacing:-.03em;line-height:1.2}}
.hero p{{margin:0;color:var(--muted);font-size:13px}}
.card{{background:var(--surface);backdrop-filter:blur(18px);-webkit-backdrop-filter:blur(18px);border:1px solid var(--border);border-radius:22px;padding:16px;margin-bottom:14px;box-shadow:var(--shadow)}}
.card-head{{display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:12px}}
.card-title{{display:inline-flex;align-items:center;gap:7px;font-size:12px;font-weight:800;letter-spacing:.05em;text-transform:uppercase;color:#334155}}
.badge{{font-size:11px;font-weight:700;padding:3px 9px;border-radius:999px;background:#f1f5f9;color:var(--muted)}}
.badge.in{{background:var(--mint-soft);color:#047857}}
.badge.out{{background:var(--blue-soft);color:var(--blue)}}
textarea{{width:100%;border:1px solid rgba(15,23,42,.11);border-radius:14px;padding:12px 13px;font-size:14.5px;min-height:82px;resize:vertical;font-family:inherit;background:#fff;color:var(--ink);outline:none;transition:border-color .15s}}
textarea:focus{{border-color:var(--blue);box-shadow:0 0 0 3px rgba(37,99,235,.12)}}
.drop-zone{{margin-top:10px;display:flex;align-items:center;gap:12px;padding:13px 14px;border-radius:16px;border:1.5px dashed rgba(37,99,235,.32);background:linear-gradient(135deg,rgba(37,99,235,.04),rgba(16,185,129,.05));cursor:pointer;transition:.15s}}
.drop-zone.drag{{border-color:var(--blue);background:rgba(37,99,235,.10)}}
.drop-ico{{width:40px;height:40px;border-radius:12px;background:#fff;color:var(--blue);display:grid;place-items:center;box-shadow:0 5px 14px rgba(37,99,235,.14);flex-shrink:0}}
.btn-row{{display:flex;gap:8px;margin-top:10px;flex-wrap:wrap}}
.btn{{display:inline-flex;align-items:center;justify-content:center;gap:7px;border:0;border-radius:13px;padding:10px 15px;font-weight:700;font-size:13.5px;cursor:pointer;text-decoration:none;transition:transform .12s,opacity .15s}}
.btn:active{{transform:scale(.98)}}
.btn:disabled{{opacity:.55;cursor:not-allowed}}
.btn-primary{{background:linear-gradient(135deg,var(--blue),var(--mint));color:#fff;box-shadow:0 8px 18px rgba(37,99,235,.22)}}
.btn-soft{{background:#f1f5f9;color:var(--ink);border:1px solid var(--border)}}
.btn-sm{{padding:7px 11px;font-size:12.5px;border-radius:10px}}
.prog-wrap{{display:none;margin-top:10px;padding:10px 12px;border-radius:12px;background:#f1f5f9}}
.prog-top{{display:flex;justify-content:space-between;font-size:12px;font-weight:700;margin-bottom:6px;color:#334155}}
.prog-track{{height:6px;border-radius:999px;background:#e2e8f0;overflow:hidden}}
.prog-bar{{height:100%;width:0;border-radius:999px;background:linear-gradient(90deg,var(--blue),var(--mint));transition:width .12s linear}}
.feed{{display:flex;flex-direction:column;gap:10px}}
.item{{background:#fff;border:1px solid var(--border);border-radius:16px;padding:13px;transition:border-color .15s}}
.item:first-child{{border-color:rgba(37,99,235,.24);box-shadow:0 4px 14px rgba(37,99,235,.06)}}
.item-top{{display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:8px}}
.item-tags{{display:flex;align-items:center;gap:6px;flex-wrap:wrap}}
.item-time{{font-size:11.5px;color:var(--muted)}}
.item-text{{white-space:pre-wrap;word-break:break-word;font-size:14.5px;line-height:1.5;color:var(--ink);background:#f8fafc;border:1px solid rgba(15,23,42,.05);border-radius:12px;padding:10px 12px;max-height:200px;overflow:auto}}
.item-text a{{color:var(--blue);text-decoration:underline;word-break:break-all}}
.media-box{{border-radius:12px;overflow:hidden;background:#0f172a;max-height:260px;display:flex;align-items:center;justify-content:center;cursor:pointer}}
.media-box img,.media-box video{{width:100%;max-height:260px;object-fit:contain;display:block}}
.file-pill{{display:flex;align-items:center;gap:10px;padding:10px 12px;border-radius:12px;background:#f8fafc;border:1px solid rgba(15,23,42,.05)}}
.file-ico{{width:36px;height:36px;border-radius:10px;background:var(--blue-soft);color:var(--blue);display:grid;place-items:center;flex-shrink:0}}
.empty-box{{padding:22px 14px;border-radius:14px;background:#f8fafc;color:var(--muted);font-size:13px;text-align:center}}
.lightbox{{position:fixed;inset:0;background:rgba(15,23,42,.86);backdrop-filter:blur(8px);display:none;align-items:center;justify-content:center;padding:20px;z-index:80}}
.lightbox.open{{display:flex}}
.lightbox img{{max-width:94vw;max-height:86vh;border-radius:14px;box-shadow:0 20px 50px rgba(0,0,0,.45)}}
.toast{{position:fixed;left:50%;bottom:max(22px,env(safe-area-inset-bottom));transform:translate(-50%,16px);background:rgba(15,23,42,.92);color:#fff;padding:10px 18px;border-radius:999px;font-size:13.5px;font-weight:600;box-shadow:0 12px 28px rgba(15,23,42,.24);opacity:0;pointer-events:none;transition:opacity .2s,transform .2s;z-index:90;max-width:90vw;text-align:center}}
.toast.show{{opacity:1;transform:translate(-50%,0)}}
</style></head><body><div class="wrap">
<div class="topbar">
  <div class="brand">
    <div class="logo">
      <svg width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"><rect x="8" y="2" width="8" height="4" rx="1"/><path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2"/><path d="M9 14l2 2 4-4"/></svg>
    </div>
    <span>ICOPY</span>
  </div>
  <div class="top-pills">
    <span class="pill live"><span class="dot"></span><span id="hostBadge">LAN</span></span>
    <button type="button" class="pill" onclick="toggleLang()">
      <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><line x1="2" y1="12" x2="22" y2="12"/><path d="M12 2a15.3 15.3 0 0 1 4 10 15.3 15.3 0 0 1-4 10 15.3 15.3 0 0 1-4-10 15.3 15.3 0 0 1 4-10z"/></svg>
      <span class="btn-lbl" id="langLbl">VI · EN</span>
    </button>
  </div>
</div>

<div class="hero">
  <h1 data-i18n="slogan">Thả mọi thứ. Đồng bộ mọi nơi.</h1>
  <p id="subInfo" data-i18n="sub_live">Tự động cập nhật 2 chiều qua LAN · Không cần cài ứng dụng</p>
</div>

<div class="card">
  <div class="card-head">
    <div class="card-title">
      <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"><line x1="22" y1="2" x2="11" y2="13"/><polygon points="22 2 15 22 11 13 2 9 22 2"/></svg>
      <span data-i18n="send_title">Gửi nhanh</span>
    </div>
  </div>
  <textarea id="txt" placeholder="Dán văn bản, ghi chú hoặc liên kết..."></textarea>
  <label class="drop-zone" id="dropZone">
    <input type="file" id="fileIn" multiple style="display:none" onchange="sendFiles(this.files);this.value=''"/>
    <div class="drop-ico">
      <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="17 8 12 3 7 8"/><line x1="12" y1="3" x2="12" y2="15"/></svg>
    </div>
    <div style="min-width:0">
      <div style="font-size:13.5px;font-weight:700" data-i18n="pick_title">Chọn hoặc kéo thả ảnh, video, tệp</div>
      <div style="font-size:12px;color:var(--muted)" data-i18n="pick_sub">Không giới hạn dung lượng · Gửi tức thì qua LAN</div>
    </div>
  </label>
  <div class="prog-wrap" id="progWrap">
    <div class="prog-top"><span id="progName"></span><span id="progPct">0%</span></div>
    <div class="prog-track"><div class="prog-bar" id="progBar"></div></div>
  </div>
  <div class="btn-row">
    <button type="button" class="btn btn-primary" id="sendTxtBtn" style="flex:1" onclick="sendText()">
      <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"><line x1="22" y1="2" x2="11" y2="13"/><polygon points="22 2 15 22 11 13 2 9 22 2"/></svg>
      <span class="btn-lbl" data-i18n="send_now">Gửi ngay</span>
    </button>
  </div>
</div>

<div class="card">
  <div class="card-head">
    <div class="card-title">
      <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><polyline points="12 6 12 12 16 14"/></svg>
      <span data-i18n="history_title">Lịch sử đồng bộ trực tiếp</span>
    </div>
    <span class="badge in" id="liveCount">0</span>
  </div>
  <div class="feed" id="feedList"></div>
</div>
</div>

<div class="lightbox" id="imgLightbox" onclick="this.classList.remove('open')">
  <img id="imgLightboxSrc" src="" alt=""/>
</div>
<div class="toast" id="toast"></div>

<script>
const TOK = "{token}";
const I18N = {{
  en: {{
    slogan: "Drop anything. Sync everywhere.",
    sub_live: "Live 2-way auto sync over LAN · No app install needed",
    send_title: "Quick send",
    txt_ph: "Paste text, notes, or link...",
    pick_title: "Choose or drop photos, videos, files",
    pick_sub: "Unlimited size · Instant LAN speed",
    send_now: "Send now",
    history_title: "Live sync history",
    empty: "No items yet. Send from here or share from the host device — updates appear automatically.",
    dir_in: "↓ From host",
    dir_out: "↑ Sent from web",
    copy: "Copy",
    download: "Download",
    open_link: "Open link",
    copied: "Copied to clipboard!",
    sending: "Sending...",
    sent_text: "Sent! Appeared in live feed.",
    send_fail: "Could not send. Check Wi-Fi connection.",
    sent_files: (n) => `Sent ${{n}} file(s)!`,
    new_from_host: "New item received automatically!",
  }},
  vi: {{
    slogan: "Thả mọi thứ. Đồng bộ mọi nơi.",
    sub_live: "Tự động cập nhật 2 chiều qua LAN · Không cần cài ứng dụng",
    send_title: "Gửi nhanh",
    txt_ph: "Dán văn bản, ghi chú hoặc liên kết...",
    pick_title: "Chọn hoặc kéo thả ảnh, video, tệp",
    pick_sub: "Không giới hạn dung lượng · Gửi tức thì qua LAN",
    send_now: "Gửi ngay",
    history_title: "Lịch sử đồng bộ trực tiếp",
    empty: "Chưa có nội dung nào. Gửi từ đây hoặc từ máy kia — mọi thứ sẽ tự động hiện ngay.",
    dir_in: "↓ Nhận từ máy",
    dir_out: "↑ Đã gửi từ web",
    copy: "Sao chép",
    download: "Tải xuống",
    open_link: "Mở liên kết",
    copied: "Đã sao chép!",
    sending: "Đang gửi...",
    sent_text: "Đã gửi và tự cập nhật!",
    send_fail: "Không gửi được. Hãy kiểm tra Wi-Fi.",
    sent_files: (n) => `Đã gửi ${{n}} tệp và tự cập nhật!`,
    new_from_host: "Vừa tự động nhận nội dung mới!",
  }}
}};

let lang = (localStorage.getItem('icopy_ws_lang') || ((navigator.language || '').toLowerCase().startsWith('vi') ? 'vi' : 'en'));
function tr(k){{ return (I18N[lang] || I18N.en)[k]; }}
function applyLang(){{
  document.documentElement.lang = lang;
  document.getElementById('langLbl').textContent = lang === 'vi' ? 'VI · EN' : 'EN · VI';
  document.querySelectorAll('[data-i18n]').forEach(el => {{
    const v = tr(el.getAttribute('data-i18n'));
    if (typeof v === 'string') el.textContent = v;
  }});
  const ta = document.getElementById('txt');
  if (ta) ta.placeholder = tr('txt_ph');
}}
function toggleLang(){{
  lang = lang === 'vi' ? 'en' : 'vi';
  try {{ localStorage.setItem('icopy_ws_lang', lang); }} catch(_) {{}}
  applyLang();
  renderFeed(lastItems, true);
}}
applyLang();

let toastTimer = null;
function showToast(s){{
  const el = document.getElementById('toast');
  el.textContent = s;
  el.classList.add('show');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => el.classList.remove('show'), 2400);
}}

function fmtSize(n){{
  if (!n) return '0 B';
  if (n >= 1048576) return (n / 1048576).toFixed(1) + ' MB';
  if (n >= 1024) return (n / 1024).toFixed(1) + ' KB';
  return n + ' B';
}}
function fmtTime(sec){{
  if (!sec) return '';
  return new Date(sec * 1000).toLocaleTimeString([], {{hour:'2-digit', minute:'2-digit', second:'2-digit'}});
}}
function escHtml(s){{
  return String(s).replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;').replace(/"/g,'&quot;');
}}
function linkify(s){{
  return escHtml(s).replace(/(https?:\/\/[^\s<]+)/g, '<a href="$1" target="_blank" rel="noopener">$1</a>');
}}

function copyTextValue(t){{
  if (!t) return;
  if (navigator.clipboard && navigator.clipboard.writeText) {{
    navigator.clipboard.writeText(t).then(() => showToast(tr('copied'))).catch(() => fallbackCopy(t));
  }} else {{ fallbackCopy(t); }}
}}
function fallbackCopy(t){{
  const ta = document.createElement('textarea');
  ta.value = t; ta.style.position = 'fixed'; ta.style.opacity = '0';
  document.body.appendChild(ta); ta.select();
  try {{ document.execCommand('copy'); showToast(tr('copied')); }} catch(_) {{}}
  document.body.removeChild(ta);
}}

let lastSig = '';
let lastItems = [];
let knownIds = new Set();
let firstLoad = true;

function renderFeed(items, force){{
  const sig = items.map(x => `${{x.id}}:${{x.size}}`).join('|');
  if (!force && sig === lastSig) return;
  lastSig = sig;
  lastItems = items;

  const cnt = document.getElementById('liveCount');
  if (cnt) cnt.textContent = String(items.length);
  const box = document.getElementById('feedList');
  if (!box) return;
  if (!items.length) {{
    box.innerHTML = `<div class="empty-box">${{escHtml(tr('empty'))}}</div>`;
    return;
  }}

  box.innerHTML = '';
  items.forEach(it => {{
    const card = document.createElement('div');
    card.className = 'item';

    const top = document.createElement('div');
    top.className = 'item-top';
    const tags = document.createElement('div');
    tags.className = 'item-tags';

    const dir = document.createElement('span');
    dir.className = 'badge ' + (it.direction === 'out' ? 'out' : 'in');
    dir.textContent = it.direction === 'out' ? tr('dir_out') : tr('dir_in');
    tags.appendChild(dir);

    const kBadge = document.createElement('span');
    kBadge.className = 'badge';
    kBadge.textContent = (it.kind || 'file').toUpperCase() + ' · ' + fmtSize(it.size);
    tags.appendChild(kBadge);

    const tm = document.createElement('span');
    tm.className = 'item-time';
    tm.textContent = fmtTime(it.time);
    top.appendChild(tags);
    top.appendChild(tm);
    card.appendChild(top);

    const itemUrl = `/s/${{TOK}}/item?id=${{encodeURIComponent(it.id)}}`;
    const dlUrl = `${{itemUrl}}&dl=1`;

    if (it.text !== null && it.text !== undefined) {{
      const pre = document.createElement('div');
      pre.className = 'item-text';
      pre.innerHTML = linkify(it.text);
      card.appendChild(pre);
    }} else if ((it.mime || '').startsWith('image/') || it.kind === 'image') {{
      const mb = document.createElement('div');
      mb.className = 'media-box';
      const img = document.createElement('img');
      img.src = itemUrl;
      img.alt = it.filename || 'image';
      img.loading = 'lazy';
      mb.onclick = () => {{
        document.getElementById('imgLightboxSrc').src = itemUrl;
        document.getElementById('imgLightbox').classList.add('open');
      }};
      mb.appendChild(img);
      card.appendChild(mb);
    }} else if ((it.mime || '').startsWith('video/') || it.kind === 'video') {{
      const mb = document.createElement('div');
      mb.className = 'media-box';
      const vid = document.createElement('video');
      vid.src = itemUrl;
      vid.controls = true;
      vid.playsInline = true;
      vid.preload = 'metadata';
      mb.appendChild(vid);
      card.appendChild(mb);
    }} else {{
      const fp = document.createElement('div');
      fp.className = 'file-pill';
      fp.innerHTML = `<div class="file-ico"><svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><polyline points="14 2 14 8 20 8"/></svg></div><div style="min-width:0;flex:1"><div style="font-size:13.5px;font-weight:700;white-space:nowrap;overflow:hidden;text-overflow:ellipsis">${{escHtml(it.filename || 'file')}}</div><div style="font-size:11.5px;color:var(--muted)">${{fmtSize(it.size)}}</div></div>`;
      card.appendChild(fp);
    }}

    const row = document.createElement('div');
    row.className = 'btn-row';
    if (it.text !== null && it.text !== undefined) {{
      const cp = document.createElement('button');
      cp.type = 'button';
      cp.className = 'btn btn-primary btn-sm';
      cp.innerHTML = `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/></svg><span class="btn-lbl">${{escHtml(tr('copy'))}}</span>`;
      cp.onclick = () => copyTextValue(it.text);
      row.appendChild(cp);
      if (/^https?:\/\//i.test(it.text.trim())) {{
        const op = document.createElement('a');
        op.className = 'btn btn-soft btn-sm';
        op.href = it.text.trim();
        op.target = '_blank';
        op.rel = 'noopener';
        op.innerHTML = `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/><polyline points="15 3 21 3 21 9"/><line x1="10" y1="14" x2="21" y2="3"/></svg><span class="btn-lbl">${{escHtml(tr('open_link'))}}</span>`;
        row.appendChild(op);
      }}
    }}
    const dl = document.createElement('a');
    dl.className = 'btn btn-soft btn-sm';
    dl.href = dlUrl;
    dl.download = it.filename || 'icopy';
    dl.innerHTML = `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" y1="15" x2="12" y2="3"/></svg><span class="btn-lbl">${{escHtml(tr('download'))}}</span>`;
    row.appendChild(dl);
    card.appendChild(row);
    box.appendChild(card);
  }});
}}

let pollBusy = false;
async function pollState(){{
  if (pollBusy) return;
  pollBusy = true;
  try {{
    const r = await fetch('/s/' + TOK + '/state', {{cache:'no-store'}});
    if (!r.ok) return;
    const st = await r.json();
    if (st.host_name) {{
      const hb = document.getElementById('hostBadge');
      if (hb) hb.textContent = st.host_name + ' · LAN';
    }}
    const items = st.items || [];
    if (!firstLoad) {{
      const newHost = items.some(it => !knownIds.has(it.id) && it.direction === 'in');
      if (newHost) showToast(tr('new_from_host'));
    }}
    knownIds = new Set(items.map(it => it.id));
    firstLoad = false;
    renderFeed(items, false);
  }} catch(_) {{}}
  finally {{ pollBusy = false; }}
}}

async function sendText(){{
  const ta = document.getElementById('txt');
  const btn = document.getElementById('sendTxtBtn');
  const v = ta.value.trim();
  if(!v) return;
  btn.disabled = true;
  showToast(tr('sending'));
  try {{
    const r = await fetch('/s/'+TOK+'/upload?kind=text', {{method:'POST', body:v}});
    if(r.ok){{
      ta.value = '';
      showToast(tr('sent_text'));
      await pollState();
    }} else {{
      showToast(tr('send_fail'));
    }}
  }} catch(_) {{ showToast(tr('send_fail')); }}
  finally {{ btn.disabled = false; }}
}}

function uploadOne(file, idx, total){{
  return new Promise((resolve, reject) => {{
    const xhr = new XMLHttpRequest();
    const pw = document.getElementById('progWrap');
    const pn = document.getElementById('progName');
    const pp = document.getElementById('progPct');
    const pb = document.getElementById('progBar');
    pw.style.display = 'block';
    pn.textContent = `(${{idx+1}}/${{total}}) ${{file.name}}`;
    pp.textContent = '0%';
    pb.style.width = '0%';
    xhr.open('POST', '/s/'+TOK+'/upload?kind=auto&name='+encodeURIComponent(file.name));
    xhr.upload.onprogress = (e) => {{
      if (e.lengthComputable) {{
        const pct = Math.min(100, Math.round(e.loaded * 100 / e.total));
        pp.textContent = pct + '%';
        pb.style.width = pct + '%';
      }}
    }};
    xhr.onload = () => (xhr.status >= 200 && xhr.status < 300) ? resolve() : reject();
    xhr.onerror = () => reject();
    xhr.send(file);
  }});
}}

async function sendFiles(files){{
  if(!files || !files.length) return;
  const arr = Array.from(files);
  try {{
    for(let i=0;i<arr.length;i++) await uploadOne(arr[i], i, arr.length);
    showToast(tr('sent_files')(arr.length));
    await pollState();
  }} catch(_) {{
    showToast(tr('send_fail'));
  }} finally {{
    setTimeout(() => {{ document.getElementById('progWrap').style.display = 'none'; }}, 700);
  }}
}}

const dz = document.getElementById('dropZone');
if (dz) {{
  ['dragenter','dragover'].forEach(ev => dz.addEventListener(ev, e => {{ e.preventDefault(); dz.classList.add('drag'); }}));
  ['dragleave','drop'].forEach(ev => dz.addEventListener(ev, e => {{ e.preventDefault(); dz.classList.remove('drag'); }}));
  dz.addEventListener('drop', e => sendFiles(e.dataTransfer?.files));
}}
document.getElementById('txt')?.addEventListener('keydown', e => {{
  if ((e.metaKey || e.ctrlKey) && e.key === 'Enter') sendText();
}});

pollState();
setInterval(pollState, 1200);
</script></body></html>"##
    )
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
