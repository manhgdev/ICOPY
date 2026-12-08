#![cfg(windows)]

use crate::continuity::ble::{HandoffAdvertisement, APPLE_COMPANY_ID};
use anyhow::{anyhow, Context, Result};
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

/// Publishes an Apple Continuity BLE `0x0C` advertisement on Windows 10/11 using the built-in
/// WinRT `Windows.Devices.Bluetooth.Advertisement.BluetoothLEAdvertisementPublisher` API.
pub fn publish_handoff(adv: &HandoffAdvertisement, duration: Duration) -> Result<()> {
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
$null = [Windows.Devices.Bluetooth.Advertisement.BluetoothLEAdvertisementPublisher, Windows.Devices.Bluetooth.Advertisement, ContentType=WindowsRuntime]
$null = [Windows.Devices.Bluetooth.Advertisement.BluetoothLEManufacturerData, Windows.Devices.Bluetooth.Advertisement, ContentType=WindowsRuntime]
$null = [Windows.Storage.Streams.DataWriter, Windows.Storage.Streams, ContentType=WindowsRuntime]
$writer = [Windows.Storage.Streams.DataWriter]::new()
[byte[]]$payload = @({byte_list})
$writer.WriteBytes($payload)
$mdata = [Windows.Devices.Bluetooth.Advertisement.BluetoothLEManufacturerData]::new([uint16]{APPLE_COMPANY_ID}, $writer.DetachBuffer())
$pub = [Windows.Devices.Bluetooth.Advertisement.BluetoothLEAdvertisementPublisher]::new()
$pub.Advertisement.ManufacturerData.Add($mdata)
$pub.Start()
Start-Sleep -Seconds {seconds}
$pub.Stop()
"#
    );
    let status = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .status()
        .context("launching Windows WinRT BLE publisher")?;
    if !status.success() {
        return Err(anyhow!(
            "WinRT BLE publisher exited with status {status} (ensure Bluetooth LE is enabled)"
        ));
    }
    Ok(())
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
