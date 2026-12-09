use crate::web_share::render_qr_svg;
use anyhow::Result;
use serde::Serialize;
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Debug, Default, Serialize)]
pub struct DirectWifiStatus {
    pub active: bool,
    pub platform: String,
    pub ssid: String,
    pub password: String,
    pub qr_svg: String,
    pub awdl_supported: bool,
}

#[derive(Default)]
struct DirectWifiState {
    status: DirectWifiStatus,
    #[cfg(windows)]
    child: Option<std::process::Child>,
}

fn state() -> &'static Mutex<DirectWifiState> {
    static STATE: OnceLock<Mutex<DirectWifiState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(DirectWifiState {
            status: DirectWifiStatus {
                active: false,
                platform: std::env::consts::OS.to_string(),
                ssid: String::new(),
                password: String::new(),
                qr_svg: String::new(),
                awdl_supported: cfg!(target_os = "macos"),
            },
            #[cfg(windows)]
            child: None,
        })
    })
}

fn escape_wifi_qr(val: &str) -> String {
    let mut out = String::with_capacity(val.len());
    for ch in val.chars() {
        if matches!(ch, '\\' | ';' | ',' | ':' | '"') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

pub fn wifi_qr_payload(ssid: &str, password: &str) -> String {
    if password.is_empty() {
        format!("WIFI:T:nopass;S:{};;", escape_wifi_qr(ssid))
    } else {
        format!(
            "WIFI:T:WPA;S:{};P:{};;",
            escape_wifi_qr(ssid),
            escape_wifi_qr(password)
        )
    }
}

#[cfg(windows)]
fn start_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

pub fn status() -> DirectWifiStatus {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut guard = state().lock().unwrap();
    #[cfg(windows)]
    {
        if let Some(child) = guard.child.as_mut() {
            if let Ok(Some(_)) = child.try_wait() {
                guard.child = None;
                guard.status.active = false;
            }
        }
    }
    guard.status.clone()
}

pub fn stop() -> DirectWifiStatus {
    let mut guard = state().lock().unwrap();
    #[cfg(windows)]
    {
        if let Some(mut child) = guard.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    guard.status.active = false;
    guard.status.ssid.clear();
    guard.status.password.clear();
    guard.status.qr_svg.clear();
    guard.status.clone()
}

#[cfg(windows)]
pub fn start(custom_ssid: Option<&str>, custom_pass: Option<&str>) -> Result<DirectWifiStatus> {
    use std::io::{BufRead, BufReader};
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    // Serialize concurrent clicks so repeated taps never kill & regenerate the password.
    let _start_guard = start_lock().lock().unwrap();

    // If already running and caller did not request custom credentials, reuse existing SoftAP.
    if custom_ssid.map(str::trim).filter(|s| !s.is_empty()).is_none()
        && custom_pass.map(str::trim).filter(|s| !s.is_empty()).is_none()
    {
        let existing = status();
        if existing.active && !existing.ssid.is_empty() {
            return Ok(existing);
        }
    }

    let _ = stop();

    let suffix = &uuid::Uuid::new_v4().simple().to_string()[..4].to_uppercase();
    let ssid = custom_ssid
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("DIRECT-ICOPY-{suffix}"));
    let pass = custom_pass
        .map(str::trim)
        .filter(|s| s.len() >= 8)
        .map(str::to_string)
        .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string()[..10].to_string());

    // WinRT WiFiDirectAdvertisementPublisher (Autonomous GO + Legacy SoftAP):
    // works WITHOUT Admin UAC and WITHOUT Internet.
    let ps_script = format!(
        r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$null = [Windows.Devices.WiFiDirect.WiFiDirectAdvertisementPublisher, Windows.Devices.WiFiDirect, ContentType=WindowsRuntime]
$pub = New-Object Windows.Devices.WiFiDirect.WiFiDirectAdvertisementPublisher
$adv = $pub.Advertisement
$adv.IsAutonomousGroupOwnerEnabled = $true
$adv.ListenStateDiscoverability = [Windows.Devices.WiFiDirect.WiFiDirectAdvertisementListenStateDiscoverability]::Normal
$legacy = $adv.LegacySettings
$legacy.IsEnabled = $true
$legacy.Ssid = '{ssid}'
$cred = New-Object Windows.Security.Credentials.PasswordCredential
$cred.Password = '{pass}'
$legacy.Passphrase = $cred
$pub.Start()
Start-Sleep -Milliseconds 600
Write-Output ("READY|" + $legacy.Ssid + "|" + $legacy.Passphrase.Password)
[Console]::Out.Flush()
while ($true) {{ Start-Sleep -Seconds 5 }}
"#,
        ssid = ssid.replace('\'', "''"),
        pass = pass.replace('\'', "''"),
    );

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut child = Command::new("powershell.exe")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps_script])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow::anyhow!("failed to capture Wi-Fi Direct output"))?;
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let n = reader.read_line(&mut line)?;
    if n == 0 || !line.trim().starts_with("READY|") {
        let _ = child.kill();
        anyhow::bail!("Could not start Windows Wi-Fi Direct SoftAP (make sure Wi-Fi is enabled)");
    }
    let parts: Vec<&str> = line.trim().splitn(3, '|').collect();
    let real_ssid = parts.get(1).copied().unwrap_or(&ssid).to_string();
    let real_pass = parts.get(2).copied().unwrap_or(&pass).to_string();
    let qr_svg = render_qr_svg(&wifi_qr_payload(&real_ssid, &real_pass));

    let mut guard = state().lock().unwrap();
    guard.child = Some(child);
    guard.status = DirectWifiStatus {
        active: true,
        platform: "windows".to_string(),
        ssid: real_ssid,
        password: real_pass,
        qr_svg,
        awdl_supported: false,
    };
    Ok(guard.status.clone())
}

#[cfg(not(windows))]
pub fn start(custom_ssid: Option<&str>, custom_pass: Option<&str>) -> Result<DirectWifiStatus> {
    let ssid = custom_ssid.map(str::trim).unwrap_or("").to_string();
    let password = custom_pass.map(str::trim).unwrap_or("").to_string();

    #[cfg(target_os = "macos")]
    if ssid.is_empty() {
        let _ = std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.Sharing-Settings.extension")
            .spawn();
    }

    let qr_svg = if !ssid.is_empty() {
        render_qr_svg(&wifi_qr_payload(&ssid, &password))
    } else {
        String::new()
    };

    let mut guard = state().lock().unwrap();
    guard.status = DirectWifiStatus {
        active: !ssid.is_empty(),
        platform: std::env::consts::OS.to_string(),
        ssid,
        password,
        qr_svg,
        awdl_supported: cfg!(target_os = "macos"),
    };
    Ok(guard.status.clone())
}
