use crate::{
    lan::{Event, Listener, Store},
    protocol::{self, Kind, Offer},
    state::{ClipboardState, Ticket},
};
use anyhow::{bail, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    ffi::{c_char, CStr, CString},
    net::SocketAddr,
    sync::{mpsc, Arc, Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

struct AppleRuntime {
    store: Store,
    latest: Arc<Mutex<Option<Offer>>>,
    web_share_latest: Arc<Mutex<Option<Offer>>>,
    pin_slot: crate::lan::PinSlot,
    events: mpsc::SyncSender<Event>,
    web_share: crate::web_share::WebShareHandle,
    #[cfg(feature = "cloud")]
    relay: crate::cloud::RelayHandle,
}

static RUNTIME: OnceLock<AppleRuntime> = OnceLock::new();
static INIT: Mutex<()> = Mutex::new(());

fn start(path: &str) -> Result<&'static AppleRuntime> {
    let _guard = INIT.lock().unwrap();
    if let Some(rt) = RUNTIME.get() {
        return Ok(rt);
    }
    let store = Store::new(path)?;
    // On iOS, native NWBrowser handles mDNS discovery cleanly without special multicast entitlement.
    let advertise_mdns = !cfg!(target_os = "ios");
    let listener = Listener::bind(
        store.clone(),
        SocketAddr::from(([0, 0, 0, 0], crate::lan::SERVICE_PORT)),
        advertise_mdns,
    )?;
    let (sender, receiver) = mpsc::sync_channel(32);
    let lan_tx = sender.clone();
    thread::spawn(move || {
        let _ = listener.run(lan_tx);
    });
    let events = sender.clone();
    #[cfg(feature = "cloud")]
    let relay = crate::cloud::relay::spawn(store.clone(), sender);
    #[cfg(not(feature = "cloud"))]
    drop(sender);

    let latest = Arc::new(Mutex::new(None));
    let inbox = latest.clone();
    let web_share_latest = Arc::new(Mutex::new(None));
    let ws_inbox = web_share_latest.clone();
    thread::spawn(move || {
        let mut state = ClipboardState::default();
        let mut tickets: HashMap<Uuid, (Ticket, Instant)> = HashMap::new();
        while let Ok(event) = receiver.recv() {
            tickets.retain(|_, (_, start)| start.elapsed() < Duration::from_secs(3600));
            match event {
                Event::Begin(metadata) => {
                    if let Some(ticket) = state.begin(metadata.id, 0) {
                        tickets.insert(metadata.id, (ticket, Instant::now()));
                    }
                }
                Event::Ready { offer, complete } => {
                    let accepted =
                        tickets
                            .remove(&offer.metadata().id)
                            .is_some_and(|(ticket, _)| {
                                state
                                    .commit(ticket, 0, &offer, |offer| {
                                        *inbox.lock().unwrap() = Some(offer.clone());
                                        *ws_inbox.lock().unwrap() = Some(offer.clone());
                                        Ok(())
                                    })
                                    .unwrap_or(false)
                            });
                    let _ = complete.send(accepted);
                }
            }
        }
    });

    let pin_slot: crate::lan::PinSlot = Arc::new(Mutex::new(None));
    let _ = crate::lan::spawn_pin_service(store.clone(), pin_slot.clone());

    let _ = RUNTIME.set(AppleRuntime {
        store,
        latest,
        web_share_latest,
        pin_slot,
        events,
        web_share: crate::web_share::WebShareHandle::new(),
        #[cfg(feature = "cloud")]
        relay,
    });
    Ok(RUNTIME.get().unwrap())
}

fn offer_to_shared_item(offer: &Offer) -> Option<crate::web_share::SharedItem> {
    let meta = offer.metadata();
    let disk_name = offer
        .disk_path()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .map(str::to_string);
    let bytes = if let Some(path) = offer.disk_path() {
        std::fs::read(path).ok()?
    } else {
        offer.payload().to_vec()
    };
    match meta.kind {
        Kind::Text | Kind::Url | Kind::Handoff => {
            let txt = String::from_utf8_lossy(&bytes).into_owned();
            Some(crate::web_share::SharedItem {
                kind: "text".into(),
                filename: "icopy-text.txt".into(),
                mime: "text/plain; charset=utf-8".into(),
                text: Some(txt),
                bytes,
            })
        }
        Kind::Image => Some(crate::web_share::SharedItem {
            kind: "image".into(),
            filename: disk_name.unwrap_or_else(|| "icopy-image.png".into()),
            mime: "image/png".into(),
            text: None,
            bytes,
        }),
        Kind::Video => Some(crate::web_share::SharedItem {
            kind: "video".into(),
            filename: disk_name.unwrap_or_else(|| "icopy-video.mp4".into()),
            mime: "video/mp4".into(),
            text: None,
            bytes,
        }),
        Kind::File => {
            let (fname, data) = if offer.disk_path().is_some() {
                (disk_name.unwrap_or_else(|| "file.bin".into()), bytes)
            } else if let Some((n, d)) = protocol::unpack_file(offer.payload()) {
                (n.to_string(), d.to_vec())
            } else {
                ("file.bin".into(), bytes)
            };
            Some(crate::web_share::SharedItem {
                kind: "file".into(),
                filename: fname,
                mime: "application/octet-stream".into(),
                text: None,
                bytes: data,
            })
        }
    }
}

fn dispatch(path: &str, command: &str, args_json: &str) -> Result<Value> {
    let rt = start(path)?;
    let args: Value = if args_json.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(args_json)?
    };
    let get = |name: &str| {
        args[name]
            .as_str()
            .with_context(|| format!("missing {name}"))
    };

    Ok(match command {
        "identity" => json!({
            "code": rt.store.pairing_code()?,
            "fingerprint": rt.store.fingerprint()?,
        }),
        "peers" => json!(rt.store.peers()?),
        "peer_details" => {
            #[cfg(feature = "cloud")]
            let online = rt.relay.online_devices();
            #[cfg(not(feature = "cloud"))]
            let online: Vec<String> = Vec::new();
            let list: Vec<Value> = rt
                .store
                .peers()?
                .into_iter()
                .map(|id| {
                    let name = rt.store.peer_name(&id);
                    let lan_addr = rt.store.peer_address(&id).map(|a| a.to_string());
                    let cloud_online = online.contains(&id);
                    json!({
                        "id": id,
                        "name": name,
                        "lan_addr": lan_addr,
                        "cloud_online": cloud_online,
                    })
                })
                .collect();
            json!(list)
        }
        "scan_lan" => {
            let self_id = rt.store.fingerprint().unwrap_or_default();
            let paired = rt.store.peers().unwrap_or_default();
            let found = crate::lan::scan_lan(&self_id, Duration::from_millis(1200))
                .unwrap_or_default();
            let list: Vec<Value> = found
                .into_iter()
                .map(|p| {
                    let is_paired = paired.contains(&p.id);
                    if is_paired {
                        let _ = rt.store.set_peer_address(&p.id, p.address);
                        if !p.name.starts_with("Device ") {
                            let _ = rt.store.set_peer_name(&p.id, &p.name);
                        }
                    }
                    json!({
                        "id": p.id,
                        "name": p.name,
                        "ip": p.address.ip().to_string(),
                        "addr": p.address.to_string(),
                        "paired": is_paired,
                    })
                })
                .collect();
            json!(list)
        }
        "pin_start" => {
            let active = crate::lan::activate_pin(&rt.pin_slot, None)?;
            let local_ip = crate::lan::detect_local_ipv4()
                .map(std::net::IpAddr::V4)
                .unwrap_or_else(|| std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
            let name = crate::lan::local_device_name();
            let qr_payload = crate::lan::build_pair_qr_uri(local_ip, &active.pin, &name);
            json!({
                "pin": active.pin,
                "ip": local_ip.to_string(),
                "qr_payload": qr_payload,
                "expires_at": active.expires_at,
            })
        }
        "pair_qr" => {
            let payload = get("payload")?;
            let peer_id = crate::lan::pair_with_qr(&rt.store, payload)?;
            let name = rt.store.peer_name(&peer_id);
            json!({ "ok": true, "peer": peer_id, "name": name })
        }
        "web_share_start" => {
            if let Some(txt) = args["text"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Ok(o) = Offer::new(protocol::text_kind(txt), txt.as_bytes().to_vec()) {
                    *rt.web_share_latest.lock().unwrap() = Some(o);
                }
            }
            let ws_ref = rt.web_share_latest.clone();
            let provider = Arc::new(move || {
                ws_ref
                    .lock()
                    .ok()
                    .and_then(|g| g.as_ref().and_then(offer_to_shared_item))
            });
            let info = rt.web_share.start(rt.events.clone(), provider, 600)?;
            serde_json::to_value(info)?
        }
        "web_share_stop" => {
            rt.web_share.stop();
            json!({ "active": false })
        }
        "web_share_status" => match rt.web_share.status() {
            Some(info) => serde_json::to_value(info)?,
            None => json!({ "active": false }),
        },
        "pin_status" => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let mut guard = rt.pin_slot.lock().unwrap();
            match guard.as_ref() {
                Some(ap) if now < ap.expires_at => json!({
                    "mode": if ap.is_approval() { "approval" } else { "pin" },
                    "pin": ap.pin,
                    "requester_name": ap.requester_name,
                    "expires_in": ap.expires_at.saturating_sub(now),
                }),
                Some(_) => {
                    *guard = None;
                    Value::Null
                }
                None => Value::Null,
            }
        }
        "pair_request_direct" => {
            let ip: std::net::IpAddr = get("ip")?.trim().parse()?;
            let peer_id = crate::lan::request_direct_pair(&rt.store, ip)?;
            let name = rt.store.peer_name(&peer_id);
            json!({ "ok": true, "peer": peer_id, "name": name })
        }
        "pair_respond" => {
            let accept = args["accept"].as_bool().unwrap_or(false);
            let handled = crate::lan::respond_pair_request(&rt.pin_slot, accept);
            json!({ "ok": handled })
        }
        "pin_request" => {
            let ip: std::net::IpAddr = get("ip")?.trim().parse()?;
            let name = crate::lan::request_pin_on_peer(ip)?;
            json!({ "ok": true, "name": name })
        }
        "pin_pair" => {
            let ip: std::net::IpAddr = get("ip")?.trim().parse()?;
            let pin = get("pin")?.trim();
            let peer_id = crate::lan::pair_with_pin(&rt.store, ip, pin)?;
            let name = rt.store.peer_name(&peer_id);
            json!({ "peer": peer_id, "name": name })
        }
        "pair" => json!(rt.store.trust(get("code")?, get("fingerprint")?)?),
        "revoke" => {
            rt.store.revoke(get("peer")?)?;
            Value::Null
        }
        "register_lan_peer_addr" => {
            let peer = get("peer")?;
            let addr: SocketAddr = get("addr")?.parse()?;
            let _ = rt.store.set_peer_address(peer, addr);
            if let Some(name) = args["name"].as_str().filter(|n| !n.trim().is_empty()) {
                let _ = rt.store.set_peer_name(peer, name);
            }
            crate::lan::peer_registry().upsert(
                peer,
                args["name"].as_str().filter(|n| !n.trim().is_empty()),
                addr,
            );
            Value::Null
        }
        "set_device_name" => {
            crate::lan::set_local_device_name(get("name")?);
            Value::Null
        }
        "transfers" => json!(crate::lan::active_transfers()),
        "cancel_transfer" => {
            let id = get("id")?;
            json!(crate::lan::cancel_transfer(id))
        }
        "send" => {
            let offer = if let Some(file_path) = args["file_path"].as_str() {
                let kind = match args["kind"].as_str() {
                    Some("video") => Kind::Video,
                    _ => Kind::File,
                };
                let filename = args["filename"].as_str();
                Offer::from_disk_file(kind, file_path, filename)?
            } else if let Some(image) = args["image"].as_str() {
                Offer::new(Kind::Image, STANDARD.decode(image)?)?
            } else if let Some(video) = args["video"].as_str() {
                Offer::new(Kind::Video, STANDARD.decode(video)?)?
            } else if let Some(file_b64) = args["file"].as_str() {
                let filename = args["filename"].as_str().unwrap_or("file.bin");
                Offer::file(filename, &STANDARD.decode(file_b64)?)?
            } else if args["kind"].as_str() == Some("handoff") {
                Offer::handoff(get("text")?)?
            } else {
                let text = get("text")?;
                Offer::new(protocol::text_kind(text), text.as_bytes().to_vec())?
            };
            *rt.web_share_latest.lock().unwrap() = Some(offer.clone());
            #[cfg(feature = "cloud")]
            rt.store
                .push_smart(get("peer")?, None, &offer, Some(&rt.relay))?;
            #[cfg(not(feature = "cloud"))]
            rt.store.push(get("peer")?, None, &offer)?;
            Value::Null
        }
        "latest" => {
            let Some(offer) = rt.latest.lock().unwrap().clone() else {
                return Ok(Value::Null);
            };
            let id = offer.metadata().id;
            if args["known"]
                .as_str()
                .and_then(|s| Uuid::parse_str(s).ok())
                == Some(id)
            {
                return Ok(Value::Null);
            }
            let value = match offer.metadata().kind {
                Kind::Image => json!(STANDARD.encode(offer.payload())),
                Kind::Video => {
                    if let Some(dp) = offer.disk_path() {
                        return Ok(json!({
                            "id": id,
                            "kind": offer.metadata().kind,
                            "filename": offer.disk_filename().unwrap_or("video.mp4"),
                            "file_path": dp.to_string_lossy(),
                            "size": offer.metadata().bytes(),
                            "value": "",
                        }));
                    }
                    json!(STANDARD.encode(offer.payload()))
                }
                Kind::File => {
                    if let Some(dp) = offer.disk_path() {
                        return Ok(json!({
                            "id": id,
                            "kind": offer.metadata().kind,
                            "filename": offer.disk_filename().unwrap_or("file.bin"),
                            "file_path": dp.to_string_lossy(),
                            "size": offer.metadata().bytes(),
                            "value": "",
                        }));
                    }
                    let (name, data) = protocol::unpack_file(offer.payload()).unwrap_or(("file.bin", &[]));
                    return Ok(json!({
                        "id": id,
                        "kind": offer.metadata().kind,
                        "filename": name,
                        "value": STANDARD.encode(data),
                    }));
                }
                _ => json!(std::str::from_utf8(offer.payload())?),
            };
            json!({ "id": id, "kind": offer.metadata().kind, "value": value })
        }
        #[cfg(feature = "cloud")]
        "auth_state" => {
            let acc = crate::cloud::AccountState::load(rt.store.root_dir())?;
            let signed_in = acc.is_signed_in();
            json!({
                "configured": acc.is_cloud_configured(),
                "signed_in": signed_in,
                "unlocked": acc.is_unlocked(),
                "email": acc.email,
                "provider": acc.provider,
                "server_url": acc.server_url,
                "sync_mode": acc.sync_mode,
                "biometric_unlock_enabled": acc.biometric_unlock_enabled,
                "require_biometric_for_history": acc.require_biometric_for_history,
                "relay_status": if signed_in { rt.relay.status() } else { crate::cloud::RelayStatus::Disabled },
                "online_devices": if signed_in { rt.relay.online_devices() } else { Vec::new() },
                "has_vault": acc.vault.is_some(),
            })
        }
        #[cfg(feature = "cloud")]
        "auth_unlock_with_amk" => {
            let mut acc = crate::cloud::AccountState::load(rt.store.root_dir())?;
            acc.unlock_with_hardware_amk(get("amk_b64")?)?;
            acc.save(rt.store.root_dir())?;
            let client = crate::cloud::CloudClient::from_store(&rt.store)?;
            let sync = client.sync_devices(&rt.store).ok();
            json!({ "unlocked": true, "sync": sync })
        }
        #[cfg(feature = "cloud")]
        "auth_export_amk_for_biometric" => {
            let mut acc = crate::cloud::AccountState::load(rt.store.root_dir())?;
            let amk = acc.amk().context("unlock vault before enabling biometric")?;
            let amk_b64 = amk.to_base64();
            acc.biometric_unlock_enabled = true;
            acc.save(rt.store.root_dir())?;
            json!({ "amk_b64": amk_b64 })
        }
        #[cfg(feature = "cloud")]
        "auth_set_sync_mode" => {
            let mut acc = crate::cloud::AccountState::load(rt.store.root_dir())?;
            acc.sync_mode = serde_json::from_value(args["sync_mode"].clone())?;
            acc.save(rt.store.root_dir())?;
            json!({ "sync_mode": acc.sync_mode })
        }
        #[cfg(feature = "cloud")]
        "auth_register" => {
            let client = crate::cloud::CloudClient::from_store(&rt.store)?;
            let acc = client.register_with_password(&rt.store, get("email")?, get("password")?)?;
            json!({ "signed_in": acc.is_signed_in(), "email": acc.email, "has_vault": acc.vault.is_some() })
        }
        #[cfg(feature = "cloud")]
        "auth_password_login" => {
            let client = crate::cloud::CloudClient::from_store(&rt.store)?;
            let acc = client.login_with_password(&rt.store, get("email")?, get("password")?)?;
            json!({ "signed_in": acc.is_signed_in(), "email": acc.email, "has_vault": acc.vault.is_some() })
        }
        #[cfg(feature = "cloud")]
        "auth_start" => {
            let client = crate::cloud::CloudClient::from_store(&rt.store)?;
            let info = client.build_oauth_start(get("provider")?, get("redirect_uri")?)?;
            serde_json::to_value(info)?
        }
        #[cfg(feature = "cloud")]
        "auth_exchange" => {
            let client = crate::cloud::CloudClient::from_store(&rt.store)?;
            let acc = client.exchange_code(
                &rt.store,
                get("provider")?,
                get("code")?,
                get("code_verifier")?,
            )?;
            json!({ "signed_in": acc.is_signed_in(), "email": acc.email, "has_vault": acc.vault.is_some() })
        }
        #[cfg(feature = "cloud")]
        "auth_setup_vault" => {
            let client = crate::cloud::CloudClient::from_store(&rt.store)?;
            let (recovery_key, _) =
                client.setup_new_vault(&rt.store, args["passphrase"].as_str())?;
            let report = client.sync_devices(&rt.store).ok();
            json!({ "recovery_key": recovery_key, "sync": report })
        }
        #[cfg(feature = "cloud")]
        "auth_unlock" => {
            let client = crate::cloud::CloudClient::from_store(&rt.store)?;
            client.unlock_vault(
                &rt.store,
                args["passphrase"].as_str(),
                args["recovery_key"].as_str(),
            )?;
            let report = client.sync_devices(&rt.store)?;
            json!({ "unlocked": true, "sync": report })
        }
        #[cfg(feature = "cloud")]
        "auth_sync_devices" => {
            let client = crate::cloud::CloudClient::from_store(&rt.store)?;
            serde_json::to_value(client.sync_devices(&rt.store)?)?
        }
        #[cfg(feature = "cloud")]
        "auth_logout" => {
            let client = crate::cloud::CloudClient::from_store(&rt.store)?;
            client.logout(&rt.store)?;
            rt.relay.clear_presence();
            json!({ "ok": true })
        }
        #[cfg(feature = "cloud")]
        "delete_account" => {
            let client = crate::cloud::CloudClient::from_store(&rt.store)?;
            client.delete_account(&rt.store)?;
            rt.relay.clear_presence();
            json!({ "deleted": true })
        }
        _ => bail!("unknown command: {command}"),
    })
}

/// C-ABI entry point for iOS / iPadOS / macOS SwiftUI apps.
/// Caller must free the returned C string using `icopy_free_string`.
#[no_mangle]
pub unsafe extern "C" fn icopy_call(
    store_path: *const c_char,
    command: *const c_char,
    args_json: *const c_char,
) -> *mut c_char {
    let result = (|| -> Result<Value> {
        let path = CStr::from_ptr(store_path).to_str()?;
        let cmd = CStr::from_ptr(command).to_str()?;
        let args = if args_json.is_null() {
            "{}"
        } else {
            CStr::from_ptr(args_json).to_str()?
        };
        dispatch(path, cmd, args)
    })();
    let response = match result {
        Ok(value) => json!({ "value": value }),
        Err(err) => json!({ "error": format!("{err:#}") }),
    };
    CString::new(response.to_string())
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "C" fn icopy_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        let _ = CString::from_raw(ptr);
    }
}
