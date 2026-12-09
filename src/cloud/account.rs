use crate::cloud::crypto::{AccountMasterKey, VaultMetadata};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::{self, OpenOptions},
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

static RUNTIME_AMK: OnceLock<Mutex<Option<AccountMasterKey>>> = OnceLock::new();

fn runtime_amk_slot() -> &'static Mutex<Option<AccountMasterKey>> {
    RUNTIME_AMK.get_or_init(|| Mutex::new(None))
}

pub fn set_runtime_amk(amk: AccountMasterKey) {
    *runtime_amk_slot().lock().unwrap() = Some(amk);
}

pub fn clear_runtime_amk() {
    *runtime_amk_slot().lock().unwrap() = None;
}

pub fn runtime_amk() -> Option<AccountMasterKey> {
    runtime_amk_slot().lock().unwrap().clone()
}

pub fn default_sync_server_url() -> String {
    resolve_sync_server_url(None)
}

fn read_dotenv_var(path: &Path, key: &str) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let cleaned = trimmed.strip_prefix("export ").unwrap_or(trimmed).trim();
        let Some((k, v)) = cleaned.split_once('=') else {
            continue;
        };
        if k.trim() != key {
            continue;
        }
        let val = v.trim();
        let unquoted = val
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| val.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
            .unwrap_or(val)
            .trim();
        if !unquoted.is_empty() {
            return Some(unquoted.trim_end_matches('/').to_string());
        }
    }
    None
}

pub fn resolve_sync_server_url(store_root: Option<&Path>) -> String {
    if let Ok(val) = std::env::var("ICOPY_SYNC_SERVER") {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return trimmed.trim_end_matches('/').to_string();
        }
    }
    if let Some(root) = store_root {
        if let Some(val) = read_dotenv_var(&root.join(".env"), "ICOPY_SYNC_SERVER") {
            return val;
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        if let Some(val) = read_dotenv_var(&cwd.join(".env"), "ICOPY_SYNC_SERVER") {
            return val;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if let Some(val) = read_dotenv_var(&dir.join(".env"), "ICOPY_SYNC_SERVER") {
                return val;
            }
        }
    }
    option_env!("ICOPY_SYNC_SERVER")
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_default()
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SyncMode {
    #[default]
    Auto,
    LanOnly,
    CloudOnly,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AccountState {
    pub server_url: String,
    pub sync_mode: SyncMode,
    pub user_id: Option<String>,
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub provider: Option<String>,
    pub access_token: Option<String>,
    pub refresh_token: Option<String>,
    /// Base64 URL-safe AMK when unlocked locally (omitted on disk if `biometric_unlock_enabled`).
    pub amk_b64: Option<String>,
    #[serde(default)]
    pub biometric_unlock_enabled: bool,
    #[serde(default)]
    pub require_biometric_for_history: bool,
    pub vault: Option<VaultMetadata>,
    #[serde(default)]
    pub account_devices: BTreeSet<String>,
}

impl Default for AccountState {
    fn default() -> Self {
        Self {
            server_url: default_sync_server_url(),
            sync_mode: SyncMode::Auto,
            user_id: None,
            email: None,
            display_name: None,
            provider: None,
            access_token: None,
            refresh_token: None,
            amk_b64: None,
            biometric_unlock_enabled: false,
            require_biometric_for_history: false,
            vault: None,
            account_devices: BTreeSet::new(),
        }
    }
}

impl AccountState {
    pub fn path(root: &Path) -> PathBuf {
        root.join("account.json")
    }

    pub fn load(root: &Path) -> Result<Self> {
        let path = Self::path(root);
        let mut state: Self = match fs::read_to_string(&path) {
            Ok(raw) => serde_json::from_str(&raw)?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(err) => return Err(err.into()),
        };
        if state.server_url.trim().is_empty() {
            state.server_url = resolve_sync_server_url(Some(root));
        }
        Ok(state)
    }

    pub fn is_cloud_configured(&self) -> bool {
        !self.server_url.trim().is_empty()
    }

    pub fn save(&self, root: &Path) -> Result<()> {
        let path = Self::path(root);
        let tmp = root.join(format!("account-{}.tmp", uuid::Uuid::new_v4()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut to_persist = self.clone();
        if to_persist.biometric_unlock_enabled {
            // Never write plaintext AMK to disk when protected by Face ID / Touch ID / Android Keystore.
            to_persist.amk_b64 = None;
        }
        let result = (|| -> Result<()> {
            let mut writer = BufWriter::new(options.open(&tmp)?);
            serde_json::to_writer_pretty(&mut writer, &to_persist)?;
            writer.flush()?;
            writer.get_ref().sync_all()?;
            fs::rename(&tmp, &path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result
    }

    pub fn is_signed_in(&self) -> bool {
        self.user_id.is_some() && self.access_token.is_some()
    }

    pub fn is_unlocked(&self) -> bool {
        self.amk().is_some()
    }

    pub fn amk(&self) -> Option<AccountMasterKey> {
        if let Some(in_ram) = runtime_amk() {
            return Some(in_ram);
        }
        self.amk_b64
            .as_deref()
            .and_then(|s| AccountMasterKey::from_base64(s).ok())
    }

    pub fn set_amk(&mut self, amk: &AccountMasterKey) {
        set_runtime_amk(amk.clone());
        if self.biometric_unlock_enabled {
            self.amk_b64 = None;
        } else {
            self.amk_b64 = Some(amk.to_base64());
        }
    }

    pub fn unlock_with_hardware_amk(&mut self, amk_b64: &str) -> Result<()> {
        let amk = AccountMasterKey::from_base64(amk_b64)?;
        if let Some(vault) = &self.vault {
            let subkeys = amk.derive_subkeys()?;
            ensure!(
                subkeys.key_check_hash == vault.key_check_hash,
                "biometric key does not match account vault"
            );
        }
        self.biometric_unlock_enabled = true;
        self.set_amk(&amk);
        Ok(())
    }

    pub fn set_server_url(&mut self, url: &str) -> Result<()> {
        let parsed = url::Url::parse(url.trim())?;
        ensure!(
            matches!(parsed.scheme(), "https" | "http"),
            "server URL must use https:// or http://"
        );
        self.server_url = url.trim().trim_end_matches('/').to_string();
        Ok(())
    }

    pub fn clear_session(&mut self) {
        clear_runtime_amk();
        self.user_id = None;
        self.email = None;
        self.display_name = None;
        self.provider = None;
        self.access_token = None;
        self.refresh_token = None;
        self.amk_b64 = None;
        self.biometric_unlock_enabled = false;
        self.require_biometric_for_history = false;
        self.vault = None;
        self.account_devices.clear();
    }
}
