use crate::continuity::opack::OpackValue;
use anyhow::{ensure, Result};
use mdns_sd::{ServiceDaemon, ServiceEvent};
use std::{
    collections::BTreeMap,
    net::{IpAddr, SocketAddr},
    time::{Duration, Instant},
};

/// Apple Rapport Bonjour service type used for Continuity, Handoff, and Universal Clipboard.
pub const COMPANION_LINK_SERVICE: &str = "_companion-link._tcp.local.";

/// Rapport TCP frame types.
pub const FRAME_TYPE_NOOP: u8 = 0x01;
pub const FRAME_TYPE_PAIR_SETUP_START: u8 = 0x03;
pub const FRAME_TYPE_PAIR_VERIFY_START: u8 = 0x05;
pub const FRAME_TYPE_ENCRYPTED_OPACK: u8 = 0x06;
pub const FRAME_TYPE_PLAIN_OPACK: u8 = 0x07;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompanionDevice {
    pub name: String,
    pub model: String,
    pub address: SocketAddr,
    pub rp_vr: String,
    pub rp_fl: String,
    pub rp_ba: Option<String>,
    pub rp_ad: Option<String>,
}

/// Discovers nearby Apple devices on the local network via Continuity/Rapport
/// (`_companion-link._tcp`), AirPlay (`_airplay._tcp`), and iPhone/iPad Wi-Fi services
/// (`_apple-mobdev2._tcp`, `_remotepairing._tcp`).
pub fn discover(timeout: Duration) -> Result<Vec<CompanionDevice>> {
    let daemon = ServiceDaemon::new()?;
    let services = [
        COMPANION_LINK_SERVICE,
        "_airplay._tcp.local.",
        "_apple-mobdev2._tcp.local.",
        "_remotepairing._tcp.local.",
    ];
    let receivers: Vec<_> = services
        .iter()
        .filter_map(|svc| daemon.browse(svc).ok().map(|rx| (*svc, rx)))
        .collect();
    let deadline = Instant::now() + timeout;
    let mut found: BTreeMap<IpAddr, CompanionDevice> = BTreeMap::new();

    while Instant::now() < deadline {
        for (svc, receiver) in &receivers {
            while let Ok(ev) = receiver.try_recv() {
                let ServiceEvent::ServiceResolved(info) = ev else {
                    continue;
                };
                let addr = info
                    .get_addresses_v4()
                    .into_iter()
                    .next()
                    .map(|ip| SocketAddr::new(IpAddr::V4(ip), info.get_port()));
                let Some(address) = addr else {
                    continue;
                };
                let host_clean = info
                    .get_hostname()
                    .trim_end_matches('.')
                    .trim_end_matches(".local")
                    .to_string();
                let raw_name = info
                    .get_fullname()
                    .split("._")
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let is_ios_svc = svc.contains("mobdev") || svc.contains("remotepairing");
                let name = if is_ios_svc && !host_clean.is_empty() {
                    host_clean
                } else if !raw_name.is_empty() {
                    raw_name
                } else {
                    host_clean
                };
                let default_model = if is_ios_svc { "iPhone / iPad" } else { "Apple" };
                let model = info
                    .get_property_val_str("model")
                    .unwrap_or(default_model)
                    .to_string();
                let rp_vr = info
                    .get_property_val_str("rpVr")
                    .unwrap_or("-")
                    .to_string();
                let rp_fl = info
                    .get_property_val_str("rpFl")
                    .unwrap_or("-")
                    .to_string();
                let rp_ba = info.get_property_val_str("rpBA").map(str::to_string);
                let rp_ad = info.get_property_val_str("rpAD").map(str::to_string);
                found.entry(address.ip()).or_insert(CompanionDevice {
                    name,
                    model,
                    address,
                    rp_vr,
                    rp_fl,
                    rp_ba,
                    rp_ad,
                });
            }
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    let _ = daemon.shutdown();
    #[cfg(target_os = "macos")]
    {
        for dev in discover_macos_dnssd() {
            found.entry(dev.address.ip()).or_insert(dev);
        }
    }
    Ok(found.into_values().collect())
}

#[cfg(target_os = "macos")]
fn run_dnssd_brief(args: &[&str], wait_ms: u64) -> String {
    use std::process::{Command, Stdio};
    let Ok(mut child) = Command::new("dns-sd")
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return String::new();
    };
    std::thread::sleep(Duration::from_millis(wait_ms));
    let _ = child.kill();
    let Ok(out) = child.wait_with_output() else {
        return String::new();
    };
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[cfg(target_os = "macos")]
fn discover_macos_dnssd() -> Vec<CompanionDevice> {
    let mut results = Vec::new();
    let mut seen_ips = std::collections::BTreeSet::<IpAddr>::new();
    for svc in [
        "_apple-mobdev2._tcp",
        "_remotepairing._tcp",
        "_companion-link._tcp",
        "_airplay._tcp",
    ] {
        let is_ios_svc = svc.contains("mobdev") || svc.contains("remotepairing");
        let browse = run_dnssd_brief(&["-B", svc, "local."], 500);
        let marker = format!("{svc}.");
        let mut instances = std::collections::BTreeSet::<String>::new();
        for line in browse.lines() {
            if let Some(idx) = line.find(&marker) {
                let inst = line[idx + marker.len()..].trim();
                if !inst.is_empty() {
                    instances.insert(inst.to_string());
                }
            }
        }
        for inst in instances {
            let lookup = run_dnssd_brief(&["-L", &inst, svc, "local."], 400);
            let mut host = None;
            let mut port = 0u16;
            let mut model = String::from(if is_ios_svc { "iPhone / iPad" } else { "Apple" });
            let mut rp_vr = String::from("-");
            let mut rp_fl = String::from("-");
            for line in lookup.lines() {
                if let Some(pos) = line.find("can be reached at ") {
                    let rest = &line[pos + "can be reached at ".len()..];
                    if let Some(hp) = rest.split_whitespace().next() {
                        if let Some((h, p)) = hp.rsplit_once(':') {
                            host = Some(h.to_string());
                            port = p.parse().unwrap_or(0);
                        }
                    }
                }
                for tok in line.split_whitespace() {
                    if let Some(v) = tok.strip_prefix("model=") {
                        model = v.to_string();
                    } else if let Some(v) = tok.strip_prefix("rpVr=") {
                        rp_vr = v.to_string();
                    } else if let Some(v) = tok.strip_prefix("rpFl=") {
                        rp_fl = v.to_string();
                    }
                }
            }
            let Some(host_name) = host else {
                continue;
            };
            let addr_out = run_dnssd_brief(&["-G", "v4", &host_name], 400);
            let ip = addr_out.lines().find_map(|l| {
                l.split_whitespace()
                    .find_map(|tok| tok.parse::<std::net::Ipv4Addr>().ok())
            });
            let Some(ipv4) = ip else {
                continue;
            };
            let ip_addr = IpAddr::V4(ipv4);
            if !seen_ips.insert(ip_addr) {
                continue;
            }
            let clean_host = host_name
                .trim_end_matches('.')
                .trim_end_matches(".local")
                .to_string();
            let display_name = if is_ios_svc && !clean_host.is_empty() {
                clean_host
            } else {
                inst
            };
            results.push(CompanionDevice {
                name: display_name,
                model,
                address: SocketAddr::new(ip_addr, port),
                rp_vr,
                rp_fl,
                rp_ba: None,
                rp_ad: None,
            });
        }
    }
    results
}

/// Rapport wire frame: 1-byte frame type + 3-byte big-endian payload length + payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RapportFrame {
    pub frame_type: u8,
    pub payload: Vec<u8>,
}

impl RapportFrame {
    pub const MAX_PAYLOAD: usize = 0x00FF_FFFF;

    pub fn from_opack(frame_type: u8, value: &OpackValue) -> Result<Self> {
        Ok(Self {
            frame_type,
            payload: value.encode()?,
        })
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        ensure!(
            self.payload.len() <= Self::MAX_PAYLOAD,
            "Rapport frame payload exceeds 24-bit limit"
        );
        let len = self.payload.len() as u32;
        let mut out = Vec::with_capacity(4 + self.payload.len());
        out.push(self.frame_type);
        out.push(((len >> 16) & 0xFF) as u8);
        out.push(((len >> 8) & 0xFF) as u8);
        out.push((len & 0xFF) as u8);
        out.extend_from_slice(&self.payload);
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() >= 4, "Rapport frame too short");
        let frame_type = bytes[0];
        let len = ((bytes[1] as usize) << 16) | ((bytes[2] as usize) << 8) | (bytes[3] as usize);
        ensure!(
            bytes.len() == 4 + len,
            "Rapport frame length mismatch: header={len}, actual={}",
            bytes.len() - 4
        );
        Ok(Self {
            frame_type,
            payload: bytes[4..].to_vec(),
        })
    }

    pub fn write_to(&self, io: &mut impl std::io::Write) -> Result<()> {
        let wire = self.encode()?;
        io.write_all(&wire)?;
        io.flush()?;
        Ok(())
    }

    pub fn read_from(io: &mut impl std::io::Read) -> Result<Self> {
        let mut header = [0u8; 4];
        io.read_exact(&mut header)?;
        let frame_type = header[0];
        let len =
            ((header[1] as usize) << 16) | ((header[2] as usize) << 8) | (header[3] as usize);
        ensure!(len <= Self::MAX_PAYLOAD, "Rapport frame exceeds limit");
        let mut payload = vec![0u8; len];
        io.read_exact(&mut payload)?;
        Ok(Self {
            frame_type,
            payload,
        })
    }
}

/// Builds an OPACK dictionary representing a Safari web Handoff activity payload.
pub fn build_handoff_payload(url: &str, title: Option<&str>) -> OpackValue {
    let mut dict = BTreeMap::new();
    dict.insert(
        "_t".to_string(),
        OpackValue::String("NSUserActivityTypeBrowsingWeb".to_string()),
    );
    dict.insert("_u".to_string(), OpackValue::String(url.to_string()));
    if let Some(title) = title {
        dict.insert("_ti".to_string(), OpackValue::String(title.to_string()));
    }
    OpackValue::Dict(dict)
}
