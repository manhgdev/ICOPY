use crate::{
    cloud::{
        account::AccountState,
        crypto::{decrypt_chunk, encrypt_chunk},
    },
    lan::{Event, Store},
    protocol::{Kind, Offer},
};
use anyhow::{anyhow, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use flate2::{read::DeflateDecoder, write::DeflateEncoder, Compression};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, HashMap},
    io::{Read, Write},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use tungstenite::{client::IntoClientRequest, Message};
use uuid::Uuid;

pub const RELAY_CHUNK_SIZE: usize = 64 * 1024;
const BLOB_THRESHOLD_BYTES: usize = 64 * 1024;
const BIN_MAGIC_CHUNK: u8 = 0x01;
const BIN_HEADER_LEN: usize = 89;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RelayStatus {
    #[default]
    Disabled,
    Connecting,
    Connected,
    Reconnecting,
    Error,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum RelayFrame {
    Presence {
        online_devices: Vec<String>,
    },
    OfferMeta {
        offer_id: String,
        sender_device_id: String,
        target_device_id: String,
        kind: Kind,
        total_bytes: usize,
        total_chunks: u32,
        digest_hex: String,
        #[serde(default)]
        compressed: bool,
    },
    OfferChunk {
        offer_id: String,
        sender_device_id: String,
        target_device_id: String,
        chunk_index: u32,
        total_chunks: u32,
        ciphertext_b64: String,
    },
    BlobOffer {
        offer_id: String,
        sender_device_id: String,
        target_device_id: String,
        blob_id: String,
        kind: Kind,
        total_bytes: usize,
        digest_hex: String,
        #[serde(default)]
        compressed: bool,
        wrapped_key_b64: String,
    },
    Ack {
        offer_id: String,
        target_device_id: String,
        accepted: bool,
    },
    DeviceRevoked {
        device_id: String,
    },
}

struct OutboundJob {
    target_device_id: String,
    offer: Offer,
    reply: mpsc::SyncSender<Result<()>>,
}

struct PendingInbound {
    kind: Kind,
    total_bytes: usize,
    total_chunks: u32,
    digest_hex: String,
    compressed: bool,
    chunks: Vec<Option<Vec<u8>>>,
    received: u32,
    started: Instant,
}

#[derive(Clone)]
pub struct RelayHandle {
    tx: mpsc::SyncSender<OutboundJob>,
    status: Arc<Mutex<RelayStatus>>,
    online_devices: Arc<Mutex<BTreeSet<String>>>,
    stop: Arc<AtomicBool>,
}

impl RelayHandle {
    pub fn status(&self) -> RelayStatus {
        *self.status.lock().unwrap()
    }

    pub fn online_devices(&self) -> Vec<String> {
        self.online_devices.lock().unwrap().iter().cloned().collect()
    }

    pub fn is_peer_online(&self, peer_id: &str) -> bool {
        self.online_devices.lock().unwrap().contains(peer_id)
    }

    /// Immediately clears cached Cloud presence & status (e.g. on logout or account deletion).
    pub fn clear_presence(&self) {
        self.online_devices.lock().unwrap().clear();
        *self.status.lock().unwrap() = RelayStatus::Disabled;
    }

    pub fn push_offer(&self, target_device_id: &str, offer: &Offer) -> Result<()> {
        ensure!(
            self.status() == RelayStatus::Connected,
            "cloud relay is not connected"
        );
        ensure!(
            offer.disk_path().is_none()
                && offer.metadata().bytes() <= offer.metadata().kind.cloud_limit() as u64,
            "Files over 24 MiB require direct LAN"
        );
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.tx
            .try_send(OutboundJob {
                target_device_id: target_device_id.to_string(),
                offer: offer.clone(),
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("cloud relay outbound queue full"))?;
        reply_rx
            .recv_timeout(Duration::from_secs(90))
            .context("timed out waiting for cloud relay ack")?
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub fn spawn(store: Store, events: mpsc::SyncSender<Event>) -> RelayHandle {
    let (tx, rx) = mpsc::sync_channel::<OutboundJob>(16);
    let status = Arc::new(Mutex::new(RelayStatus::Disabled));
    let online_devices = Arc::new(Mutex::new(BTreeSet::new()));
    let stop = Arc::new(AtomicBool::new(false));

    let handle = RelayHandle {
        tx,
        status: status.clone(),
        online_devices: online_devices.clone(),
        stop: stop.clone(),
    };

    thread::spawn(move || {
        let mut backoff = Duration::from_secs(1);
        while !stop.load(Ordering::Relaxed) {
            let Ok(state) = AccountState::load(store.root_dir()) else {
                *status.lock().unwrap() = RelayStatus::Disabled;
                thread::sleep(Duration::from_secs(3));
                continue;
            };
            if !state.is_signed_in() || !state.is_unlocked() {
                *status.lock().unwrap() = RelayStatus::Disabled;
                online_devices.lock().unwrap().clear();
                // Drain outbound queue with error while disabled.
                while let Ok(job) = rx.try_recv() {
                    let _ = job.reply.send(Err(anyhow!("cloud sync not signed in or locked")));
                }
                thread::sleep(Duration::from_secs(2));
                continue;
            }

            let Ok(self_id) = store.fingerprint() else {
                thread::sleep(Duration::from_secs(3));
                continue;
            };
            let Some(amk) = state.amk() else {
                thread::sleep(Duration::from_secs(2));
                continue;
            };
            let Ok(subkeys) = amk.derive_subkeys() else {
                thread::sleep(Duration::from_secs(2));
                continue;
            };
            let state = match crate::cloud::CloudClient::from_store(&store)
                .and_then(|c| c.ensure_fresh_token(&store))
            {
                Ok(fresh) => fresh,
                Err(_) => state,
            };
            let server_url = state.server_url.trim().trim_end_matches('/').to_string();
            let token = state.access_token.clone().unwrap_or_default();
            let ws_url = build_ws_url(&server_url, &self_id);

            *status.lock().unwrap() = RelayStatus::Connecting;
            let mut connected_at = None;
            match run_session(
                &server_url,
                &ws_url,
                &token,
                &self_id,
                &subkeys.relay_key,
                &store,
                &rx,
                &events,
                &status,
                &online_devices,
                &stop,
                &mut connected_at,
            ) {
                Ok(()) => backoff = Duration::from_secs(1),
                Err(err) => {
                    let msg = err.to_string();
                    if msg.contains("401") || msg.to_ascii_lowercase().contains("unauthorized") {
                        if let Ok(client) = crate::cloud::CloudClient::from_store(&store) {
                            let _ = client.refresh_session(&store);
                        }
                        backoff = Duration::from_secs(1);
                    } else if connected_at.is_some_and(|t: Instant| t.elapsed() >= Duration::from_secs(2)) {
                        backoff = Duration::from_secs(1);
                    }
                    *status.lock().unwrap() = RelayStatus::Reconnecting;
                    online_devices.lock().unwrap().clear();
                    thread::sleep(backoff);
                    backoff = (backoff * 2).min(Duration::from_secs(8));
                }
            }
        }
    });

    handle
}

fn build_ws_url(server_url: &str, device_id: &str) -> String {
    let base = server_url.trim().trim_end_matches('/');
    let ws_base = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        format!("wss://{base}")
    };
    format!("{ws_base}/api/relay/ws?device_id={device_id}")
}

#[allow(clippy::too_many_arguments)]
fn run_session(
    server_url: &str,
    ws_url: &str,
    token: &str,
    self_id: &str,
    relay_key: &[u8; 32],
    store: &Store,
    rx: &mpsc::Receiver<OutboundJob>,
    events: &mpsc::SyncSender<Event>,
    status: &Arc<Mutex<RelayStatus>>,
    online_devices: &Arc<Mutex<BTreeSet<String>>>,
    stop: &Arc<AtomicBool>,
    connected_at: &mut Option<Instant>,
) -> Result<()> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut request = ws_url.into_client_request()?;
    request
        .headers_mut()
        .insert("Authorization", format!("Bearer {token}").parse()?);

    let (mut socket, _) = tungstenite::connect(request)?;
    configure_socket(socket.get_mut());
    *status.lock().unwrap() = RelayStatus::Connected;
    *connected_at = Some(Instant::now());

    let mut inbound: HashMap<String, PendingInbound> = HashMap::new();
    let mut pending_acks: HashMap<String, mpsc::SyncSender<Result<()>>> = HashMap::new();
    let (ack_tx, ack_rx) = mpsc::channel::<RelayFrame>();
    let mut last_ping = Instant::now();
    let mut last_auth_check = Instant::now();

    let session_result = (|| -> Result<()> {
        while !stop.load(Ordering::Relaxed) {
            if last_auth_check.elapsed() >= Duration::from_secs(1) {
                last_auth_check = Instant::now();
                let acc = AccountState::load(store.root_dir()).unwrap_or_default();
                if !acc.is_signed_in() || !acc.is_unlocked() || acc.sync_mode == crate::cloud::SyncMode::LanOnly {
                    let _ = socket.close(None);
                    online_devices.lock().unwrap().clear();
                    *status.lock().unwrap() = RelayStatus::Disabled;
                    return Ok(());
                }
            }
            inbound.retain(|_, p| p.started.elapsed() < Duration::from_secs(90));

            // 0. Drain any ACKs produced by background HTTP blob download threads.
            while let Ok(ack_frame) = ack_rx.try_recv() {
                if let Ok(txt) = serde_json::to_string(&ack_frame) {
                    let _ = socket.send(Message::Text(txt.into()));
                }
            }

            // 1. Send any queued outbound offers:
            //    - Large media (> 64 KiB or Video): E2EE HTTP/2 PUT /api/blob + ~300B WS BlobOffer
            //    - Small payloads (<= 64 KiB): instant direct WebSocket frames
            while let Ok(job) = rx.try_recv() {
                let offer_uuid = job.offer.metadata().id;
                let offer_id = offer_uuid.to_string();
                let kind = job.offer.metadata().kind;
                let raw_payload = job.offer.payload();
                let digest_hex = format!("{:x}", Sha256::digest(raw_payload));
                // Skip deflate on already-compressed media (PNG/JPG/MP4) to save CPU & latency.
                let (wire_payload, compressed) = if matches!(kind, Kind::Image | Kind::Video) {
                    (std::borrow::Cow::Borrowed(raw_payload), false)
                } else {
                    maybe_compress(raw_payload)
                };

                let use_blob = wire_payload.len() > BLOB_THRESHOLD_BYTES
                    || matches!(kind, Kind::Video | Kind::File);
                let mut sent_via_blob = false;
                if use_blob {
                    let blob_tok = fresh_relay_token(store, token);
                    match upload_encrypted_blob(
                        server_url,
                        &blob_tok,
                        relay_key,
                        &offer_id,
                        self_id,
                        &wire_payload,
                    ) {
                        Ok((blob_id, wrapped_key_b64)) => {
                            let blob_frame = RelayFrame::BlobOffer {
                                offer_id: offer_id.clone(),
                                sender_device_id: self_id.to_string(),
                                target_device_id: job.target_device_id.clone(),
                                blob_id,
                                kind,
                                total_bytes: raw_payload.len(),
                                digest_hex: digest_hex.clone(),
                                compressed,
                                wrapped_key_b64,
                            };
                            if let Err(err) = socket
                                .send(Message::Text(serde_json::to_string(&blob_frame)?.into()))
                                .context("sending blob offer")
                            {
                                let _ = job.reply.send(Err(err));
                                return Err(anyhow!("relay send failed"));
                            }
                            sent_via_blob = true;
                        }
                        Err(BlobUploadErr::Unsupported) => {
                            // Server has no KV/R2 configured -> fall back to WS chunks below.
                        }
                        Err(BlobUploadErr::Fatal(err)) => {
                            let _ = job.reply.send(Err(err));
                            continue;
                        }
                    }
                }

                if !sent_via_blob {
                    let total_chunks =
                        ((wire_payload.len() + RELAY_CHUNK_SIZE - 1) / RELAY_CHUNK_SIZE).max(1)
                            as u32;
                    let meta = RelayFrame::OfferMeta {
                        offer_id: offer_id.clone(),
                        sender_device_id: self_id.to_string(),
                        target_device_id: job.target_device_id.clone(),
                        kind,
                        total_bytes: raw_payload.len(),
                        total_chunks,
                        digest_hex,
                        compressed,
                    };
                    let target_bytes = decode_hex32(&job.target_device_id);
                    let sender_bytes = decode_hex32(self_id);
                    let send_res = (|| -> Result<()> {
                        socket
                            .send(Message::Text(serde_json::to_string(&meta)?.into()))
                            .context("sending relay meta")?;
                        for idx in 0..total_chunks {
                            let start = (idx as usize) * RELAY_CHUNK_SIZE;
                            let end =
                                ((idx as usize + 1) * RELAY_CHUNK_SIZE).min(wire_payload.len());
                            let slice = if start < wire_payload.len() {
                                &wire_payload[start..end]
                            } else {
                                &[]
                            };
                            let ct = encrypt_chunk(
                                relay_key,
                                &offer_id,
                                self_id,
                                idx,
                                total_chunks,
                                slice,
                            )?;
                            if let (Some(tgt), Some(snd)) = (target_bytes, sender_bytes) {
                                let bin = encode_binary_chunk(
                                    &tgt,
                                    &snd,
                                    offer_uuid.as_bytes(),
                                    idx,
                                    total_chunks,
                                    &ct,
                                );
                                socket
                                    .send(Message::Binary(bin.into()))
                                    .context("sending binary relay chunk")?;
                            } else {
                                let frame = RelayFrame::OfferChunk {
                                    offer_id: offer_id.clone(),
                                    sender_device_id: self_id.to_string(),
                                    target_device_id: job.target_device_id.clone(),
                                    chunk_index: idx,
                                    total_chunks,
                                    ciphertext_b64: STANDARD.encode(ct),
                                };
                                socket
                                    .send(Message::Text(serde_json::to_string(&frame)?.into()))
                                    .context("sending relay chunk")?;
                            }
                        }
                        Ok(())
                    })();

                    if let Err(err) = send_res {
                        let _ = job.reply.send(Err(err));
                        return Err(anyhow!("relay send failed"));
                    }
                }
                pending_acks.insert(offer_id, job.reply);
            }

            // 2. Heartbeat ping every 25 seconds.
            if last_ping.elapsed() >= Duration::from_secs(25) {
                socket.send(Message::Ping(Vec::new().into()))?;
                last_ping = Instant::now();
            }

            // 3. Read incoming WebSocket frames (blocking with 250ms read_timeout).
            match socket.read() {
                Ok(Message::Text(text)) => {
                    if let Ok(frame) = serde_json::from_str::<RelayFrame>(&text) {
                        handle_frame(
                            frame,
                            server_url,
                            token,
                            relay_key,
                            self_id,
                            store,
                            events,
                            online_devices,
                            &mut inbound,
                            &mut pending_acks,
                            &ack_tx,
                            &mut socket,
                        )?;
                    }
                }
                Ok(Message::Binary(bytes)) => {
                    if let Some((offer_id, sender_device_id, chunk_index, total_chunks, ct)) =
                        decode_binary_chunk(&bytes)
                    {
                        handle_chunk(
                            offer_id,
                            sender_device_id,
                            chunk_index,
                            total_chunks,
                            ct,
                            relay_key,
                            events,
                            &mut inbound,
                            &mut socket,
                        )?;
                    }
                }
                Ok(Message::Ping(data)) => {
                    let _ = socket.send(Message::Pong(data));
                }
                Ok(Message::Close(_)) => return Err(anyhow!("relay closed by server")),
                Ok(_) => {}
                Err(tungstenite::Error::Io(ref io_err))
                    if matches!(
                        io_err.kind(),
                        std::io::ErrorKind::WouldBlock
                            | std::io::ErrorKind::TimedOut
                            | std::io::ErrorKind::Interrupted
                    ) => {}
                Err(err) => return Err(err.into()),
            }
        }
        Ok(())
    })();

    if session_result.is_err() {
        for (_, reply) in pending_acks.drain() {
            let _ = reply.send(Err(anyhow!("cloud relay disconnected during transfer")));
        }
    }
    session_result
}

#[allow(clippy::too_many_arguments)]
fn handle_frame(
    frame: RelayFrame,
    server_url: &str,
    token: &str,
    relay_key: &[u8; 32],
    _self_id: &str,
    store: &Store,
    events: &mpsc::SyncSender<Event>,
    online_devices: &Arc<Mutex<BTreeSet<String>>>,
    inbound: &mut HashMap<String, PendingInbound>,
    pending_acks: &mut HashMap<String, mpsc::SyncSender<Result<()>>>,
    ack_tx: &mpsc::Sender<RelayFrame>,
    socket: &mut tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>,
) -> Result<()> {
    match frame {
        RelayFrame::Presence { online_devices: list } => {
            let mut guard = online_devices.lock().unwrap();
            guard.clear();
            let existing = store.peers().unwrap_or_default();
            let mut needs_sync = false;
            for id in list {
                if id != _self_id && !existing.contains(&id) {
                    needs_sync = true;
                }
                guard.insert(id);
            }
            drop(guard);
            if needs_sync {
                let st = store.clone();
                thread::spawn(move || {
                    if let Ok(client) = crate::cloud::CloudClient::from_store(&st) {
                        let _ = client.sync_devices(&st);
                    }
                });
            }
        }
        RelayFrame::DeviceRevoked { device_id } => {
            let _ = store.revoke(&device_id);
            online_devices.lock().unwrap().remove(&device_id);
        }
        RelayFrame::Ack {
            offer_id, accepted, ..
        } => {
            if let Some(reply) = pending_acks.remove(&offer_id) {
                let res = if accepted {
                    Ok(())
                } else {
                    Err(anyhow!("remote peer discarded relayed offer"))
                };
                let _ = reply.send(res);
            }
        }
        RelayFrame::OfferMeta {
            offer_id,
            kind,
            total_bytes,
            total_chunks,
            digest_hex,
            compressed,
            ..
        } => {
            let max_bytes = kind.cloud_limit();
            if total_bytes <= max_bytes && total_chunks > 0 && total_chunks <= 1024 {
                inbound.insert(
                    offer_id,
                    PendingInbound {
                        kind,
                        total_bytes,
                        total_chunks,
                        digest_hex,
                        compressed,
                        chunks: vec![None; total_chunks as usize],
                        received: 0,
                        started: Instant::now(),
                    },
                );
            }
        }
        RelayFrame::BlobOffer {
            offer_id,
            sender_device_id,
            blob_id,
            kind,
            total_bytes,
            digest_hex,
            compressed,
            wrapped_key_b64,
            ..
        } => {
            if total_bytes > kind.cloud_limit() {
                let _ = ack_tx.send(RelayFrame::Ack {
                    offer_id,
                    target_device_id: sender_device_id,
                    accepted: false,
                });
                return Ok(());
            }
            let srv = server_url.to_string();
            let tok = token.to_string();
            let st = store.clone();
            let rkey = *relay_key;
            let ev = events.clone();
            let atx = ack_tx.clone();
            thread::spawn(move || {
                let fresh_tok = fresh_relay_token(&st, &tok);
                let accepted = receive_encrypted_blob(
                    &srv,
                    &fresh_tok,
                    &rkey,
                    &offer_id,
                    &sender_device_id,
                    &blob_id,
                    kind,
                    &digest_hex,
                    compressed,
                    &wrapped_key_b64,
                    &ev,
                );
                let _ = atx.send(RelayFrame::Ack {
                    offer_id,
                    target_device_id: sender_device_id,
                    accepted,
                });
            });
        }
        RelayFrame::OfferChunk {
            offer_id,
            sender_device_id,
            chunk_index,
            total_chunks,
            ciphertext_b64,
            ..
        } => {
            let Ok(ct) = STANDARD.decode(ciphertext_b64.trim()) else {
                return Ok(());
            };
            handle_chunk(
                offer_id,
                sender_device_id,
                chunk_index,
                total_chunks,
                &ct,
                relay_key,
                events,
                inbound,
                socket,
            )?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn handle_chunk(
    offer_id: String,
    sender_device_id: String,
    chunk_index: u32,
    total_chunks: u32,
    ct: &[u8],
    relay_key: &[u8; 32],
    events: &mpsc::SyncSender<Event>,
    inbound: &mut HashMap<String, PendingInbound>,
    socket: &mut tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>,
) -> Result<()> {
    let Some(entry) = inbound.get_mut(&offer_id) else {
        return Ok(());
    };
    if entry.total_chunks != total_chunks || chunk_index >= total_chunks {
        return Ok(());
    }
    let Ok(plain) = decrypt_chunk(
        relay_key,
        &offer_id,
        &sender_device_id,
        chunk_index,
        total_chunks,
        ct,
    ) else {
        inbound.remove(&offer_id);
        return Ok(());
    };
    let slot = &mut entry.chunks[chunk_index as usize];
    if slot.is_none() {
        *slot = Some(plain);
        entry.received += 1;
    }

    if entry.received == entry.total_chunks {
        let finished = inbound.remove(&offer_id).unwrap();
        let mut assembled = Vec::with_capacity(finished.total_bytes);
        for part in finished.chunks.into_iter().flatten() {
            assembled.extend_from_slice(&part);
        }
        let full = if finished.compressed {
            match decompress_bounded(&assembled, finished.kind.cloud_limit()) {
                Ok(v) => v,
                Err(_) => Vec::new(),
            }
        } else {
            assembled
        };
        let actual_digest = format!("{:x}", Sha256::digest(&full));
        let accepted = if actual_digest == finished.digest_hex {
            if let Ok(offer) = Offer::new(finished.kind, full) {
                let _ = Uuid::parse_str(&offer_id);
                let _ = events.send(Event::Begin(offer.metadata().clone()));
                let (done_tx, done_rx) = mpsc::sync_channel(1);
                let _ = events.send(Event::Ready {
                    offer,
                    complete: done_tx,
                });
                done_rx.recv_timeout(Duration::from_secs(15)).unwrap_or(false)
            } else {
                false
            }
        } else {
            false
        };
        let ack = RelayFrame::Ack {
            offer_id,
            target_device_id: sender_device_id,
            accepted,
        };
        let _ = socket.send(Message::Text(serde_json::to_string(&ack)?.into()));
    }
    Ok(())
}

fn maybe_compress(raw: &[u8]) -> (std::borrow::Cow<'_, [u8]>, bool) {
    if raw.len() < 1024 {
        return (std::borrow::Cow::Borrowed(raw), false);
    }
    let mut enc = DeflateEncoder::new(Vec::with_capacity(raw.len() / 2), Compression::fast());
    if enc.write_all(raw).is_ok() {
        if let Ok(compressed) = enc.finish() {
            if compressed.len() * 10 < raw.len() * 9 {
                return (std::borrow::Cow::Owned(compressed), true);
            }
        }
    }
    (std::borrow::Cow::Borrowed(raw), false)
}

fn decompress_bounded(data: &[u8], max_bytes: usize) -> Result<Vec<u8>> {
    let mut dec = DeflateDecoder::new(data).take((max_bytes as u64) + 1);
    let mut out = Vec::new();
    dec.read_to_end(&mut out)?;
    ensure!(out.len() <= max_bytes, "decompressed payload exceeds limit");
    Ok(out)
}

fn decode_hex32(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[i] = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

fn encode_hex32(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(64);
    for &b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn encode_binary_chunk(
    target: &[u8; 32],
    sender: &[u8; 32],
    offer_uuid: &[u8; 16],
    chunk_index: u32,
    total_chunks: u32,
    ciphertext: &[u8],
) -> Vec<u8> {
    let mut buf = Vec::with_capacity(BIN_HEADER_LEN + ciphertext.len());
    buf.push(BIN_MAGIC_CHUNK);
    buf.extend_from_slice(target);
    buf.extend_from_slice(sender);
    buf.extend_from_slice(offer_uuid);
    buf.extend_from_slice(&chunk_index.to_be_bytes());
    buf.extend_from_slice(&total_chunks.to_be_bytes());
    buf.extend_from_slice(ciphertext);
    buf
}

fn decode_binary_chunk(buf: &[u8]) -> Option<(String, String, u32, u32, &[u8])> {
    if buf.len() <= BIN_HEADER_LEN || buf[0] != BIN_MAGIC_CHUNK {
        return None;
    }
    let sender = encode_hex32(&buf[33..65]);
    let offer_uuid = Uuid::from_slice(&buf[65..81]).ok()?.to_string();
    let chunk_index = u32::from_be_bytes(buf[81..85].try_into().ok()?);
    let total_chunks = u32::from_be_bytes(buf[85..89].try_into().ok()?);
    Some((offer_uuid, sender, chunk_index, total_chunks, &buf[BIN_HEADER_LEN..]))
}

fn configure_socket(stream: &mut tungstenite::stream::MaybeTlsStream<std::net::TcpStream>) {
    let apply = |tcp: &std::net::TcpStream| {
        let _ = tcp.set_nonblocking(false);
        let _ = tcp.set_nodelay(true);
        let _ = tcp.set_read_timeout(Some(Duration::from_millis(250)));
        let _ = tcp.set_write_timeout(Some(Duration::from_secs(20)));
    };
    match stream {
        tungstenite::stream::MaybeTlsStream::Plain(tcp) => apply(tcp),
        tungstenite::stream::MaybeTlsStream::Rustls(tls) => apply(tls.get_ref()),
        _ => {}
    }
}

enum BlobUploadErr {
    Unsupported,
    Fatal(anyhow::Error),
}

fn fresh_relay_token(store: &Store, fallback: &str) -> String {
    crate::cloud::CloudClient::from_store(store)
        .and_then(|c| c.ensure_fresh_token(store))
        .ok()
        .and_then(|st| st.access_token)
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| fallback.to_string())
}

fn blob_http_agent() -> &'static ureq::Agent {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    AGENT.get_or_init(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
        ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(60)))
            .http_status_as_error(false)
            .build()
            .new_agent()
    })
}

fn upload_encrypted_blob(
    server_url: &str,
    token: &str,
    relay_key: &[u8; 32],
    offer_id: &str,
    self_id: &str,
    wire_payload: &[u8],
) -> std::result::Result<(String, String), BlobUploadErr> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut media_key = [0u8; 32];
    SystemRandom::new()
        .fill(&mut media_key)
        .map_err(|_| BlobUploadErr::Fatal(anyhow!("rng failed")))?;
    let ct = encrypt_chunk(&media_key, offer_id, self_id, 0, 1, wire_payload)
        .map_err(BlobUploadErr::Fatal)?;
    let wrapped = encrypt_chunk(relay_key, offer_id, self_id, u32::MAX, 1, &media_key)
        .map_err(BlobUploadErr::Fatal)?;

    let endpoint = format!("{server_url}/api/blob");
    let mut resp = blob_http_agent()
        .put(&endpoint)
        .header("Authorization", &format!("Bearer {token}"))
        .header("Content-Type", "application/octet-stream")
        .send(&ct[..])
        .map_err(|e| BlobUploadErr::Fatal(anyhow!("uploading encrypted media: {e}")))?;

    let status = resp.status().as_u16();
    if status == 404 || status == 501 {
        return Err(BlobUploadErr::Unsupported);
    }
    let body = resp.body_mut().read_to_string().unwrap_or_default();
    if !(200..300).contains(&status) {
        return Err(BlobUploadErr::Fatal(anyhow!(
            "media upload rejected (HTTP {status})"
        )));
    }
    let val: serde_json::Value = serde_json::from_str(&body)
        .map_err(|e| BlobUploadErr::Fatal(anyhow!("invalid blob response: {e}")))?;
    let blob_id = val["blob_id"]
        .as_str()
        .ok_or_else(|| BlobUploadErr::Fatal(anyhow!("missing blob_id")))?
        .to_string();
    Ok((blob_id, STANDARD.encode(wrapped)))
}

#[allow(clippy::too_many_arguments)]
fn receive_encrypted_blob(
    server_url: &str,
    token: &str,
    relay_key: &[u8; 32],
    offer_id: &str,
    sender_device_id: &str,
    blob_id: &str,
    kind: Kind,
    digest_hex: &str,
    compressed: bool,
    wrapped_key_b64: &str,
    events: &mpsc::SyncSender<Event>,
) -> bool {
    let agent = blob_http_agent();
    let endpoint = format!("{server_url}/api/blob/{blob_id}");
    let Ok(mut resp) = agent
        .get(&endpoint)
        .header("Authorization", &format!("Bearer {token}"))
        .call()
    else {
        return false;
    };
    if !(200..300).contains(&resp.status().as_u16()) {
        return false;
    }
    let Ok(ct) = resp
        .body_mut()
        .with_config()
        .limit((kind.cloud_limit() + 1024 * 1024) as u64)
        .read_to_vec()
    else {
        return false;
    };

    // Delete ciphertext from ephemeral store in background (zero-history guarantee, zero ACK delay).
    let del_endpoint = endpoint.clone();
    let del_token = token.to_string();
    thread::spawn(move || {
        let _ = blob_http_agent()
            .delete(&del_endpoint)
            .header("Authorization", &format!("Bearer {del_token}"))
            .call();
    });

    let Ok(wrapped) = STANDARD.decode(wrapped_key_b64.trim()) else {
        return false;
    };
    let Ok(key_vec) = decrypt_chunk(
        relay_key,
        offer_id,
        sender_device_id,
        u32::MAX,
        1,
        &wrapped,
    ) else {
        return false;
    };
    let Ok(media_key): std::result::Result<[u8; 32], _> = key_vec.try_into() else {
        return false;
    };
    let Ok(assembled) = decrypt_chunk(&media_key, offer_id, sender_device_id, 0, 1, &ct) else {
        return false;
    };
    let full = if compressed {
        match decompress_bounded(&assembled, kind.cloud_limit()) {
            Ok(v) => v,
            Err(_) => return false,
        }
    } else {
        assembled
    };
    if format!("{:x}", Sha256::digest(&full)) != digest_hex {
        return false;
    }
    let Ok(offer) = Offer::new(kind, full) else {
        return false;
    };
    let _ = events.send(Event::Begin(offer.metadata().clone()));
    let (done_tx, done_rx) = mpsc::sync_channel(1);
    let _ = events.send(Event::Ready {
        offer,
        complete: done_tx,
    });
    done_rx.recv_timeout(Duration::from_secs(15)).unwrap_or(false)
}
