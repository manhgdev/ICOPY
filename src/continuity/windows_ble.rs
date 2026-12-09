#![cfg(windows)]

use crate::continuity::ble::{HandoffAdvertisement, APPLE_COMPANY_ID};
use anyhow::{anyhow, Context, Result};
use std::{
    io::{BufRead, BufReader},
    os::windows::process::CommandExt,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Publishes an Apple Continuity BLE `0x0C` advertisement on Windows 10/11 using the built-in
/// WinRT `Windows.Devices.Bluetooth.Advertisement.BluetoothLEAdvertisementPublisher` API.
/// Returns `Ok(true)` if Bluetooth LE radio actively broadcasted (`Status=Started`),
/// or `Ok(false)` if the WinRT call succeeded cleanly but no active BLE radio was available (`Aborted`).
pub fn publish_handoff(adv: &HandoffAdvertisement, duration: Duration) -> Result<bool> {
    let tlv = adv.to_tlv_payload();
    let byte_list = tlv
        .iter()
        .map(|b| b.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let seconds = duration.as_secs().clamp(1, 120);
    let script = format!(
        r#"$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$tAdv = [Windows.Devices.Bluetooth.Advertisement.BluetoothLEAdvertisement, Windows.Devices.Bluetooth.Advertisement, ContentType=WindowsRuntime]
$tPub = [Windows.Devices.Bluetooth.Advertisement.BluetoothLEAdvertisementPublisher, Windows.Devices.Bluetooth.Advertisement, ContentType=WindowsRuntime]
$tMd  = [Windows.Devices.Bluetooth.Advertisement.BluetoothLEManufacturerData, Windows.Devices.Bluetooth.Advertisement, ContentType=WindowsRuntime]
[byte[]]$payload = @({byte_list})
$buf = [System.Runtime.InteropServices.WindowsRuntime.WindowsRuntimeBufferExtensions]::AsBuffer($payload)
$mdata = $tMd::new([uint16]{APPLE_COMPANY_ID}, $buf)
$adv = $tAdv::new()
$mdList = $tAdv.GetProperty('ManufacturerData').GetValue($adv)
$icol = [System.Collections.Generic.ICollection`1].MakeGenericType($tMd)
$icol.GetMethod('Add').Invoke($mdList, @($mdata))
$pub = $tPub::new($adv)
$pub.Start()
Start-Sleep -Milliseconds 350
$st = [string]$pub.Status
Write-Output ("BLE_STATUS=" + $st)
if ($st -eq 'Started') {{
    Start-Sleep -Seconds {seconds}
}}
$pub.Stop()
"#
    );
    let output = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .context("launching Windows WinRT BLE publisher")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(anyhow!(
            "WinRT BLE publisher failed ({}): {}",
            output.status,
            if stderr.is_empty() { "unknown error" } else { &stderr }
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(stdout.contains("BLE_STATUS=Started"))
}

/// Watches incoming Apple Continuity BLE `0x0C` advertisements on Windows 10/11 via WinRT
/// `BluetoothLEAdvertisementWatcher` and delivers decoded advertisements on a channel.
pub struct WinRtBleWatcher {
    child: Child,
    pub events: mpsc::Receiver<HandoffAdvertisement>,
}

impl WinRtBleWatcher {
    pub fn start() -> Result<Self> {
        let script = format!(
            r#"$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$null = [Windows.Devices.Bluetooth.Advertisement.BluetoothLEAdvertisementWatcher, Windows.Devices.Bluetooth.Advertisement, ContentType=WindowsRuntime]
$null = [Windows.Storage.Streams.DataReader, Windows.Storage.Streams, ContentType=WindowsRuntime]
$watcher = [Windows.Devices.Bluetooth.Advertisement.BluetoothLEAdvertisementWatcher]::new()
$watcher.ScanningMode = [Windows.Devices.Bluetooth.Advertisement.BluetoothLEScanningMode]::Active
$action = {{
    foreach ($md in $EventArgs.Advertisement.ManufacturerData) {{
        if ($md.CompanyId -eq {APPLE_COMPANY_ID}) {{
            $reader = [Windows.Storage.Streams.DataReader]::FromBuffer($md.Data)
            $bytes = New-Object byte[] $md.Data.Length
            $reader.ReadBytes($bytes)
            $hex = ([System.BitConverter]::ToString($bytes)).Replace('-', '')
            [Console]::Out.WriteLine($hex)
            [Console]::Out.Flush()
        }}
    }}
}}
Register-ObjectEvent -InputObject $watcher -EventName Received -Action $action | Out-Null
$watcher.Start()
while ($true) {{ Start-Sleep -Milliseconds 500 }}
"#
        );
        let mut child = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("launching Windows WinRT BLE watcher")?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("missing watcher stdout"))?;
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(std::result::Result::ok) {
                if let Ok(bytes) = decode_hex(&line) {
                    if let Ok(Some(adv)) = HandoffAdvertisement::from_tlv_stream(&bytes) {
                        if tx.send(adv).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        Ok(Self { child, events: rx })
    }
}

impl Drop for WinRtBleWatcher {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn decode_hex(hex: &str) -> Result<Vec<u8>> {
    let trimmed = hex.trim();
    if trimmed.len() % 2 != 0 {
        return Err(anyhow!("odd hex length"));
    }
    let mut out = Vec::with_capacity(trimmed.len() / 2);
    for pair in trimmed.as_bytes().chunks_exact(2) {
        let s = std::str::from_utf8(pair)?;
        out.push(u8::from_str_radix(s, 16)?);
    }
    Ok(out)
}
