use crate::{
    cloud::{
        account::AccountState,
        crypto::{
            generate_pkce, random_token_b64, sign_device_cert, unwrap_amk, verify_device_cert,
            wrap_amk, AccountMasterKey, VaultMetadata, DEFAULT_PBKDF2_ITERATIONS,
        },
    },
    lan::{local_device_name, Store},
};
use anyhow::{anyhow, ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

fn network_err(_err: ureq::Error) -> anyhow::Error {
    anyhow!("Unable to reach the sync server. Please check your internet connection.")
}

fn read_server_error(mut resp: ureq::http::Response<ureq::Body>) -> anyhow::Error {
    let status = resp.status().as_u16();
    if let Ok(text) = resp.body_mut().read_to_string() {
        if let Ok(v) = serde_json::from_str::<Value>(&text) {
            if let Some(msg) = v["error"].as_str().filter(|s| !s.trim().is_empty()) {
                return anyhow!("{}", friendly_server_msg(msg));
            }
        }
    }
    match status {
        401 => anyhow!("Invalid credentials or expired session."),
        404 => anyhow!("Requested item was not found on the server."),
        409 => anyhow!("This email is already registered."),
        429 => anyhow!("Too many requests. Please try again in a moment."),
        503 => anyhow!("This feature is not configured on the server yet."),
        _ => anyhow!("The sync server is temporarily unavailable. Please try again."),
    }
}

fn friendly_server_msg(msg: &str) -> &str {
    match msg {
        "unauthorized" => "Your session has expired. Please sign in again.",
        "unsupported provider" => "This sign-in provider is not supported.",
        "Google OAuth not configured" => "Google sign-in is not enabled on this server.",
        "GitHub OAuth not configured" => "GitHub sign-in is not enabled on this server.",
        "Sign in with Apple not configured" => "Apple sign-in is not enabled on this server.",
        "vault not initialized" => "Sync key is not initialized for this account.",
        "invalid or expired refresh token" => "Your session has expired. Please sign in again.",
        "invalid or expired exchange code" => "Sign-in code expired. Please try again.",
        _ => msg,
    }
}

fn extract_json<T: DeserializeOwned>(mut resp: ureq::http::Response<ureq::Body>) -> Result<T> {
    if !resp.status().is_success() {
        return Err(read_server_error(resp));
    }
    resp.body_mut()
        .read_json()
        .map_err(|_| anyhow!("Unexpected response from the sync server."))
}

fn check_ok(resp: ureq::http::Response<ureq::Body>) -> Result<()> {
    if !resp.status().is_success() {
        return Err(read_server_error(resp));
    }
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuthStartInfo {
    pub authorize_url: String,
    pub state: String,
    pub code_verifier: String,
    pub provider: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RemoteDevice {
    pub device_id: String,
    pub name: String,
    pub platform: String,
    pub cert_der: String,
    pub cert_mac: String,
    pub last_seen_at: u64,
    #[serde(default)]
    pub revoked_at: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SyncDevicesReport {
    pub trusted: Vec<String>,
    pub revoked: Vec<String>,
    pub rejected_invalid_mac: Vec<String>,
    pub total_remote: usize,
}

#[derive(Deserialize)]
struct ExchangeResponse {
    access_token: String,
    refresh_token: String,
    #[serde(default)]
    sync_key_b64: Option<String>,
    user: RemoteUser,
    vault: Option<VaultMetadata>,
}

#[derive(Deserialize)]
struct RemoteUser {
    id: String,
    email: Option<String>,
    display_name: Option<String>,
}

#[derive(Deserialize)]
struct RefreshResponse {
    access_token: String,
    refresh_token: Option<String>,
}

#[derive(Deserialize)]
struct DevicesResponse {
    devices: Vec<RemoteDevice>,
}

pub struct CloudClient {
    agent: ureq::Agent,
    server_url: String,
}

impl CloudClient {
    pub fn new(server_url: &str) -> Self {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(15)))
            .http_status_as_error(false)
            .build();
        Self {
            agent: config.into(),
            server_url: server_url.trim().trim_end_matches('/').to_string(),
        }
    }

    pub fn from_store(store: &Store) -> Result<Self> {
        let state = AccountState::load(store.root_dir())?;
        ensure!(
            !state.server_url.trim().is_empty(),
            "Sync server URL is not configured."
        );
        Ok(Self::new(&state.server_url))
    }

    pub fn build_oauth_start(
        &self,
        provider: &str,
        redirect_uri: &str,
    ) -> Result<AuthStartInfo> {
        ensure!(
            matches!(provider, "google" | "github" | "apple"),
            "unsupported OAuth provider: {provider}"
        );
        let (code_verifier, code_challenge) = generate_pkce()?;
        let state = random_token_b64(24)?;
        let mut url = url::Url::parse(&format!("{}/auth/start", self.server_url))?;
        url.query_pairs_mut()
            .append_pair("provider", provider)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("state", &state)
            .append_pair("code_challenge", &code_challenge)
            .append_pair("code_challenge_method", "S256");
        Ok(AuthStartInfo {
            authorize_url: url.to_string(),
            state,
            code_verifier,
            provider: provider.to_string(),
        })
    }

    pub fn exchange_code(
        &self,
        store: &Store,
        provider: &str,
        exchange_code: &str,
        code_verifier: &str,
    ) -> Result<AccountState> {
        let device_id = store.fingerprint()?;
        let endpoint = format!("{}/auth/exchange", self.server_url);
        let body = json!({
            "code": exchange_code,
            "code_verifier": code_verifier,
            "device_id": device_id,
        });
        let resp = self
            .agent
            .post(&endpoint)
            .send_json(&body)
            .map_err(network_err)?;
        let resp: ExchangeResponse = extract_json(resp)?;

        let mut state = AccountState::load(store.root_dir())?;
        state.server_url = self.server_url.clone();
        state.user_id = Some(resp.user.id);
        state.email = resp.user.email;
        state.display_name = resp.user.display_name;
        state.provider = Some(provider.to_string());
        state.access_token = Some(resp.access_token);
        state.refresh_token = Some(resp.refresh_token);
        state.vault = resp.vault;
        if let Some(sk) = resp.sync_key_b64.as_deref() {
            if let Ok(amk) = AccountMasterKey::from_base64(sk) {
                state.set_amk(&amk);
            }
        }
        state.save(store.root_dir())?;
        if state.is_unlocked() {
            let _ = self.sync_devices(store);
        }
        Ok(state)
    }

    pub fn register_with_password(
        &self,
        store: &Store,
        email: &str,
        password: &str,
    ) -> Result<AccountState> {
        self.password_auth(store, "/auth/register", email, password)
    }

    pub fn login_with_password(
        &self,
        store: &Store,
        email: &str,
        password: &str,
    ) -> Result<AccountState> {
        self.password_auth(store, "/auth/login", email, password)
    }

    fn password_auth(
        &self,
        store: &Store,
        path: &str,
        email: &str,
        password: &str,
    ) -> Result<AccountState> {
        let email = email.trim();
        ensure!(!email.is_empty() && email.contains('@'), "Please enter a valid email address.");
        ensure!(password.len() >= 8, "Password must be at least 8 characters.");
        let device_id = store.fingerprint()?;
        let endpoint = format!("{}{}", self.server_url, path);
        let body = json!({
            "email": email,
            "password": password,
            "device_id": device_id,
        });
        let resp = self
            .agent
            .post(&endpoint)
            .send_json(&body)
            .map_err(network_err)?;
        let resp: ExchangeResponse = extract_json(resp)?;

        let mut state = AccountState::load(store.root_dir())?;
        state.server_url = self.server_url.clone();
        state.user_id = Some(resp.user.id);
        state.email = resp.user.email;
        state.display_name = resp.user.display_name;
        state.provider = Some("password".to_string());
        state.access_token = Some(resp.access_token);
        state.refresh_token = Some(resp.refresh_token);
        state.vault = resp.vault;
        if let Some(sk) = resp.sync_key_b64.as_deref() {
            if let Ok(amk) = AccountMasterKey::from_base64(sk) {
                state.set_amk(&amk);
            }
        }
        state.save(store.root_dir())?;
        if state.is_unlocked() {
            let _ = self.sync_devices(store);
        }
        Ok(state)
    }

    pub fn forgot_password(&self, email: &str) -> Result<()> {
        let email = email.trim();
        ensure!(!email.is_empty() && email.contains('@'), "Please enter a valid email address.");
        let endpoint = format!("{}/auth/forgot-password", self.server_url);
        let resp = self
            .agent
            .post(&endpoint)
            .send_json(&json!({ "email": email }))
            .map_err(network_err)?;
        check_ok(resp)
    }

    pub fn reset_password(&self, email: &str, code: &str, new_password: &str) -> Result<()> {
        let email = email.trim();
        let code = code.trim();
        ensure!(!email.is_empty() && email.contains('@'), "Please enter a valid email address.");
        ensure!(code.len() == 6, "Verification code must be 6 digits.");
        ensure!(new_password.len() >= 8, "New password must be at least 8 characters.");
        let endpoint = format!("{}/auth/reset-password", self.server_url);
        let resp = self
            .agent
            .post(&endpoint)
            .send_json(&json!({
                "email": email,
                "code": code,
                "new_password": new_password,
            }))
            .map_err(network_err)?;
        check_ok(resp)
    }

    pub fn refresh_session(&self, store: &Store) -> Result<AccountState> {
        let mut state = AccountState::load(store.root_dir())?;
        let refresh_token = state
            .refresh_token
            .as_deref()
            .context("You are not signed in.")?;
        let endpoint = format!("{}/auth/refresh", self.server_url);
        let resp = self
            .agent
            .post(&endpoint)
            .send_json(&json!({ "refresh_token": refresh_token }))
            .map_err(network_err)?;
        let resp: RefreshResponse = extract_json(resp)?;
        state.access_token = Some(resp.access_token);
        if let Some(new_rt) = resp.refresh_token {
            state.refresh_token = Some(new_rt);
        }
        state.save(store.root_dir())?;
        Ok(state)
    }

    /// Returns a fresh `AccountState`, automatically refreshing `access_token`
    /// via `refresh_token` if the JWT is expired or expires within 60 seconds.
    pub fn ensure_fresh_token(&self, store: &Store) -> Result<AccountState> {
        let state = AccountState::load(store.root_dir())?;
        let needs_refresh = state
            .access_token
            .as_deref()
            .map(jwt_needs_refresh)
            .unwrap_or(true);
        if needs_refresh && state.refresh_token.is_some() {
            return self.refresh_session(store);
        }
        Ok(state)
    }

    /// Initializes a brand new E2EE Vault on the server and returns `(RecoveryKey, AccountState)`.
    pub fn setup_new_vault(
        &self,
        store: &Store,
        passphrase: Option<&str>,
    ) -> Result<(String, AccountState)> {
        let mut state = AccountState::load(store.root_dir())?;
        let token = state
            .access_token
            .as_deref()
            .context("sign in before setting up E2EE vault")?;
        let amk = AccountMasterKey::generate()?;
        let recovery_key = amk.to_recovery_key();
        let vault = match passphrase.map(str::trim).filter(|p| !p.is_empty()) {
            Some(pass) => wrap_amk(&amk, pass, DEFAULT_PBKDF2_ITERATIONS)?,
            None => {
                let subkeys = amk.derive_subkeys()?;
                VaultMetadata {
                    version: 1,
                    key_check_hash: subkeys.key_check_hash.clone(),
                    wrapped_amk: None,
                    kdf_salt: None,
                    kdf_iterations: None,
                }
            }
        };

        let endpoint = format!("{}/api/vault", self.server_url);
        let resp = self
            .agent
            .put(&endpoint)
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(&vault)
            .map_err(network_err)?;
        check_ok(resp)?;

        state.set_amk(&amk);
        state.vault = Some(vault);
        state.save(store.root_dir())?;
        Ok((recovery_key, state))
    }

    /// Unlocks an existing E2EE Vault using either a Sync Passphrase or a Recovery Key.
    pub fn unlock_vault(
        &self,
        store: &Store,
        passphrase: Option<&str>,
        recovery_key: Option<&str>,
    ) -> Result<AccountState> {
        let mut state = AccountState::load(store.root_dir())?;
        let token = state
            .access_token
            .as_deref()
            .context("sign in before unlocking E2EE vault")?;

        // Always fetch latest vault metadata from server if not cached.
        let vault = match state.vault.clone() {
            Some(v) => v,
            None => {
                let endpoint = format!("{}/api/vault", self.server_url);
                let resp = self
                    .agent
                    .get(&endpoint)
                    .header("Authorization", &format!("Bearer {token}"))
                    .call()
                    .map_err(network_err)?;
                let fetched: VaultMetadata = extract_json(resp)?;
                fetched
            }
        };

        let amk = if let Some(rk) = recovery_key.map(str::trim).filter(|s| !s.is_empty()) {
            let parsed = AccountMasterKey::from_recovery_key(rk)?;
            let subkeys = parsed.derive_subkeys()?;
            ensure!(
                subkeys.key_check_hash == vault.key_check_hash,
                "recovery key does not match this account"
            );
            parsed
        } else if let Some(pass) = passphrase.map(str::trim).filter(|s| !s.is_empty()) {
            unwrap_amk(&vault, pass)?
        } else {
            return Err(anyhow!("provide either a recovery key or sync passphrase"));
        };

        state.set_amk(&amk);
        state.vault = Some(vault);
        state.save(store.root_dir())?;
        Ok(state)
    }

    /// Registers this device's TLS certificate (signed with HMAC-SHA256 using `device_auth_key`),
    /// fetches all account devices, verifies their MACs, and auto-trusts / revokes peers.
    pub fn sync_devices(&self, store: &Store) -> Result<SyncDevicesReport> {
        let mut state = self.ensure_fresh_token(store)?;
        let token = state
            .access_token
            .as_deref()
            .context("sign in before syncing devices")?
            .to_string();
        let amk = state
            .amk()
            .context("unlock E2EE vault before syncing devices")?;
        let subkeys = amk.derive_subkeys()?;

        let self_id = store.fingerprint()?;
        let self_cert = store.certificate_der()?;
        let self_mac = sign_device_cert(&subkeys.device_auth_key, &self_id, &self_cert);
        let register_body = json!({
            "device_id": self_id,
            "name": local_device_name(),
            "platform": current_platform(),
            "cert_der": URL_SAFE_NO_PAD.encode(&self_cert),
            "cert_mac": self_mac,
        });

        let register_url = format!("{}/api/devices/register", self.server_url);
        let resp = self
            .agent
            .post(&register_url)
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(&register_body)
            .map_err(network_err)?;
        let resp: DevicesResponse = extract_json(resp)?;

        let mut report = SyncDevicesReport {
            total_remote: resp.devices.len(),
            ..Default::default()
        };

        let mut active_remote_ids = std::collections::BTreeSet::new();
        for dev in resp.devices {
            if dev.device_id == self_id {
                continue;
            }
            if dev.revoked_at.is_some() {
                if store.revoke(&dev.device_id).is_ok() {
                    report.revoked.push(dev.device_id.clone());
                }
                continue;
            }
            let Ok(cert_bytes) = URL_SAFE_NO_PAD.decode(dev.cert_der.trim()) else {
                report.rejected_invalid_mac.push(dev.device_id);
                continue;
            };
            if verify_device_cert(
                &subkeys.device_auth_key,
                &dev.device_id,
                &cert_bytes,
                &dev.cert_mac,
            )
            .is_err()
            {
                report.rejected_invalid_mac.push(dev.device_id);
                continue;
            }
            if store.trust_der(&cert_bytes).is_ok() {
                let _ = store.set_peer_name(&dev.device_id, &dev.name);
                active_remote_ids.insert(dev.device_id.clone());
                report.trusted.push(dev.device_id);
            }
        }

        // Revoke previously account-synced devices that disappeared from the account.
        for old_id in state.account_devices.difference(&active_remote_ids) {
            if store.revoke(old_id).is_ok() {
                report.revoked.push(old_id.clone());
            }
        }
        state.account_devices = active_remote_ids;
        state.save(store.root_dir())?;
        Ok(report)
    }

    pub fn revoke_remote_device(&self, store: &Store, device_id: &str) -> Result<()> {
        let mut state = self.ensure_fresh_token(store)?;
        let token = state
            .access_token
            .as_deref()
            .context("not signed in")?;
        let endpoint = format!("{}/api/devices/{device_id}", self.server_url);
        let resp = self
            .agent
            .delete(&endpoint)
            .header("Authorization", &format!("Bearer {token}"))
            .call()
            .map_err(network_err)?;
        check_ok(resp)?;
        state.account_devices.remove(device_id);
        state.save(store.root_dir())?;
        let _ = store.revoke(device_id);
        Ok(())
    }

    pub fn logout(&self, store: &Store) -> Result<()> {
        let mut state = AccountState::load(store.root_dir())?;
        if let Some(refresh_token) = state.refresh_token.as_deref() {
            let endpoint = format!("{}/auth/logout", self.server_url);
            let _ = self
                .agent
                .post(&endpoint)
                .send_json(&json!({ "refresh_token": refresh_token }));
        }
        state.clear_session();
        state.save(store.root_dir())?;
        Ok(())
    }

    /// Permanently deletes the account on the server (App Store Guideline 5.1.1(v) & Google Play requirement)
    /// and clears all local session credentials.
    pub fn delete_account(&self, store: &Store) -> Result<()> {
        let mut state = self.ensure_fresh_token(store)?;
        let token = state
            .access_token
            .as_deref()
            .context("sign in before deleting account")?;
        let endpoint = format!("{}/api/account", self.server_url);
        let resp = self
            .agent
            .delete(&endpoint)
            .header("Authorization", &format!("Bearer {token}"))
            .call()
            .map_err(network_err)?;
        check_ok(resp)?;

        for dev_id in &state.account_devices {
            let _ = store.revoke(dev_id);
        }
        state.clear_session();
        state.save(store.root_dir())?;
        Ok(())
    }
}

pub fn jwt_needs_refresh(token: &str) -> bool {
    let Some(payload_b64) = token.split('.').nth(1) else {
        return true;
    };
    let Ok(bytes) = URL_SAFE_NO_PAD.decode(payload_b64) else {
        return true;
    };
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return true;
    };
    let Some(exp) = val.get("exp").and_then(|v| v.as_u64()) else {
        return false;
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    now + 60 >= exp
}

fn current_platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "ios") {
        "ios"
    } else if cfg!(target_os = "android") {
        "android"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "linux"
    }
}
