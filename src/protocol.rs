use anyhow::{ensure, Context, Result};
use ring::digest as ring_digest;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    fs::File,
    io::{BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use uuid::Uuid;

const CHUNK: usize = 2 * 1024 * 1024;
const DISK_BUF: usize = 2 * 1024 * 1024;
const MAX_HEADER: usize = 4096;
pub const MAX_TEXT: usize = 10 * 1024 * 1024;
pub const MAX_IMAGE: usize = 16 * 1024 * 1024;
/// Cloud Relay cap for File/Video payloads; direct LAN has no size limit.
pub const MAX_CLOUD_MEDIA: usize = 24 * 1024 * 1024;
/// Payloads larger than this threshold stream directly to/from disk on LAN (< 512 KiB RAM).
pub const STREAM_DISK_THRESHOLD: u64 = 24 * 1024 * 1024;
pub const MAX_DIMENSION: u32 = 4096;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Text,
    Url,
    Image,
    Video,
    File,
    Handoff,
}

impl Kind {
    /// Maximum allowed payload size on direct LAN (`Video` and `File` are unlimited).
    pub fn limit(self) -> u64 {
        match self {
            Self::Text | Self::Url | Self::Handoff => MAX_TEXT as u64,
            Self::Image => MAX_IMAGE as u64,
            Self::Video | Self::File => u64::MAX,
        }
    }

    /// Maximum allowed payload size when routed through Cloud Relay.
    pub fn cloud_limit(self) -> usize {
        match self {
            Self::Text | Self::Url | Self::Handoff => MAX_TEXT,
            Self::Image => MAX_IMAGE,
            Self::Video | Self::File => MAX_CLOUD_MEDIA,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Metadata {
    pub id: Uuid,
    pub kind: Kind,
    bytes: u64,
    digest: [u8; 32],
}

impl Metadata {
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
}

#[derive(Clone, Debug)]
pub struct Offer {
    metadata: Metadata,
    payload: std::sync::Arc<[u8]>,
    disk_path: Option<PathBuf>,
    disk_filename: Option<String>,
}

impl Offer {
    pub fn new(kind: Kind, payload: Vec<u8>) -> Result<Self> {
        validate(kind, &payload)?;
        Ok(Self {
            metadata: Metadata {
                id: Uuid::new_v4(),
                kind,
                bytes: payload.len() as u64,
                digest: ring_digest::digest(&ring_digest::SHA256, &payload)
                    .as_ref()
                    .try_into()
                    .unwrap(),
            },
            payload: payload.into(),
            disk_path: None,
            disk_filename: None,
        })
    }

    pub fn handoff(url: &str) -> Result<Self> {
        Self::new(Kind::Handoff, url.trim().as_bytes().to_vec())
    }

    pub fn file(filename: &str, data: &[u8]) -> Result<Self> {
        let safe = sanitize_filename(filename);
        let name_bytes = safe.as_bytes();
        ensure!(name_bytes.len() <= 255, "filename too long");
        let mut payload = Vec::with_capacity(2 + name_bytes.len() + data.len());
        payload.extend_from_slice(&(name_bytes.len() as u16).to_be_bytes());
        payload.extend_from_slice(name_bytes);
        payload.extend_from_slice(data);
        Self::new(Kind::File, payload)
    }

    /// Creates a disk-backed `Offer` for unlimited-size LAN streaming without loading the file into RAM.
    pub fn from_disk_file(
        kind: Kind,
        path: impl Into<PathBuf>,
        filename: Option<&str>,
    ) -> Result<Self> {
        ensure!(
            matches!(kind, Kind::File | Kind::Video),
            "disk streaming is only supported for File and Video"
        );
        let path = path.into();
        let meta = std::fs::metadata(&path).context("reading file metadata")?;
        let file_len = meta.len();
        ensure!(file_len > 0, "empty file");

        let safe_name = filename
            .map(sanitize_filename)
            .or_else(|| {
                path.file_name()
                    .and_then(|n| n.to_str())
                    .map(sanitize_filename)
            })
            .unwrap_or_else(|| "file.bin".to_string());
        let name_bytes = safe_name.as_bytes();
        ensure!(name_bytes.len() <= 255, "filename too long");

        let mut reader = BufReader::with_capacity(DISK_BUF, File::open(&path)?);
        let mut hasher = ring_digest::Context::new(&ring_digest::SHA256);
        let total_bytes = if kind == Kind::File {
            let prefix = (name_bytes.len() as u16).to_be_bytes();
            hasher.update(&prefix);
            hasher.update(name_bytes);
            2u64 + name_bytes.len() as u64 + file_len
        } else {
            file_len
        };

        let mut buf = vec![0u8; DISK_BUF];
        let mut head = Vec::with_capacity(16);
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            if head.len() < 16 {
                let take = (16 - head.len()).min(n);
                head.extend_from_slice(&buf[..take]);
            }
            hasher.update(&buf[..n]);
        }
        if kind == Kind::Video {
            validate_video(&head)?;
        }

        Ok(Self {
            metadata: Metadata {
                id: Uuid::new_v4(),
                kind,
                bytes: total_bytes,
                digest: hasher.finish().as_ref().try_into().unwrap(),
            },
            payload: std::sync::Arc::from([]),
            disk_path: Some(path),
            disk_filename: Some(safe_name),
        })
    }

    /// Creates a disk-backed `Offer` using an already-computed SHA-256 digest (e.g. hashed on
    /// the fly while streaming an HTTP upload to disk), avoiding a full second disk read pass.
    pub fn from_disk_file_prehashed(
        kind: Kind,
        path: impl Into<PathBuf>,
        filename: Option<&str>,
        total_bytes: u64,
        digest: [u8; 32],
        head16: &[u8],
    ) -> Result<Self> {
        ensure!(
            matches!(kind, Kind::File | Kind::Video),
            "disk streaming is only supported for File and Video"
        );
        ensure!(total_bytes > 0, "empty file");
        let path = path.into();
        let safe_name = filename
            .map(sanitize_filename)
            .or_else(|| {
                path.file_name()
                    .and_then(|n| n.to_str())
                    .map(sanitize_filename)
            })
            .unwrap_or_else(|| "file.bin".to_string());
        ensure!(safe_name.as_bytes().len() <= 255, "filename too long");
        if kind == Kind::Video {
            validate_video(head16)?;
        }
        Ok(Self {
            metadata: Metadata {
                id: Uuid::new_v4(),
                kind,
                bytes: total_bytes,
                digest,
            },
            payload: std::sync::Arc::from([]),
            disk_path: Some(path),
            disk_filename: Some(safe_name),
        })
    }

    pub fn metadata(&self) -> &Metadata {
        &self.metadata
    }

    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    pub fn disk_path(&self) -> Option<&Path> {
        self.disk_path.as_deref()
    }

    pub fn disk_filename(&self) -> Option<&str> {
        self.disk_filename.as_deref()
    }

    pub fn same_content(&self, other: &Self) -> bool {
        self.metadata.kind == other.metadata.kind && self.metadata.digest == other.metadata.digest
    }
}

pub fn web_url(bytes: &[u8]) -> Option<url::Url> {
    let parsed = url::Url::parse(std::str::from_utf8(bytes).ok()?).ok()?;
    (matches!(parsed.scheme(), "http" | "https")
        && parsed.host().is_some()
        && parsed.username().is_empty()
        && parsed.password().is_none())
    .then_some(parsed)
}

pub fn text_kind(text: &str) -> Kind {
    if web_url(text.as_bytes()).is_some() {
        Kind::Url
    } else {
        Kind::Text
    }
}

pub fn decode_image(bytes: &[u8]) -> Result<image::DynamicImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    Ok(reader.decode()?)
}

fn validate(kind: Kind, bytes: &[u8]) -> Result<()> {
    ensure!((bytes.len() as u64) <= kind.limit(), "payload exceeds limit");
    match kind {
        Kind::Text => {
            let text = std::str::from_utf8(bytes)?;
            ensure!(!text.contains('\0'), "embedded NUL");
        }
        Kind::Url | Kind::Handoff => ensure!(web_url(bytes).is_some(), "invalid web URL"),
        Kind::Image => {
            decode_image(bytes)?;
        }
        Kind::Video => {
            validate_video(bytes)?;
        }
        Kind::File => {
            let (name, data) = unpack_file(bytes).context("invalid file payload")?;
            ensure!(!name.is_empty(), "empty filename");
            ensure!(!data.is_empty(), "empty file");
        }
    }
    Ok(())
}

pub fn sanitize_filename(raw: &str) -> String {
    let base = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("file.bin")
        .trim();
    let cleaned: String = base
        .chars()
        .filter(|&c| c != '\0' && c != '/' && c != '\\' && !c.is_control())
        .take(180)
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "file.bin".to_string()
    } else {
        cleaned
    }
}

pub fn unpack_file(payload: &[u8]) -> Option<(&str, &[u8])> {
    if payload.len() < 3 {
        return None;
    }
    let name_len = u16::from_be_bytes([payload[0], payload[1]]) as usize;
    if name_len == 0 || name_len > 255 || payload.len() < 2 + name_len {
        return None;
    }
    let name = std::str::from_utf8(&payload[2..2 + name_len]).ok()?;
    if name.contains('/') || name.contains('\\') || name.contains('\0') || name == "." || name == ".." {
        return None;
    }
    Some((name, &payload[2 + name_len..]))
}

pub fn video_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        if &bytes[8..12] == b"qt  " {
            return Some("video/quicktime");
        }
        return Some("video/mp4");
    }
    if bytes.len() >= 4 && bytes[0..4] == [0x1A, 0x45, 0xDF, 0xA3] {
        return Some("video/webm");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"AVI " {
        return Some("video/x-msvideo");
    }
    None
}

fn validate_video(bytes: &[u8]) -> Result<()> {
    ensure!(!bytes.is_empty(), "empty video");
    ensure!(video_mime(bytes).is_some(), "unsupported video format (expected MP4, MOV, or WebM)");
    Ok(())
}

pub fn write_json(io: &mut impl Write, value: &impl Serialize) -> Result<()> {
    let mut frame = Vec::with_capacity(128);
    frame.extend_from_slice(&[0u8; 4]);
    serde_json::to_writer(&mut frame, value)?;
    let body_len = frame.len() - 4;
    ensure!(body_len <= MAX_HEADER, "header exceeds limit");
    frame[..4].copy_from_slice(&(body_len as u32).to_be_bytes());
    io.write_all(&frame)?;
    Ok(())
}

pub fn read_json<T: DeserializeOwned>(io: &mut impl Read) -> Result<T> {
    let mut length = [0; 4];
    io.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length) as usize;
    ensure!(length <= MAX_HEADER, "header exceeds limit");
    if length <= 512 {
        let mut stack = [0u8; 512];
        io.read_exact(&mut stack[..length])?;
        return Ok(serde_json::from_slice(&stack[..length])?);
    }
    let mut bytes = vec![0; length];
    io.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}

#[derive(Deserialize, Serialize)]
struct Chunk {
    id: Uuid,
    offset: u64,
    bytes: usize,
}

pub fn send(io: &mut impl Write, offer: &Offer) -> Result<()> {
    send_with_progress(io, offer, None, |_, _| {})
}

pub fn send_with_progress(
    io: &mut impl Write,
    offer: &Offer,
    cancel: Option<&AtomicBool>,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<()> {
    let total = offer.metadata.bytes;
    write_json(io, offer.metadata())?;

    if let Some(path) = offer.disk_path() {
        let mut prefix = Vec::new();
        if offer.metadata.kind == Kind::File {
            let name = offer.disk_filename().unwrap_or("file.bin");
            let nb = name.as_bytes();
            prefix.extend_from_slice(&(nb.len() as u16).to_be_bytes());
            prefix.extend_from_slice(nb);
        }
        // Overlapped 2-stage pipeline: background reader thread prefetches next 2 MiB chunk
        // from disk while the main thread encrypts & pushes the current chunk over mTLS.
        // Bounded channel(3) caps RAM at <= 6 MiB regardless of file size.
        let (tx, rx) = std::sync::mpsc::sync_channel::<std::io::Result<Vec<u8>>>(3);
        let read_path = path.to_path_buf();
        let reader_thread = std::thread::spawn(move || {
            let mut file = match File::open(&read_path) {
                Ok(f) => BufReader::with_capacity(DISK_BUF, f),
                Err(e) => {
                    let _ = tx.send(Err(e));
                    return;
                }
            };
            let mut prefix_pos = 0usize;
            let mut produced = 0u64;
            while produced < total {
                let want = (total - produced).min(CHUNK as u64) as usize;
                let mut buf = vec![0u8; want];
                let mut filled = 0usize;
                if prefix_pos < prefix.len() {
                    let take = (prefix.len() - prefix_pos).min(want);
                    buf[..take].copy_from_slice(&prefix[prefix_pos..prefix_pos + take]);
                    prefix_pos += take;
                    filled += take;
                }
                while filled < want {
                    match file.read(&mut buf[filled..want]) {
                        Ok(0) => break,
                        Ok(n) => filled += n,
                        Err(e) => {
                            let _ = tx.send(Err(e));
                            return;
                        }
                    }
                }
                if filled == 0 {
                    break;
                }
                buf.truncate(filled);
                produced += filled as u64;
                if tx.send(Ok(buf)).is_err() {
                    return;
                }
            }
        });

        let mut sent = 0u64;
        let send_res: Result<()> = (|| {
            while sent < total {
                if let Some(flag) = cancel {
                    ensure!(!flag.load(Ordering::Relaxed), "transfer cancelled");
                }
                let buf = match rx.recv() {
                    Ok(Ok(b)) => b,
                    Ok(Err(e)) => return Err(e.into()),
                    Err(_) => anyhow::bail!("unexpected EOF while streaming file"),
                };
                let filled = buf.len();
                ensure!(filled > 0, "unexpected EOF while streaming file");
                write_json(
                    io,
                    &Chunk {
                        id: offer.metadata.id,
                        offset: sent,
                        bytes: filled,
                    },
                )?;
                io.write_all(&buf)?;
                sent += filled as u64;
                on_progress(sent, total);
            }
            io.flush()?;
            Ok(())
        })();
        drop(rx);
        let _ = reader_thread.join();
        return send_res;
    }

    let mut sent = 0u64;
    for bytes in offer.payload().chunks(CHUNK) {
        if let Some(flag) = cancel {
            ensure!(!flag.load(Ordering::Relaxed), "transfer cancelled");
        }
        write_json(
            io,
            &Chunk {
                id: offer.metadata.id,
                offset: sent,
                bytes: bytes.len(),
            },
        )?;
        io.write_all(bytes)?;
        sent += bytes.len() as u64;
        on_progress(sent, total);
    }
    io.flush()?;
    Ok(())
}

pub fn read_metadata(io: &mut impl Read) -> Result<Metadata> {
    let metadata: Metadata = read_json(io)?;
    ensure!(
        metadata.bytes <= metadata.kind.limit(),
        "payload exceeds limit"
    );
    Ok(metadata)
}

pub fn receive(io: &mut impl Read, metadata: Metadata) -> Result<Offer> {
    receive_with_progress(io, metadata, None, |_, _| {})
}

pub fn receive_with_progress(
    io: &mut impl Read,
    metadata: Metadata,
    cancel: Option<&AtomicBool>,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<Offer> {
    let total = metadata.bytes;
    let total_usize = usize::try_from(total).context("payload too large for in-memory buffer")?;
    let mut payload = Vec::with_capacity(total_usize);
    let mut hasher = ring_digest::Context::new(&ring_digest::SHA256);
    while (payload.len() as u64) < total {
        if let Some(flag) = cancel {
            ensure!(!flag.load(Ordering::Relaxed), "transfer cancelled");
        }
        let chunk: Chunk = read_json(io).context("reading chunk header")?;
        ensure!(
            chunk.id == metadata.id && chunk.offset == payload.len() as u64,
            "chunk identity or order mismatch"
        );
        ensure!(
            chunk.bytes > 0
                && chunk.bytes <= CHUNK
                && (chunk.bytes as u64) <= total - (payload.len() as u64),
            "invalid chunk size"
        );
        let start = payload.len();
        payload.resize(start + chunk.bytes, 0);
        io.read_exact(&mut payload[start..])?;
        hasher.update(&payload[start..]);
        on_progress(payload.len() as u64, total);
    }
    ensure!(
        hasher.finish().as_ref() == metadata.digest,
        "payload digest mismatch"
    );
    validate(metadata.kind, &payload)?;
    Ok(Offer {
        metadata,
        payload: payload.into(),
        disk_path: None,
        disk_filename: None,
    })
}

fn unique_dest_path(dir: &Path, filename: &str) -> PathBuf {
    let safe = sanitize_filename(filename);
    let mut candidate = dir.join(&safe);
    if !candidate.exists() {
        return candidate;
    }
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
    for idx in 1..10_000u32 {
        let next = dir.join(format!("{stem} ({idx}){ext}"));
        if !next.exists() {
            candidate = next;
            break;
        }
    }
    candidate
}

/// Streams a large `Kind::File` or `Kind::Video` offer directly to disk in `dest_dir`
/// while verifying SHA-256 incrementally (uses < 512 KiB RAM regardless of file size).
pub fn receive_to_file(
    io: &mut impl Read,
    metadata: Metadata,
    dest_dir: &Path,
    cancel: Option<&AtomicBool>,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<Offer> {
    ensure!(
        matches!(metadata.kind, Kind::File | Kind::Video),
        "disk receive only supports File and Video"
    );
    std::fs::create_dir_all(dest_dir)?;
    let total = metadata.bytes;
    let tmp_path = dest_dir.join(format!(".icopy-part-{}.tmp", metadata.id));

    let res: Result<(PathBuf, String)> = (|| {
        let mut received = 0u64;
        let mut hasher = ring_digest::Context::new(&ring_digest::SHA256);
        let mut header_buf = Vec::new();
        let mut parsed_name: Option<String> = None;
        let mut video_checked = false;

        // Overlapped 2-stage pipeline: dedicated disk-writer thread flushes chunks to disk
        // while the network thread reads & decrypts the next chunk + updates SHA-256.
        // Bounded channel(3) caps RAM at <= 6 MiB regardless of file size.
        let file = File::create(&tmp_path)?;
        let (wtx, wrx) = std::sync::mpsc::sync_channel::<Vec<u8>>(3);
        let writer_thread = std::thread::spawn(move || -> std::io::Result<()> {
            let mut writer = BufWriter::with_capacity(DISK_BUF, file);
            while let Ok(data) = wrx.recv() {
                writer.write_all(&data)?;
            }
            writer.flush()?;
            Ok(())
        });

        let recv_loop: Result<()> = (|| {
            while received < total {
                if let Some(flag) = cancel {
                    ensure!(!flag.load(Ordering::Relaxed), "transfer cancelled");
                }
                let chunk: Chunk = read_json(io).context("reading chunk header")?;
                ensure!(
                    chunk.id == metadata.id && chunk.offset == received,
                    "chunk identity or order mismatch"
                );
                ensure!(
                    chunk.bytes > 0
                        && chunk.bytes <= CHUNK
                        && (chunk.bytes as u64) <= total - received,
                    "invalid chunk size"
                );
                let mut buf = vec![0u8; chunk.bytes];
                io.read_exact(&mut buf)?;
                hasher.update(&buf);
                received += chunk.bytes as u64;

                if metadata.kind == Kind::File && parsed_name.is_none() {
                    header_buf.extend_from_slice(&buf);
                    if header_buf.len() >= 2 {
                        let nlen = u16::from_be_bytes([header_buf[0], header_buf[1]]) as usize;
                        ensure!(nlen > 0 && nlen <= 255, "invalid filename length");
                        if header_buf.len() >= 2 + nlen {
                            let raw_name = std::str::from_utf8(&header_buf[2..2 + nlen])
                                .context("invalid utf-8 filename")?;
                            parsed_name = Some(sanitize_filename(raw_name));
                            let rest = header_buf[2 + nlen..].to_vec();
                            if !rest.is_empty() {
                                wtx.send(rest)
                                    .map_err(|_| anyhow::anyhow!("disk writer closed"))?;
                            }
                            header_buf.clear();
                        }
                    }
                } else {
                    if metadata.kind == Kind::Video && !video_checked {
                        header_buf.extend_from_slice(&buf[..buf.len().min(16)]);
                        if header_buf.len() >= 12 || received == total {
                            validate_video(&header_buf)?;
                            let ext = match video_mime(&header_buf) {
                                Some("video/webm") => "webm",
                                Some("video/quicktime") => "mov",
                                Some("video/x-msvideo") => "avi",
                                _ => "mp4",
                            };
                            let id_short = &metadata.id.to_string()[..8];
                            parsed_name = Some(format!("icopy-video-{id_short}.{ext}"));
                            video_checked = true;
                            header_buf.clear();
                        }
                    }
                    wtx.send(buf)
                        .map_err(|_| anyhow::anyhow!("disk writer closed"))?;
                }
                on_progress(received, total);
            }
            Ok(())
        })();

        drop(wtx);
        let write_res = writer_thread
            .join()
            .map_err(|_| anyhow::anyhow!("disk writer thread panicked"))?;
        recv_loop?;
        write_res?;
        ensure!(
            hasher.finish().as_ref() == metadata.digest,
            "payload digest mismatch"
        );
        let filename = parsed_name.context("missing file header")?;
        let final_path = unique_dest_path(dest_dir, &filename);
        std::fs::rename(&tmp_path, &final_path)?;
        Ok((final_path, filename))
    })();

    match res {
        Ok((final_path, filename)) => Ok(Offer {
            metadata,
            payload: std::sync::Arc::from([]),
            disk_path: Some(final_path),
            disk_filename: Some(filename),
        }),
        Err(err) => {
            let _ = std::fs::remove_file(&tmp_path);
            Err(err)
        }
    }
}
