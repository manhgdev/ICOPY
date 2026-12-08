use crate::continuity::{
    opack::OpackValue,
    rapport::{RapportFrame, FRAME_TYPE_ENCRYPTED_OPACK},
};
use anyhow::{anyhow, ensure, Result};
use ring::{
    aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305},
    agreement::{self, EphemeralPrivateKey, UnparsedPublicKey, X25519},
    hkdf::{self, HKDF_SHA512},
    rand::SystemRandom,
    signature::{self, Ed25519KeyPair, KeyPair, ED25519},
};

pub const TLV_IDENTIFIER: u8 = 0x01;
pub const TLV_PUBLIC_KEY: u8 = 0x03;
pub const TLV_ENCRYPTED_DATA: u8 = 0x05;
pub const TLV_STATE: u8 = 0x06;
pub const TLV_ERROR: u8 = 0x07;
pub const TLV_SIGNATURE: u8 = 0x0A;

const PV_SALT: &[u8] = b"Pair-Verify-Encrypt-Salt";
const PV_INFO: &[u8] = b"Pair-Verify-Encrypt-Info";
const CTRL_SALT: &[u8] = b"Control-Salt";
const CTRL_READ_INFO: &[u8] = b"Control-Read-Encryption-Key";
const CTRL_WRITE_INFO: &[u8] = b"Control-Write-Encryption-Key";

struct KeyLen32;
impl hkdf::KeyType for KeyLen32 {
    fn len(&self) -> usize {
        32
    }
}

/// Encodes Apple TLV8 items, automatically splitting values longer than 255 bytes.
pub fn encode_tlv8(items: &[(u8, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (tag, value) in items {
        if value.is_empty() {
            out.push(*tag);
            out.push(0);
            continue;
        }
        for chunk in value.chunks(255) {
            out.push(*tag);
            out.push(chunk.len() as u8);
            out.extend_from_slice(chunk);
        }
    }
    out
}

/// Decodes Apple TLV8 items, concatenating consecutive fragments with the same tag.
pub fn decode_tlv8(bytes: &[u8]) -> Result<Vec<(u8, Vec<u8>)>> {
    let mut out: Vec<(u8, Vec<u8>)> = Vec::new();
    let mut offset = 0;
    while offset < bytes.len() {
        ensure!(offset + 2 <= bytes.len(), "truncated TLV8 header");
        let tag = bytes[offset];
        let len = bytes[offset + 1] as usize;
        offset += 2;
        ensure!(offset + len <= bytes.len(), "truncated TLV8 payload");
        let slice = &bytes[offset..offset + len];
        offset += len;
        if let Some((last_tag, last_buf)) = out.last_mut() {
            if *last_tag == tag {
                last_buf.extend_from_slice(slice);
                continue;
            }
        }
        out.push((tag, slice.to_vec()));
    }
    Ok(out)
}

fn find_tlv<'a>(items: &'a [(u8, Vec<u8>)], tag: u8) -> Option<&'a [u8]> {
    items.iter().find(|(t, _)| *t == tag).map(|(_, v)| v.as_slice())
}

fn derive_key(secret: &[u8], salt: &[u8], info: &[u8]) -> Result<[u8; 32]> {
    let prk = hkdf::Salt::new(HKDF_SHA512, salt).extract(secret);
    let mut key = [0u8; 32];
    prk.expand(&[info], KeyLen32)
        .map_err(|_| anyhow!("HKDF expand failed"))?
        .fill(&mut key)
        .map_err(|_| anyhow!("HKDF fill failed"))?;
    Ok(key)
}

fn chacha_seal(key_bytes: &[u8; 32], nonce_bytes: [u8; 12], aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>> {
    let key = LessSafeKey::new(
        UnboundKey::new(&CHACHA20_POLY1305, key_bytes)
            .map_err(|_| anyhow!("invalid ChaCha20 key"))?,
    );
    let mut buf = plaintext.to_vec();
    key.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce_bytes), Aad::from(aad), &mut buf)
        .map_err(|_| anyhow!("ChaCha20-Poly1305 seal failed"))?;
    Ok(buf)
}

fn chacha_open(key_bytes: &[u8; 32], nonce_bytes: [u8; 12], aad: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>> {
    let key = LessSafeKey::new(
        UnboundKey::new(&CHACHA20_POLY1305, key_bytes)
            .map_err(|_| anyhow!("invalid ChaCha20 key"))?,
    );
    let mut buf = ciphertext.to_vec();
    let plain = key
        .open_in_place(Nonce::assume_unique_for_key(nonce_bytes), Aad::from(aad), &mut buf)
        .map_err(|_| anyhow!("ChaCha20-Poly1305 authentication failed"))?;
    Ok(plain.to_vec())
}

fn counter_nonce(counter: u64) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[4..12].copy_from_slice(&counter.to_le_bytes());
    nonce
}

fn fixed_pv_nonce(label: &[u8; 8]) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[4..12].copy_from_slice(label);
    nonce
}

/// Long-term Ed25519 Rapport identity (stored as PKCS#8 DER in `continuity_keys.json`).
pub struct RapportIdentity {
    pub id: String,
    pkcs8: Vec<u8>,
}

impl RapportIdentity {
    pub fn generate(id: String) -> Result<Self> {
        let rng = SystemRandom::new();
        let doc = Ed25519KeyPair::generate_pkcs8(&rng)
            .map_err(|_| anyhow!("Ed25519 key generation failed"))?;
        Ok(Self {
            id,
            pkcs8: doc.as_ref().to_vec(),
        })
    }

    pub fn from_pkcs8(id: String, pkcs8: Vec<u8>) -> Result<Self> {
        let _ = Ed25519KeyPair::from_pkcs8(&pkcs8)
            .map_err(|_| anyhow!("invalid Ed25519 PKCS#8 key"))?;
        Ok(Self { id, pkcs8 })
    }

    pub fn pkcs8_bytes(&self) -> &[u8] {
        &self.pkcs8
    }

    pub fn public_key_bytes(&self) -> Result<Vec<u8>> {
        let kp = Ed25519KeyPair::from_pkcs8(&self.pkcs8)
            .map_err(|_| anyhow!("invalid Ed25519 keypair"))?;
        Ok(kp.public_key().as_ref().to_vec())
    }

    fn sign(&self, message: &[u8]) -> Result<Vec<u8>> {
        let kp = Ed25519KeyPair::from_pkcs8(&self.pkcs8)
            .map_err(|_| anyhow!("invalid Ed25519 keypair"))?;
        Ok(kp.sign(message).as_ref().to_vec())
    }
}

/// Authenticated ChaCha20-Poly1305 Rapport session established after Pair-Verify M1–M4.
pub struct RapportSession {
    pub peer_id: String,
    write_key: [u8; 32],
    read_key: [u8; 32],
    write_counter: u64,
    read_counter: u64,
}

impl RapportSession {
    pub fn encrypt_opack(&mut self, value: &OpackValue) -> Result<RapportFrame> {
        let plain = value.encode()?;
        let total_len = plain.len() + 16;
        let header = [
            FRAME_TYPE_ENCRYPTED_OPACK,
            ((total_len >> 16) & 0xFF) as u8,
            ((total_len >> 8) & 0xFF) as u8,
            (total_len & 0xFF) as u8,
        ];
        let nonce = counter_nonce(self.write_counter);
        self.write_counter = self
            .write_counter
            .checked_add(1)
            .ok_or_else(|| anyhow!("Rapport write nonce overflow"))?;
        let payload = chacha_seal(&self.write_key, nonce, &header, &plain)?;
        Ok(RapportFrame {
            frame_type: FRAME_TYPE_ENCRYPTED_OPACK,
            payload,
        })
    }

    pub fn decrypt_opack(&mut self, frame: &RapportFrame) -> Result<OpackValue> {
        ensure!(
            frame.frame_type == FRAME_TYPE_ENCRYPTED_OPACK,
            "expected encrypted OPACK frame (0x06), got 0x{:02x}",
            frame.frame_type
        );
        let len = frame.payload.len();
        let header = [
            frame.frame_type,
            ((len >> 16) & 0xFF) as u8,
            ((len >> 8) & 0xFF) as u8,
            (len & 0xFF) as u8,
        ];
        let nonce = counter_nonce(self.read_counter);
        self.read_counter = self
            .read_counter
            .checked_add(1)
            .ok_or_else(|| anyhow!("Rapport read nonce overflow"))?;
        let plain = chacha_open(&self.read_key, nonce, &header, &frame.payload)?;
        OpackValue::decode(&plain)
    }
}

/// Client-side HAP / Rapport Pair-Verify state machine (M1 -> M2 -> M3 -> M4).
pub struct PairVerifyClient {
    ephemeral: EphemeralPrivateKey,
    client_eph_pk: Vec<u8>,
}

impl PairVerifyClient {
    pub fn start_m1() -> Result<(Self, Vec<u8>)> {
        let rng = SystemRandom::new();
        let ephemeral = EphemeralPrivateKey::generate(&X25519, &rng)
            .map_err(|_| anyhow!("X25519 keygen failed"))?;
        let client_eph_pk = ephemeral
            .compute_public_key()
            .map_err(|_| anyhow!("X25519 public key failed"))?
            .as_ref()
            .to_vec();
        let m1 = encode_tlv8(&[(TLV_STATE, &[0x01]), (TLV_PUBLIC_KEY, &client_eph_pk)]);
        Ok((
            Self {
                ephemeral,
                client_eph_pk,
            },
            m1,
        ))
    }

    /// Processes server M2, verifies server's Ed25519 signature, builds M3, and derives the session.
    pub fn finish_m2_build_m3(
        self,
        m2: &[u8],
        client_identity: &RapportIdentity,
        expected_server_ed25519_pk: &[u8],
    ) -> Result<(Vec<u8>, RapportSession)> {
        let tlvs = decode_tlv8(m2)?;
        ensure!(find_tlv(&tlvs, TLV_ERROR).is_none(), "server returned Pair-Verify error");
        ensure!(find_tlv(&tlvs, TLV_STATE) == Some(&[0x02][..]), "expected Pair-Verify M2");
        let server_eph_pk = find_tlv(&tlvs, TLV_PUBLIC_KEY)
            .ok_or_else(|| anyhow!("missing server ephemeral public key"))?;
        let encrypted = find_tlv(&tlvs, TLV_ENCRYPTED_DATA)
            .ok_or_else(|| anyhow!("missing M2 encrypted data"))?;

        let shared = agreement::agree_ephemeral(
            self.ephemeral,
            &UnparsedPublicKey::new(&X25519, server_eph_pk),
            |s| s.to_vec(),
        )
        .map_err(|_| anyhow!("X25519 agreement failed"))?;

        let pv_key = derive_key(&shared, PV_SALT, PV_INFO)?;
        let inner = chacha_open(&pv_key, fixed_pv_nonce(b"PV-Msg02"), &[], encrypted)?;
        let inner_tlvs = decode_tlv8(&inner)?;
        let server_id_bytes =
            find_tlv(&inner_tlvs, TLV_IDENTIFIER).ok_or_else(|| anyhow!("missing server ID"))?;
        let server_sig =
            find_tlv(&inner_tlvs, TLV_SIGNATURE).ok_or_else(|| anyhow!("missing server signature"))?;

        let mut signed_info = Vec::new();
        signed_info.extend_from_slice(server_eph_pk);
        signed_info.extend_from_slice(server_id_bytes);
        signed_info.extend_from_slice(&self.client_eph_pk);
        signature::UnparsedPublicKey::new(&ED25519, expected_server_ed25519_pk)
            .verify(&signed_info, server_sig)
            .map_err(|_| anyhow!("server Pair-Verify Ed25519 signature invalid"))?;

        let mut client_info = Vec::new();
        client_info.extend_from_slice(&self.client_eph_pk);
        client_info.extend_from_slice(client_identity.id.as_bytes());
        client_info.extend_from_slice(server_eph_pk);
        let client_sig = client_identity.sign(&client_info)?;

        let m3_inner = encode_tlv8(&[
            (TLV_IDENTIFIER, client_identity.id.as_bytes()),
            (TLV_SIGNATURE, &client_sig),
        ]);
        let m3_enc = chacha_seal(&pv_key, fixed_pv_nonce(b"PV-Msg03"), &[], &m3_inner)?;
        let m3 = encode_tlv8(&[(TLV_STATE, &[0x03]), (TLV_ENCRYPTED_DATA, &m3_enc)]);

        let write_key = derive_key(&shared, CTRL_SALT, CTRL_WRITE_INFO)?;
        let read_key = derive_key(&shared, CTRL_SALT, CTRL_READ_INFO)?;
        let session = RapportSession {
            peer_id: std::str::from_utf8(server_id_bytes)?.to_string(),
            write_key,
            read_key,
            write_counter: 0,
            read_counter: 0,
        };
        Ok((m3, session))
    }

    pub fn verify_m4(m4: &[u8]) -> Result<()> {
        let tlvs = decode_tlv8(m4)?;
        ensure!(find_tlv(&tlvs, TLV_ERROR).is_none(), "server rejected M3");
        ensure!(find_tlv(&tlvs, TLV_STATE) == Some(&[0x04][..]), "expected Pair-Verify M4");
        Ok(())
    }
}

/// Server-side HAP / Rapport Pair-Verify state machine.
pub struct PairVerifyServer {
    shared: Vec<u8>,
    pv_key: [u8; 32],
    client_eph_pk: Vec<u8>,
    server_eph_pk: Vec<u8>,
}

impl PairVerifyServer {
    pub fn handle_m1_build_m2(
        m1: &[u8],
        server_identity: &RapportIdentity,
    ) -> Result<(Self, Vec<u8>)> {
        let tlvs = decode_tlv8(m1)?;
        ensure!(find_tlv(&tlvs, TLV_STATE) == Some(&[0x01][..]), "expected Pair-Verify M1");
        let client_eph_pk = find_tlv(&tlvs, TLV_PUBLIC_KEY)
            .ok_or_else(|| anyhow!("missing client ephemeral public key"))?
            .to_vec();

        let rng = SystemRandom::new();
        let server_eph = EphemeralPrivateKey::generate(&X25519, &rng)
            .map_err(|_| anyhow!("X25519 keygen failed"))?;
        let server_eph_pk = server_eph
            .compute_public_key()
            .map_err(|_| anyhow!("X25519 public key failed"))?
            .as_ref()
            .to_vec();
        let shared = agreement::agree_ephemeral(
            server_eph,
            &UnparsedPublicKey::new(&X25519, &client_eph_pk),
            |s| s.to_vec(),
        )
        .map_err(|_| anyhow!("X25519 agreement failed"))?;

        let pv_key = derive_key(&shared, PV_SALT, PV_INFO)?;
        let mut signed_info = Vec::new();
        signed_info.extend_from_slice(&server_eph_pk);
        signed_info.extend_from_slice(server_identity.id.as_bytes());
        signed_info.extend_from_slice(&client_eph_pk);
        let server_sig = server_identity.sign(&signed_info)?;

        let m2_inner = encode_tlv8(&[
            (TLV_IDENTIFIER, server_identity.id.as_bytes()),
            (TLV_SIGNATURE, &server_sig),
        ]);
        let m2_enc = chacha_seal(&pv_key, fixed_pv_nonce(b"PV-Msg02"), &[], &m2_inner)?;
        let m2 = encode_tlv8(&[
            (TLV_STATE, &[0x02]),
            (TLV_PUBLIC_KEY, &server_eph_pk),
            (TLV_ENCRYPTED_DATA, &m2_enc),
        ]);

        Ok((
            Self {
                shared,
                pv_key,
                client_eph_pk,
                server_eph_pk,
            },
            m2,
        ))
    }

    pub fn handle_m3_build_m4(
        self,
        m3: &[u8],
        expected_client_ed25519_pk: &[u8],
    ) -> Result<(Vec<u8>, RapportSession)> {
        let tlvs = decode_tlv8(m3)?;
        ensure!(find_tlv(&tlvs, TLV_STATE) == Some(&[0x03][..]), "expected Pair-Verify M3");
        let encrypted = find_tlv(&tlvs, TLV_ENCRYPTED_DATA)
            .ok_or_else(|| anyhow!("missing M3 encrypted data"))?;
        let inner = chacha_open(&self.pv_key, fixed_pv_nonce(b"PV-Msg03"), &[], encrypted)?;
        let inner_tlvs = decode_tlv8(&inner)?;
        let client_id_bytes =
            find_tlv(&inner_tlvs, TLV_IDENTIFIER).ok_or_else(|| anyhow!("missing client ID"))?;
        let client_sig =
            find_tlv(&inner_tlvs, TLV_SIGNATURE).ok_or_else(|| anyhow!("missing client signature"))?;

        let mut client_info = Vec::new();
        client_info.extend_from_slice(&self.client_eph_pk);
        client_info.extend_from_slice(client_id_bytes);
        client_info.extend_from_slice(&self.server_eph_pk);
        signature::UnparsedPublicKey::new(&ED25519, expected_client_ed25519_pk)
            .verify(&client_info, client_sig)
            .map_err(|_| anyhow!("client Pair-Verify Ed25519 signature invalid"))?;

        let m4 = encode_tlv8(&[(TLV_STATE, &[0x04])]);
        // Server's read key is client's write key and vice versa.
        let read_key = derive_key(&self.shared, CTRL_SALT, CTRL_WRITE_INFO)?;
        let write_key = derive_key(&self.shared, CTRL_SALT, CTRL_READ_INFO)?;
        let session = RapportSession {
            peer_id: std::str::from_utf8(client_id_bytes)?.to_string(),
            write_key,
            read_key,
            write_counter: 0,
            read_counter: 0,
        };
        Ok((m4, session))
    }
}
