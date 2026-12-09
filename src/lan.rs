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
    collections::HashMap,
    fs::{self, OpenOptions},
    io::{BufReader, BufWriter, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc, Arc, OnceLock, RwLock,
    },
    thread,
    time::{Duration, Instant},
};

const SERVICE: &str = "_icopy._tcp.local.";
const SERVER_NAME: &str = "icopy.local";
const TIMEOUT: Duration = Duration::from_secs(30);
const POOL_TTL: Duration = Duration::from_secs(45);
const FAST_CONNECT_TIMEOUT: Duration = Duration::from_millis(800);
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(2);
const PEER_TTL: Duration = Duration::from_secs(90);
const STREAM_BUF_SIZE: usize = 2 * 1024 * 1024 + 4096;
const TCP_SOCKET_BUF_SIZE: usize = 4 * 1024 * 1024;
const TLS_BUF_LIMIT: usize = 8 * 1024 * 1024;
pub const SERVICE_PORT: u16 = 43727;
pub const PIN_PORT: u16 = 43729;

fn connect_tuned(address: SocketAddr, timeout: Duration) -> std::io::Result<TcpStream> {
    let domain = if address.is_ipv4() {
        socket2::Domain::IPV4
    } else {
        socket2::Domain::IPV6
    };
    let sock = socket2::Socket::new(domain, socket2::Type::STREAM, Some(socket2::Protocol::TCP))?;
    let _ = sock.set_send_buffer_size(TCP_SOCKET_BUF_SIZE);
    let _ = sock.set_recv_buffer_size(TCP_SOCKET_BUF_SIZE);
    sock.connect_timeout(&address.into(), timeout)?;
    let stream: TcpStream = sock.into();
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

fn bind_tuned_listener(address: SocketAddr) -> std::io::Result<TcpListener> {
    let domain = if address.is_ipv4() {
        socket2::Domain::IPV4
    } else {
        socket2::Domain::IPV6
    };
    let sock = socket2::Socket::new(domain, socket2::Type::STREAM, Some(socket2::Protocol::TCP))?;
    let _ = sock.set_reuse_address(true);
    // Set SO_RCVBUF / SO_SNDBUF BEFORE listen() so the kernel negotiates a large TCP
    // Window Scale in the 3-way handshake (critical on 30-60ms RTT Wi-Fi links).
    let _ = sock.set_recv_buffer_size(TCP_SOCKET_BUF_SIZE);
    let _ = sock.set_send_buffer_size(TCP_SOCKET_BUF_SIZE);
    sock.bind(&address.into())?;
    sock.listen(128)?;
    Ok(sock.into())
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct TransferProgress {
    pub id: String,
    pub direction: String,
    pub kind: String,
    pub peer_name: String,
    pub label: String,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub speed_bps: u64,
    pub percent: u8,
}

struct ActiveTransfer {
    progress: TransferProgress,
    started: Instant,
    cancel: Arc<AtomicBool>,
    socket: Option<TcpStream>,
}

static ACTIVE_TRANSFERS: OnceLock<std::sync::Mutex<HashMap<String, ActiveTransfer>>> =
    OnceLock::new();

fn transfer_map() -> &'static std::sync::Mutex<HashMap<String, ActiveTransfer>> {
    ACTIVE_TRANSFERS.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

pub fn active_transfers() -> Vec<TransferProgress> {
    transfer_map()
        .lock()
        .map(|m| {
            m.values()
                .filter(|t| t.progress.bytes_total >= 256 * 1024)
                .map(|t| t.progress.clone())
                .collect()
        })
        .unwrap_or_default()
}

pub fn cancel_transfer(id: &str) -> bool {
    let sock = if let Ok(map) = transfer_map().lock() {
        if let Some(entry) = map.get(id) {
            entry.cancel.store(true, Ordering::Relaxed);
            entry.socket.as_ref().and_then(|s| s.try_clone().ok())
        } else {
            return false;
        }
    } else {
        return false;
    };
    // Immediately unblock any blocked TCP read/write in the kernel (< 1 ms) so the
    // cancelled job stops right away instead of waiting for the current 2 MiB chunk.
    if let Some(s) = sock {
        let _ = s.shutdown(std::net::Shutdown::Both);
    }
    true
}

fn is_cancelled_err(err: &anyhow::Error) -> bool {
    err.chain()
        .any(|cause| cause.to_string().contains("transfer cancelled"))
}

struct TransferGuard {
    id: String,
    cancel: Arc<AtomicBool>,
    last_emit: Instant,
}

impl TransferGuard {
    fn start(
        id: String,
        direction: &str,
        kind: &str,
        peer_name: String,
        label: String,
        bytes_total: u64,
        socket: Option<TcpStream>,
    ) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let now = Instant::now();
        if let Ok(mut map) = transfer_map().lock() {
            map.insert(
                id.clone(),
                ActiveTransfer {
                    progress: TransferProgress {
                        id: id.clone(),
                        direction: direction.to_string(),
                        kind: kind.to_string(),
                        peer_name,
                        label,
                        bytes_done: 0,
                        bytes_total,
                        speed_bps: 0,
                        percent: 0,
                    },
                    started: now,
                    cancel: Arc::clone(&cancel),
                    socket,
                },
            );
        }
        Self {
            id,
            cancel,
            last_emit: now,
        }
    }

    fn update(&mut self, done: u64, total: u64) {
        let now = Instant::now();
        if done < total && now.duration_since(self.last_emit) < Duration::from_millis(80) {
            return;
        }
        self.last_emit = now;
        if let Ok(mut map) = transfer_map().lock() {
            if let Some(entry) = map.get_mut(&self.id) {
                let elapsed = now.duration_since(entry.started).as_secs_f64().max(0.001);
                entry.progress.bytes_done = done;
                entry.progress.bytes_total = total;
                entry.progress.speed_bps = (done as f64 / elapsed) as u64;
                entry.progress.percent = if total == 0 {
                    100
                } else {
                    ((done.saturating_mul(100)) / total).min(100) as u8
                };
            }
        }
    }
}

impl Drop for TransferGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = transfer_map().lock() {
            map.remove(&self.id);
        }
    }
}

fn offer_label(offer: &Offer) -> String {
    if let Some(name) = offer.disk_filename() {
        return name.to_string();
    }
    match offer.metadata().kind {
        protocol::Kind::File => protocol::unpack_file(offer.payload())
            .map(|(n, _)| n.to_string())
            .unwrap_or_else(|| "file.bin".to_string()),
        protocol::Kind::Video => "Video".to_string(),
        protocol::Kind::Image => "Image".to_string(),
        protocol::Kind::Handoff => "Safari Handoff".to_string(),
        protocol::Kind::Url => "Link".to_string(),
        protocol::Kind::Text => "Text".to_string(),
    }
}

fn lan_downloads_dir(store: &Store) -> PathBuf {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        store.root_dir().join("downloads")
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        directories::UserDirs::new()
            .and_then(|u| u.download_dir().map(|p| p.join("ICOPY")))
            .unwrap_or_else(|| store.root_dir().join("downloads"))
    }
}
/// Dedicated IPv4 multicast group in `224.0.0.0/24` (same Android-friendly range as LocalSend,
/// distinct from LocalSend's `224.0.0.167:53317` to avoid port/group collisions).
pub const MULTICAST_ADDR: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 168);
pub const MULTICAST_PORT: u16 = SERVICE_PORT;

fn default_announce_version() -> u8 {
    1
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AnnouncePacket {
    pub id: String,
    pub name: String,
    pub port: u16,
    #[serde(default = "default_announce_version")]
    pub version: u8,
    #[serde(default)]
    pub announce: bool,
}

#[derive(Clone, Debug)]
struct PeerEntry {
    id: String,
    name: String,
    addrs: Vec<SocketAddr>,
    last_seen: Instant,
}

/// In-memory TTL cache of live LAN peers populated by mDNS, UDP multicast announcements,
/// subnet info probes, and authenticated incoming mTLS connections.
#[derive(Default)]
pub struct PeerRegistry {
    entries: RwLock<HashMap<String, PeerEntry>>,
}

impl PeerRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn upsert(&self, id: &str, name: Option<&str>, addr: SocketAddr) {
        self.upsert_at(id, name, addr, Instant::now());
    }

    pub fn upsert_at(&self, id: &str, name: Option<&str>, addr: SocketAddr, now: Instant) {
        if id.len() != 64 || !id.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)) {
            return;
        }
        let cleaned_name = name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(64).collect::<String>());
        let Ok(mut map) = self.entries.write() else {
            return;
        };
        let entry = map.entry(id.to_string()).or_insert_with(|| PeerEntry {
            id: id.to_string(),
            name: cleaned_name
                .clone()
                .unwrap_or_else(|| format!("Device {}", &id[..id.len().min(6)].to_uppercase())),
            addrs: Vec::new(),
            last_seen: now,
        });
        entry.last_seen = now;
        if let Some(new_name) = cleaned_name {
            if entry.name.starts_with("Device ") || !new_name.starts_with("Device ") {
                entry.name = new_name;
            }
        }
        entry.addrs.retain(|a| *a != addr);
        entry.addrs.insert(0, addr);
        if entry.addrs.len() > 4 {
            entry.addrs.truncate(4);
        }
    }

    pub fn addrs_for(&self, id: &str) -> Vec<SocketAddr> {
        self.addrs_for_at(id, Instant::now(), PEER_TTL)
    }

    pub fn addrs_for_at(&self, id: &str, now: Instant, ttl: Duration) -> Vec<SocketAddr> {
        let Ok(map) = self.entries.read() else {
            return Vec::new();
        };
        let Some(entry) = map.get(id) else {
            return Vec::new();
        };
        if now.saturating_duration_since(entry.last_seen) > ttl {
            return Vec::new();
        }
        entry.addrs.clone()
    }

    pub fn snapshot(&self, self_id: &str) -> Vec<DiscoveredPeer> {
        self.snapshot_at(self_id, Instant::now(), PEER_TTL)
    }

    pub fn snapshot_at(&self, self_id: &str, now: Instant, ttl: Duration) -> Vec<DiscoveredPeer> {
        let Ok(map) = self.entries.read() else {
            return Vec::new();
        };
        map.values()
            .filter(|entry| {
                entry.id != self_id && now.saturating_duration_since(entry.last_seen) <= ttl
            })
            .filter_map(|entry| {
                entry.addrs.first().copied().map(|address| DiscoveredPeer {
                    id: entry.id.clone(),
                    name: entry.name.clone(),
                    address,
                })
            })
            .collect()
    }
}

static PEER_REGISTRY: OnceLock<PeerRegistry> = OnceLock::new();

pub fn peer_registry() -> &'static PeerRegistry {
    PEER_REGISTRY.get_or_init(PeerRegistry::new)
}

#[derive(Default)]
struct StoreCache {
    identity: Option<Identity>,
    server_config: Option<Arc<ServerConfig>>,
    /// Warm mTLS keep-alive connections keyed by peer fingerprint (TTL `POOL_TTL`).
    pooled_streams: std::sync::Mutex<HashMap<String, (StreamOwned<ClientConnection, TcpStream>, SocketAddr, Instant)>>,
}

#[derive(Clone)]
pub struct Store {
    path: PathBuf,
    cache: Arc<RwLock<StoreCache>>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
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
        Ok(Self {
            path,
            cache: Arc::new(RwLock::new(StoreCache::default())),
        })
    }

    fn invalidate_server_config(&self) {
        if let Ok(mut cache) = self.cache.write() {
            cache.server_config = None;
            if let Ok(mut pool) = cache.pooled_streams.lock() {
                pool.clear();
            }
        }
    }

    fn take_pooled_stream(
        &self,
        peer: &str,
    ) -> Option<(StreamOwned<ClientConnection, TcpStream>, SocketAddr)> {
        let cache = self.cache.read().ok()?;
        let mut pool = cache.pooled_streams.lock().ok()?;
        let (stream, addr, last_used) = pool.remove(peer)?;
        if last_used.elapsed() <= POOL_TTL {
            Some((stream, addr))
        } else {
            None
        }
    }

    fn return_pooled_stream(
        &self,
        peer: &str,
        stream: StreamOwned<ClientConnection, TcpStream>,
        addr: SocketAddr,
    ) {
        if let Ok(cache) = self.cache.read() {
            if let Ok(mut pool) = cache.pooled_streams.lock() {
                pool.insert(peer.to_string(), (stream, addr, Instant::now()));
            }
        }
    }

    pub fn root_dir(&self) -> &Path {
        &self.path
    }

    fn identity(&self) -> Result<Identity> {
        if let Ok(cache) = self.cache.read() {
            if let Some(id) = &cache.identity {
                return Ok(id.clone());
            }
        }
        let path = self.path.join("identity.json");
        match fs::File::open(&path) {
            Ok(file) => {
                let id: Identity = serde_json::from_reader(BufReader::new(file))?;
                if let Ok(mut cache) = self.cache.write() {
                    cache.identity = Some(id.clone());
                }
                return Ok(id);
            }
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
        if let Ok(ref id) = result {
            if let Ok(mut cache) = self.cache.write() {
                cache.identity = Some(id.clone());
            }
        }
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
        self.invalidate_server_config();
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
        self.invalidate_server_config();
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
        let res = fs::remove_file(self.peer_path(id)?);
        self.invalidate_server_config();
        Ok(res?)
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

    fn server_config(&self) -> Result<Arc<ServerConfig>> {
        if let Ok(cache) = self.cache.read() {
            if let Some(cfg) = &cache.server_config {
                return Ok(Arc::clone(cfg));
            }
        }
        let mut roots = RootCertStore::empty();
        for id in self.peers()? {
            roots.add(self.peer(&id)?)?;
        }
        let verifier = WebPkiClientVerifier::builder(Arc::new(roots)).build()?;
        let (certs, key) = self.credentials()?;
        let cfg = Arc::new(
            ServerConfig::builder()
                .with_client_cert_verifier(verifier)
                .with_single_cert(certs, key)?,
        );
        if let Ok(mut cache) = self.cache.write() {
            cache.server_config = Some(Arc::clone(&cfg));
        }
        Ok(cfg)
    }

    fn send_over_stream(
        &self,
        peer: &str,
        stream: &mut StreamOwned<ClientConnection, TcpStream>,
        offer: &Offer,
    ) -> Result<()> {
        let kind_str = format!("{:?}", offer.metadata().kind).to_ascii_lowercase();
        let sock_clone = stream.sock.try_clone().ok();
        let mut guard = TransferGuard::start(
            uuid::Uuid::new_v4().to_string(),
            "send",
            &kind_str,
            self.peer_name(peer),
            offer_label(offer),
            offer.metadata().bytes(),
            sock_clone,
        );
        let cancel = Arc::clone(&guard.cancel);
        let write_res: Result<()> = (|| {
            let mut writer = BufWriter::with_capacity(STREAM_BUF_SIZE, &mut *stream);
            protocol::send_with_progress(&mut writer, offer, Some(&cancel), |done, total| {
                guard.update(done, total);
            })?;
            writer.flush()?;
            Ok(())
        })();
        if let Err(err) = write_res {
            if cancel.load(Ordering::Relaxed) {
                return Err(anyhow!("transfer cancelled"));
            }
            return Err(err);
        }
        // Use a short ACK timeout after all bytes are flushed so a sleeping/suspended peer
        // never leaves the progress bar stuck at 100% for 30 seconds.
        let ack_timeout = if offer.metadata().bytes() > protocol::STREAM_DISK_THRESHOLD {
            Duration::from_secs(10)
        } else {
            Duration::from_secs(4)
        };
        let _ = stream.sock.set_read_timeout(Some(ack_timeout));
        let accepted: bool = match protocol::read_json(stream) {
            Ok(v) => v,
            Err(err) => {
                let _ = stream.sock.set_read_timeout(Some(TIMEOUT));
                if cancel.load(Ordering::Relaxed) {
                    return Err(anyhow!("transfer cancelled"));
                }
                return Err(err);
            }
        };
        let _ = stream.sock.set_read_timeout(Some(TIMEOUT));
        ensure!(accepted, "receiver discarded the offer");
        Ok(())
    }

    fn push_to_addrs(
        &self,
        peer: &str,
        config: &Arc<ClientConfig>,
        addresses: &[SocketAddr],
        connect_timeout: Duration,
        offer: &Offer,
    ) -> Result<SocketAddr> {
        let mut last = None;
        for &address in addresses {
            match connect_tuned(address, connect_timeout) {
                Ok(socket) => {
                    let _ = socket.set_nodelay(true);
                    set_timeouts(&socket)?;
                    let mut session = ClientConnection::new(
                        Arc::clone(config),
                        ServerName::try_from(SERVER_NAME)?,
                    )?;
                    session.set_buffer_limit(Some(TLS_BUF_LIMIT));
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
                    self.send_over_stream(peer, &mut stream, offer)?;
                    self.return_pooled_stream(peer, stream, address);
                    return Ok(address);
                }
                Err(error) => last = Some(error),
            }
        }
        Err(anyhow!("no reachable address for peer: {last:?}"))
    }

    pub fn push(&self, peer: &str, address: Option<SocketAddr>, offer: &Offer) -> Result<()> {
        self.push_inner(peer, address, offer, true)
    }

    fn push_inner(
        &self,
        peer: &str,
        address: Option<SocketAddr>,
        offer: &Offer,
        allow_slow_discover: bool,
    ) -> Result<()> {
        let mut roots = RootCertStore::empty();
        roots.add(self.peer(peer)?)?;
        let (certs, key) = self.credentials()?;
        let config = Arc::new(
            ClientConfig::builder()
                .with_root_certificates(roots)
                .with_client_auth_cert(certs, key)?,
        );
        if let Some(explicit) = address {
            self.push_to_addrs(peer, &config, &[explicit], Duration::from_secs(2), offer)?;
            return Ok(());
        }

        // Ultra-fast path: reuse a warm mTLS keep-alive connection if available (<15ms).
        if let Some((mut pooled, addr)) = self.take_pooled_stream(peer) {
            match self.send_over_stream(peer, &mut pooled, offer) {
                Ok(()) => {
                    self.return_pooled_stream(peer, pooled, addr);
                    peer_registry().upsert(peer, None, addr);
                    return Ok(());
                }
                Err(err) if is_cancelled_err(&err) => return Err(err),
                Err(_) => {
                    // Idle socket closed or remote is 1-shot; fall through to fresh connection.
                }
            }
        }

        // Fast-path (LocalSend pattern): try live PeerRegistry and saved address first
        // with a short connect timeout before paying for mDNS/multicast discovery.
        let mut fast_addrs = peer_registry().addrs_for(peer);
        if let Some(saved) = self.peer_address(peer) {
            if !fast_addrs.contains(&saved) {
                fast_addrs.push(saved);
            }
        }
        let mut last_err = None;
        if !fast_addrs.is_empty() {
            match self.push_to_addrs(peer, &config, &fast_addrs, FAST_CONNECT_TIMEOUT, offer) {
                Ok(used) => {
                    peer_registry().upsert(peer, None, used);
                    return Ok(());
                }
                Err(err) if is_cancelled_err(&err) => return Err(err),
                Err(err) => last_err = Some(err),
            }
        }

        if !allow_slow_discover {
            return Err(last_err
                .unwrap_or_else(|| anyhow!("peer has no cached LAN address for fast path")));
        }

        // Fallback: actively discover via UDP multicast announce + mDNS.
        let discovered: Vec<SocketAddr> = discover(peer)
            .unwrap_or_default()
            .into_iter()
            .filter(|a| !fast_addrs.contains(a))
            .collect();
        if discovered.is_empty() {
            return Err(last_err.unwrap_or_else(|| anyhow!("peer was not found on the local network")));
        }
        let used = self.push_to_addrs(peer, &config, &discovered, Duration::from_secs(2), offer)?;
        peer_registry().upsert(peer, None, used);
        if self.peer_address(peer) != Some(used) {
            let _ = self.set_peer_address(peer, used);
        }
        Ok(())
    }

    /// Sends an offer to all paired peers in parallel so an offline peer never blocks online peers.
    pub fn push_all(&self, offer: &Offer) -> Result<Vec<(String, Result<()>)>> {
        let peers = self.peers()?;
        if peers.is_empty() {
            return Ok(Vec::new());
        }
        let results = thread::scope(|s| {
            let handles: Vec<_> = peers
                .into_iter()
                .map(|id| {
                    s.spawn(move || {
                        let res = self.push(&id, None, offer);
                        (id, res)
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| {
                    h.join()
                        .unwrap_or_else(|_| (String::new(), Err(anyhow!("push worker panicked"))))
                })
                .collect()
        });
        Ok(results)
    }

    /// Parallel hybrid fan-out: tries fast LAN mTLS first, falling back to Cloud Relay per peer.
    /// Files > 24 MiB needing Cloud fallback are uploaded ONCE to `transfer.it` and shared as a link.
    #[cfg(feature = "cloud")]
    pub fn push_all_smart(
        &self,
        offer: &Offer,
        relay: Option<&crate::cloud::RelayHandle>,
    ) -> Result<Vec<(String, Result<()>)>> {
        let peers = self.peers()?;
        if peers.is_empty() {
            return Ok(Vec::new());
        }
        let mode = crate::cloud::AccountState::load(self.root_dir())
            .map(|a| a.sync_mode)
            .unwrap_or_default();

        let mut results: Vec<(String, Result<()>)> = Vec::with_capacity(peers.len());
        let mut fallback_peers: Vec<(String, Option<anyhow::Error>)> = Vec::new();

        if mode == crate::cloud::SyncMode::CloudOnly {
            for id in peers {
                fallback_peers.push((id, None));
            }
        } else {
            let lan_results: Vec<(String, Result<()>)> = thread::scope(|s| {
                let handles: Vec<_> = peers
                    .into_iter()
                    .map(|id| {
                        s.spawn(move || {
                            let cloud_ready = relay.is_some_and(|h| {
                                h.status() == crate::cloud::RelayStatus::Connected
                                    && h.online_devices().iter().any(|d| d == &id)
                            });
                            let res = self.push_inner(&id, None, offer, !cloud_ready);
                            (id, res)
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|h| {
                        h.join()
                            .unwrap_or_else(|_| (String::new(), Err(anyhow!("push worker panicked"))))
                    })
                    .collect()
            });
            for (id, res) in lan_results {
                match res {
                    Ok(()) => results.push((id, Ok(()))),
                    Err(err) if is_cancelled_err(&err) || mode == crate::cloud::SyncMode::LanOnly => {
                        results.push((id, Err(err)));
                    }
                    Err(err) => fallback_peers.push((id, Some(err))),
                }
            }
        }

        if fallback_peers.is_empty() {
            return Ok(results);
        }

        let Some(handle) = relay.filter(|h| h.status() == crate::cloud::RelayStatus::Connected) else {
            for (id, err) in fallback_peers {
                results.push((id, Err(err.unwrap_or_else(|| anyhow!("cloud relay is not active")))));
            }
            return Ok(results);
        };

        let cloud_offer_res: Result<std::borrow::Cow<'_, Offer>> =
            if offer.metadata().bytes() > protocol::MAX_CLOUD_MEDIA as u64
                && matches!(offer.metadata().kind, protocol::Kind::File | protocol::Kind::Video)
                && offer.disk_path().is_some()
            {
                upload_large_for_cloud(offer, "Cloud".to_string()).map(std::borrow::Cow::Owned)
            } else {
                Ok(std::borrow::Cow::Borrowed(offer))
            };

        match cloud_offer_res {
            Ok(cloud_offer) => {
                let cloud_ref = cloud_offer.as_ref();
                let cloud_results: Vec<(String, Result<()>)> = thread::scope(|s| {
                    let handles: Vec<_> = fallback_peers
                        .into_iter()
                        .map(|(id, lan_err)| {
                            s.spawn(move || {
                                let res = handle.push_offer(&id, cloud_ref).map_err(|ce| {
                                    if let Some(le) = lan_err {
                                        ce.context(format!("LAN failed ({le}) and cloud relay failed"))
                                    } else {
                                        ce
                                    }
                                });
                                (id, res)
                            })
                        })
                        .collect();
                    handles
                        .into_iter()
                        .map(|h| {
                            h.join().unwrap_or_else(|_| {
                                (String::new(), Err(anyhow!("cloud push worker panicked")))
                            })
                        })
                        .collect()
                });
                results.extend(cloud_results);
            }
            Err(upload_err) => {
                let msg = format!("{upload_err:#}");
                for (id, _) in fallback_peers {
                    results.push((id, Err(anyhow!("{msg}"))));
                }
            }
        }
        Ok(results)
    }

    /// Hybrid transport: tries fast direct LAN mTLS first (unless `SyncMode::CloudOnly`),
    /// then automatically falls back to E2EE Cloud Relay when signed in & unlocked.
    #[cfg(feature = "cloud")]
    pub fn push_smart(
        &self,
        peer: &str,
        address: Option<SocketAddr>,
        offer: &Offer,
        relay: Option<&crate::cloud::RelayHandle>,
    ) -> Result<()> {
        let mode = crate::cloud::AccountState::load(self.root_dir())
            .map(|a| a.sync_mode)
            .unwrap_or_default();

        if mode != crate::cloud::SyncMode::CloudOnly {
            let cloud_ready = relay.is_some_and(|h| {
                h.status() == crate::cloud::RelayStatus::Connected
                    && h.online_devices().iter().any(|d| d == peer)
            });
            // When Cloud Relay is connected and the target peer is online on Cloud,
            // avoid blocking 2-4s on mDNS/multicast discovery if LAN isn't already known.
            match self.push_inner(peer, address, offer, !cloud_ready) {
                Ok(()) => return Ok(()),
                Err(lan_err) => {
                    if is_cancelled_err(&lan_err) || mode == crate::cloud::SyncMode::LanOnly {
                        return Err(lan_err);
                    }
                    if let Some(handle) = relay {
                        if handle.status() == crate::cloud::RelayStatus::Connected {
                            if cloud_ready {
                                // Opportunistically refresh LAN address in background for future sends.
                                let store_bg = self.clone();
                                let peer_bg = peer.to_string();
                                thread::spawn(move || {
                                    if let Ok(addrs) = discover(&peer_bg) {
                                        if let Some(first) = addrs.into_iter().next() {
                                            peer_registry().upsert(&peer_bg, None, first);
                                            let _ = store_bg.set_peer_address(&peer_bg, first);
                                        }
                                    }
                                });
                            }
                            if offer.metadata().bytes() > protocol::MAX_CLOUD_MEDIA as u64
                                && matches!(offer.metadata().kind, protocol::Kind::File | protocol::Kind::Video)
                                && offer.disk_path().is_some()
                            {
                                let link_offer = upload_large_for_cloud(offer, self.peer_name(peer))?;
                                return handle.push_offer(peer, &link_offer).with_context(|| {
                                    format!("LAN failed ({lan_err}) and cloud relay failed")
                                });
                            }
                            return handle.push_offer(peer, offer).with_context(|| {
                                format!("LAN failed ({lan_err}) and cloud relay failed")
                            });
                        }
                    }
                    return Err(lan_err);
                }
            }
        }

        let handle = relay.context("cloud relay is not active")?;
        if offer.metadata().bytes() > protocol::MAX_CLOUD_MEDIA as u64
            && matches!(offer.metadata().kind, protocol::Kind::File | protocol::Kind::Video)
            && offer.disk_path().is_some()
        {
            let link_offer = upload_large_for_cloud(offer, self.peer_name(peer))?;
            return handle.push_offer(peer, &link_offer);
        }
        handle.push_offer(peer, offer)
    }
}

#[cfg(feature = "cloud")]
fn upload_large_for_cloud(offer: &Offer, peer_name: String) -> Result<Offer> {
    let path = offer
        .disk_path()
        .context("Files over 24 MiB require direct LAN")?;
    let name = offer.disk_filename().unwrap_or("file.bin");
    let guard = std::sync::Mutex::new(TransferGuard::start(
        uuid::Uuid::new_v4().to_string(),
        "send",
        "cloud",
        peer_name,
        format!("Cloud · {name}"),
        offer.metadata().bytes(),
        None,
    ));
    let cancel = Arc::clone(&guard.lock().unwrap().cancel);
    let url = crate::cloud::transferit::upload_file(path, name, Some(&cancel), |done, total| {
        if let Ok(mut g) = guard.lock() {
            g.update(done, total);
        }
    })?;
    Offer::new(protocol::Kind::Url, url.into_bytes())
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
    multicast_stop: Arc<AtomicBool>,
    store: Store,
}

impl Listener {
    pub fn bind(store: Store, address: SocketAddr, advertise: bool) -> Result<Self> {
        let socket = bind_tuned_listener(address)?;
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
        let multicast_stop = Arc::new(AtomicBool::new(false));
        if advertise {
            spawn_multicast_listener(id, dev_name, port, Arc::clone(&multicast_stop));
        }
        Ok(Self {
            socket,
            daemon,
            #[cfg(target_os = "macos")]
            macos_mdns,
            multicast_stop,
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
        self.multicast_stop.store(true, Ordering::Relaxed);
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

/// Sends a best-effort LocalSend-style UDP multicast announcement on `224.0.0.168:43727`.
pub fn send_multicast_announce(id: &str, name: &str, port: u16, announce: bool) {
    let Ok(sock) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) else {
        return;
    };
    let _ = sock.set_multicast_ttl_v4(4);
    let packet = AnnouncePacket {
        id: id.to_string(),
        name: name.to_string(),
        port,
        version: 1,
        announce,
    };
    if let Ok(bytes) = serde_json::to_vec(&packet) {
        let _ = sock.send_to(&bytes, (MULTICAST_ADDR, MULTICAST_PORT));
    }
}

fn spawn_multicast_listener(
    self_id: String,
    dev_name: String,
    service_port: u16,
    stopped: Arc<AtomicBool>,
) {
    let Ok(sock) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, MULTICAST_PORT)) else {
        return;
    };
    if sock
        .join_multicast_v4(&MULTICAST_ADDR, &Ipv4Addr::UNSPECIFIED)
        .is_err()
    {
        return;
    }
    let _ = sock.set_multicast_ttl_v4(4);
    let _ = sock.set_read_timeout(Some(Duration::from_millis(250)));

    // Announce presence immediately on startup.
    let hello = AnnouncePacket {
        id: self_id.clone(),
        name: dev_name.clone(),
        port: service_port,
        version: 1,
        announce: true,
    };
    if let Ok(bytes) = serde_json::to_vec(&hello) {
        let _ = sock.send_to(&bytes, (MULTICAST_ADDR, MULTICAST_PORT));
    }

    thread::spawn(move || {
        let mut buf = [0u8; 1024];
        while !stopped.load(Ordering::Relaxed) {
            let Ok((len, src)) = sock.recv_from(&mut buf) else {
                continue;
            };
            let Ok(pkt) = serde_json::from_slice::<AnnouncePacket>(&buf[..len]) else {
                continue;
            };
            if pkt.id == self_id || pkt.port == 0 {
                continue;
            }
            let peer_addr = SocketAddr::new(src.ip(), pkt.port);
            peer_registry().upsert(&pkt.id, Some(&pkt.name), peer_addr);
            if pkt.announce {
                let reply = AnnouncePacket {
                    id: self_id.clone(),
                    name: dev_name.clone(),
                    port: service_port,
                    version: 1,
                    announce: false,
                };
                if let Ok(bytes) = serde_json::to_vec(&reply) {
                    let _ = sock.send_to(&bytes, src);
                    let _ = sock.send_to(&bytes, (MULTICAST_ADDR, MULTICAST_PORT));
                }
            }
        }
    });
}

fn receive_connection(
    store: &Store,
    socket: TcpStream,
    events: &mpsc::SyncSender<Event>,
) -> Result<()> {
    let peer_ip = socket.peer_addr().ok().map(|a| a.ip());
    socket.set_nonblocking(false)?;
    let _ = socket.set_nodelay(true);
    let sock_ref = socket2::SockRef::from(&socket);
    let _ = sock_ref.set_recv_buffer_size(TCP_SOCKET_BUF_SIZE);
    let _ = sock_ref.set_send_buffer_size(TCP_SOCKET_BUF_SIZE);
    set_timeouts(&socket)?;
    let mut connection = ServerConnection::new(store.server_config()?)?;
    connection.set_buffer_limit(Some(TLS_BUF_LIMIT));
    let stream = StreamOwned::new(connection, socket);
    let mut reader = BufReader::with_capacity(STREAM_BUF_SIZE, stream);
    let mut handled_any = false;

    // Keep-Alive loop: supports both 1-shot legacy clients (clean EOF on 2nd read)
    // and persistent mTLS pooled clients for ~10ms consecutive syncs.
    loop {
        let metadata = match protocol::read_metadata(&mut reader) {
            Ok(m) => m,
            Err(err) if handled_any => {
                // Clean close or idle timeout after handling at least one offer.
                let is_eof = err.chain().any(|cause| {
                    cause
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|ioe| {
                            matches!(
                                ioe.kind(),
                                std::io::ErrorKind::UnexpectedEof
                                    | std::io::ErrorKind::ConnectionReset
                                    | std::io::ErrorKind::BrokenPipe
                                    | std::io::ErrorKind::WouldBlock
                                    | std::io::ErrorKind::TimedOut
                            )
                        })
                });
                if is_eof {
                    return Ok(());
                }
                return Err(err.context("reading offer metadata"));
            }
            Err(err) => return Err(err.context("reading offer metadata")),
        };
        let certificate = reader
            .get_ref()
            .conn
            .peer_certificates()
            .and_then(|chain| chain.first())
            .context("missing authenticated peer certificate")?;
        let peer = fingerprint(certificate.as_ref());
        store.peer(&peer)?;
        if let Some(ip) = peer_ip {
            let learned = SocketAddr::new(ip, SERVICE_PORT);
            peer_registry().upsert(&peer, None, learned);
            if store.peer_address(&peer) != Some(learned) {
                let _ = store.set_peer_address(&peer, learned);
            }
        }
        let kind_str = format!("{:?}", metadata.kind).to_ascii_lowercase();
        let recv_sock = reader.get_ref().sock.try_clone().ok();
        let mut guard = TransferGuard::start(
            uuid::Uuid::new_v4().to_string(),
            "recv",
            &kind_str,
            store.peer_name(&peer),
            format!("{:?}", metadata.kind),
            metadata.bytes(),
            recv_sock,
        );
        let cancel = Arc::clone(&guard.cancel);
        events.try_send(Event::Begin(metadata.clone()))?;
        let offer = if metadata.bytes() > protocol::STREAM_DISK_THRESHOLD
            && matches!(metadata.kind, protocol::Kind::File | protocol::Kind::Video)
        {
            let dest_dir = lan_downloads_dir(store);
            protocol::receive_to_file(
                &mut reader,
                metadata,
                &dest_dir,
                Some(&cancel),
                |done, total| guard.update(done, total),
            )?
        } else {
            protocol::receive_with_progress(
                &mut reader,
                metadata,
                Some(&cancel),
                |done, total| guard.update(done, total),
            )?
        };
        drop(guard);
        store.peer(&peer)?;
        let (complete, result) = mpsc::sync_channel(1);
        events.try_send(Event::Ready { offer, complete })?;
        let accepted = result.recv_timeout(TIMEOUT).unwrap_or(false);
        let stream_mut = reader.get_mut();
        protocol::write_json(stream_mut, &accepted)?;
        stream_mut.flush()?;
        handled_any = true;
    }
}

fn discover(peer: &str) -> Result<Vec<SocketAddr>> {
    // Trigger a UDP multicast probe so any active peer replies into peer_registry().
    send_multicast_announce("", &local_device_name(), SERVICE_PORT, true);
    let daemon = ServiceDaemon::new()?;
    let receiver = daemon.browse(SERVICE)?;
    let deadline = Instant::now() + DISCOVERY_TIMEOUT;
    let result = loop {
        let cached = peer_registry().addrs_for(peer);
        if !cached.is_empty() {
            break Ok(cached);
        }
        let wait = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(120));
        if wait.is_zero() {
            break Err(anyhow!("peer was not found on the local network"));
        }
        match receiver.recv_timeout(wait) {
            Ok(ServiceEvent::ServiceResolved(info))
                if info.get_property_val_str("id") == Some(peer) =>
            {
                let addresses: Vec<_> = info
                    .get_addresses_v4()
                    .into_iter()
                    .map(|ip| SocketAddr::new(IpAddr::V4(ip), info.get_port()))
                    .collect();
                if !addresses.is_empty() {
                    let name = info.get_property_val_str("name");
                    for &addr in &addresses {
                        peer_registry().upsert(peer, name, addr);
                    }
                    break Ok(addresses);
                }
            }
            Ok(_) | Err(_) if Instant::now() < deadline => {}
            _ => break Err(anyhow!("peer was not found on the local network")),
        }
    };
    let _ = daemon.shutdown();
    result
}

static DEVICE_NAME_OVERRIDE: std::sync::OnceLock<std::sync::RwLock<String>> =
    std::sync::OnceLock::new();

pub fn set_local_device_name(name: &str) {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return;
    }
    let lock = DEVICE_NAME_OVERRIDE.get_or_init(|| std::sync::RwLock::new(String::new()));
    if let Ok(mut guard) = lock.write() {
        *guard = trimmed.to_string();
    }
}

pub fn local_device_name() -> String {
    if let Some(lock) = DEVICE_NAME_OVERRIDE.get() {
        if let Ok(guard) = lock.read() {
            if !guard.is_empty() {
                return guard.clone();
            }
        }
    }
    #[cfg(target_os = "android")]
    {
        for prop in ["ro.product.marketname", "ro.product.model"] {
            if let Ok(out) = std::process::Command::new("/system/bin/getprop")
                .arg(prop)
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
    }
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

/// Scans the local network for nearby ICOPY devices using 3-layer LocalSend-style discovery:
/// 1) Live PeerRegistry + UDP Multicast announce (`224.0.0.168:43727`),
/// 2) mDNS (`_icopy._tcp.local.` + macOS `dns-sd`),
/// 3) Bounded parallel `/24` subnet info probe fallback when multicast/mDNS yield no peers.
pub fn scan_lan(self_id: &str, timeout: Duration) -> Result<Vec<DiscoveredPeer>> {
    // Trigger fresh UDP multicast responses into PeerRegistry.
    send_multicast_announce(self_id, &local_device_name(), SERVICE_PORT, true);

    let mut found = std::collections::BTreeMap::<String, DiscoveredPeer>::new();
    let merge_peer = |found: &mut std::collections::BTreeMap<String, DiscoveredPeer>,
                      peer: DiscoveredPeer| {
        if peer.id == self_id || peer.address.ip().is_unspecified() {
            return;
        }
        peer_registry().upsert(&peer.id, Some(&peer.name), peer.address);
        let should_insert = match found.get(&peer.id) {
            None => true,
            Some(existing) => {
                existing.name.starts_with("Device ") && !peer.name.starts_with("Device ")
            }
        };
        if should_insert {
            found.insert(peer.id.clone(), peer);
        }
    };

    for peer in peer_registry().snapshot(self_id) {
        merge_peer(&mut found, peer);
    }

    if let Ok(daemon) = ServiceDaemon::new() {
        if let Ok(receiver) = daemon.browse(SERVICE) {
            let deadline = Instant::now() + timeout;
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
                    merge_peer(
                        &mut found,
                        DiscoveredPeer {
                            id,
                            name,
                            address: SocketAddr::new(IpAddr::V4(ip), info.get_port()),
                        },
                    );
                }
            }
        }
        let _ = daemon.shutdown();
    }

    // Collect any UDP multicast responses that arrived during the mDNS window.
    for peer in peer_registry().snapshot(self_id) {
        merge_peer(&mut found, peer);
    }

    #[cfg(target_os = "macos")]
    {
        for peer in scan_lan_macos_dnssd(self_id) {
            merge_peer(&mut found, peer);
        }
    }

    // Layer 3 fallback: if multicast/mDNS are blocked or on an offline hotspot subnet
    // (Android 192.168.49.x, Windows 192.168.137.x, macOS 192.168.2.x, iPhone 172.20.10.x),
    // sweep active local /24 subnets.
    if found.is_empty() {
        for local_ip in detect_all_local_ipv4() {
            for peer in scan_subnet_fallback(self_id, local_ip) {
                merge_peer(&mut found, peer);
            }
        }
    }

    Ok(found.into_values().collect())
}

/// Returns all active non-loopback, non-link-local IPv4 addresses on this machine,
/// including offline Wi-Fi Direct / Personal Hotspot subnets with no Internet gateway.
pub fn detect_all_local_ipv4() -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    let probes = [
        Ipv4Addr::new(192, 0, 2, 1),     // Default route
        Ipv4Addr::new(192, 168, 49, 1),  // Android Wi-Fi Direct
        Ipv4Addr::new(192, 168, 43, 1),  // Android Hotspot
        Ipv4Addr::new(172, 20, 10, 1),   // iOS Personal Hotspot
        Ipv4Addr::new(192, 168, 137, 1), // Windows Mobile Hotspot
        Ipv4Addr::new(192, 168, 1, 1),   // Common LAN
        Ipv4Addr::new(10, 0, 0, 1),      // Common LAN / VM bridge
    ];
    for target in probes {
        if let Some(v4) = detect_local_ipv4_for_target(target) {
            if !v4.is_loopback() && !v4.is_unspecified() && !v4.is_link_local() && !out.contains(&v4)
            {
                out.push(v4);
            }
        }
    }
    out
}

fn detect_local_ipv4_for_target(target: Ipv4Addr) -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    sock.connect((target, 80)).ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(v4) if !v4.is_loopback() && !v4.is_unspecified() => Some(v4),
        _ => None,
    }
}

pub fn detect_local_ipv4() -> Option<Ipv4Addr> {
    detect_all_local_ipv4().into_iter().next()
}

/// Probes a single `PIN_PORT` endpoint with `action = "info"` (LocalSend `/info` equivalent).
pub fn probe_peer_info(addr: SocketAddr, timeout: Duration) -> Option<DiscoveredPeer> {
    let mut socket = TcpStream::connect_timeout(&addr, timeout).ok()?;
    let _ = socket.set_nodelay(true);
    let _ = socket.set_read_timeout(Some(timeout));
    let _ = socket.set_write_timeout(Some(timeout));
    protocol::write_json(
        &mut socket,
        &PinRequest {
            action: Some("info".to_string()),
            pin: String::new(),
            cert_b64: String::new(),
            device_name: None,
        },
    )
    .ok()?;
    let _ = socket.flush();
    let resp: PinResponse = protocol::read_json(&mut socket).ok()?;
    if !resp.ok {
        return None;
    }
    let id = resp.peer_id?;
    if id.len() != 64 {
        return None;
    }
    let port = resp.service_port.unwrap_or(SERVICE_PORT);
    let name = resp
        .device_name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("Device {}", &id[..id.len().min(6)].to_uppercase()));
    Some(DiscoveredPeer {
        id,
        name,
        address: SocketAddr::new(addr.ip(), port),
    })
}

fn scan_subnet_fallback(self_id: &str, local_ip: Ipv4Addr) -> Vec<DiscoveredPeer> {
    let [a, b, c, own_last] = local_ip.octets();
    let cursor = AtomicUsize::new(1);
    let found = std::sync::Mutex::new(Vec::new());
    let timeout = Duration::from_millis(220);

    thread::scope(|s| {
        for _ in 0..32 {
            s.spawn(|| loop {
                let host = cursor.fetch_add(1, Ordering::Relaxed);
                if host >= 255 {
                    break;
                }
                if host as u8 == own_last {
                    continue;
                }
                let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(a, b, c, host as u8)), PIN_PORT);
                if let Some(peer) = probe_peer_info(target, timeout) {
                    if peer.id != self_id {
                        if let Ok(mut list) = found.lock() {
                            list.push(peer);
                        }
                    }
                }
            });
        }
    });

    found.into_inner().unwrap_or_default()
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
    #[serde(default)]
    action: Option<String>,
    #[serde(default)]
    pin: String,
    #[serde(default)]
    cert_b64: String,
    #[serde(default)]
    device_name: Option<String>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct ActivePin {
    pub pin: String,
    pub requester_name: Option<String>,
    pub expires_at: u64,
    #[serde(skip)]
    pub attempts: u8,
    #[serde(skip)]
    pub pending_decision: Option<Arc<(std::sync::Mutex<Option<bool>>, std::sync::Condvar)>>,
}

impl ActivePin {
    pub fn is_approval(&self) -> bool {
        self.pending_decision.is_some()
    }
}

pub type PinSlot = Arc<std::sync::Mutex<Option<ActivePin>>>;

/// Responds to a pending 1-tap pairing approval request (`true` = accept, `false` = decline).
pub fn respond_pair_request(slot: &PinSlot, accept: bool) -> bool {
    let decision = {
        let mut guard = slot.lock().unwrap();
        guard
            .as_ref()
            .and_then(|ap| ap.pending_decision.clone())
            .inspect(|_| {
                *guard = None;
            })
    };
    if let Some(pair) = decision {
        let (lock, cvar) = &*pair;
        if let Ok(mut state) = lock.lock() {
            *state = Some(accept);
            cvar.notify_all();
            return true;
        }
    }
    false
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Generates a fresh 6-digit PIN (120s TTL) inside a shared `PinSlot`.
pub fn activate_pin(slot: &PinSlot, requester_name: Option<String>) -> Result<ActivePin> {
    let pin = generate_six_digit_pin()?;
    let active = ActivePin {
        pin,
        requester_name,
        expires_at: unix_now() + 120,
        attempts: 0,
        pending_decision: None,
    };
    if let Ok(mut guard) = slot.lock() {
        *guard = Some(active.clone());
    }
    Ok(active)
}

/// Starts the always-on PIN pairing & info listener on `0.0.0.0:PIN_PORT` (43729).
/// Handles connections concurrently (up to 8 workers) so slow clients never block pairing.
pub fn spawn_pin_service(store: Store, slot: PinSlot) -> Result<()> {
    spawn_pin_service_on(store, slot, SocketAddr::from(([0, 0, 0, 0], PIN_PORT)))?;
    Ok(())
}

pub fn spawn_pin_service_on(
    store: Store,
    slot: PinSlot,
    bind_addr: SocketAddr,
) -> Result<SocketAddr> {
    let listener = TcpListener::bind(bind_addr)
        .with_context(|| format!("binding auto-PIN listener on {bind_addr}"))?;
    let local_addr = listener.local_addr()?;
    let workers = Arc::new(AtomicUsize::new(0));
    thread::spawn(move || {
        for incoming in listener.incoming() {
            let Ok((socket, peer_addr)) = incoming.map(|s| {
                let addr = s
                    .peer_addr()
                    .unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], 0)));
                (s, addr)
            }) else {
                continue;
            };
            if workers.load(Ordering::Relaxed) >= 8 {
                continue;
            }
            workers.fetch_add(1, Ordering::Relaxed);
            let workers = Arc::clone(&workers);
            let store = store.clone();
            let slot = Arc::clone(&slot);
            thread::spawn(move || {
                handle_pin_connection(&store, &slot, socket, peer_addr);
                workers.fetch_sub(1, Ordering::Relaxed);
            });
        }
    });
    Ok(local_addr)
}

fn handle_pin_connection(
    store: &Store,
    slot: &PinSlot,
    mut socket: TcpStream,
    peer_addr: SocketAddr,
) {
    let _ = socket.set_nodelay(true);
    let _ = set_timeouts(&socket);
    let Ok(req) = protocol::read_json::<PinRequest>(&mut socket) else {
        return;
    };
    if req.action.as_deref() == Some("info") {
        let _ = protocol::write_json(
            &mut socket,
            &PinResponse {
                ok: true,
                cert_b64: None,
                device_name: Some(local_device_name()),
                peer_id: store.fingerprint().ok(),
                service_port: Some(SERVICE_PORT),
                error: None,
            },
        );
        let _ = socket.flush();
        return;
    }
    if req.action.as_deref() == Some("cancel_pin") {
        let pending = {
            let mut guard = slot.lock().unwrap();
            guard.take().and_then(|ap| ap.pending_decision)
        };
        if let Some(pair) = pending {
            let (lock, cvar) = &*pair;
            if let Ok(mut st) = lock.lock() {
                *st = Some(false);
                cvar.notify_all();
            }
        }
        let _ = protocol::write_json(
            &mut socket,
            &PinResponse::ok_named(local_device_name()),
        );
        let _ = socket.flush();
        return;
    }
    if req.action.as_deref() == Some("pair_request") {
        let requester = req
            .device_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| Some(peer_addr.ip().to_string()));
        let cert_der = match URL_SAFE_NO_PAD.decode(req.cert_b64.trim()) {
            Ok(der) if !der.is_empty() && der.len() <= 4096 => der,
            _ => {
                let _ = protocol::write_json(&mut socket, &PinResponse::err("invalid peer certificate"));
                let _ = socket.flush();
                return;
            }
        };
        let decision = Arc::new((std::sync::Mutex::new(None::<bool>), std::sync::Condvar::new()));
        {
            let mut guard = slot.lock().unwrap();
            if let Some(prev) = guard.take().and_then(|ap| ap.pending_decision) {
                let (lock, cvar) = &*prev;
                if let Ok(mut st) = lock.lock() {
                    *st = Some(false);
                    cvar.notify_all();
                }
            }
            *guard = Some(ActivePin {
                pin: String::new(),
                requester_name: requester.clone(),
                expires_at: unix_now() + 60,
                attempts: 0,
                pending_decision: Some(Arc::clone(&decision)),
            });
        }
        let (lock, cvar) = &*decision;
        let accepted = {
            let guard = lock.lock().unwrap();
            let (result, _) = cvar
                .wait_timeout_while(guard, Duration::from_secs(60), |v| v.is_none())
                .unwrap();
            *result
        };
        // Ensure slot is cleared if it timed out without user response.
        if accepted.is_none() {
            let mut guard = slot.lock().unwrap();
            if guard
                .as_ref()
                .and_then(|ap| ap.pending_decision.as_ref())
                .is_some_and(|p| Arc::ptr_eq(p, &decision))
            {
                *guard = None;
            }
        }
        match accepted {
            Some(true) => match (store.trust_der(&cert_der), store.certificate_der()) {
                (Ok(peer_id), Ok(my_der)) => {
                    if let Some(name) = requester.as_deref() {
                        let _ = store.set_peer_name(&peer_id, name);
                    }
                    let peer_service = SocketAddr::new(peer_addr.ip(), SERVICE_PORT);
                    let _ = store.set_peer_address(&peer_id, peer_service);
                    peer_registry().upsert(&peer_id, requester.as_deref(), peer_service);
                    let _ = protocol::write_json(
                        &mut socket,
                        &PinResponse {
                            ok: true,
                            cert_b64: Some(URL_SAFE_NO_PAD.encode(my_der)),
                            device_name: Some(local_device_name()),
                            peer_id: None,
                            service_port: None,
                            error: None,
                        },
                    );
                }
                (Err(e), _) | (_, Err(e)) => {
                    let _ = protocol::write_json(&mut socket, &PinResponse::err(&e.to_string()));
                }
            },
            Some(false) => {
                let _ = protocol::write_json(&mut socket, &PinResponse::err("declined"));
            }
            None => {
                let _ = protocol::write_json(&mut socket, &PinResponse::err("timed out"));
            }
        }
        let _ = socket.flush();
        return;
    }
    if req.action.as_deref() == Some("check_trust") {
        let resp = match URL_SAFE_NO_PAD
            .decode(req.cert_b64.trim())
            .ok()
            .and_then(|der| store.peers().ok().map(|list| list.contains(&fingerprint(&der))))
        {
            Some(true) => PinResponse::ok_named(local_device_name()),
            Some(false) => PinResponse::err("not_trusted"),
            None => PinResponse::err("busy"),
        };
        let _ = protocol::write_json(&mut socket, &resp);
        let _ = socket.flush();
        return;
    }
    if req.action.as_deref() == Some("revoke") {
        if let Ok(der) = URL_SAFE_NO_PAD.decode(req.cert_b64.trim()) {
            let caller_id = fingerprint(&der);
            if store.peer(&caller_id).is_ok() {
                let _ = store.revoke(&caller_id);
            }
        }
        let _ = protocol::write_json(&mut socket, &PinResponse::ok_named(local_device_name()));
        let _ = socket.flush();
        return;
    }
    if req.action.as_deref() == Some("request") {
        let requester = req
            .device_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let resp = match activate_pin(slot, requester) {
            Ok(_) => PinResponse::ok_named(local_device_name()),
            Err(e) => PinResponse::err(&e.to_string()),
        };
        let _ = protocol::write_json(&mut socket, &resp);
        let _ = socket.flush();
        return;
    }

    // Verify submitted 6-digit PIN against active slot.
    let clean_pin: String = req.pin.chars().filter(|c| c.is_ascii_digit()).collect();
    let now = unix_now();
    let pin_check = {
        let mut guard = slot.lock().unwrap();
        match guard.as_mut() {
            None => Err("no active PIN on this device"),
            Some(active) if now > active.expires_at => {
                *guard = None;
                Err("PIN expired")
            }
            Some(active) => {
                active.attempts = active.attempts.saturating_add(1);
                let matched = clean_pin.len() == active.pin.len()
                    && clean_pin
                        .bytes()
                        .zip(active.pin.bytes())
                        .fold(0u8, |acc, (a, b)| acc | (a ^ b))
                        == 0;
                if matched {
                    *guard = None;
                    Ok(())
                } else {
                    if active.attempts >= 3 {
                        *guard = None;
                    }
                    Err("invalid PIN")
                }
            }
        }
    };
    if let Err(msg) = pin_check {
        let _ = protocol::write_json(&mut socket, &PinResponse::err(msg));
        let _ = socket.flush();
        return;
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
            let peer_service = SocketAddr::new(peer_addr.ip(), SERVICE_PORT);
            let _ = store.set_peer_address(&peer_id, peer_service);
            peer_registry().upsert(&peer_id, req.device_name.as_deref(), peer_service);
            let _ = protocol::write_json(
                &mut socket,
                &PinResponse {
                    ok: true,
                    cert_b64: Some(URL_SAFE_NO_PAD.encode(my_der)),
                    device_name: Some(local_device_name()),
                    peer_id: None,
                    service_port: None,
                    error: None,
                },
            );
        }
        (Err(e), _) | (_, Err(e)) => {
            let _ = protocol::write_json(&mut socket, &PinResponse::err(&e.to_string()));
        }
    }
    let _ = socket.flush();
}

/// Polls each paired peer that has a saved LAN address using `action = "check_trust"`.
/// If a reachable peer explicitly replies `not_trusted`, automatically removes that peer
/// locally so 1-sided revocations always stay in sync on both devices.
pub fn sync_peer_trust(store: &Store) -> Vec<String> {
    let mut removed = Vec::new();
    let Ok(my_der) = store.certificate_der() else {
        return removed;
    };
    let my_b64 = URL_SAFE_NO_PAD.encode(my_der);
    let Ok(peers) = store.peers() else {
        return removed;
    };
    for peer_id in peers {
        let Some(addr) = store.peer_address(&peer_id) else {
            continue;
        };
        let target = SocketAddr::new(addr.ip(), PIN_PORT);
        let Ok(mut socket) = TcpStream::connect_timeout(&target, Duration::from_millis(900)) else {
            continue;
        };
        let _ = socket.set_read_timeout(Some(Duration::from_millis(900)));
        let _ = socket.set_write_timeout(Some(Duration::from_millis(900)));
        if protocol::write_json(
            &mut socket,
            &PinRequest {
                action: Some("check_trust".to_string()),
                pin: String::new(),
                cert_b64: my_b64.clone(),
                device_name: Some(local_device_name()),
            },
        )
        .is_err()
        {
            continue;
        }
        let _ = socket.flush();
        if let Ok(resp) = protocol::read_json::<PinResponse>(&mut socket) {
            if !resp.ok && resp.error.as_deref() == Some("not_trusted") {
                if store.revoke(&peer_id).is_ok() {
                    removed.push(peer_id);
                }
            }
        }
    }
    removed
}

/// Best-effort notification telling a peer on the LAN to also remove this device
/// from its paired list when the user clicks Revoke/Unpair on this side.
pub fn notify_peer_revoke(store: &Store, peer_id: &str) {
    let Some(addr) = store.peer_address(peer_id) else {
        return;
    };
    let Ok(my_der) = store.certificate_der() else {
        return;
    };
    let target = SocketAddr::new(addr.ip(), PIN_PORT);
    let Ok(mut socket) = TcpStream::connect_timeout(&target, Duration::from_millis(1500)) else {
        return;
    };
    let _ = socket.set_read_timeout(Some(Duration::from_millis(1500)));
    let _ = socket.set_write_timeout(Some(Duration::from_millis(1500)));
    let _ = protocol::write_json(
        &mut socket,
        &PinRequest {
            action: Some("revoke".to_string()),
            pin: String::new(),
            cert_b64: URL_SAFE_NO_PAD.encode(my_der),
            device_name: Some(local_device_name()),
        },
    );
    let _ = socket.flush();
    let _ = protocol::read_json::<PinResponse>(&mut socket);
}

/// Tells a remote peer to dismiss its active 6-digit PIN popup when the requester cancels.
pub fn cancel_pin_on_peer(ip: IpAddr) {
    let target = SocketAddr::new(ip, PIN_PORT);
    let Ok(mut socket) = TcpStream::connect_timeout(&target, Duration::from_millis(1200)) else {
        return;
    };
    let _ = socket.set_read_timeout(Some(Duration::from_millis(1200)));
    let _ = socket.set_write_timeout(Some(Duration::from_millis(1200)));
    let _ = protocol::write_json(
        &mut socket,
        &PinRequest {
            action: Some("cancel_pin".to_string()),
            pin: String::new(),
            cert_b64: String::new(),
            device_name: Some(local_device_name()),
        },
    );
    let _ = socket.flush();
    let _ = protocol::read_json::<PinResponse>(&mut socket);
}

/// Asks a peer on the LAN to automatically pop up a fresh 6-digit pairing PIN on its screen.
pub fn request_pin_on_peer(ip: IpAddr) -> Result<Option<String>> {
    request_pin_on_addr(SocketAddr::new(ip, PIN_PORT))
}

pub fn request_pin_on_addr(addr: SocketAddr) -> Result<Option<String>> {
    let mut socket = TcpStream::connect_timeout(&addr, Duration::from_secs(3))
        .with_context(|| format!("connecting to {addr}"))?;
    set_timeouts(&socket)?;
    protocol::write_json(
        &mut socket,
        &PinRequest {
            action: Some("request".to_string()),
            pin: String::new(),
            cert_b64: String::new(),
            device_name: Some(local_device_name()),
        },
    )?;
    socket.flush()?;
    let resp: PinResponse = protocol::read_json(&mut socket)?;
    ensure!(
        resp.ok,
        "{}",
        resp.error.unwrap_or_else(|| "peer rejected PIN request".to_string())
    );
    Ok(resp.device_name)
}

#[derive(serde::Deserialize, serde::Serialize)]
struct PinResponse {
    ok: bool,
    cert_b64: Option<String>,
    #[serde(default)]
    device_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    peer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    service_port: Option<u16>,
    error: Option<String>,
}

impl PinResponse {
    fn ok_named(device_name: String) -> Self {
        Self {
            ok: true,
            cert_b64: None,
            device_name: Some(device_name),
            peer_id: None,
            service_port: None,
            error: None,
        }
    }

    fn err(msg: &str) -> Self {
        Self {
            ok: false,
            cert_b64: None,
            device_name: None,
            peer_id: None,
            service_port: None,
            error: Some(msg.to_string()),
        }
    }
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
                let _ = protocol::write_json(&mut socket, &PinResponse::err("invalid PIN"));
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
                            peer_id: None,
                            service_port: None,
                            error: None,
                        },
                    );
                    let _ = socket.flush();
                    break;
                }
                (Err(e), _) | (_, Err(e)) => {
                    let _ = protocol::write_json(&mut socket, &PinResponse::err(&e.to_string()));
                    let _ = socket.flush();
                }
            }
        }
    });

    Ok((pin, local_addr))
}

/// Sends a 1-tap pairing approval request to a peer on the LAN and waits for Accept/Decline.
pub fn request_direct_pair(store: &Store, ip: IpAddr) -> Result<String> {
    request_direct_pair_addr(store, SocketAddr::new(ip, PIN_PORT))
}

pub fn request_direct_pair_addr(store: &Store, addr: SocketAddr) -> Result<String> {
    let mut socket = TcpStream::connect_timeout(&addr, Duration::from_secs(3))
        .with_context(|| format!("connecting to {addr}"))?;
    let _ = socket.set_nodelay(true);
    socket.set_write_timeout(Some(Duration::from_secs(5)))?;
    socket.set_read_timeout(Some(Duration::from_secs(65)))?;
    let my_cert = URL_SAFE_NO_PAD.encode(store.certificate_der()?);
    protocol::write_json(
        &mut socket,
        &PinRequest {
            action: Some("pair_request".to_string()),
            pin: String::new(),
            cert_b64: my_cert,
            device_name: Some(local_device_name()),
        },
    )?;
    socket.flush()?;
    let resp: PinResponse = protocol::read_json(&mut socket)?;
    ensure!(
        resp.ok,
        "{}",
        resp.error
            .unwrap_or_else(|| "connection declined".to_string())
    );
    let peer_b64 = resp.cert_b64.context("missing peer certificate")?;
    let peer_der = URL_SAFE_NO_PAD.decode(peer_b64.trim())?;
    let peer_id = store.trust_der(&peer_der)?;
    if let Some(name) = resp.device_name.as_deref() {
        let _ = store.set_peer_name(&peer_id, name);
    }
    let peer_service = SocketAddr::new(addr.ip(), SERVICE_PORT);
    let _ = store.set_peer_address(&peer_id, peer_service);
    peer_registry().upsert(&peer_id, resp.device_name.as_deref(), peer_service);
    Ok(peer_id)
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
            action: Some("verify".to_string()),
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

/// Builds a compact `icopy://pair?ip=...&pin=...&name=...` URI for instant QR code pairing.
pub fn build_pair_qr_uri(ip: IpAddr, pin: &str, name: &str) -> String {
    let mut url = url::Url::parse("icopy://pair").expect("valid static icopy pair url");
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("ip", &ip.to_string());
        q.append_pair("pin", pin);
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            q.append_pair("name", trimmed);
        }
    }
    url.to_string()
}

/// Parses an `icopy://pair?ip=...&pin=...(&name=...)` QR payload.
pub fn parse_pair_qr_uri(raw: &str) -> Result<(IpAddr, String, Option<String>)> {
    let parsed = url::Url::parse(raw.trim()).context("invalid pairing QR code")?;
    ensure!(
        parsed.scheme().eq_ignore_ascii_case("icopy")
            && parsed.host_str().map(|h| h.eq_ignore_ascii_case("pair")).unwrap_or(false),
        "invalid ICOPY pairing QR code"
    );
    let mut ip: Option<IpAddr> = None;
    let mut pin: Option<String> = None;
    let mut name: Option<String> = None;
    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "ip" => ip = v.trim().parse().ok(),
            "pin" => {
                let digits: String = v.chars().filter(|c| c.is_ascii_digit()).collect();
                if digits.len() == 6 {
                    pin = Some(digits);
                }
            }
            "name" => {
                let n = v.trim();
                if !n.is_empty() {
                    name = Some(n.to_string());
                }
            }
            _ => {}
        }
    }
    let ip = ip.context("missing or invalid IP in pairing QR code")?;
    let pin = pin.context("missing or invalid 6-digit PIN in pairing QR code")?;
    Ok((ip, pin, name))
}

/// Pairs with a peer directly from a scanned `icopy://pair?ip=...&pin=...` QR payload.
pub fn pair_with_qr(store: &Store, payload: &str) -> Result<String> {
    let (ip, pin, _name) = parse_pair_qr_uri(payload)?;
    pair_with_pin(store, ip, &pin)
}
