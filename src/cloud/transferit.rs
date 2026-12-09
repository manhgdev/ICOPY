use aes::cipher::{generic_array::GenericArray, BlockDecrypt, BlockEncrypt, KeyInit};
use aes::Aes128;
use anyhow::{anyhow, bail, ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tungstenite::{stream::MaybeTlsStream, Message};

const API_BASE: &str = "https://bt7.api.mega.co.nz/";
const SHARE_BASE: &str = "https://transfer.it";
const ONE_MB: usize = 1024 * 1024;
const WS_WORKERS: usize = 4;
const IN_FLIGHT_PER_WORKER: usize = 2;
const ACK_TIMEOUT: Duration = Duration::from_secs(15);

pub fn iter_chunks(size: u64) -> (Vec<(u64, usize)>, bool) {
    let mut chunkmap = HashMap::new();
    let mut p = 0u64;
    let mut dp = 0usize;
    while dp < ONE_MB {
        dp += 131_072;
        chunkmap.insert(p, dp);
        p += dp as u64;
    }

    let mut chunks = Vec::new();
    let mut pos = 0u64;
    let mut truncated_last = false;
    while pos < size {
        let nominal = *chunkmap.get(&pos).unwrap_or(&ONE_MB);
        let remaining = size - pos;
        if remaining < nominal as u64 {
            chunks.push((pos, remaining as usize));
            pos += remaining;
            truncated_last = true;
        } else {
            chunks.push((pos, nominal));
            pos += nominal as u64;
            truncated_last = false;
        }
    }
    let need_empty_tail = size == 0 || !truncated_last;
    (chunks, need_empty_tail)
}

pub fn a32_to_bytes(a: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(a.len() * 4);
    for &x in a {
        out.extend_from_slice(&x.to_be_bytes());
    }
    out
}

pub fn bytes_to_a32(b: &[u8]) -> Vec<u32> {
    let pad = (4 - (b.len() % 4)) % 4;
    let mut buf = Vec::with_capacity(b.len() + pad);
    buf.extend_from_slice(b);
    buf.resize(b.len() + pad, 0);
    buf.chunks_exact(4)
        .map(|c| u32::from_be_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

pub fn a32_to_b64(a: &[u32]) -> String {
    URL_SAFE_NO_PAD.encode(a32_to_bytes(a))
}

fn rand_a32(n: usize) -> Result<Vec<u32>> {
    let rng = SystemRandom::new();
    let mut raw = vec![0u8; n * 4];
    rng.fill(&mut raw)
        .map_err(|_| anyhow!("random generation failed"))?;
    Ok(bytes_to_a32(&raw))
}

pub fn encrypt_key_ecb(key_bytes: &[u8], data_a32: &[u32]) -> Result<Vec<u32>> {
    let cipher = Aes128::new_from_slice(key_bytes).context("invalid AES key")?;
    let mut out = Vec::with_capacity(data_a32.len());
    for chunk in data_a32.chunks(4) {
        let bytes = a32_to_bytes(chunk);
        let mut block = GenericArray::clone_from_slice(&bytes);
        cipher.encrypt_block(&mut block);
        out.extend(bytes_to_a32(&block));
    }
    Ok(out)
}

pub fn attr_key(key_a32: &[u32]) -> [u8; 16] {
    let mut k = [0u32; 8];
    for (dst, &src) in k.iter_mut().zip(key_a32.iter()) {
        *dst = src;
    }
    let xor_a32 = [k[0] ^ k[4], k[1] ^ k[5], k[2] ^ k[6], k[3] ^ k[7]];
    let bytes = a32_to_bytes(&xor_a32);
    let mut out = [0u8; 16];
    out.copy_from_slice(&bytes);
    out
}

pub fn encrypt_attr(attrs: &Value, key_a32: &[u32]) -> Result<Vec<u8>> {
    let json_bytes = serde_json::to_vec(attrs)?;
    let mut raw = Vec::with_capacity(4 + json_bytes.len() + 16);
    raw.extend_from_slice(b"MEGA");
    raw.extend_from_slice(&json_bytes);
    let pad = (16 - (raw.len() % 16)) % 16;
    raw.resize(raw.len() + pad, 0);

    let key = attr_key(key_a32);
    let cipher = Aes128::new_from_slice(&key).context("invalid attr key")?;
    let mut prev = [0u8; 16];
    let mut out = Vec::with_capacity(raw.len());
    for chunk in raw.chunks_exact(16) {
        let mut block = [0u8; 16];
        for i in 0..16 {
            block[i] = chunk[i] ^ prev[i];
        }
        let mut ga = GenericArray::clone_from_slice(&block);
        cipher.encrypt_block(&mut ga);
        prev.copy_from_slice(&ga);
        out.extend_from_slice(&ga);
    }
    Ok(out)
}

pub fn encrypt_chunk_and_mac(
    data: &[u8],
    ul_key: &[u32; 6],
    byte_offset: u64,
) -> Result<(Vec<u8>, [u32; 4])> {
    ensure!(data.len() <= ONE_MB, "chunk exceeds 1 MiB");
    let key_bytes = a32_to_bytes(&ul_key[..4]);
    let nonce = a32_to_bytes(&ul_key[4..6]); // 8 bytes
    let cipher = Aes128::new_from_slice(&key_bytes).context("invalid chunk key")?;

    // AES-128-CTR encryption
    let mut ciphertext = Vec::with_capacity(data.len());
    let mut counter = byte_offset / 16;
    for chunk in data.chunks(16) {
        let mut iv = [0u8; 16];
        iv[..8].copy_from_slice(&nonce);
        iv[8..].copy_from_slice(&counter.to_be_bytes());
        let mut ga = GenericArray::clone_from_slice(&iv);
        cipher.encrypt_block(&mut ga);
        for (i, &b) in chunk.iter().enumerate() {
            ciphertext.push(b ^ ga[i]);
        }
        counter += 1;
    }

    // CBC-MAC over zero-padded plaintext with mac_iv = nonce || nonce
    let mut mac_iv = [0u8; 16];
    mac_iv[..8].copy_from_slice(&nonce);
    mac_iv[8..].copy_from_slice(&nonce);
    let mac_bytes = if data.is_empty() {
        mac_iv
    } else {
        let mut acc = mac_iv;
        for chunk in data.chunks(16) {
            for (i, &b) in chunk.iter().enumerate() {
                acc[i] ^= b;
            }
            let mut ga = GenericArray::clone_from_slice(&acc);
            cipher.encrypt_block(&mut ga);
            acc.copy_from_slice(&ga);
        }
        acc
    };
    let mac_a32 = bytes_to_a32(&mac_bytes);
    Ok((ciphertext, [mac_a32[0], mac_a32[1], mac_a32[2], mac_a32[3]]))
}

pub fn condense_macs(macs: &[[u32; 4]], ul_key: &[u32; 6]) -> Result<[u32; 4]> {
    let key_bytes = a32_to_bytes(&ul_key[..4]);
    let cipher = Aes128::new_from_slice(&key_bytes).context("invalid mac key")?;
    let mut acc = [0u32; 4];
    for m in macs {
        for k in 0..4 {
            acc[k] ^= m[k];
        }
        let bytes = a32_to_bytes(&acc);
        let mut ga = GenericArray::clone_from_slice(&bytes);
        cipher.encrypt_block(&mut ga);
        let next = bytes_to_a32(&ga);
        acc = [next[0], next[1], next[2], next[3]];
    }
    Ok(acc)
}

#[allow(dead_code)]
pub fn decrypt_key_ecb(key_bytes: &[u8], data_a32: &[u32]) -> Result<Vec<u32>> {
    let cipher = Aes128::new_from_slice(key_bytes).context("invalid AES key")?;
    let mut out = Vec::with_capacity(data_a32.len());
    for chunk in data_a32.chunks(4) {
        let bytes = a32_to_bytes(chunk);
        let mut block = GenericArray::clone_from_slice(&bytes);
        cipher.decrypt_block(&mut block);
        out.extend(bytes_to_a32(&block));
    }
    Ok(out)
}

struct MegaClient {
    agent: ureq::Agent,
    seqno: u64,
    sid: Option<String>,
}

impl MegaClient {
    fn new() -> Self {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(60)))
            .http_status_as_error(false)
            .build();
        let seqno = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| (d.as_nanos() as u64) & 0x3FFF_FFFF)
            .unwrap_or(1);
        Self {
            agent: ureq::Agent::new_with_config(config),
            seqno,
            sid: None,
        }
    }

    fn req(&mut self, payload: Value) -> Result<Value> {
        for attempt in 0..5u64 {
            self.seqno += 1;
            let mut url = format!("{API_BASE}cs?id={}", self.seqno);
            if let Some(sid) = &self.sid {
                url.push_str("&sid=");
                url.push_str(sid);
            }
            let body = serde_json::to_string(&json!([payload]))?;
            let resp = self
                .agent
                .post(&url)
                .header("Content-Type", "application/json")
                .header("User-Agent", "icopy-transferit/0.1")
                .send(body.as_bytes())
                .context("transfer.it API request failed")?;
            let status = resp.status().as_u16();
            let text = resp.into_body().read_to_string()?;
            ensure!(status < 400, "transfer.it API HTTP {status}: {text}");
            let data: Value = serde_json::from_str(&text).context("invalid transfer.it JSON")?;
            let code = data
                .as_i64()
                .or_else(|| data.as_array().filter(|a| a.len() == 1).and_then(|a| a[0].as_i64()));
            if let Some(c) = code {
                if c < 0 {
                    if c == -3 && attempt < 4 {
                        thread::sleep(Duration::from_secs(1 + attempt));
                        continue;
                    }
                    bail!("transfer.it API error code {c}");
                }
            }
            return Ok(data
                .as_array()
                .and_then(|a| a.first().cloned())
                .unwrap_or(data));
        }
        bail!("transfer.it API retries exhausted")
    }

    fn create_ephemeral_session(&mut self) -> Result<()> {
        if self.sid.is_some() {
            return Ok(());
        }
        let master_key = rand_a32(4)?;
        let pw_key = rand_a32(4)?;
        let ssc = rand_a32(4)?;

        let k_enc = encrypt_key_ecb(&a32_to_bytes(&pw_key), &master_key)?;
        let ssc_enc = encrypt_key_ecb(&a32_to_bytes(&master_key), &ssc)?;
        let mut ts = a32_to_bytes(&ssc);
        ts.extend_from_slice(&a32_to_bytes(&ssc_enc));

        let user_handle = self
            .req(json!({
                "a": "up",
                "k": a32_to_b64(&k_enc),
                "ts": URL_SAFE_NO_PAD.encode(&ts),
            }))?
            .as_str()
            .context("up did not return user handle")?
            .to_string();

        let res = self.req(json!({ "a": "us", "user": user_handle }))?;
        let tsid_str = res["tsid"]
            .as_str()
            .context("us did not return tsid")?
            .to_string();
        let tsid = URL_SAFE_NO_PAD
            .decode(&tsid_str)
            .context("invalid tsid base64")?;
        ensure!(tsid.len() >= 32, "tsid too short");
        let check_enc = encrypt_key_ecb(&a32_to_bytes(&master_key), &bytes_to_a32(&tsid[..16]))?;
        ensure!(
            a32_to_bytes(&check_enc) == tsid[tsid.len() - 16..],
            "tsid verification failed"
        );
        self.sid = Some(tsid_str);
        Ok(())
    }

    fn create_transfer(&mut self, name: &str) -> Result<(String, String)> {
        let folder_key = rand_a32(4)?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let at = URL_SAFE_NO_PAD.encode(encrypt_attr(
            &json!({ "name": name, "mtime": now }),
            &folder_key,
        )?);
        let k = a32_to_b64(&folder_key);
        let res = self.req(json!({ "a": "xn", "at": at, "k": k }))?;
        let arr = res.as_array().context("xn did not return [xh, root_h]")?;
        ensure!(arr.len() == 2, "unexpected xn response");
        let xh = arr[0].as_str().context("missing xh")?.to_string();
        let root_h = arr[1].as_str().context("missing root_h")?.to_string();
        Ok((xh, root_h))
    }

    fn pick_upload_pool(&mut self, file_size: u64) -> Result<(String, String)> {
        let res = self.req(json!({ "a": "usc" }))?;
        let pools = res.as_array().context("usc did not return pool list")?;
        for entry in pools {
            let Some(arr) = entry.as_array() else {
                continue;
            };
            if arr.len() < 2 {
                continue;
            }
            let Some(host) = arr[0].as_str() else {
                continue;
            };
            let Some(uri) = arr[1].as_str() else {
                continue;
            };
            let limit = arr.get(2).and_then(|v| v.as_u64()).unwrap_or(0);
            if limit == 0 || file_size <= limit {
                return Ok((host.to_string(), uri.to_string()));
            }
        }
        bail!("no suitable transfer.it upload pool available")
    }

    fn finalise_file(
        &mut self,
        transfer_root: &str,
        completion_token: &[u8],
        ul_key: &[u32; 6],
        macs_ordered: &[[u32; 4]],
        filename: &str,
    ) -> Result<()> {
        let mac = condense_macs(macs_ordered, ul_key)?;
        let filekey = [
            ul_key[0] ^ ul_key[4],
            ul_key[1] ^ ul_key[5],
            ul_key[2] ^ mac[0] ^ mac[1],
            ul_key[3] ^ mac[2] ^ mac[3],
            ul_key[4],
            ul_key[5],
            mac[0] ^ mac[1],
            mac[2] ^ mac[3],
        ];
        let at = URL_SAFE_NO_PAD.encode(encrypt_attr(&json!({ "n": filename }), &filekey)?);
        let k = a32_to_b64(&filekey);
        let h = URL_SAFE_NO_PAD.encode(completion_token);
        let res = self.req(json!({
            "a": "xp",
            "t": transfer_root,
            "n": [{ "t": 0, "h": h, "a": at, "k": k }],
        }))?;
        ensure!(res.get("f").is_some(), "xp did not return file node");
        Ok(())
    }

    fn close_transfer(&mut self, xh: &str) -> Result<()> {
        self.req(json!({ "a": "xc", "xh": xh }))?;
        Ok(())
    }
}

fn crc32b(data: &[u8]) -> u32 {
    let mut h = crc32fast::Hasher::new();
    h.update(data);
    h.finalize()
}

fn set_ws_read_timeout(stream: &mut MaybeTlsStream<std::net::TcpStream>, timeout: Option<Duration>) {
    match stream {
        MaybeTlsStream::Plain(tcp) => {
            let _ = tcp.set_read_timeout(timeout);
        }
        MaybeTlsStream::Rustls(tls) => {
            let _ = tls.get_ref().set_read_timeout(timeout);
        }
        _ => {}
    }
}

fn is_would_block(err: &tungstenite::Error) -> bool {
    matches!(
        err,
        tungstenite::Error::Io(ioe)
            if matches!(
                ioe.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            )
    )
}

fn ws_upload_one(
    ws_host: &str,
    ws_uri: &str,
    path: &Path,
    ul_key: [u32; 6],
    file_size: u64,
    cancel: Option<&AtomicBool>,
    on_progress: &(dyn Fn(u64, u64) + Send + Sync),
) -> Result<(Vec<u8>, Vec<[u32; 4]>)> {
    let url = format!("wss://{ws_host}/{ws_uri}");
    let (chunk_offsets, need_empty_tail) = iter_chunks(file_size);
    let mut initial_work: VecDeque<(u64, usize)> = chunk_offsets.iter().copied().collect();
    if need_empty_tail {
        initial_work.push_back((file_size, 0));
    }
    let total_chunks = initial_work.len();
    let n_workers = WS_WORKERS.min(total_chunks.max(1));

    let work_queue = Arc::new(Mutex::new(initial_work));
    let macs = Arc::new(Mutex::new(BTreeMap::<u64, [u32; 4]>::new()));
    let completion_token = Arc::new(Mutex::new(None::<Vec<u8>>));
    let done = Arc::new(AtomicBool::new(false));
    let bytes_acked = Arc::new(AtomicU64::new(0));
    let unacked: Arc<Mutex<HashMap<u64, usize>>> = Arc::new(Mutex::new({
        let mut m: HashMap<u64, usize> = chunk_offsets.into_iter().collect();
        if need_empty_tail {
            m.insert(file_size, 0);
        }
        m
    }));

    let results: Vec<Result<()>> = thread::scope(|s| {
        let handles: Vec<_> = (0..n_workers)
            .map(|_| {
                let url = url.as_str();
                let work_queue = Arc::clone(&work_queue);
                let macs = Arc::clone(&macs);
                let completion_token = Arc::clone(&completion_token);
                let done = Arc::clone(&done);
                let bytes_acked = Arc::clone(&bytes_acked);
                let unacked = Arc::clone(&unacked);

                s.spawn(move || -> Result<()> {
                    let mut file = File::open(path)?;
                    let fileno: u32 = 1;

                    while !done.load(Ordering::Relaxed) {
                        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                            bail!("transfer cancelled");
                        }
                        let (mut ws, _) = match tungstenite::connect(url) {
                            Ok(pair) => pair,
                            Err(err) => {
                                if done.load(Ordering::Relaxed) {
                                    return Ok(());
                                }
                                if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                                    bail!("transfer cancelled");
                                }
                                thread::sleep(Duration::from_secs(2));
                                let _ = err;
                                continue;
                            }
                        };
                        set_ws_read_timeout(ws.get_mut(), Some(Duration::from_millis(80)));

                        let mut in_flight: HashMap<u64, (usize, Instant)> = HashMap::new();
                        let mut should_reconnect = false;

                        while !done.load(Ordering::Relaxed) {
                            if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                                let _ = ws.close(None);
                                bail!("transfer cancelled");
                            }

                            let now = Instant::now();
                            if in_flight.values().any(|(_, dl)| now > *dl) {
                                should_reconnect = true;
                                break;
                            }

                            while in_flight.len() < IN_FLIGHT_PER_WORKER && !done.load(Ordering::Relaxed) {
                                let next = { work_queue.lock().unwrap().pop_front() };
                                let Some((pos, len)) = next else {
                                    break;
                                };
                                let mut plain = vec![0u8; len];
                                if len > 0 {
                                    file.seek(SeekFrom::Start(pos))?;
                                    file.read_exact(&mut plain)?;
                                }
                                let (ct, mac) = encrypt_chunk_and_mac(&plain, &ul_key, pos)?;
                                macs.lock().unwrap().insert(pos, mac);

                                let mut header = [0u8; 20];
                                header[0..4].copy_from_slice(&fileno.to_le_bytes());
                                header[4..12].copy_from_slice(&pos.to_le_bytes());
                                header[12..16].copy_from_slice(&(len as u32).to_le_bytes());
                                let mut h = crc32fast::Hasher::new();
                                h.update(&header[..16]);
                                h.update(&ct);
                                header[16..20].copy_from_slice(&h.finalize().to_le_bytes());

                                in_flight.insert(pos, (len, Instant::now() + ACK_TIMEOUT));
                                if ws.send(Message::Binary(header.to_vec().into())).is_err()
                                    || (!ct.is_empty() && ws.send(Message::Binary(ct.into())).is_err())
                                {
                                    should_reconnect = true;
                                    break;
                                }
                            }
                            if should_reconnect {
                                break;
                            }

                            match ws.read() {
                                Ok(Message::Binary(msg)) => {
                                    if msg.len() < 9 {
                                        continue;
                                    }
                                    let body = &msg[..msg.len() - 4];
                                    let mcrc = u32::from_le_bytes(
                                        msg[msg.len() - 4..].try_into().unwrap(),
                                    );
                                    ensure!(crc32b(body) == mcrc, "transfer.it ws CRC mismatch");
                                    let mtype = body[12] as i8;
                                    if mtype < 0 {
                                        bail!("transfer.it server error type={mtype}");
                                    }
                                    let mpos =
                                        u64::from_le_bytes(body[4..12].try_into().unwrap());
                                    match mtype {
                                        1 | 7 => {
                                            in_flight.remove(&mpos);
                                            let acked_len = unacked.lock().unwrap().remove(&mpos);
                                            if let Some(l) = acked_len {
                                                let total_done = bytes_acked
                                                    .fetch_add(l as u64, Ordering::Relaxed)
                                                    + l as u64;
                                                on_progress(total_done.min(file_size), file_size);
                                            }
                                        }
                                        3 => bail!("transfer.it chunk CRC fail at offset {mpos}"),
                                        4 => {
                                            let tlen = body[13] as usize;
                                            ensure!(
                                                body.len() >= 14 + tlen,
                                                "truncated completion token"
                                            );
                                            *completion_token.lock().unwrap() =
                                                Some(body[14..14 + tlen].to_vec());
                                            done.store(true, Ordering::Release);
                                            let _ = ws.close(None);
                                            return Ok(());
                                        }
                                        5 => {
                                            should_reconnect = true;
                                            break;
                                        }
                                        _ => {}
                                    }
                                }
                                Ok(Message::Close(_)) => {
                                    should_reconnect = true;
                                    break;
                                }
                                Ok(_) => {}
                                Err(err) if is_would_block(&err) => {
                                    if in_flight.is_empty() && work_queue.lock().unwrap().is_empty() {
                                        thread::sleep(Duration::from_millis(50));
                                    }
                                }
                                Err(_) => {
                                    should_reconnect = true;
                                    break;
                                }
                            }
                        }

                        if !in_flight.is_empty() && !done.load(Ordering::Relaxed) {
                            let mut q = work_queue.lock().unwrap();
                            for (pos, (len, _)) in in_flight.drain() {
                                q.push_front((pos, len));
                            }
                        }
                        let _ = ws.close(None);
                        if should_reconnect && !done.load(Ordering::Relaxed) {
                            thread::sleep(Duration::from_secs(2));
                        }
                    }
                    Ok(())
                })
            })
            .collect();

        handles
            .into_iter()
            .map(|h| h.join().unwrap_or_else(|_| Err(anyhow!("ws worker panicked"))))
            .collect()
    });

    for res in results {
        if let Err(err) = res {
            if !done.load(Ordering::Relaxed) {
                return Err(err);
            }
        }
    }

    let token = completion_token
        .lock()
        .unwrap()
        .take()
        .context("transfer.it upload ended without completion token")?;
    let ordered_macs: Vec<[u32; 4]> = macs.lock().unwrap().values().copied().collect();
    Ok((token, ordered_macs))
}

/// Uploads a local file to `transfer.it` (E2EE AES-128-CTR + CBC-MAC over WebSockets)
/// and returns its public share URL (`https://transfer.it/t/<xh>`).
pub fn upload_file(
    path: &Path,
    filename: &str,
    cancel: Option<&AtomicBool>,
    on_progress: impl Fn(u64, u64) + Send + Sync,
) -> Result<String> {
    let meta = std::fs::metadata(path).context("reading file metadata")?;
    let file_size = meta.len();
    ensure!(file_size > 0, "empty file");
    if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
        bail!("transfer cancelled");
    }

    let mut api = MegaClient::new();
    api.create_ephemeral_session()?;
    let (xh, root_h) = api.create_transfer(filename)?;
    let (ws_host, ws_uri) = api.pick_upload_pool(file_size)?;

    let ul_raw = rand_a32(6)?;
    let ul_key: [u32; 6] = [
        ul_raw[0], ul_raw[1], ul_raw[2], ul_raw[3], ul_raw[4], ul_raw[5],
    ];

    let (token, ordered_macs) = ws_upload_one(
        &ws_host,
        &ws_uri,
        path,
        ul_key,
        file_size,
        cancel,
        &on_progress,
    )?;

    if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
        bail!("transfer cancelled");
    }

    api.finalise_file(&root_h, &token, &ul_key, &ordered_macs, filename)?;
    api.close_transfer(&xh)?;
    on_progress(file_size, file_size);
    Ok(format!("{SHARE_BASE}/t/{xh}"))
}
