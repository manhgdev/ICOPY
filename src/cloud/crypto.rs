use anyhow::{anyhow, bail, ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ring::{
    aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN},
    hkdf::{self, HKDF_SHA256},
    hmac, pbkdf2,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::num::NonZeroU32;
use zeroize::{Zeroize, ZeroizeOnDrop};

pub const DEFAULT_PBKDF2_ITERATIONS: u32 = 600_000;
const BASE32_ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789"; // unambiguous Crockford-like

#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct AccountMasterKey([u8; 32]);

impl AccountMasterKey {
    pub fn generate() -> Result<Self> {
        let mut bytes = [0u8; 32];
        SystemRandom::new()
            .fill(&mut bytes)
            .map_err(|_| anyhow!("CSPRNG failure"))?;
        Ok(Self(bytes))
    }

    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn to_base64(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.0)
    }

    pub fn from_base64(encoded: &str) -> Result<Self> {
        let decoded = URL_SAFE_NO_PAD
            .decode(encoded.trim())
            .context("decoding AMK base64")?;
        ensure!(decoded.len() == 32, "invalid AMK length");
        let mut bytes = [0u8; 32];
        bytes.copy_from_slice(&decoded);
        Ok(Self(bytes))
    }

    /// Formats the 32-byte AMK + 2-byte SHA-256 checksum as `ICOPY-XXXXX-XXXXX-...`.
    pub fn to_recovery_key(&self) -> String {
        let checksum = Sha256::digest(self.0);
        let mut raw = [0u8; 34];
        raw[..32].copy_from_slice(&self.0);
        raw[32..34].copy_from_slice(&checksum[..2]);
        let encoded = base32_encode(&raw);
        let groups: Vec<&str> = encoded
            .as_bytes()
            .chunks(5)
            .map(|c| std::str::from_utf8(c).unwrap_or(""))
            .collect();
        format!("ICOPY-{}", groups.join("-"))
    }

    /// Parses and checksum-verifies a `ICOPY-XXXXX-...` Recovery Key.
    pub fn from_recovery_key(input: &str) -> Result<Self> {
        let trimmed = input.trim().to_ascii_uppercase();
        let body = trimmed
            .strip_prefix("ICOPY")
            .map(|rest| rest.trim_start_matches(|c: char| c == '-' || c.is_whitespace()))
            .unwrap_or(&trimmed);
        let cleaned: String = body.chars().filter(|c| *c != '-' && !c.is_whitespace()).collect();
        let raw = base32_decode(&cleaned)?;
        ensure!(raw.len() == 34, "invalid recovery key length");
        let expected = Sha256::digest(&raw[..32]);
        ensure!(
            raw[32..34] == expected[..2],
            "recovery key checksum mismatch"
        );
        let mut bytes = [0u8; 32];
        bytes.copy_from_slice(&raw[..32]);
        Ok(Self(bytes))
    }

    pub fn derive_subkeys(&self) -> Result<SubKeys> {
        let salt = hkdf::Salt::new(HKDF_SHA256, b"icopy-e2ee-v1");
        let prk = salt.extract(&self.0);

        let relay_key = hkdf_expand_32(&prk, b"icopy-relay-v1")?;
        let device_auth_key = hkdf_expand_32(&prk, b"icopy-device-auth-v1")?;
        let check_raw = hkdf_expand_32(&prk, b"icopy-key-check-v1")?;
        let key_check_hash = format!("{:x}", Sha256::digest(check_raw));

        Ok(SubKeys {
            relay_key,
            device_auth_key,
            key_check_hash,
        })
    }
}

#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct SubKeys {
    pub relay_key: [u8; 32],
    pub device_auth_key: [u8; 32],
    #[zeroize(skip)]
    pub key_check_hash: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct VaultMetadata {
    pub version: u32,
    pub key_check_hash: String,
    pub wrapped_amk: Option<String>,
    pub kdf_salt: Option<String>,
    pub kdf_iterations: Option<u32>,
}

pub fn wrap_amk(
    amk: &AccountMasterKey,
    passphrase: &str,
    iterations: u32,
) -> Result<VaultMetadata> {
    ensure!(!passphrase.is_empty(), "sync passphrase cannot be empty");
    ensure!(iterations >= 100_000, "KDF iterations too low");

    let rng = SystemRandom::new();
    let mut salt = [0u8; 16];
    rng.fill(&mut salt).map_err(|_| anyhow!("CSPRNG failure"))?;

    let mut kek = [0u8; 32];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        NonZeroU32::new(iterations).unwrap(),
        &salt,
        passphrase.as_bytes(),
        &mut kek,
    );

    let sealed = aead_encrypt(&kek, b"icopy-amk-wrap-v1", amk.as_bytes())?;
    kek.zeroize();

    let subkeys = amk.derive_subkeys()?;
    Ok(VaultMetadata {
        version: 1,
        key_check_hash: subkeys.key_check_hash.clone(),
        wrapped_amk: Some(URL_SAFE_NO_PAD.encode(sealed)),
        kdf_salt: Some(URL_SAFE_NO_PAD.encode(salt)),
        kdf_iterations: Some(iterations),
    })
}

pub fn unwrap_amk(vault: &VaultMetadata, passphrase: &str) -> Result<AccountMasterKey> {
    let wrapped_b64 = vault
        .wrapped_amk
        .as_deref()
        .context("vault does not have a passphrase-wrapped key; use Recovery Key")?;
    let salt_b64 = vault
        .kdf_salt
        .as_deref()
        .context("missing KDF salt in vault metadata")?;
    let iterations = vault
        .kdf_iterations
        .filter(|&n| n >= 100_000)
        .context("invalid KDF iterations in vault metadata")?;

    let wrapped = URL_SAFE_NO_PAD
        .decode(wrapped_b64)
        .context("decoding wrapped_amk")?;
    let salt = URL_SAFE_NO_PAD
        .decode(salt_b64)
        .context("decoding kdf_salt")?;
    ensure!(salt.len() == 16, "invalid KDF salt length");

    let mut kek = [0u8; 32];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        NonZeroU32::new(iterations).unwrap(),
        &salt,
        passphrase.as_bytes(),
        &mut kek,
    );

    let plaintext = aead_decrypt(&kek, b"icopy-amk-wrap-v1", &wrapped)
        .map_err(|_| anyhow!("incorrect sync passphrase or corrupted vault"))?;
    kek.zeroize();

    ensure!(plaintext.len() == 32, "invalid unwrapped AMK length");
    let mut bytes = [0u8; 32];
    bytes.copy_from_slice(&plaintext);
    let amk = AccountMasterKey::from_bytes(bytes);
    let subkeys = amk.derive_subkeys()?;
    ensure!(
        subkeys.key_check_hash == vault.key_check_hash,
        "unwrapped key check hash mismatch"
    );
    Ok(amk)
}

/// Computes HMAC-SHA256 over `device_id || cert_der` so peers can detect rogue devices
/// even if the sync server is compromised.
pub fn sign_device_cert(device_auth_key: &[u8; 32], device_id: &str, cert_der: &[u8]) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, device_auth_key);
    let mut ctx = hmac::Context::with_key(&key);
    ctx.update(b"icopy-device-cert-v1|");
    ctx.update(device_id.as_bytes());
    ctx.update(b"|");
    ctx.update(cert_der);
    let tag = ctx.sign();
    URL_SAFE_NO_PAD.encode(tag.as_ref())
}

pub fn verify_device_cert(
    device_auth_key: &[u8; 32],
    device_id: &str,
    cert_der: &[u8],
    cert_mac_b64: &str,
) -> Result<()> {
    let mac = URL_SAFE_NO_PAD
        .decode(cert_mac_b64.trim())
        .context("decoding device cert_mac")?;
    let key = hmac::Key::new(hmac::HMAC_SHA256, device_auth_key);
    let mut msg = Vec::with_capacity(32 + device_id.len() + cert_der.len());
    msg.extend_from_slice(b"icopy-device-cert-v1|");
    msg.extend_from_slice(device_id.as_bytes());
    msg.push(b'|');
    msg.extend_from_slice(cert_der);
    hmac::verify(&key, &msg, &mac).map_err(|_| anyhow!("device certificate MAC verification failed"))
}

pub fn encrypt_chunk(
    relay_key: &[u8; 32],
    offer_id: &str,
    sender_device_id: &str,
    chunk_index: u32,
    total_chunks: u32,
    plaintext: &[u8],
) -> Result<Vec<u8>> {
    let aad = format!("icopy-chunk-v1|{offer_id}|{sender_device_id}|{chunk_index}|{total_chunks}");
    aead_encrypt(relay_key, aad.as_bytes(), plaintext)
}

pub fn decrypt_chunk(
    relay_key: &[u8; 32],
    offer_id: &str,
    sender_device_id: &str,
    chunk_index: u32,
    total_chunks: u32,
    ciphertext_with_nonce: &[u8],
) -> Result<Vec<u8>> {
    let aad = format!("icopy-chunk-v1|{offer_id}|{sender_device_id}|{chunk_index}|{total_chunks}");
    aead_decrypt(relay_key, aad.as_bytes(), ciphertext_with_nonce)
}

pub fn generate_pkce() -> Result<(String, String)> {
    let mut verifier_bytes = [0u8; 32];
    SystemRandom::new()
        .fill(&mut verifier_bytes)
        .map_err(|_| anyhow!("CSPRNG failure"))?;
    let verifier = URL_SAFE_NO_PAD.encode(verifier_bytes);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    Ok((verifier, challenge))
}

pub fn random_token_b64(len: usize) -> Result<String> {
    let mut bytes = vec![0u8; len];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| anyhow!("CSPRNG failure"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn aead_encrypt(key_bytes: &[u8; 32], aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>> {
    let unbound = UnboundKey::new(&AES_256_GCM, key_bytes)
        .map_err(|_| anyhow!("AES-256-GCM key init failed"))?;
    let key = LessSafeKey::new(unbound);

    let mut nonce_bytes = [0u8; NONCE_LEN];
    SystemRandom::new()
        .fill(&mut nonce_bytes)
        .map_err(|_| anyhow!("CSPRNG failure"))?;
    let nonce = Nonce::assume_unique_for_key(nonce_bytes);

    let mut in_out = plaintext.to_vec();
    key.seal_in_place_append_tag(nonce, Aad::from(aad), &mut in_out)
        .map_err(|_| anyhow!("AES-256-GCM seal failed"))?;

    let mut out = Vec::with_capacity(NONCE_LEN + in_out.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&in_out);
    Ok(out)
}

fn aead_decrypt(key_bytes: &[u8; 32], aad: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    ensure!(
        data.len() >= NONCE_LEN + AES_256_GCM.tag_len(),
        "ciphertext too short"
    );
    let unbound = UnboundKey::new(&AES_256_GCM, key_bytes)
        .map_err(|_| anyhow!("AES-256-GCM key init failed"))?;
    let key = LessSafeKey::new(unbound);

    let mut nonce_bytes = [0u8; NONCE_LEN];
    nonce_bytes.copy_from_slice(&data[..NONCE_LEN]);
    let nonce = Nonce::assume_unique_for_key(nonce_bytes);

    let mut in_out = data[NONCE_LEN..].to_vec();
    let plain = key
        .open_in_place(nonce, Aad::from(aad), &mut in_out)
        .map_err(|_| anyhow!("AES-256-GCM authentication failed"))?;
    Ok(plain.to_vec())
}

struct Len32;
impl hkdf::KeyType for Len32 {
    fn len(&self) -> usize {
        32
    }
}

fn hkdf_expand_32(prk: &hkdf::Prk, info: &[u8]) -> Result<[u8; 32]> {
    let infos = [info];
    let okm = prk
        .expand(&infos, Len32)
        .map_err(|_| anyhow!("HKDF expand failed"))?;
    let mut out = [0u8; 32];
    okm.fill(&mut out)
        .map_err(|_| anyhow!("HKDF fill failed"))?;
    Ok(out)
}

fn base32_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity((data.len() * 8 + 4) / 5);
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for &byte in data {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            let idx = ((buffer >> bits) & 0x1F) as usize;
            out.push(BASE32_ALPHABET[idx] as char);
        }
    }
    if bits > 0 {
        let idx = ((buffer << (5 - bits)) & 0x1F) as usize;
        out.push(BASE32_ALPHABET[idx] as char);
    }
    out
}

fn base32_decode(input: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 5 / 8);
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for ch in input.bytes() {
        let val = match BASE32_ALPHABET.iter().position(|&b| b == ch) {
            Some(pos) => pos as u32,
            None => bail!("invalid character in recovery key"),
        };
        buffer = (buffer << 5) | val;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((buffer >> bits) & 0xFF) as u8);
        }
    }
    if bits > 0 {
        let mask = (1u32 << bits) - 1;
        ensure!(buffer & mask == 0, "invalid trailing bits in recovery key");
    }
    Ok(out)
}
