use anyhow::{anyhow, Context, Result};
use arboard::{Clipboard, ImageData};
use base64::{engine::general_purpose::STANDARD, Engine};
use icopy::{
    continuity, i18n,
    lan::Store,
    protocol::{self, Kind, Offer},
};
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

const MAX_HISTORY: usize = 25;

#[derive(Clone, Debug, Serialize)]
pub struct HistoryItem {
    pub id: String,
    pub kind: String,
    pub direction: String,
    pub preview: String,
    pub full_text: Option<String>,
    pub image_data_url: Option<String>,
    pub timestamp: u64,
    #[serde(skip)]
    pub raw_image: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Default)]
pub struct LiveState {
    pub background_sync: bool,
    pub latest_clipboard_id: Option<String>,
    pub latest_clipboard_kind: Option<String>,
    pub latest_clipboard_preview: Option<String>,
    pub latest_clipboard_image: Option<String>,
    pub latest_handoff_url: Option<String>,
    pub history: VecDeque<HistoryItem>,
}

impl LiveState {
    pub fn record(&mut self, offer: &Offer, direction: &str) {
        let kind_str = match offer.metadata().kind {
            Kind::Text => "text",
            Kind::Url => "url",
            Kind::Image => "image",
            Kind::Handoff => "handoff",
        };
        let (preview, full_text, image_data_url, large_preview_url, raw_image) =
            match offer.metadata().kind {
                Kind::Image => {
                    let kb = (offer.payload().len() + 1023) / 1024;
                    let (dims, thumb, large) = match protocol::decode_image(offer.payload()) {
                        Ok(img) => {
                            let d = format!("{}×{} · {kb} KiB", img.width(), img.height());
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
                        Err(_) => (format!("Image ({kb} KiB)"), None, None),
                    };
                    (dims, None, thumb, large, Some(offer.payload().to_vec()))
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
        self.history.push_front(HistoryItem {
            id: offer.metadata().id.to_string(),
            kind: kind_str.to_string(),
            direction: direction.to_string(),
            preview,
            full_text,
            image_data_url,
            timestamp,
            raw_image,
        });
        while self.history.len() > MAX_HISTORY {
            self.history.pop_back();
        }
    }
}

/// Opens the ICOPY dashboard as a clean standalone desktop app window on Windows
/// (via Edge/Chrome `--app=` mode without browser tabs or address bar), falling
/// back to the system default browser if unavailable.
pub fn open_app_window(url: &str) {
    #[cfg(windows)]
    {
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
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let path = parts.next().unwrap_or("/");

    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse().unwrap_or(0).min(1024 * 1024);
            }
        }
    }

    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body)?;
    }

    let (status, content_type, payload) = match (method, path) {
        ("GET", "/") | ("GET", "/index.html") => {
            ("200 OK", "text/html; charset=utf-8", INDEX_HTML.as_bytes().to_vec())
        }
        ("GET", "/api/state") => match api_state(store, live) {
            Ok(v) => ("200 OK", "application/json; charset=utf-8", v.to_string().into_bytes()),
            Err(e) => (
                "500 Internal Server Error",
                "application/json; charset=utf-8",
                json!({ "error": format!("{e:#}") }).to_string().into_bytes(),
            ),
        },
        ("GET", p) if p.starts_with("/api/history/image?id=") => {
            let id = &p["/api/history/image?id=".len()..];
            match api_history_image(live, id) {
                Some((mime, bytes)) => ("200 OK", mime, bytes),
                None => (
                    "404 Not Found",
                    "application/json; charset=utf-8",
                    json!({ "error": "image not found" }).to_string().into_bytes(),
                ),
            }
        }
        ("POST", "/api/lang") => json_response(api_lang(store, &body)),
        ("POST", "/api/pair") => json_response(api_pair(store, &body)),
        ("POST", "/api/revoke") => json_response(api_revoke(store, &body)),
        ("POST", "/api/lan/scan") => json_response(api_lan_scan(store)),
        ("POST", "/api/pin/start") => json_response(api_pin_start(store)),
        ("POST", "/api/pin/connect") => json_response(api_pin_connect(store, &body)),
        ("POST", "/api/send") => json_response(api_send(store, &body)),
        ("POST", "/api/handoff") => json_response(api_handoff(store, &body)),
        ("POST", "/api/open-handoff") => json_response(api_open_handoff(live)),
        ("POST", "/api/history/clear") => json_response(api_history_clear(live)),
        ("POST", "/api/history/delete") => json_response(api_history_delete(live, &body)),
        ("POST", "/api/history/copy") => json_response(api_history_copy(live, &body)),
        ("POST", "/api/continuity/scan") => json_response(api_continuity_scan(store)),
        ("POST", "/api/continuity/keygen") => json_response(api_continuity_keygen(store)),
        ("POST", "/api/continuity/import-keys") => {
            json_response(api_continuity_import(store, &body))
        }
        ("POST", "/api/continuity/advertise") => json_response(api_continuity_advertise(store)),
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
            json!({ "error": format!("{err:#}") }).to_string().into_bytes(),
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
    let (cont_state, bridge, keystore) = continuity::status(store.root_dir());
    let keys = continuity::ContinuityKeyStore::load(store.root_dir()).unwrap_or_default();
    let live_snap = live.lock().unwrap().clone();

    #[cfg(target_os = "macos")]
    let safari_url = icopy::macos_continuity::active_safari_url()
        .ok()
        .flatten();
    #[cfg(not(target_os = "macos"))]
    let safari_url: Option<String> = None;

    let peers: Vec<_> = store
        .peers()?
        .into_iter()
        .map(|id| json!({ "id": id, "name": store.peer_name(&id) }))
        .collect();

    Ok(json!({
        "platform": std::env::consts::OS,
        "device_name": icopy::lan::local_device_name(),
        "lang": {
            "code": active.code,
            "name": active.name,
            "available": locales,
            "external_dir": i18n::external_dir().to_string_lossy(),
        },
        "identity": {
            "fingerprint": store.fingerprint()?,
            "code": store.pairing_code()?,
        },
        "peers": peers,
        "safari_url": safari_url,
        "live": {
            "background_sync": live_snap.background_sync,
            "latest_clipboard_id": live_snap.latest_clipboard_id,
            "latest_clipboard_kind": live_snap.latest_clipboard_kind,
            "latest_clipboard_preview": live_snap.latest_clipboard_preview,
            "latest_clipboard_image": live_snap.latest_clipboard_image,
            "latest_handoff_url": live_snap.latest_handoff_url,
            "history": live_snap.history,
        },
        "continuity": {
            "state": cont_state.label(),
            "ready": keys.has_keys(),
            "bridge": bridge,
            "keystore": keystore.to_string_lossy(),
            "rapport_id": keys.rapport_id,
        }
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
    store.revoke(peer)?;
    Ok(json!({ "ok": true }))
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

fn api_pin_start(store: &Store) -> Result<Value> {
    let (pin, addr) = icopy::lan::start_pin_pairing(store.clone())?;
    Ok(json!({
        "pin": pin,
        "port": addr.port(),
        "expires_secs": 120,
    }))
}

fn api_pin_connect(store: &Store, body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let ip_str = data["ip"].as_str().ok_or_else(|| anyhow!("missing ip"))?;
    let pin = data["pin"].as_str().ok_or_else(|| anyhow!("missing pin"))?;
    let ip: std::net::IpAddr = ip_str.trim().parse().context("invalid IP address")?;
    let id = icopy::lan::pair_with_pin(store, ip, pin)?;
    Ok(json!({ "ok": true, "id": id }))
}

fn api_send(store: &Store, body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let peer = data["peer"].as_str().ok_or_else(|| anyhow!("missing peer"))?;
    let text = data["text"].as_str().ok_or_else(|| anyhow!("missing text"))?;
    let offer = Offer::new(protocol::text_kind(text), text.as_bytes().to_vec())?;
    store.push(peer, None, &offer)?;
    Ok(json!({ "ok": true }))
}

fn api_handoff(store: &Store, body: &[u8]) -> Result<Value> {
    let data = parse_body(body)?;
    let peer = data["peer"].as_str().ok_or_else(|| anyhow!("missing peer"))?;
    let url = data["url"].as_str().ok_or_else(|| anyhow!("missing url"))?;
    let offer = Offer::handoff(url)?;
    store.push(peer, None, &offer)?;
    Ok(json!({ "ok": true, "url": url }))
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

fn api_history_image(live: &Arc<Mutex<LiveState>>, id: &str) -> Option<(&'static str, Vec<u8>)> {
    let bytes = live
        .lock()
        .ok()?
        .history
        .iter()
        .find(|entry| entry.id == id)
        .and_then(|entry| entry.raw_image.clone())?;
    let mime = if bytes.starts_with(b"\xFF\xD8\xFF") {
        "image/jpeg"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        "image/webp"
    } else {
        "image/png"
    };
    Some((mime, bytes))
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
    if let Some(raw) = item.raw_image {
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

fn api_continuity_scan(store: &Store) -> Result<Value> {
    let mut list: Vec<Value> = Vec::new();
    let self_id = store.fingerprint().unwrap_or_default();

    // 1. All nearby ICOPY devices (Android, Windows, Mac, Linux)
    if let Ok(icopy_peers) = icopy::lan::scan_lan(&self_id, Duration::from_secs(2)) {
        for p in icopy_peers {
            let friendly = if p.name.starts_with("Device ") {
                store.peer_name(&p.id)
            } else {
                p.name
            };
            list.push(json!({
                "kind": "ICOPY",
                "name": friendly,
                "model": "ICOPY LAN",
                "ip": p.address.ip().to_string(),
                "addr": p.address.to_string(),
            }));
        }
    }

    // 2. All nearby Apple Continuity / AirPlay devices (iPhone, iPad, Mac, Apple TV)
    if let Ok(apple_devices) = continuity::rapport::discover(Duration::from_secs(2)) {
        for d in apple_devices {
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

fn api_continuity_keygen(store: &Store) -> Result<Value> {
    let keys = continuity::ContinuityKeyStore::generate_local(store.root_dir())?;
    Ok(json!({ "ok": true, "rapport_id": keys.rapport_id }))
}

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

fn api_continuity_advertise(store: &Store) -> Result<Value> {
    let (adv, sent) =
        continuity::advertise_ble_handoff(store.root_dir(), true, 1, Duration::from_secs(5))?;
    Ok(json!({
        "ok": true,
        "broadcasted": sent,
        "hex": continuity::encode_hex(&adv.to_manufacturer_data()),
    }))
}

const INDEX_HTML: &str = include_str!("web_ui.html");
