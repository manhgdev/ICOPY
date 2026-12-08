use anyhow::{ensure, Context, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use uuid::Uuid;

const CHUNK: usize = 64 * 1024;
const MAX_HEADER: usize = 4096;
pub const MAX_TEXT: usize = 3 * 1024 * 1024;
pub const MAX_IMAGE: usize = 16 * 1024 * 1024;
pub const MAX_DIMENSION: u32 = 4096;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Text,
    Url,
    Image,
    Handoff,
}

impl Kind {
    fn limit(self) -> usize {
        match self {
            Self::Text | Self::Url | Self::Handoff => MAX_TEXT,
            Self::Image => MAX_IMAGE,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Metadata {
    pub id: Uuid,
    pub kind: Kind,
    bytes: usize,
    digest: [u8; 32],
}

#[derive(Clone, Debug)]
pub struct Offer {
    metadata: Metadata,
    payload: std::sync::Arc<[u8]>,
}

impl Offer {
    pub fn new(kind: Kind, payload: Vec<u8>) -> Result<Self> {
        validate(kind, &payload)?;
        Ok(Self {
            metadata: Metadata {
                id: Uuid::new_v4(),
                kind,
                bytes: payload.len(),
                digest: Sha256::digest(&payload).into(),
            },
            payload: payload.into(),
        })
    }

    pub fn handoff(url: &str) -> Result<Self> {
        Self::new(Kind::Handoff, url.trim().as_bytes().to_vec())
    }

    pub fn metadata(&self) -> &Metadata {
        &self.metadata
    }

    pub fn payload(&self) -> &[u8] {
        &self.payload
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
    ensure!(bytes.len() <= kind.limit(), "payload exceeds limit");
    match kind {
        Kind::Text => {
            let text = std::str::from_utf8(bytes)?;
            ensure!(!text.contains('\0'), "embedded NUL");
        }
        Kind::Url | Kind::Handoff => ensure!(web_url(bytes).is_some(), "invalid web URL"),
        Kind::Image => {
            decode_image(bytes)?;
        }
    }
    Ok(())
}

pub fn write_json(io: &mut impl Write, value: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    ensure!(bytes.len() <= MAX_HEADER, "header exceeds limit");
    io.write_all(&(bytes.len() as u32).to_be_bytes())?;
    io.write_all(&bytes)?;
    Ok(())
}

pub fn read_json<T: DeserializeOwned>(io: &mut impl Read) -> Result<T> {
    let mut length = [0; 4];
    io.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length) as usize;
    ensure!(length <= MAX_HEADER, "header exceeds limit");
    let mut bytes = vec![0; length];
    io.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}

#[derive(Deserialize, Serialize)]
struct Chunk {
    id: Uuid,
    offset: usize,
    bytes: usize,
}

pub fn send(io: &mut impl Write, offer: &Offer) -> Result<()> {
    write_json(io, offer.metadata())?;
    for (index, bytes) in offer.payload().chunks(CHUNK).enumerate() {
        write_json(
            io,
            &Chunk {
                id: offer.metadata.id,
                offset: index * CHUNK,
                bytes: bytes.len(),
            },
        )?;
        io.write_all(bytes)?;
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
    let mut payload = Vec::with_capacity(metadata.bytes);
    while payload.len() < metadata.bytes {
        let chunk: Chunk = read_json(io).context("reading chunk header")?;
        ensure!(
            chunk.id == metadata.id && chunk.offset == payload.len(),
            "chunk identity or order mismatch"
        );
        ensure!(
            chunk.bytes > 0
                && chunk.bytes <= CHUNK
                && chunk.bytes <= metadata.bytes - payload.len(),
            "invalid chunk size"
        );
        payload.resize(chunk.offset + chunk.bytes, 0);
        io.read_exact(&mut payload[chunk.offset..])?;
    }
    ensure!(
        Sha256::digest(&payload)[..] == metadata.digest,
        "payload digest mismatch"
    );
    validate(metadata.kind, &payload)?;
    Ok(Offer {
        metadata,
        payload: payload.into(),
    })
}
