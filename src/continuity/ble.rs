use anyhow::{anyhow, ensure, Result};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_128_GCM, AES_256_GCM};
use sha2::{Digest, Sha256};

/// Apple Bluetooth SIG Company Identifier (little-endian in BLE AD).
pub const APPLE_COMPANY_ID: u16 = 0x004C;

/// Apple Continuity Message TLV type for Handoff & Universal Clipboard.
pub const TLV_HANDOFF: u8 = 0x0C;

/// Clipboard status flag bit in Handoff version/flags byte.
pub const FLAG_CLIPBOARD_AVAILABLE: u8 = 0x08;

/// Standard Handoff activity type for Safari web browsing.
pub const ACTIVITY_BROWSING_WEB: &str = "NSUserActivityTypeBrowsingWeb";

/// Plaintext 10-byte payload inside an Apple Continuity BLE Type `0x0C` advertisement:
/// - `version`: 1 byte (typically `0x01`)
/// - `activity_hash`: 7-byte truncated SHA-256 of the activity type
/// - `flags`: 2 bytes (clipboard / handoff capability flags)
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoffPlaintext {
    pub version: u8,
    pub activity_hash: [u8; 7],
    pub flags: [u8; 2],
}

impl HandoffPlaintext {
    pub fn for_activity(activity_type: &str, flags: [u8; 2]) -> Self {
        Self {
            version: 0x01,
            activity_hash: compute_activity_hash(activity_type),
            flags,
        }
    }

    pub fn to_bytes(&self) -> [u8; 10] {
        let mut out = [0u8; 10];
        out[0] = self.version;
        out[1..8].copy_from_slice(&self.activity_hash);
        out[8..10].copy_from_slice(&self.flags);
        out
    }

    pub fn from_bytes(bytes: &[u8; 10]) -> Self {
        let mut activity_hash = [0u8; 7];
        activity_hash.copy_from_slice(&bytes[1..8]);
        Self {
            version: bytes[0],
            activity_hash,
            flags: [bytes[8], bytes[9]],
        }
    }
}

/// Computes the 7-byte truncated SHA-256 activity hash used in Continuity BLE `0x0C` payloads.
pub fn compute_activity_hash(activity_type: &str) -> [u8; 7] {
    let digest = Sha256::digest(activity_type.as_bytes());
    let mut out = [0u8; 7];
    out.copy_from_slice(&digest[..7]);
    out
}

/// Decoded representation of an Apple Continuity BLE Type `0x0C` (Handoff / Universal Clipboard) TLV.
///
/// Wire layout inside Apple Manufacturer Specific Data (after `0x4C 0x00`):
/// - `type`: `0x0C` (1 byte)
/// - `length`: `14` (1 byte; payload length)
/// - `clipboard_status`: flags byte (1 byte; e.g., `0x08` when Universal Clipboard is available)
/// - `iv`: 2-byte little-endian incrementing initialization vector
/// - `auth_tag`: 1-byte truncated AES-GCM authentication tag
/// - `encrypted_payload`: 10-byte encrypted activity hash / clipboard state
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoffAdvertisement {
    pub clipboard_status: u8,
    pub iv: u16,
    pub auth_tag: u8,
    pub encrypted_payload: [u8; 10],
}

impl HandoffAdvertisement {
    pub const PAYLOAD_LEN: usize = 14;

    pub fn has_clipboard(&self) -> bool {
        (self.clipboard_status & FLAG_CLIPBOARD_AVAILABLE) != 0
    }

    /// Encrypts a 10-byte Handoff plaintext into a BLE `0x0C` advertisement using AES-128-GCM
    /// (16-byte key) or AES-256-GCM (32-byte key).
    pub fn encrypt(
        key_bytes: &[u8],
        clipboard_status: u8,
        iv: u16,
        plaintext: &HandoffPlaintext,
    ) -> Result<Self> {
        let key = make_ble_key(key_bytes)?;
        let nonce = expand_iv_nonce(iv);
        let mut buf = plaintext.to_bytes().to_vec();
        let tag = key
            .seal_in_place_separate_tag(nonce, Aad::from([clipboard_status]), &mut buf)
            .map_err(|_| anyhow!("BLE 0x0C AES-GCM encryption failed"))?;
        let mut encrypted_payload = [0u8; 10];
        encrypted_payload.copy_from_slice(&buf);
        Ok(Self {
            clipboard_status,
            iv,
            auth_tag: tag.as_ref()[0],
            encrypted_payload,
        })
    }

    /// Decrypts the 10-byte encrypted payload using AES-GCM (CTR stream + 1-byte tag check).
    pub fn decrypt(&self, key_bytes: &[u8]) -> Result<HandoffPlaintext> {
        let key = make_ble_key(key_bytes)?;
        let nonce = expand_iv_nonce(self.iv);
        // Derive the exact keystream by encrypting 10 zero bytes with the same (key, nonce, AAD),
        // XOR to recover plaintext, then re-encrypt plaintext to verify the truncated 1-byte GCM tag.
        let mut keystream = vec![0u8; 10];
        let _ = key
            .seal_in_place_separate_tag(nonce, Aad::from([self.clipboard_status]), &mut keystream)
            .map_err(|_| anyhow!("BLE 0x0C keystream generation failed"))?;
        let mut plain = [0u8; 10];
        for i in 0..10 {
            plain[i] = self.encrypted_payload[i] ^ keystream[i];
        }
        let mut verify_buf = plain.to_vec();
        let tag = key
            .seal_in_place_separate_tag(
                expand_iv_nonce(self.iv),
                Aad::from([self.clipboard_status]),
                &mut verify_buf,
            )
            .map_err(|_| anyhow!("BLE 0x0C tag verification failed"))?;
        ensure!(
            tag.as_ref()[0] == self.auth_tag,
            "BLE 0x0C truncated auth tag mismatch"
        );
        Ok(HandoffPlaintext::from_bytes(&plain))
    }

    /// Encodes as full Apple Manufacturer Specific Data (`[0x4C, 0x00, 0x0C, 0x0E, ...]`).
    pub fn to_manufacturer_data(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(2 + 2 + Self::PAYLOAD_LEN);
        out.extend_from_slice(&APPLE_COMPANY_ID.to_le_bytes());
        out.push(TLV_HANDOFF);
        out.push(Self::PAYLOAD_LEN as u8);
        out.push(self.clipboard_status);
        out.extend_from_slice(&self.iv.to_le_bytes());
        out.push(self.auth_tag);
        out.extend_from_slice(&self.encrypted_payload);
        out
    }

    /// Encodes just the TLV portion (`[0x0C, 0x0E, ...]`) without the 2-byte Company ID,
    /// which is what WinRT `BluetoothLEManufacturerData(0x004C, data)` expects.
    pub fn to_tlv_payload(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(2 + Self::PAYLOAD_LEN);
        out.push(TLV_HANDOFF);
        out.push(Self::PAYLOAD_LEN as u8);
        out.push(self.clipboard_status);
        out.extend_from_slice(&self.iv.to_le_bytes());
        out.push(self.auth_tag);
        out.extend_from_slice(&self.encrypted_payload);
        out
    }

    /// Parses Apple Manufacturer Specific Data and extracts the first Type `0x0C` Handoff TLV, if present.
    pub fn from_manufacturer_data(bytes: &[u8]) -> Result<Option<Self>> {
        ensure!(bytes.len() >= 2, "manufacturer data too short");
        let company = u16::from_le_bytes([bytes[0], bytes[1]]);
        if company != APPLE_COMPANY_ID {
            return Ok(None);
        }
        Self::from_tlv_stream(&bytes[2..])
    }

    /// Parses a raw Apple TLV stream (without the leading `0x4C 0x00` Company ID).
    pub fn from_tlv_stream(bytes: &[u8]) -> Result<Option<Self>> {
        let mut offset = 0;
        while offset + 2 <= bytes.len() {
            let tlv_type = bytes[offset];
            let tlv_len = bytes[offset + 1] as usize;
            offset += 2;
            ensure!(offset + tlv_len <= bytes.len(), "truncated Continuity TLV");
            let value = &bytes[offset..offset + tlv_len];
            offset += tlv_len;

            if tlv_type == TLV_HANDOFF {
                ensure!(
                    value.len() == Self::PAYLOAD_LEN,
                    "invalid Handoff TLV length: expected {}, got {}",
                    Self::PAYLOAD_LEN,
                    value.len()
                );
                let mut encrypted_payload = [0u8; 10];
                encrypted_payload.copy_from_slice(&value[4..14]);
                return Ok(Some(Self {
                    clipboard_status: value[0],
                    iv: u16::from_le_bytes([value[1], value[2]]),
                    auth_tag: value[3],
                    encrypted_payload,
                }));
            }
        }
        Ok(None)
    }
}

fn make_ble_key(key_bytes: &[u8]) -> Result<LessSafeKey> {
    let algo = match key_bytes.len() {
        16 => &AES_128_GCM,
        32 => &AES_256_GCM,
        len => anyhow::bail!("BLE handoff key must be 16 or 32 bytes, got {len}"),
    };
    let unbound = UnboundKey::new(algo, key_bytes).map_err(|_| anyhow!("invalid AES key"))?;
    Ok(LessSafeKey::new(unbound))
}

fn expand_iv_nonce(iv: u16) -> Nonce {
    let mut nonce = [0u8; 12];
    let le = iv.to_le_bytes();
    nonce[0] = le[0];
    nonce[1] = le[1];
    Nonce::assume_unique_for_key(nonce)
}
