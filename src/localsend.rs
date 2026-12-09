use crate::{
    lan::{self, Event},
    protocol::{self, Kind, Offer},
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

pub const LOCALSEND_PORT: u16 = 53317;
pub const LOCALSEND_MULTICAST: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 167);

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InfoPayload {
    alias: String,
    version: String,
    device_model: String,
    device_type: String,
    fingerprint: String,
    port: u16,
    protocol: String,
    download: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    announce: Option<bool>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrepareUploadRequest {
    files: HashMap<String, FileMeta>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileMeta {
    file_name: String,
    #[allow(dead_code)]
    size: u64,
    file_type: String,
    #[serde(default)]
    preview: Option<String>,
}

struct Session {
    created: Instant,
    files: HashMap<String, (FileMeta, String)>,
}

pub struct LocalSendHandle {
    stop: Arc<AtomicBool>,
    pub local_addr: SocketAddr,
}

impl LocalSendHandle {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Drop for LocalSendHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts a best-effort LocalSend v2.1 HTTP + UDP multicast receiver on port 53317.
/// Returns `Ok(None)` cleanly if port 53317 is already used (e.g., official LocalSend is open).
pub fn spawn_default(fingerprint: String, events: mpsc::SyncSender<Event>) -> Result<Option<LocalSendHandle>> {
    match spawn_on(
        SocketAddr::from(([0, 0, 0, 0], LOCALSEND_PORT)),
        fingerprint,
        events,
        true,
    ) {
        Ok(h) => Ok(Some(h)),
        Err(_) => Ok(None),
    }
}

pub fn spawn_on(
    bind_addr: SocketAddr,
    fingerprint: String,
    events: mpsc::SyncSender<Event>,
    multicast: bool,
) -> Result<LocalSendHandle> {
    let listener = TcpListener::bind(bind_addr)?;
    let local_addr = listener.local_addr()?;
    listener.set_nonblocking(true)?;

    let alias = format!("{} (ICOPY)", lan::local_device_name());
    let info = InfoPayload {
        alias,
        version: "2.1".to_string(),
        device_model: std::env::consts::OS.to_string(),
        device_type: "desktop".to_string(),
        fingerprint,
        port: local_addr.port(),
        protocol: "http".to_string(),
        download: false,
        announce: None,
    };

    let stop = Arc::new(AtomicBool::new(false));
    let sessions: Arc<Mutex<HashMap<String, Session>>> = Arc::new(Mutex::new(HashMap::new()));

    if multicast {
        spawn_multicast(info.clone(), Arc::clone(&stop));
    }

    let stop_http = Arc::clone(&stop);
    thread::spawn(move || {
        while !stop_http.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => {
                    let info = info.clone();
                    let sessions = Arc::clone(&sessions);
                    let events = events.clone();
                    thread::spawn(move || {
                        let _ = handle_http(stream, &info, &sessions, &events);
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(60));
                }
                Err(_) => break,
            }
        }
    });

    Ok(LocalSendHandle { stop, local_addr })
}

fn spawn_multicast(info: InfoPayload, stop: Arc<AtomicBool>) {
    let Ok(sock) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, LOCALSEND_PORT)) else {
        return;
    };
    if sock
        .join_multicast_v4(&LOCALSEND_MULTICAST, &Ipv4Addr::UNSPECIFIED)
        .is_err()
    {
        return;
    }
    let _ = sock.set_multicast_ttl_v4(4);
    let _ = sock.set_read_timeout(Some(Duration::from_millis(250)));

    let mut hello = info.clone();
    hello.announce = Some(true);
    if let Ok(bytes) = serde_json::to_vec(&hello) {
        let _ = sock.send_to(&bytes, (LOCALSEND_MULTICAST, LOCALSEND_PORT));
    }

    thread::spawn(move || {
        let mut buf = [0u8; 2048];
        while !stop.load(Ordering::Relaxed) {
            let Ok((len, src)) = sock.recv_from(&mut buf) else {
                continue;
            };
            let Ok(v) = serde_json::from_slice::<Value>(&buf[..len]) else {
                continue;
            };
            if v.get("fingerprint").and_then(Value::as_str) == Some(info.fingerprint.as_str()) {
                continue;
            }
            if v.get("announce").and_then(Value::as_bool) == Some(true) {
                let mut reply = info.clone();
                reply.announce = Some(false);
                if let Ok(bytes) = serde_json::to_vec(&reply) {
                    let _ = sock.send_to(&bytes, src);
                    let _ = sock.send_to(&bytes, (LOCALSEND_MULTICAST, LOCALSEND_PORT));
                }
            }
        }
    });
}

fn handle_http(
    stream: TcpStream,
    info: &InfoPayload,
    sessions: &Arc<Mutex<HashMap<String, Session>>>,
    events: &mpsc::SyncSender<Event>,
) -> Result<()> {
    stream.set_nonblocking(false)?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(20)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(20)));
    let mut reader = BufReader::new(stream);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line)? == 0 {
        return Ok(());
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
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
        let t = line.trim();
        if t.is_empty() {
            break;
        }
        if let Some((k, v)) = t.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse().unwrap_or(0);
            }
        }
    }

    let mut sock = reader.get_ref().try_clone()?;

    if (method == "GET" && path == "/api/localsend/v2/info")
        || (method == "POST" && path == "/api/localsend/v2/register")
    {
        if content_len > 0 && content_len <= 64 * 1024 {
            let mut discard = vec![0u8; content_len as usize];
            let _ = reader.read_exact(&mut discard);
        }
        let body = serde_json::to_vec(info)?;
        write_json(&mut sock, "200 OK", &body)?;
        return Ok(());
    }

    if method == "POST" && path == "/api/localsend/v2/prepare-upload" {
        if content_len == 0 || content_len > 2 * 1024 * 1024 {
            write_json(&mut sock, "400 Bad Request", br#"{"message":"invalid body"}"#)?;
            return Ok(());
        }
        let mut body = vec![0u8; content_len as usize];
        reader.read_exact(&mut body)?;
        let req: PrepareUploadRequest = match serde_json::from_slice(&body) {
            Ok(r) => r,
            Err(_) => {
                write_json(&mut sock, "400 Bad Request", br#"{"message":"invalid json"}"#)?;
                return Ok(());
            }
        };

        let session_id = Uuid::new_v4().to_string();
        let mut token_map = HashMap::new();
        let mut session_files = HashMap::new();
        for (fid, meta) in req.files {
            let tok = Uuid::new_v4().to_string();
            token_map.insert(fid.clone(), tok.clone());
            session_files.insert(fid, (meta, tok));
        }

        if let Ok(mut guard) = sessions.lock() {
            guard.retain(|_, s| s.created.elapsed() < Duration::from_secs(600));
            guard.insert(
                session_id.clone(),
                Session {
                    created: Instant::now(),
                    files: session_files,
                },
            );
        }

        let resp = serde_json::json!({
            "sessionId": session_id,
            "files": token_map,
        });
        write_json(&mut sock, "200 OK", &serde_json::to_vec(&resp)?)?;
        return Ok(());
    }

    if method == "POST" && path == "/api/localsend/v2/upload" {
        let mut session_id = "";
        let mut file_id = "";
        let mut token = "";
        for pair in query.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                match k {
                    "sessionId" => session_id = v,
                    "fileId" => file_id = v,
                    "token" => token = v,
                    _ => {}
                }
            }
        }
        let meta_opt = sessions.lock().ok().and_then(|mut guard| {
            let sess = guard.get_mut(session_id)?;
            let (meta, expected_tok) = sess.files.get(file_id)?;
            if expected_tok != token {
                return None;
            }
            Some(meta.clone())
        });
        let Some(meta) = meta_opt else {
            write_json(&mut sock, "403 Forbidden", br#"{"message":"invalid token"}"#)?;
            return Ok(());
        };
        let offer = if content_len > protocol::STREAM_DISK_THRESHOLD {
            let dest_dir = directories::UserDirs::new()
                .and_then(|u| u.download_dir().map(|p| p.join("ICOPY")))
                .unwrap_or_else(|| std::env::temp_dir().join("ICOPY"));
            let _ = std::fs::create_dir_all(&dest_dir);
            let safe = protocol::sanitize_filename(&meta.file_name);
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
                let kind = if meta.file_type.to_ascii_lowercase().starts_with("video/") {
                    Kind::Video
                } else {
                    Kind::File
                };
                Offer::from_disk_file(kind, &dst, Some(&safe))
            })()
        } else {
            let mut body = vec![0u8; content_len as usize];
            if content_len > 0 {
                reader.read_exact(&mut body)?;
            } else if let Some(ref preview) = meta.preview {
                body = preview.as_bytes().to_vec();
            }
            build_offer(&meta, body)
        };
        match offer {
            Ok(offer) => {
                let md = offer.metadata().clone();
                let (complete, rx) = mpsc::sync_channel(1);
                let _ = events.try_send(Event::Begin(md));
                let _ = events.try_send(Event::Ready { offer, complete });
                let _ = rx.recv_timeout(Duration::from_secs(5));
                write_json(&mut sock, "200 OK", b"{}")?;
            }
            Err(e) => {
                let err = serde_json::json!({ "message": e.to_string() });
                write_json(&mut sock, "400 Bad Request", &serde_json::to_vec(&err)?)?;
            }
        }
        return Ok(());
    }

    if method == "POST" && path == "/api/localsend/v2/cancel" {
        for pair in query.split('&') {
            if let Some(("sessionId", sid)) = pair.split_once('=') {
                if let Ok(mut guard) = sessions.lock() {
                    guard.remove(sid);
                }
            }
        }
        write_json(&mut sock, "200 OK", b"{}")?;
        return Ok(());
    }

    write_json(&mut sock, "404 Not Found", br#"{"message":"not found"}"#)?;
    Ok(())
}

fn build_offer(meta: &FileMeta, body: Vec<u8>) -> Result<Offer> {
    let ft = meta.file_type.to_ascii_lowercase();
    if ft.starts_with("text/") && meta.file_name.ends_with(".txt") && body.len() <= protocol::MAX_TEXT {
        if let Ok(text) = std::str::from_utf8(&body) {
            return Offer::new(protocol::text_kind(text), body);
        }
    }
    if ft.starts_with("image/") && protocol::decode_image(&body).is_ok() {
        return Offer::new(Kind::Image, body);
    }
    if ft.starts_with("video/") && protocol::video_mime(&body).is_some() {
        return Offer::new(Kind::Video, body);
    }
    Offer::file(&meta.file_name, &body)
}

fn write_json(sock: &mut TcpStream, status: &str, body: &[u8]) -> Result<()> {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    sock.write_all(header.as_bytes())?;
    sock.write_all(body)?;
    sock.flush()?;
    Ok(())
}
