use crate::{
    continuity::{
        opack::OpackValue,
        rapport::{RapportFrame, FRAME_TYPE_PAIR_VERIFY_START},
        session::{PairVerifyClient, PairVerifyServer, RapportIdentity, RapportSession},
    },
    protocol::{Kind, Offer},
};
use anyhow::{anyhow, bail, ensure, Result};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
};

pub const RPC_PASTEBOARD_OFFER: &str = "com.apple.UAPasteboard.offer";
pub const RPC_SAFARI_HANDOFF: &str = "com.apple.Continuity.SafariHandoff";

pub const UTI_UTF8_TEXT: &str = "public.utf8-plain-text";
pub const UTI_URL: &str = "public.url";
pub const UTI_PNG: &str = "public.png";

/// High-level Continuity RPC message exchanged over an encrypted Rapport session.
#[derive(Clone, Debug)]
pub enum ContinuityMessage {
    Clipboard(Offer),
    SafariHandoff { url: String, title: Option<String> },
}

impl ContinuityMessage {
    pub fn to_opack(&self) -> OpackValue {
        let mut root = BTreeMap::new();
        match self {
            Self::Clipboard(offer) => {
                root.insert("_i".to_string(), OpackValue::String(RPC_PASTEBOARD_OFFER.to_string()));
                let uti = match offer.metadata().kind {
                    Kind::Text => UTI_UTF8_TEXT,
                    Kind::Url | Kind::Handoff => UTI_URL,
                    Kind::Image => UTI_PNG,
                    Kind::Video => "public.movie",
                    Kind::File => "public.data",
                };
                let mut content = BTreeMap::new();
                content.insert("_uti".to_string(), OpackValue::String(uti.to_string()));
                content.insert("_d".to_string(), OpackValue::Bytes(offer.payload().to_vec()));
                root.insert("_c".to_string(), OpackValue::Dict(content));
            }
            Self::SafariHandoff { url, title } => {
                root.insert("_i".to_string(), OpackValue::String(RPC_SAFARI_HANDOFF.to_string()));
                let mut content = BTreeMap::new();
                content.insert(
                    "_t".to_string(),
                    OpackValue::String("NSUserActivityTypeBrowsingWeb".to_string()),
                );
                content.insert("_u".to_string(), OpackValue::String(url.clone()));
                if let Some(title) = title {
                    content.insert("_ti".to_string(), OpackValue::String(title.clone()));
                }
                root.insert("_c".to_string(), OpackValue::Dict(content));
            }
        }
        OpackValue::Dict(root)
    }

    pub fn from_opack(value: &OpackValue) -> Result<Self> {
        let OpackValue::Dict(root) = value else {
            bail!("Continuity RPC root must be OPACK Dict");
        };
        let Some(OpackValue::String(rpc_id)) = root.get("_i") else {
            bail!("Continuity RPC missing _i identifier");
        };
        let Some(OpackValue::Dict(content)) = root.get("_c") else {
            bail!("Continuity RPC missing _c content dict");
        };
        match rpc_id.as_str() {
            RPC_PASTEBOARD_OFFER => {
                let Some(OpackValue::String(uti)) = content.get("_uti") else {
                    bail!("UAPasteboard RPC missing _uti");
                };
                let Some(OpackValue::Bytes(bytes)) = content.get("_d") else {
                    bail!("UAPasteboard RPC missing _d bytes");
                };
                let kind = match uti.as_str() {
                    UTI_UTF8_TEXT => Kind::Text,
                    UTI_URL => Kind::Url,
                    UTI_PNG => Kind::Image,
                    other => bail!("unsupported UAPasteboard UTI: {other}"),
                };
                Ok(Self::Clipboard(Offer::new(kind, bytes.clone())?))
            }
            RPC_SAFARI_HANDOFF => {
                let Some(OpackValue::String(url)) = content.get("_u") else {
                    bail!("SafariHandoff RPC missing _u URL");
                };
                // Validate URL strictly via protocol::Offer::handoff
                let _ = Offer::handoff(url)?;
                let title = match content.get("_ti") {
                    Some(OpackValue::String(t)) => Some(t.clone()),
                    _ => None,
                };
                Ok(Self::SafariHandoff {
                    url: url.clone(),
                    title,
                })
            }
            other => Err(anyhow!("unknown Continuity RPC: {other}")),
        }
    }
}

/// Runs the client side of Rapport Pair-Verify (M1–M4) over any Read+Write stream (e.g. TcpStream).
pub fn connect_pair_verify<S: Read + Write>(
    stream: &mut S,
    client_identity: &RapportIdentity,
    expected_server_ed25519_pk: &[u8],
) -> Result<RapportSession> {
    let (client, m1) = PairVerifyClient::start_m1()?;
    RapportFrame {
        frame_type: FRAME_TYPE_PAIR_VERIFY_START,
        payload: m1,
    }
    .write_to(stream)?;

    let m2_frame = RapportFrame::read_from(stream)?;
    ensure!(
        m2_frame.frame_type == FRAME_TYPE_PAIR_VERIFY_START,
        "unexpected Pair-Verify M2 frame type"
    );
    let (m3, session) =
        client.finish_m2_build_m3(&m2_frame.payload, client_identity, expected_server_ed25519_pk)?;
    RapportFrame {
        frame_type: FRAME_TYPE_PAIR_VERIFY_START,
        payload: m3,
    }
    .write_to(stream)?;

    let m4_frame = RapportFrame::read_from(stream)?;
    PairVerifyClient::verify_m4(&m4_frame.payload)?;
    Ok(session)
}

/// Runs the server side of Rapport Pair-Verify (M1–M4) over any Read+Write stream.
pub fn accept_pair_verify<S: Read + Write>(
    stream: &mut S,
    server_identity: &RapportIdentity,
    expected_client_ed25519_pk: &[u8],
) -> Result<RapportSession> {
    let m1_frame = RapportFrame::read_from(stream)?;
    ensure!(
        m1_frame.frame_type == FRAME_TYPE_PAIR_VERIFY_START,
        "unexpected Pair-Verify M1 frame type"
    );
    let (server, m2) = PairVerifyServer::handle_m1_build_m2(&m1_frame.payload, server_identity)?;
    RapportFrame {
        frame_type: FRAME_TYPE_PAIR_VERIFY_START,
        payload: m2,
    }
    .write_to(stream)?;

    let m3_frame = RapportFrame::read_from(stream)?;
    let (m4, session) =
        server.handle_m3_build_m4(&m3_frame.payload, expected_client_ed25519_pk)?;
    RapportFrame {
        frame_type: FRAME_TYPE_PAIR_VERIFY_START,
        payload: m4,
    }
    .write_to(stream)?;
    Ok(session)
}

/// Sends an encrypted Continuity RPC message over an established Rapport session.
pub fn send_rpc<S: Write>(
    stream: &mut S,
    session: &mut RapportSession,
    message: &ContinuityMessage,
) -> Result<()> {
    let frame = session.encrypt_opack(&message.to_opack())?;
    frame.write_to(stream)
}

/// Receives and decrypts a Continuity RPC message over an established Rapport session.
pub fn recv_rpc<S: Read>(
    stream: &mut S,
    session: &mut RapportSession,
) -> Result<ContinuityMessage> {
    let frame = RapportFrame::read_from(stream)?;
    let opack = session.decrypt_opack(&frame)?;
    ContinuityMessage::from_opack(&opack)
}
