use anyhow::{bail, Context, Result};
use arboard::{Clipboard, ImageData};
use icopy::{
    i18n,
    lan::{desktop_store, Event, Listener, Store},
    protocol::{self, Kind, Offer},
    state::{ClipboardState, Ticket},
};
#[cfg(feature = "continuity-experimental")]
use icopy::continuity;
use std::{
    borrow::Cow,
    collections::HashMap,
    io::Cursor,
    net::SocketAddr,
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

struct ListenOptions {
    manual: bool,
    watch_safari: bool,
    auto_open_handoff: bool,
    ui_port: Option<u16>,
    open_ui: bool,
}

pub fn run() -> Result<()> {
    let store = desktop_store()?;
    let (cli_lang, args) = parse_global_args(std::env::args().skip(1).collect());
    i18n::init(store.root_dir(), cli_lang.as_deref());

    let arguments: Vec<_> = args.iter().map(String::as_str).collect();
    match arguments.as_slice() {
        ["identity"] => {
            let fingerprint = store.fingerprint()?;
            let code = store.pairing_code()?;
            println!(
                "{}",
                i18n::tf(
                    "cli.identity",
                    &[("fingerprint", &fingerprint), ("code", &code)],
                )
            );
        }
        ["inspect", code] => println!("{}", Store::inspect(code)?),
        ["pair", code, fingerprint] => {
            let id = store.trust(code, fingerprint)?;
            println!("{}", i18n::tf("cli.paired", &[("id", &id)]));
        }
        ["peers"] => {
            let peers = store.peers()?;
            if peers.is_empty() {
                println!("{}", i18n::t("cli.no_peers"));
            } else {
                peers.iter().for_each(|id| println!("{id}"));
            }
        }
        ["revoke", peer] => {
            store.revoke(peer)?;
            println!("{}", i18n::tf("cli.revoked", &[("id", peer)]));
        }
        ["set-addr", peer, addr] => {
            let parsed: SocketAddr = addr.parse()?;
            store.set_peer_address(peer, parsed)?;
            println!("{peer} -> {parsed}");
        }
        ["send-text", peer, text] => store.push(peer, None, &text_offer(text)?)?,
        ["send-image", peer, file] => {
            anyhow::ensure!(
                std::fs::metadata(file)?.len() <= protocol::MAX_IMAGE as u64,
                "{}",
                i18n::t("cli.image_exceeds_limit")
            );
            store.push(peer, None, &Offer::new(Kind::Image, std::fs::read(file)?)?)?;
        }
        ["send", peer] | ["send", peer, _] => {
            let address = arguments.get(2).map(|arg| arg.parse()).transpose()?;
            let offer = read_clipboard(&mut Clipboard::new()?)?
                .with_context(|| i18n::t("cli.no_clipboard"))?;
            store.push(peer, address, &offer)?;
        }
        ["handoff", peer] => {
            let url = resolve_handoff_url(None)?;
            let offer = Offer::handoff(&url)?;
            store.push(peer, None, &offer)?;
            println!(
                "{}",
                i18n::tf("cli.handoff_sent", &[("peer", peer), ("url", &url)])
            );
        }
        ["handoff", peer, url] => {
            let url = resolve_handoff_url(Some(url))?;
            let offer = Offer::handoff(&url)?;
            store.push(peer, None, &offer)?;
            println!(
                "{}",
                i18n::tf("cli.handoff_sent", &[("peer", peer), ("url", &url)])
            );
        }
        ["lang"] => {
            let info = i18n::current();
            println!(
                "{}",
                i18n::tf(
                    "cli.lang_current",
                    &[("code", &info.code), ("name", &info.name)],
                )
            );
        }
        ["lang", "list"] => {
            let dir = i18n::external_dir();
            let dir_str = dir.to_string_lossy();
            println!(
                "{}",
                i18n::tf("cli.lang_list_header", &[("dir", &dir_str)])
            );
            let active = i18n::current();
            for locale in i18n::available() {
                let marker = if locale.code == active.code { "*" } else { " " };
                println!("  {marker} {} - {}", locale.code, locale.name);
            }
        }
        ["lang", "auto"] => {
            let info = i18n::set_auto(store.root_dir())?;
            println!(
                "{}",
                i18n::tf(
                    "cli.lang_auto",
                    &[("code", &info.code), ("name", &info.name)],
                )
            );
        }
        ["lang", code] => {
            let info = i18n::set_language(store.root_dir(), code)?;
            println!(
                "{}",
                i18n::tf(
                    "cli.lang_set",
                    &[("code", &info.code), ("name", &info.name)],
                )
            );
        }
        #[cfg(feature = "cloud")]
        ["auth"] | ["auth", "status"] => {
            let acc = icopy::cloud::AccountState::load(store.root_dir())?;
            println!(
                "signed_in={} unlocked={} email={} server={} mode={:?} devices={}",
                acc.is_signed_in(),
                acc.is_unlocked(),
                acc.email.as_deref().unwrap_or("-"),
                acc.server_url,
                acc.sync_mode,
                acc.account_devices.len()
            );
        }
        #[cfg(feature = "cloud")]
        ["auth", "server", url] => {
            let mut acc = icopy::cloud::AccountState::load(store.root_dir())?;
            acc.set_server_url(url)?;
            acc.save(store.root_dir())?;
            println!("Sync server set to {}", acc.server_url);
        }
        #[cfg(feature = "cloud")]
        ["auth", "sync-devices"] => {
            let client = icopy::cloud::CloudClient::from_store(&store)?;
            let report = client.sync_devices(&store)?;
            println!(
                "Synced devices: trusted={} revoked={} rejected={}",
                report.trusted.len(),
                report.revoked.len(),
                report.rejected_invalid_mac.len()
            );
        }
        #[cfg(feature = "cloud")]
        ["auth", "logout"] => {
            let client = icopy::cloud::CloudClient::from_store(&store)?;
            client.logout(&store)?;
            println!("Signed out.");
        }
        #[cfg(feature = "cloud")]
        ["auth", "delete-account"] => {
            let client = icopy::cloud::CloudClient::from_store(&store)?;
            client.delete_account(&store)?;
            println!("Account permanently deleted.");
        }
        #[cfg(feature = "continuity-experimental")]
        ["continuity"] | ["continuity", "status"] => {
            let (state, bridge, keystore) = continuity::status(store.root_dir());
            let keystore_str = keystore.to_string_lossy();
            println!(
                "{}",
                i18n::tf(
                    "cli.continuity_status",
                    &[
                        ("status", state.label()),
                        ("bridge", bridge),
                        ("keystore", &keystore_str),
                    ],
                )
            );
        }
        #[cfg(feature = "continuity-experimental")]
        ["continuity", "scan"] => {
            println!("{}", i18n::t("cli.continuity_scanning"));
            let devices = continuity::rapport::discover(Duration::from_secs(3))?;
            if devices.is_empty() {
                println!("{}", i18n::t("cli.continuity_none"));
            } else {
                for device in devices {
                    let addr = device.address.to_string();
                    println!(
                        "{}",
                        i18n::tf(
                            "cli.continuity_device",
                            &[
                                ("name", &device.name),
                                ("model", &device.model),
                                ("addr", &addr),
                                ("version", &device.rp_vr),
                                ("flags", &device.rp_fl),
                            ],
                        )
                    );
                }
            }
        }
        #[cfg(feature = "continuity-experimental")]
        ["continuity", "keygen"] => {
            let keys = continuity::ContinuityKeyStore::generate_local(store.root_dir())?;
            let path = continuity::ContinuityKeyStore::path(store.root_dir());
            let path_str = path.to_string_lossy();
            let id = keys.rapport_id.as_deref().unwrap_or("-");
            println!(
                "{}",
                i18n::tf("cli.continuity_keys_saved", &[("path", &path_str), ("id", id)])
            );
        }
        #[cfg(feature = "continuity-experimental")]
        ["continuity", "import-keys", irk, key] => {
            let keys = continuity::ContinuityKeyStore::import_keys(store.root_dir(), irk, key, None)?;
            let path = continuity::ContinuityKeyStore::path(store.root_dir());
            let path_str = path.to_string_lossy();
            let id = keys.rapport_id.as_deref().unwrap_or("-");
            println!(
                "{}",
                i18n::tf("cli.continuity_keys_saved", &[("path", &path_str), ("id", id)])
            );
        }
        #[cfg(feature = "continuity-experimental")]
        ["continuity", "import-keys", irk, key, rapport_id] => {
            let keys = continuity::ContinuityKeyStore::import_keys(
                store.root_dir(),
                irk,
                key,
                Some(rapport_id),
            )?;
            let path = continuity::ContinuityKeyStore::path(store.root_dir());
            let path_str = path.to_string_lossy();
            let id = keys.rapport_id.as_deref().unwrap_or("-");
            println!(
                "{}",
                i18n::tf("cli.continuity_keys_saved", &[("path", &path_str), ("id", id)])
            );
        }
        #[cfg(feature = "continuity-experimental")]
        ["continuity", "advertise"] | ["continuity", "advertise", _] => {
            let secs: u64 = arguments
                .get(2)
                .map(|s| s.parse())
                .transpose()?
                .unwrap_or(10);
            let (adv, sent) = continuity::advertise_ble_handoff(
                store.root_dir(),
                true,
                1,
                Duration::from_secs(secs),
            )?;
            let hex = continuity::encode_hex(&adv.to_manufacturer_data());
            let msg_key = if sent {
                "cli.continuity_ble_broadcast"
            } else {
                "cli.continuity_ble_encoded"
            };
            println!("{}", i18n::tf(msg_key, &[("hex", &hex)]));
        }
        ["ui", rest @ ..] => {
            let mut port = 43728u16;
            let mut open_browser = true;
            let mut idx = 0;
            while idx < rest.len() {
                match rest[idx] {
                    "--no-open" => open_browser = false,
                    "--port" if idx + 1 < rest.len() => {
                        port = rest[idx + 1].parse()?;
                        idx += 1;
                    }
                    _ => {
                        println!("{}", i18n::t("cli.usage"));
                        return Ok(());
                    }
                }
                idx += 1;
            }
            listen(
                store,
                ListenOptions {
                    manual: false,
                    watch_safari: cfg!(target_os = "macos"),
                    auto_open_handoff: false,
                    ui_port: Some(port),
                    open_ui: open_browser,
                },
            );
        }
        ["listen", rest @ ..] => {
            let mut options = ListenOptions {
                manual: false,
                watch_safari: false,
                auto_open_handoff: false,
                ui_port: None,
                open_ui: false,
            };
            for flag in rest {
                match *flag {
                    "--manual" => options.manual = true,
                    "--watch-safari" => options.watch_safari = true,
                    "--auto-open-handoff" => options.auto_open_handoff = true,
                    _ => {
                        println!("{}", i18n::t("cli.usage"));
                        return Ok(());
                    }
                }
            }
            listen(store, options);
        }
        #[cfg(windows)]
        [] => listen(
            store,
            ListenOptions {
                manual: false,
                watch_safari: false,
                auto_open_handoff: false,
                ui_port: Some(43728),
                open_ui: true,
            },
        ),
        #[cfg(target_os = "macos")]
        [] => {
            let addr = SocketAddr::from(([127, 0, 0, 1], 43728));
            if std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_err() {
                if let Ok(exe) = std::env::current_exe() {
                    let _ = std::process::Command::new(exe)
                        .args(["ui", "--no-open"])
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .spawn();
                    for _ in 0..25 {
                        thread::sleep(Duration::from_millis(120));
                        if std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(150))
                            .is_ok()
                        {
                            break;
                        }
                    }
                }
            }
            crate::web_ui::open_app_window("http://127.0.0.1:43728");
        }
        _ => println!("{}", i18n::t("cli.usage")),
    }
    Ok(())
}

fn parse_global_args(raw: Vec<String>) -> (Option<String>, Vec<String>) {
    let mut lang = None;
    let mut rest = Vec::with_capacity(raw.len());
    let mut iter = raw.into_iter();
    while let Some(arg) = iter.next() {
        if arg == "--lang" {
            if let Some(code) = iter.next() {
                lang = Some(code);
            }
        } else if let Some(code) = arg.strip_prefix("--lang=") {
            lang = Some(code.to_string());
        } else {
            rest.push(arg);
        }
    }
    (lang, rest)
}

fn resolve_handoff_url(explicit: Option<&str>) -> Result<String> {
    if let Some(url) = explicit {
        if let Some(valid) = protocol::web_url(url.trim().as_bytes()) {
            return Ok(valid.to_string());
        }
    }
    #[cfg(all(target_os = "macos", feature = "continuity-experimental"))]
    {
        if let Ok(Some(url)) = icopy::macos_continuity::active_safari_url() {
            return Ok(url);
        }
    }
    if let Ok(mut clipboard) = Clipboard::new() {
        if let Ok(text) = clipboard.get_text() {
            if let Some(valid) = protocol::web_url(text.trim().as_bytes()) {
                return Ok(valid.to_string());
            }
        }
    }
    bail!("{}", i18n::t("cli.no_handoff_url"))
}

fn text_offer(text: &str) -> Result<Offer> {
    Offer::new(protocol::text_kind(text), text.as_bytes().to_vec())
}

fn read_clipboard(clipboard: &mut Clipboard) -> Result<Option<Offer>> {
    match clipboard.get_text() {
        Ok(text) => return Ok(Some(text_offer(&text)?)),
        Err(arboard::Error::ContentNotAvailable) => {}
        Err(error) => return Err(error.into()),
    }
    match clipboard.get_image() {
        Ok(image) => {
            let width = u32::try_from(image.width)?;
            let height = u32::try_from(image.height)?;
            anyhow::ensure!(
                width <= protocol::MAX_DIMENSION && height <= protocol::MAX_DIMENSION,
                "image dimensions exceed limit"
            );
            let rgba = image::RgbaImage::from_raw(width, height, image.bytes.into_owned())
                .context("invalid clipboard image")?;
            let mut encoded = Cursor::new(Vec::new());
            rgba.write_to(&mut encoded, image::ImageFormat::Png)?;
            Ok(Some(Offer::new(Kind::Image, encoded.into_inner())?))
        }
        Err(arboard::Error::ContentNotAvailable) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn apply_clipboard(clipboard: &mut Clipboard, offer: &Offer) -> Result<()> {
    match offer.metadata().kind {
        Kind::Text | Kind::Url | Kind::Handoff => {
            clipboard.set_text(std::str::from_utf8(offer.payload())?)?
        }
        Kind::Image => {
            let rgba = protocol::decode_image(offer.payload())?.into_rgba8();
            clipboard.set_image(ImageData {
                width: rgba.width() as usize,
                height: rgba.height() as usize,
                bytes: Cow::Owned(rgba.into_raw()),
            })?;
        }
        Kind::Video | Kind::File => {}
    }
    Ok(())
}

#[cfg(not(any(
    windows,
    all(target_os = "macos", feature = "continuity-experimental")
)))]
fn equal(first: &Option<Offer>, second: &Option<Offer>) -> bool {
    match (first, second) {
        (Some(first), Some(second)) => first.same_content(second),
        (None, None) => true,
        _ => false,
    }
}

struct Watch {
    clipboard: Clipboard,
    sample: Option<Offer>,
    version: u64,
}

impl Watch {
    fn new() -> Result<Self> {
        let mut clipboard = Clipboard::new()?;
        let sample = read_clipboard(&mut clipboard).unwrap_or_default();
        #[cfg(windows)]
        let version = windows_sequence();
        #[cfg(all(target_os = "macos", feature = "continuity-experimental"))]
        let version = icopy::macos_continuity::pasteboard_change_count();
        #[cfg(not(any(
            windows,
            all(target_os = "macos", feature = "continuity-experimental")
        )))]
        let version = 0;
        Ok(Self {
            clipboard,
            sample,
            version,
        })
    }

    fn refresh(&mut self) -> Result<bool> {
        #[cfg(windows)]
        {
            let before = windows_sequence();
            if before == self.version {
                return Ok(false);
            }
            let sample = read_clipboard(&mut self.clipboard);
            if windows_sequence() != before {
                bail!("clipboard changed while reading");
            }
            self.version = before;
            self.sample = sample.unwrap_or_default();
            return Ok(true);
        }
        #[cfg(all(target_os = "macos", feature = "continuity-experimental"))]
        {
            let before = icopy::macos_continuity::pasteboard_change_count();
            if before == self.version {
                return Ok(false);
            }
            if icopy::macos_continuity::pasteboard_is_sensitive() {
                self.version = before;
                self.sample = None;
                return Ok(false);
            }
            let sample = read_clipboard(&mut self.clipboard);
            if icopy::macos_continuity::pasteboard_change_count() != before {
                bail!("clipboard changed while reading");
            }
            self.version = before;
            self.sample = sample.unwrap_or_default();
            return Ok(true);
        }
        #[cfg(not(any(
            windows,
            all(target_os = "macos", feature = "continuity-experimental")
        )))]
        {
            let sample = read_clipboard(&mut self.clipboard)?;
            if equal(&self.sample, &sample) {
                return Ok(false);
            }
            self.version = self.version.wrapping_add(1);
            self.sample = sample;
            Ok(true)
        }
    }

    #[cfg(not(windows))]
    fn apply(&mut self, offer: &Offer) -> Result<()> {
        apply_clipboard(&mut self.clipboard, offer)?;
        #[cfg(all(target_os = "macos", feature = "continuity-experimental"))]
        {
            self.version = icopy::macos_continuity::pasteboard_change_count();
        }
        self.sample = read_clipboard(&mut self.clipboard).unwrap_or_default();
        Ok(())
    }
}

#[cfg(windows)]
fn windows_sequence() -> u64 {
    unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber().into() }
}

fn listen(store: Store, options: ListenOptions) {
    if let Err(error) = run_listener(store, options) {
        eprintln!("ICOPY: {error:#}");
        std::process::exit(1);
    }
}

fn run_listener(store: Store, options: ListenOptions) -> Result<()> {
    // If another ICOPY instance is already serving the local Web UI on this port,
    // simply focus/re-open the standalone app window instead of failing with AddrInUse.
    if let Some(port) = options.ui_port {
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        if std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(250)).is_ok() {
            if options.open_ui {
                crate::web_ui::open_app_window(&format!("http://127.0.0.1:{port}"));
            }
            return Ok(());
        }
    }
    let mut watch = if options.manual {
        None
    } else {
        Some(Watch::new()?)
    };
    let listener = Listener::bind(store.clone(), SocketAddr::from(([0, 0, 0, 0], 43727)), true)?;
    let (events, incoming) = mpsc::sync_channel(32);
    let lan_events = events.clone();
    thread::spawn(move || {
        if let Err(error) = listener.run(lan_events) {
            eprintln!("Listener: {error:#}");
        }
    });
    let localsend_handle = store
        .fingerprint()
        .ok()
        .and_then(|fp| icopy::localsend::spawn_default(fp, events.clone()).ok().flatten());
    let localsend_active = localsend_handle.is_some();
    let _localsend_guard = localsend_handle;
    let web_share_events = events.clone();
    #[cfg(feature = "cloud")]
    let relay = icopy::cloud::relay::spawn(store.clone(), events);
    #[cfg(not(feature = "cloud"))]
    let _ = events;
    let (outgoing, queue) = mpsc::sync_channel::<Offer>(8);
    let sender_store = store.clone();
    #[cfg(feature = "cloud")]
    let sender_relay = relay.clone();
    thread::spawn(move || {
        while let Ok(offer) = queue.recv() {
            #[cfg(feature = "cloud")]
            let results = sender_store
                .push_all_smart(&offer, Some(&sender_relay))
                .unwrap_or_default();
            #[cfg(not(feature = "cloud"))]
            let results = sender_store.push_all(&offer).unwrap_or_default();
            for (id, res) in results {
                if let Err(error) = res {
                    let msg = format!("{error:#}");
                    eprintln!(
                        "{}",
                        i18n::tf("cli.send_failed", &[("id", &id), ("error", &msg)])
                    );
                }
            }
        }
    });
    #[cfg(windows)]
    let mut tray = crate::tray::Tray::new()?;
    let live = Arc::new(Mutex::new(crate::web_ui::LiveState {
        background_sync: true,
        quick_save: true,
        localsend_active,
        events_tx: Some(web_share_events),
        #[cfg(feature = "cloud")]
        relay: Some(relay),
        ..Default::default()
    }));
    let ui_url = if let Some(port) = options.ui_port {
        Some(crate::web_ui::spawn(
            store.clone(),
            port,
            options.open_ui,
            live.clone(),
        )?)
    } else {
        None
    };
    #[cfg(not(windows))]
    let _ = &ui_url;
    #[cfg(all(target_os = "macos", feature = "continuity-experimental"))]
    let handoff_advertiser = icopy::macos_continuity::HandoffAdvertiser::new();
    #[cfg(all(target_os = "macos", feature = "continuity-experimental"))]
    let mut safari_watcher = options
        .watch_safari
        .then(icopy::macos_continuity::SafariWatcher::new);

    let mut state = ClipboardState::default();
    let mut tickets: HashMap<Uuid, (Ticket, Instant)> = HashMap::new();
    let mut latest: Option<Offer> = None;
    let mut latest_handoff: Option<Offer> = None;
    let inputs = options.manual.then(|| {
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            for line in std::io::stdin().lines().map_while(std::result::Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        receiver
    });
    if options.manual {
        println!("{}", i18n::t("cli.manual_commands"));
    }
    loop {
        #[cfg(windows)]
        match tray.poll() {
            Some(crate::tray::Action::OpenUi) => {
                if let Some(url) = ui_url.as_deref() {
                    crate::web_ui::open_app_window(url);
                }
            }
            Some(crate::tray::Action::Quit) => break,
            Some(crate::tray::Action::Open) => {
                if let Err(error) = open_latest(latest.as_ref()) {
                    let msg = format!("{error:#}");
                    eprintln!("{}", i18n::tf("cli.open_url_failed", &[("error", &msg)]));
                }
            }
            Some(crate::tray::Action::OpenHandoff) => {
                if let Err(error) = open_latest(latest_handoff.as_ref()) {
                    let msg = format!("{error:#}");
                    eprintln!("{}", i18n::tf("cli.open_url_failed", &[("error", &msg)]));
                }
            }
            Some(crate::tray::Action::SendHandoff) => {
                if let Ok(url) = resolve_handoff_url(None) {
                    if let Ok(offer) = Offer::handoff(&url) {
                        queue_local(&outgoing, Some(&offer));
                    }
                }
            }
            Some(crate::tray::Action::SetLanguage(code)) => {
                let _ = i18n::set_language(store.root_dir(), &code);
            }
            None => {}
        }

        #[cfg(all(target_os = "macos", feature = "continuity-experimental"))]
        if let Some(watcher) = safari_watcher.as_mut() {
            if let Some(url) = watcher.poll() {
                if let Ok(offer) = Offer::handoff(&url) {
                    live.lock().unwrap().record(&offer, "out");
                    queue_local(&outgoing, Some(&offer));
                }
            }
        }

        let mut readable_version = watch.is_none();
        if let Some(clipboard) = watch.as_mut() {
            if let Ok(changed) = clipboard.refresh() {
                readable_version = true;
                if changed {
                    if let Some(sample) = clipboard.sample.as_ref() {
                        live.lock().unwrap().record(sample, "out");
                    }
                    queue_local(&outgoing, clipboard.sample.as_ref());
                }
            }
        }
        let version = watch.as_ref().map_or(0, |clipboard| clipboard.version);
        tickets.retain(|_, (_, start)| start.elapsed() < Duration::from_secs(3600));
        match incoming.recv_timeout(Duration::from_millis(100)) {
            Ok(Event::Begin(metadata))
                if readable_version
                    || matches!(metadata.kind, Kind::Handoff | Kind::Video | Kind::File) =>
            {
                let ticket_version =
                    if matches!(metadata.kind, Kind::Handoff | Kind::Video | Kind::File) {
                        0
                    } else {
                        version
                    };
                if let Some(ticket) = state.begin(metadata.id, ticket_version) {
                    tickets.insert(metadata.id, (ticket, Instant::now()));
                }
            }
            Ok(Event::Begin(_)) => {}
            Ok(Event::Ready { offer, complete }) => {
                let mut accepted = false;
                if matches!(offer.metadata().kind, Kind::Video | Kind::File) {
                    if let Some((ticket, _)) = tickets.remove(&offer.metadata().id) {
                        if let Ok(true) = state.commit(ticket, 0, &offer, |_| Ok(())) {
                            live.lock().unwrap().record(&offer, "in");
                            accepted = true;
                        }
                    }
                    let _ = complete.send(accepted);
                    continue;
                }
                if offer.metadata().kind == Kind::Handoff {
                    if let Some((ticket, _)) = tickets.remove(&offer.metadata().id) {
                        if let Ok(true) = state.commit(ticket, 0, &offer, |_| Ok(())) {
                            if let Ok(url) = std::str::from_utf8(offer.payload()) {
                                println!("{}", i18n::tf("cli.handoff_received", &[("url", url)]));
                                live.lock().unwrap().record(&offer, "in");
                                #[cfg(windows)]
                                tray.notify(&i18n::t("tray.handoff_title"), url);
                                #[cfg(all(target_os = "macos", feature = "continuity-experimental"))]
                                {
                                    if handoff_advertiser.advertise(url).is_ok() {
                                        println!(
                                            "{}",
                                            i18n::tf("cli.handoff_advertised", &[("url", url)])
                                        );
                                    }
                                }
                                if options.auto_open_handoff {
                                    let _ = open_latest(Some(&offer));
                                }
                            }
                            latest_handoff = Some(offer);
                            accepted = true;
                        }
                    }
                } else if let Some((ticket, _)) = tickets.remove(&offer.metadata().id) {
                    let current = match watch.as_mut() {
                        Some(clipboard) => clipboard.refresh().map(|changed| {
                            if changed {
                                queue_local(&outgoing, clipboard.sample.as_ref());
                            }
                            clipboard.version
                        }),
                        None => Ok(0),
                    };
                    if let Ok(current) = current {
                        match state.commit(ticket, current, &offer, |offer| {
                            if let Some(clipboard) = watch.as_mut() {
                                #[cfg(windows)]
                                {
                                    clipboard.version = crate::windows_clipboard::apply(
                                        tray.window(),
                                        current,
                                        offer,
                                    )?;
                                }
                                #[cfg(not(windows))]
                                clipboard.apply(offer)?;
                            }
                            Ok(())
                        }) {
                            Ok(true) => {
                                live.lock().unwrap().record(&offer, "in");
                                latest = Some(offer);
                                accepted = true;
                            }
                            Ok(false) => {}
                            Err(error) => {
                                let msg = format!("{error:#}");
                                eprintln!(
                                    "{}",
                                    i18n::tf("cli.clipboard_write_failed", &[("error", &msg)])
                                );
                            }
                        }
                    }
                }
                let _ = complete.send(accepted);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => bail!("{}", i18n::t("cli.listener_stopped")),
        }
        if let Some(Ok(line)) = inputs.as_ref().map(mpsc::Receiver::try_recv) {
            match line.trim() {
                "quit" => break,
                command => {
                    if let Err(error) =
                        manual_command(command, latest.as_ref(), latest_handoff.as_ref())
                    {
                        eprintln!("{error:#}");
                    }
                }
            }
        }
    }
    Ok(())
}

fn queue_local(queue: &mpsc::SyncSender<Offer>, offer: Option<&Offer>) {
    if let Some(offer) = offer {
        if queue.try_send(offer.clone()).is_err() {
            eprintln!("{}", i18n::t("cli.send_queue_full"));
        }
    }
}

fn manual_command(
    command: &str,
    offer: Option<&Offer>,
    handoff: Option<&Offer>,
) -> Result<()> {
    if command == "handoff" {
        let handoff = handoff.with_context(|| i18n::t("cli.no_received_handoff"))?;
        open_latest(Some(handoff))?;
        return Ok(());
    }
    let offer = offer.with_context(|| i18n::t("cli.no_received_content"))?;
    match command {
        "copy" => {
            let mut clipboard = Clipboard::new()?;
            apply_clipboard(&mut clipboard, offer)?;
            // X11 and Wayland require the selection owner to stay alive.
            #[cfg(target_os = "linux")]
            {
                thread_local! { static OWNERS: std::cell::RefCell<Option<Clipboard>> = const { std::cell::RefCell::new(None) }; }
                OWNERS.with(|owner| owner.replace(Some(clipboard)));
            }
        }
        "show" if offer.metadata().kind != Kind::Image => {
            let text = std::str::from_utf8(offer.payload())?;
            println!(
                "{}",
                text.chars()
                    .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
                    .collect::<String>()
            );
        }
        "open" => open_latest(Some(offer))?,
        _ if command.starts_with("save ") => {
            use std::io::Write;
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&command[5..])?
                .write_all(offer.payload())?;
        }
        _ => bail!("{}", i18n::t("cli.manual_usage")),
    }
    Ok(())
}

fn open_latest(offer: Option<&Offer>) -> Result<()> {
    if let Some(url) = offer
        .filter(|offer| matches!(offer.metadata().kind, Kind::Url | Kind::Handoff))
        .and_then(|offer| protocol::web_url(offer.payload()))
    {
        open::that(url.as_str())?;
    }
    Ok(())
}
