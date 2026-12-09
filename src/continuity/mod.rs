pub mod ble;
pub mod opack;
pub mod rapport;
pub mod rpc;
pub mod session;
#[cfg(windows)]
pub mod windows_ble;

use anyhow::{anyhow, ensure, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContinuityState {
    Unavailable,
    DiscoveryOnly,
    Ready,
}

impl ContinuityState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::DiscoveryOnly => "discovery_only (run `icopy continuity keygen` or `import-keys`)",
            Self::Ready => "ready (BLE 0x0C AES-GCM + Rapport Pair-Verify)",
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct ContinuityKeyStore {
    pub ble_irk: Option<String>,
    pub handoff_key: Option<String>,
    pub rapport_id: Option<String>,
    pub ed25519_pkcs8_b64: Option<String>,
}

impl ContinuityKeyStore {
    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir.join("continuity_keys.json")
    }

    pub fn load(data_dir: &Path) -> Result<Self> {
        let path = Self::path(data_dir);
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)?;
        Ok(serde_json::from_str(&raw)?)
    }

    pub fn save(&self, data_dir: &Path) -> Result<()> {
        fs::create_dir_all(data_dir)?;
        let path = Self::path(data_dir);
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(path)?;
        file.write_all(serde_json::to_string_pretty(self)?.as_bytes())?;
        Ok(())
    }

    pub fn has_keys(&self) -> bool {
        self.ble_irk.is_some() && self.handoff_key.is_some()
    }

    pub fn handoff_key_bytes(&self) -> Result<Vec<u8>> {
        let hex = self
            .handoff_key
            .as_deref()
            .ok_or_else(|| anyhow!("continuity handoff_key is not configured"))?;
        let bytes = decode_hex(hex)?;
        ensure!(
            bytes.len() == 16 || bytes.len() == 32,
            "handoff_key must be 16 or 32 bytes (32 or 64 hex chars)"
        );
        Ok(bytes)
    }

    pub fn rapport_identity(&self) -> Result<session::RapportIdentity> {
        let id = self
            .rapport_id
            .clone()
            .ok_or_else(|| anyhow!("rapport_id not configured"))?;
        let b64 = self
            .ed25519_pkcs8_b64
            .as_deref()
            .ok_or_else(|| anyhow!("ed25519 identity not configured"))?;
        let pkcs8 = STANDARD.decode(b64)?;
        session::RapportIdentity::from_pkcs8(id, pkcs8)
    }

    /// Generates a fresh local Ed25519 Rapport identity + random 16-byte IRK + 32-byte BLE key.
    pub fn generate_local(data_dir: &Path) -> Result<Self> {
        let rng = SystemRandom::new();
        let mut irk = [0u8; 16];
        let mut handoff_key = [0u8; 32];
        rng.fill(&mut irk).map_err(|_| anyhow!("RNG failed"))?;
        rng.fill(&mut handoff_key)
            .map_err(|_| anyhow!("RNG failed"))?;
        let rapport_id = Uuid::new_v4().to_string().to_uppercase();
        let identity = session::RapportIdentity::generate(rapport_id.clone())?;
        let store = Self {
            ble_irk: Some(encode_hex(&irk)),
            handoff_key: Some(encode_hex(&handoff_key)),
            rapport_id: Some(rapport_id),
            ed25519_pkcs8_b64: Some(STANDARD.encode(identity.pkcs8_bytes())),
        };
        store.save(data_dir)?;
        Ok(store)
    }

    /// Imports externally provisioned Apple Continuity keys (BLE IRK + Handoff AES key).
    pub fn import_keys(
        data_dir: &Path,
        ble_irk_hex: &str,
        handoff_key_hex: &str,
        rapport_id: Option<&str>,
    ) -> Result<Self> {
        let irk_bytes = decode_hex(ble_irk_hex)?;
        ensure!(irk_bytes.len() == 16, "BLE IRK must be 16 bytes (32 hex chars)");
        let key_bytes = decode_hex(handoff_key_hex)?;
        ensure!(
            key_bytes.len() == 16 || key_bytes.len() == 32,
            "Handoff key must be 16 or 32 bytes (32 or 64 hex chars)"
        );
        let mut store = Self::load(data_dir).unwrap_or_default();
        store.ble_irk = Some(encode_hex(&irk_bytes));
        store.handoff_key = Some(encode_hex(&key_bytes));
        if let Some(id) = rapport_id {
            store.rapport_id = Some(id.to_string());
        } else if store.rapport_id.is_none() {
            store.rapport_id = Some(Uuid::new_v4().to_string().to_uppercase());
        }
        if store.ed25519_pkcs8_b64.is_none() {
            let id = store.rapport_id.clone().unwrap();
            let identity = session::RapportIdentity::generate(id)?;
            store.ed25519_pkcs8_b64 = Some(STANDARD.encode(identity.pkcs8_bytes()));
        }
        store.save(data_dir)?;
        Ok(store)
    }
}

pub fn status(data_dir: &Path) -> (ContinuityState, &'static str, PathBuf) {
    let keystore_path = ContinuityKeyStore::path(data_dir);
    let keys = ContinuityKeyStore::load(data_dir).unwrap_or_default();
    let bridge = if cfg!(windows) {
        "Windows Direct Continuity (WinRT BLE 0x0C + Rapport Pair-Verify)"
    } else if cfg!(target_os = "macos") {
        "macOS Native Continuity Bridge + Direct Continuity (Rapport/BLE codec)"
    } else {
        "Linux LAN peer + Direct Continuity (Rapport/BLE codec)"
    };
    let state = if keys.has_keys() {
        ContinuityState::Ready
    } else {
        ContinuityState::DiscoveryOnly
    };
    (state, bridge, keystore_path)
}

/// Builds an encrypted BLE `0x0C` Handoff advertisement and (on Windows) broadcasts it via WinRT BLE.
/// Automatically generates local Continuity keys on first use if none exist yet.
pub fn advertise_ble_handoff(
    data_dir: &Path,
    clipboard_available: bool,
    iv: u16,
    duration: Duration,
) -> Result<(ble::HandoffAdvertisement, bool)> {
    let mut keys = ContinuityKeyStore::load(data_dir).unwrap_or_default();
    if !keys.has_keys() {
        keys = ContinuityKeyStore::generate_local(data_dir)?;
    }
    let key_bytes = keys.handoff_key_bytes()?;
    let effective_iv = if iv == 0 {
        let mut buf = [0u8; 2];
        let _ = SystemRandom::new().fill(&mut buf);
        u16::from_be_bytes(buf).max(1)
    } else {
        iv
    };
    let status = if clipboard_available {
        ble::FLAG_CLIPBOARD_AVAILABLE | 0x01
    } else {
        0x01
    };
    let plaintext = ble::HandoffPlaintext::for_activity(ble::ACTIVITY_BROWSING_WEB, [0x00, 0x01]);
    let adv = ble::HandoffAdvertisement::encrypt(&key_bytes, status, effective_iv, &plaintext)?;
    #[cfg(windows)]
    {
        let broadcasted = windows_ble::publish_handoff(&adv, duration)?;
        return Ok((adv, broadcasted));
    }
    #[cfg(not(windows))]
    {
        let _ = duration;
        Ok((adv, false))
    }
}

pub fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub fn decode_hex(hex: &str) -> Result<Vec<u8>> {
    let trimmed: String = hex.chars().filter(|c| !c.is_whitespace() && *c != ':').collect();
    ensure!(trimmed.len() % 2 == 0, "hex string must have even length");
    let mut out = Vec::with_capacity(trimmed.len() / 2);
    for pair in trimmed.as_bytes().chunks_exact(2) {
        let s = std::str::from_utf8(pair)?;
        out.push(u8::from_str_radix(s, 16)?);
    }
    Ok(out)
}
