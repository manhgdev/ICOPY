use crate::protocol::{self, Metadata, Offer};
use anyhow::{anyhow, ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use rustls::{
    pki_types::{CertificateDer, PrivateKeyDer, ServerName},
    server::WebPkiClientVerifier,
    ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection, StreamOwned,
};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::{BufReader, BufWriter, Write},
    net::{IpAddr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{mpsc, Arc},
    thread,
    time::{Duration, Instant},
};

const SERVICE: &str = "_icopy._tcp.local.";
const SERVER_NAME: &str = "icopy.local";
const TIMEOUT: Duration = Duration::from_secs(8);
pub const SERVICE_PORT: u16 = 43727;
pub const PIN_PORT: u16 = 43729;

#[derive(Clone)]
pub struct Store {
    path: PathBuf,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Identity {
    certificate: Vec<u8>,
    key: Vec<u8>,
}

fn fingerprint(certificate: &[u8]) -> String {
    format!("{:x}", Sha256::digest(certificate))
}

impl Store {
    pub fn new(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        fs::create_dir_all(path.join("peers"))?;
        Ok(Self { path })
    }

    pub fn root_dir(&self) -> &Path {
        &self.path
    }

    fn identity(&self) -> Result<Identity> {
        let path = self.path.join("identity.json");
        match fs::File::open(&path) {
            Ok(file) => return Ok(serde_json::from_reader(BufReader::new(file))?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let rcgen::CertifiedKey { cert, signing_key } =
            rcgen::generate_simple_self_signed(vec![SERVER_NAME.into()])?;
        let identity = Identity {
            certificate: cert.der().to_vec(),
            key: signing_key.serialize_der(),
        };
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let temporary = self
            .path
            .join(format!("identity-{}.tmp", uuid::Uuid::new_v4()));
        let result = (|| {
            let mut writer = BufWriter::new(options.open(&temporary)?);
            serde_json::to_writer(&mut writer, &identity)?;
            writer.flush()?;
            writer.get_ref().sync_all()?;
            match fs::hard_link(&temporary, &path) {
                Ok(()) => Ok(identity),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(
                    serde_json::from_reader(BufReader::new(fs::File::open(path)?))?,
                ),
                Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                    // Android SELinux denies hard_link() for untrusted_app; atomic rename works.
                    fs::rename(&temporary, &path)?;
                    Ok(identity)
                }
                Err(error) => Err(error.into()),
            }
        })();
        let _ = fs::remove_file(temporary);
        result
    }

    pub fn pairing_code(&self) -> Result<String> {
        Ok(URL_SAFE_NO_PAD.encode(self.identity()?.certificate))
    }

    pub fn fingerprint(&self) -> Result<String> {
        Ok(fingerprint(&self.identity()?.certificate))
    }

    pub fn certificate_der(&self) -> Result<Vec<u8>> {
        Ok(self.identity()?.certificate)
    }

    pub fn trust_der(&self, cert: &[u8]) -> Result<String> {
        ensure!(cert.len() <= 4096, "invalid peer certificate");
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(cert.to_vec()))?;
        let id = fingerprint(cert);
        ensure!(id != self.fingerprint()?, "cannot pair with this device");
        fs::write(self.path.join("peers").join(&id), cert)?;
        Ok(id)
    }

    pub fn inspect(code: &str) -> Result<String> {
        ensure!(code.len() <= 4096, "invalid pairing code");
        let cert = URL_SAFE_NO_PAD.decode(code.trim())?;
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(cert.clone()))?;
        Ok(fingerprint(&cert))
    }

    pub fn trust(&self, code: &str, expected: &str) -> Result<String> {
        let id = Self::inspect(code)?;
        ensure!(
            id == expected.trim().to_ascii_lowercase(),
            "fingerprints differ"
        );
        ensure!(id != self.fingerprint()?, "cannot pair with this device");
        fs::write(
            self.path.join("peers").join(&id),
            URL_SAFE_NO_PAD.decode(code.trim())?,
        )?;
        Ok(id)
    }

    fn peer_path(&self, id: &str) -> Result<PathBuf> {
        ensure!(
            id.len() == 64
                && id
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
            "invalid peer ID"
        );
        Ok(self.path.join("peers").join(id))
    }

    pub fn revoke(&self, id: &str) -> Result<()> {
        let _ = self.clear_peer_address(id);
        let _ = self.clear_peer_name(id);
        Ok(fs::remove_file(self.peer_path(id)?)?)
    }

    pub fn set_peer_name(&self, id: &str, name: &str) -> Result<()> {
        let cleaned = name.trim();
        if cleaned.is_empty() {
            return Ok(());
        }
        let path = self.path.join("peer_names.json");
        let mut map: std::collections::BTreeMap<String, String> = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        map.insert(id.to_string(), cleaned.chars().take(64).collect());
        fs::write(&path, serde_json::to_string_pretty(&map)?)?;
        Ok(())
    }

    pub fn peer_name(&self, id: &str) -> String {
        let path = self.path.join("peer_names.json");
        if let Some(name) = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<std::collections::BTreeMap<String, String>>(&s).ok())
            .and_then(|map| map.get(id).cloned())
            .filter(|n| !n.trim().is_empty())
        {
            return name;
        }
        format!("Device {}", &id[..id.len().min(6)].to_uppercase())
    }

    fn clear_peer_name(&self, id: &str) -> Result<()> {
        let path = self.path.join("peer_names.json");
        if !path.exists() {
            return Ok(());
        }
        let mut map: std::collections::BTreeMap<String, String> = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        if map.remove(id).is_some() {
            fs::write(&path, serde_json::to_string_pretty(&map)?)?;
        }
        Ok(())
    }

    pub fn set_peer_address(&self, id: &str, addr: SocketAddr) -> Result<()> {
        let _ = self.peer(id)?;
        let path = self.path.join("peer_addrs.json");
        let mut map: std::collections::BTreeMap<String, String> = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        map.insert(id.to_string(), addr.to_string());
        fs::write(&path, serde_json::to_string_pretty(&map)?)?;
        Ok(())
    }

    pub fn peer_address(&self, id: &str) -> Option<SocketAddr> {
        let path = self.path.join("peer_addrs.json");
        let map: std::collections::BTreeMap<String, String> = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())?;
        map.get(id)?.parse().ok()
    }

    fn clear_peer_address(&self, id: &str) -> Result<()> {
        let path = self.path.join("peer_addrs.json");
        if !path.exists() {
            return Ok(());
        }
        let mut map: std::collections::BTreeMap<String, String> = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        if map.remove(id).is_some() {
            fs::write(&path, serde_json::to_string_pretty(&map)?)?;
        }
        Ok(())
    }

    pub fn peers(&self) -> Result<Vec<String>> {
        let mut peers = Vec::new();
        for entry in fs::read_dir(self.path.join("peers"))? {
            let id = entry?.file_name().to_string_lossy().into_owned();
            if self.peer_path(&id).is_ok() {
                peers.push(id);
            }
        }
        peers.sort();
        Ok(peers)
    }

    fn peer(&self, id: &str) -> Result<CertificateDer<'static>> {
        let bytes = fs::read(self.peer_path(id)?).context("peer is not paired")?;
        ensure!(
            fingerprint(&bytes) == id,
            "peer certificate fingerprint mismatch"
        );
        Ok(CertificateDer::from(bytes))
    }

    fn credentials(&self) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)> {
        let identity = self.identity()?;
        Ok((
            vec![CertificateDer::from(identity.certificate)],
            PrivateKeyDer::try_from(identity.key).map_err(|error| anyhow!(error))?,
        ))
    }

    fn server_config(&self) -> Result<ServerConfig> {
        let mut roots = RootCertStore::empty();
        for id in self.peers()? {
            roots.add(self.peer(&id)?)?;
        }
        let verifier = WebPkiClientVerifier::builder(Arc::new(roots)).build()?;
        let (certs, key) = self.credentials()?;
        Ok(ServerConfig::builder()
            .with_client_cert_verifier(verifier)
            .with_single_cert(certs, key)?)
    }

    pub fn push(&self, peer: &str, address: Option<SocketAddr>, offer: &Offer) -> Result<()> {
        let mut roots = RootCertStore::empty();
        roots.add(self.peer(peer)?)?;
        let (certs, key) = self.credentials()?;
        let config = ClientConfig::builder()
            .with_root_certificates(roots)
            .with_client_auth_cert(certs, key)?;
        let addresses = match address {
            Some(address) => vec![address],
            None => {
                let mut list = discover(peer).unwrap_or_default();
                if let Some(saved) = self.peer_address(peer) {
                    if !list.contains(&saved) {
                        list.push(saved);
                    }
                }
                if list.is_empty() {
                    return Err(anyhow!("peer was not found on the local network"));
                }
                list
            }
        };
        let mut last = None;
        for address in addresses {
            match TcpStream::connect_timeout(&address, Duration::from_secs(2)) {
                Ok(socket) => {
                    set_timeouts(&socket)?;
                    let session = ClientConnection::new(
                        Arc::new(config),
                        ServerName::try_from(SERVER_NAME)?,
                    )?;
                    let mut stream = StreamOwned::new(session, socket);
                    while stream.conn.is_handshaking() {
                        stream.conn.complete_io(&mut stream.sock)?;
                    }
                    let cert = stream
                        .conn
                        .peer_certificates()
                        .and_then(|chain| chain.first())
                        .context("missing authenticated server certificate")?;
                    ensure!(
                        fingerprint(cert.as_ref()) == peer,
                        "server certificate fingerprint mismatch"
                    );
                    protocol::send(&mut stream, offer)?;
                    let accepted: bool = protocol::read_json(&mut stream)?;
                    ensure!(accepted, "receiver discarded the offer");
                    return Ok(());
                }
                Err(error) => last = Some(error),
            }
        }
        Err(anyhow!("no reachable address for peer: {last:?}"))
    }
}

fn set_timeouts(socket: &TcpStream) -> Result<()> {
    socket.set_read_timeout(Some(TIMEOUT))?;
    socket.set_write_timeout(Some(TIMEOUT))?;
    Ok(())
}

pub enum Event {
    Begin(Metadata),
    Ready {
        offer: Offer,
        complete: mpsc::SyncSender<bool>,
    },
}

pub struct Listener {
    socket: TcpListener,
    daemon: Option<ServiceDaemon>,
    #[cfg(target_os = "macos")]
    macos_mdns: Option<std::process::Child>,
    store: Store,
}

impl Listener {
    pub fn bind(store: Store, address: SocketAddr, advertise: bool) -> Result<Self> {
        let socket = TcpListener::bind(address)?;
        let id = store.fingerprint()?;
        let port = socket.local_addr()?.port();
        let label = format!("icopy-{}", &id[..24]);
        let dev_name = local_device_name();
        let daemon = if advertise {
            let daemon = ServiceDaemon::new()?;
            let service = ServiceInfo::new(
                SERVICE,
                &label,
                &format!("{label}.local."),
                "",
                port,
                &[("id", id.as_str()), ("name", dev_name.as_str())][..],
            )?
            .enable_addr_auto();
            daemon.register(service)?;
            Some(daemon)
        } else {
            None
        };
        // On macOS, unsigned binaries may be restricted from multicasting on en0 by
        // Local Network Privacy; also register via Apple's signed `dns-sd -R` so
        // nearby Android/Windows peers always discover this Mac on Wi-Fi.
        #[cfg(target_os = "macos")]
        let macos_mdns = if advertise {
            std::process::Command::new("dns-sd")
                .args([
                    "-R",
                    &label,
                    "_icopy._tcp",
                    "local.",
                    &port.to_string(),
                    &format!("id={id}"),
                    &format!("name={dev_name}"),
                ])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .ok()
        } else {
            None
        };
        Ok(Self {
            socket,
            daemon,
            #[cfg(target_os = "macos")]
            macos_mdns,
            store,
        })
    }

    pub fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.socket.local_addr()?)
    }

    pub fn run(self, events: mpsc::SyncSender<Event>) -> Result<()> {
        self.run_until(events, Arc::new(std::sync::atomic::AtomicBool::new(false)))
    }

    pub fn run_until(
        self,
        events: mpsc::SyncSender<Event>,
        stopped: Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<()> {
        use std::sync::atomic::Ordering;
        self.socket.set_nonblocking(true)?;
        let workers = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        while !stopped.load(Ordering::Relaxed) {
            let socket = match self.socket.accept() {
                Ok((socket, _)) => socket,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(30));
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            if workers.load(Ordering::Relaxed) >= 8 {
                continue;
            }
            workers.fetch_add(1, Ordering::Relaxed);
            let workers = workers.clone();
            let store = self.store.clone();
            let events = events.clone();
            thread::spawn(move || {
                if let Err(error) = receive_connection(&store, socket, &events) {
                    eprintln!("ICOPY connection: {error:#}");
                }
                workers.fetch_sub(1, Ordering::Relaxed);
            });
        }
        Ok(())
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        if let Some(daemon) = &self.daemon {
            let _ = daemon.shutdown();
        }
        #[cfg(target_os = "macos")]
        if let Some(child) = self.macos_mdns.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn receive_connection(
    store: &Store,
    socket: TcpStream,
    events: &mpsc::SyncSender<Event>,
) -> Result<()> {
    socket.set_nonblocking(false)?;
    set_timeouts(&socket)?;
    let connection = ServerConnection::new(Arc::new(store.server_config()?))?;
    let mut stream = StreamOwned::new(connection, socket);
    let metadata = protocol::read_metadata(&mut stream).context("reading offer metadata")?;
    let certificate = stream
        .conn
        .peer_certificates()
        .and_then(|chain| chain.first())
        .context("missing authenticated peer certificate")?;
    let peer = fingerprint(certificate.as_ref());
    store.peer(&peer)?;
    events.try_send(Event::Begin(metadata.clone()))?;
    let offer = protocol::receive(&mut stream, metadata)?;
    store.peer(&peer)?;
    let (complete, result) = mpsc::sync_channel(1);
    events.try_send(Event::Ready { offer, complete })?;
    protocol::write_json(&mut stream, &result.recv_timeout(TIMEOUT).unwrap_or(false))?;
    stream.flush()?;
    Ok(())
}

fn discover(peer: &str) -> Result<Vec<SocketAddr>> {
    let daemon = ServiceDaemon::new()?;
    let receiver = daemon.browse(SERVICE)?;
    let deadline = Instant::now() + Duration::from_secs(3);
    let result = loop {
        match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(ServiceEvent::ServiceResolved(info))
                if info.get_property_val_str("id") == Some(peer) =>
            {
                let addresses: Vec<_> = info
                    .get_addresses_v4()
                    .into_iter()
                    .map(|ip| SocketAddr::new(IpAddr::V4(ip), info.get_port()))
                    .collect();
                if !addresses.is_empty() {
                    break Ok(addresses);
                }
            }
            Ok(_) if Instant::now() < deadline => {}
            _ => break Err(anyhow!("peer was not found on the local network")),
        }
    };
    let _ = daemon.shutdown();
    result
}

pub fn local_device_name() -> String {
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("scutil")
            .args(["--get", "ComputerName"])
            .output()
        {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !s.is_empty() {
                    return s;
                }
            }
        }
    }
    for var in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    #[cfg(unix)]
    {
        if let Ok(host) = fs::read_to_string("/etc/hostname") {
            let trimmed = host.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    match std::env::consts::OS {
        "macos" => "Mac".to_string(),
        "windows" => "Windows PC".to_string(),
        "android" => "Android".to_string(),
        _ => "ICOPY Device".to_string(),
    }
}

pub fn desktop_store() -> Result<Store> {
    let dirs = directories::ProjectDirs::from("local", "ICOPY", "ICOPY")
        .context("no app data directory")?;
    Store::new(Path::new(dirs.data_local_dir()))
}

#[derive(Clone, Debug)]
pub struct DiscoveredPeer {
    pub id: String,
    pub name: String,
    pub address: SocketAddr,
}

/// Scans the local network for nearby ICOPY devices advertised via mDNS.
pub fn scan_lan(self_id: &str, timeout: Duration) -> Result<Vec<DiscoveredPeer>> {
    let daemon = ServiceDaemon::new()?;
    let receiver = daemon.browse(SERVICE)?;
    let deadline = Instant::now() + timeout;
    let mut found = std::collections::BTreeMap::<String, DiscoveredPeer>::new();
    while Instant::now() < deadline {
        let wait = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(150));
        if let Ok(ServiceEvent::ServiceResolved(info)) = receiver.recv_timeout(wait) {
            let Some(id) = info.get_property_val_str("id").map(str::to_string) else {
                continue;
            };
            if id == self_id {
                continue;
            }
            let Some(ip) = info.get_addresses_v4().into_iter().next() else {
                continue;
            };
            let name = info
                .get_property_val_str("name")
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    let host = info
                        .get_hostname()
                        .trim_end_matches(".local.")
                        .trim_end_matches('.');
                    if host.starts_with("icopy-") {
                        format!("Device {}", &id[..id.len().min(6)].to_uppercase())
                    } else {
                        host.to_string()
                    }
                });
            found.insert(
                id.clone(),
                DiscoveredPeer {
                    id,
                    name,
                    address: SocketAddr::new(IpAddr::V4(ip), info.get_port()),
                },
            );
        }
    }
    let _ = daemon.shutdown();
    #[cfg(target_os = "macos")]
    if found.is_empty() {
        for peer in scan_lan_macos_dnssd(self_id) {
            found.entry(peer.id.clone()).or_insert(peer);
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
    thread::sleep(Duration::from_millis(wait_ms));
    let _ = child.kill();
    let Ok(out) = child.wait_with_output() else {
        return String::new();
    };
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[cfg(target_os = "macos")]
fn scan_lan_macos_dnssd(self_id: &str) -> Vec<DiscoveredPeer> {
    let browse = run_dnssd_brief(&["-B", "_icopy._tcp", "local."], 700);
    let mut instances = std::collections::BTreeSet::<String>::new();
    for line in browse.lines() {
        if let Some(idx) = line.find("_icopy._tcp.") {
            let inst = line[idx + "_icopy._tcp.".len()..].trim();
            if !inst.is_empty() {
                instances.insert(inst.to_string());
            }
        }
    }
    let mut results = Vec::new();
    for inst in instances {
        let lookup = run_dnssd_brief(&["-L", &inst, "_icopy._tcp", "local."], 500);
        let mut host = None;
        let mut port = 43727u16;
        let mut id = String::new();
        let mut name = String::new();
        for line in lookup.lines() {
            if let Some(pos) = line.find("can be reached at ") {
                let rest = &line[pos + "can be reached at ".len()..];
                if let Some(hp) = rest.split_whitespace().next() {
                    if let Some((h, p)) = hp.rsplit_once(':') {
                        host = Some(h.to_string());
                        if let Ok(parsed) = p.parse::<u16>() {
                            port = parsed;
                        }
                    }
                }
            }
            if line.contains("id=") {
                for tok in line.split_whitespace() {
                    if let Some(val) = tok.strip_prefix("id=") {
                        id = val.to_string();
                    }
                }
                if let Some(nidx) = line.find("name=") {
                    name = line[nidx + 5..].replace("\\ ", " ").trim().to_string();
                }
            }
        }
        if id.is_empty() || id == self_id {
            continue;
        }
        let Some(host_name) = host else {
            continue;
        };
        let addr_out = run_dnssd_brief(&["-G", "v4", &host_name], 500);
        let ip = addr_out.lines().find_map(|l| {
            l.split_whitespace()
                .find_map(|tok| tok.parse::<std::net::Ipv4Addr>().ok())
        });
        let Some(ipv4) = ip else {
            continue;
        };
        if name.is_empty() {
            name = format!("Device {}", &id[..id.len().min(6)].to_uppercase());
        }
        results.push(DiscoveredPeer {
            id,
            name,
            address: SocketAddr::new(IpAddr::V4(ipv4), port),
        });
    }
    results
}

#[derive(serde::Deserialize, serde::Serialize)]
struct PinRequest {
    pin: String,
    cert_b64: String,
    #[serde(default)]
    device_name: Option<String>,
}

#[derive(serde::Deserialize, serde::Serialize)]
struct PinResponse {
    ok: bool,
    cert_b64: Option<String>,
    #[serde(default)]
    device_name: Option<String>,
    error: Option<String>,
}

fn generate_six_digit_pin() -> Result<String> {
    use ring::rand::{SecureRandom, SystemRandom};
    let rng = SystemRandom::new();
    let mut buf = [0u8; 4];
    rng.fill(&mut buf)
        .map_err(|_| anyhow!("PIN RNG failed"))?;
    let value = u32::from_be_bytes(buf) % 1_000_000;
    Ok(format!("{value:06}"))
}

/// Opens a temporary 6-digit PIN pairing window on TCP `PIN_PORT` (120s TTL, max 3 attempts).
/// When a peer connects with the right 6-digit PIN, both devices mutually exchange & trust certs.
pub fn start_pin_pairing(store: Store) -> Result<(String, SocketAddr)> {
    start_pin_pairing_on(store, SocketAddr::from(([0, 0, 0, 0], PIN_PORT)))
}

pub fn start_pin_pairing_on(store: Store, bind_addr: SocketAddr) -> Result<(String, SocketAddr)> {
    let pin = generate_six_digit_pin()?;
    let listener = TcpListener::bind(bind_addr)?;
    let local_addr = listener.local_addr()?;
    listener.set_nonblocking(true)?;
    let expected_pin = pin.clone();

    thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut attempts = 0u8;
        while Instant::now() < deadline && attempts < 3 {
            let (mut socket, peer_addr) = match listener.accept() {
                Ok(pair) => pair,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(50));
                    continue;
                }
                Err(_) => break,
            };
            attempts += 1;
            let _ = socket.set_nonblocking(false);
            let _ = set_timeouts(&socket);
            let Ok(req) = protocol::read_json::<PinRequest>(&mut socket) else {
                continue;
            };
            let clean_pin: String = req.pin.chars().filter(|c| c.is_ascii_digit()).collect();
            let pin_ok = clean_pin.len() == expected_pin.len()
                && clean_pin
                    .bytes()
                    .zip(expected_pin.bytes())
                    .fold(0u8, |acc, (a, b)| acc | (a ^ b))
                    == 0;
            if !pin_ok {
                let _ = protocol::write_json(
                    &mut socket,
                    &PinResponse {
                        ok: false,
                        cert_b64: None,
                        device_name: None,
                        error: Some("invalid PIN".to_string()),
                    },
                );
                let _ = socket.flush();
                continue;
            }
            let trusted = URL_SAFE_NO_PAD
                .decode(req.cert_b64.trim())
                .map_err(anyhow::Error::from)
                .and_then(|der| store.trust_der(&der));
            match (trusted, store.certificate_der()) {
                (Ok(peer_id), Ok(my_der)) => {
                    if let Some(name) = req.device_name.as_deref() {
                        let _ = store.set_peer_name(&peer_id, name);
                    }
                    let _ = store.set_peer_address(
                        &peer_id,
                        SocketAddr::new(peer_addr.ip(), SERVICE_PORT),
                    );
                    let _ = protocol::write_json(
                        &mut socket,
                        &PinResponse {
                            ok: true,
                            cert_b64: Some(URL_SAFE_NO_PAD.encode(my_der)),
                            device_name: Some(local_device_name()),
                            error: None,
                        },
                    );
                    let _ = socket.flush();
                    break;
                }
                (Err(e), _) | (_, Err(e)) => {
                    let _ = protocol::write_json(
                        &mut socket,
                        &PinResponse {
                            ok: false,
                            cert_b64: None,
                            device_name: None,
                            error: Some(e.to_string()),
                        },
                    );
                    let _ = socket.flush();
                }
            }
        }
    });

    Ok((pin, local_addr))
}

/// Connects to a peer's open 6-digit PIN pairing window and establishes mutual mTLS trust.
pub fn pair_with_pin(store: &Store, ip: IpAddr, pin: &str) -> Result<String> {
    pair_with_pin_addr(store, SocketAddr::new(ip, PIN_PORT), pin)
}

pub fn pair_with_pin_addr(store: &Store, addr: SocketAddr, pin: &str) -> Result<String> {
    let clean_pin: String = pin.chars().filter(|c| c.is_ascii_digit()).collect();
    ensure!(clean_pin.len() == 6, "PIN must be 6 digits");
    let mut socket = TcpStream::connect_timeout(&addr, Duration::from_secs(3))
        .with_context(|| format!("connecting to {addr}"))?;
    set_timeouts(&socket)?;
    let my_cert = URL_SAFE_NO_PAD.encode(store.certificate_der()?);
    protocol::write_json(
        &mut socket,
        &PinRequest {
            pin: clean_pin,
            cert_b64: my_cert,
            device_name: Some(local_device_name()),
        },
    )?;
    socket.flush()?;
    let resp: PinResponse = protocol::read_json(&mut socket)?;
    ensure!(
        resp.ok,
        "{}",
        resp.error.unwrap_or_else(|| "PIN pairing rejected".to_string())
    );
    let peer_b64 = resp.cert_b64.context("missing peer certificate")?;
    let peer_der = URL_SAFE_NO_PAD.decode(peer_b64.trim())?;
    let peer_id = store.trust_der(&peer_der)?;
    if let Some(name) = resp.device_name.as_deref() {
        let _ = store.set_peer_name(&peer_id, name);
    }
    let _ = store.set_peer_address(&peer_id, SocketAddr::new(addr.ip(), SERVICE_PORT));
    Ok(peer_id)
}
