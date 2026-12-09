use crate::{
    lan::{Event, Listener, Store},
    protocol::{self, Kind, Offer},
    state::{ClipboardState, Ticket},
};
use anyhow::{bail, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use jni::{
    objects::{JClass, JString},
    sys::jstring,
    JNIEnv,
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{mpsc, Arc, Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

struct Runtime {
    store: Store,
    latest: Arc<Mutex<Option<Offer>>>,
    web_share_latest: Arc<Mutex<Option<Offer>>>,
    events: mpsc::SyncSender<Event>,
    web_share: crate::web_share::WebShareHandle,
    #[cfg(feature = "cloud")]
    relay: crate::cloud::RelayHandle,
}

static RUNTIME: OnceLock<Runtime> = OnceLock::new();
static INIT: Mutex<()> = Mutex::new(());

fn start(path: &str) -> Result<&'static Runtime> {
    let _initialization = INIT.lock().unwrap();
    if let Some(runtime) = RUNTIME.get() {
        return Ok(runtime);
    }
    let store = Store::new(path)?;
    let listener = Listener::bind(store.clone(), SocketAddr::from(([0, 0, 0, 0], 43727)), true)?;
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
    let _ = RUNTIME.set(Runtime {
        store,
        latest,
        web_share_latest,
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

fn call(path: &str, command: &str, args: &str) -> Result<Value> {
    let runtime = start(path)?;
    let args: Value = serde_json::from_str(args)?;
    let get = |name: &str| {
        args[name]
            .as_str()
            .with_context(|| format!("missing {name}"))
    };
    Ok(match command {
        "identity" => {
            json!({ "code": runtime.store.pairing_code()?, "fingerprint": runtime.store.fingerprint()? })
        }
        "peers" => json!(runtime.store.peers()?),
        "pair" => json!(runtime.store.trust(get("code")?, get("fingerprint")?)?),
        "revoke" => {
            runtime.store.revoke(get("peer")?)?;
            Value::Null
        }
        "set_addr" => {
            let addr: std::net::SocketAddr = get("addr")?.parse()?;
            runtime.store.set_peer_address(get("peer")?, addr)?;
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
        "qr_svg" => {
            json!(crate::web_share::render_qr_svg(get("text")?))
        }
        "web_share_start" => {
            if let Some(txt) = args["text"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Ok(o) = Offer::new(protocol::text_kind(txt), txt.as_bytes().to_vec()) {
                    *runtime.web_share_latest.lock().unwrap() = Some(o);
                }
            }
            let ws_ref = runtime.web_share_latest.clone();
            let provider = Arc::new(move || {
                ws_ref
                    .lock()
                    .ok()
                    .and_then(|g| g.as_ref().and_then(offer_to_shared_item))
            });
            let info = runtime
                .web_share
                .start(runtime.events.clone(), provider, 600)?;
            serde_json::to_value(info)?
        }
        "web_share_stop" => {
            runtime.web_share.stop();
            json!({ "active": false })
        }
        "web_share_status" => match runtime.web_share.status() {
            Some(info) => serde_json::to_value(info)?,
            None => json!({ "active": false }),
        },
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
            *runtime.web_share_latest.lock().unwrap() = Some(offer.clone());
            #[cfg(feature = "cloud")]
            runtime
                .store
                .push_smart(get("peer")?, None, &offer, Some(&runtime.relay))?;
            #[cfg(not(feature = "cloud"))]
            runtime.store.push(get("peer")?, None, &offer)?;
            Value::Null
        }
        "forward" => {
            let offer = runtime
                .latest
                .lock()
                .unwrap()
                .clone()
                .context("content expired")?;
            if offer.metadata().id != Uuid::parse_str(get("id")?)? {
                bail!("content expired");
            }
            let forwarded = Offer::new(offer.metadata().kind, offer.payload().to_vec())?;
            #[cfg(feature = "cloud")]
            runtime
                .store
                .push_smart(get("peer")?, None, &forwarded, Some(&runtime.relay))?;
            #[cfg(not(feature = "cloud"))]
            runtime.store.push(get("peer")?, None, &forwarded)?;
            Value::Null
        }
        "latest" | "preview" => {
            let Some(offer) = runtime.latest.lock().unwrap().clone() else {
                return Ok(Value::Null);
            };
            let id = offer.metadata().id;
            if args["known"]
                .as_str()
                .and_then(|id| Uuid::parse_str(id).ok())
                == Some(id)
            {
                return Ok(Value::Null);
            }
            let value = match (offer.metadata().kind, command) {
                (Kind::Image, "preview") => {
                    let mut png = std::io::Cursor::new(Vec::new());
                    protocol::decode_image(offer.payload())?
                        .thumbnail(160, 160)
                        .write_to(&mut png, image::ImageFormat::Png)?;
                    json!(STANDARD.encode(png.into_inner()))
                }
                (Kind::Image, _) => json!(STANDARD.encode(offer.payload())),
                (Kind::Video, "preview") => {
                    let kb = (offer.metadata().bytes() + 1023) / 1024;
                    json!(format!("Video ({kb} KiB)"))
                }
                (Kind::Video, _) => {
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
                (Kind::File, "preview") => {
                    if let Some(name) = offer.disk_filename() {
                        let kb = (offer.metadata().bytes() + 1023) / 1024;
                        json!(format!("{name} ({kb} KiB)"))
                    } else {
                        let (name, data) = protocol::unpack_file(offer.payload()).unwrap_or(("file.bin", &[]));
                        json!(format!("{name} ({} KiB)", (data.len() + 1023) / 1024))
                    }
                }
                (Kind::File, _) => {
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
                (_, "preview") => json!(std::str::from_utf8(offer.payload())?
                    .chars()
                    .take(280)
                    .collect::<String>()),
                _ => json!(std::str::from_utf8(offer.payload())?),
            };
            json!({ "id": id, "kind": offer.metadata().kind, "value": value })
        }
        #[cfg(feature = "cloud")]
        "auth_state" => {
            let acc = crate::cloud::AccountState::load(runtime.store.root_dir())?;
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
                "relay_status": if signed_in { runtime.relay.status() } else { crate::cloud::RelayStatus::Disabled },
                "online_devices": if signed_in { runtime.relay.online_devices() } else { Vec::new() },
                "has_vault": acc.vault.is_some(),
            })
        }
        #[cfg(feature = "cloud")]
        "auth_unlock_with_amk" => {
            let mut acc = crate::cloud::AccountState::load(runtime.store.root_dir())?;
            acc.unlock_with_hardware_amk(get("amk_b64")?)?;
            acc.save(runtime.store.root_dir())?;
            let client = crate::cloud::CloudClient::from_store(&runtime.store)?;
            let sync = client.sync_devices(&runtime.store).ok();
            json!({ "unlocked": true, "sync": sync })
        }
        #[cfg(feature = "cloud")]
        "auth_export_amk_for_biometric" => {
            let mut acc = crate::cloud::AccountState::load(runtime.store.root_dir())?;
            let amk = acc.amk().context("unlock vault before enabling biometric")?;
            let amk_b64 = amk.to_base64();
            acc.biometric_unlock_enabled = true;
            acc.save(runtime.store.root_dir())?;
            json!({ "amk_b64": amk_b64 })
        }
        #[cfg(feature = "cloud")]
        "auth_set_sync_mode" => {
            let mut acc = crate::cloud::AccountState::load(runtime.store.root_dir())?;
            acc.sync_mode = serde_json::from_value(args["sync_mode"].clone())?;
            acc.save(runtime.store.root_dir())?;
            json!({ "sync_mode": acc.sync_mode })
        }
        #[cfg(feature = "cloud")]
        "auth_register" => {
            let client = crate::cloud::CloudClient::from_store(&runtime.store)?;
            let acc = client.register_with_password(&runtime.store, get("email")?, get("password")?)?;
            json!({ "signed_in": acc.is_signed_in(), "email": acc.email, "has_vault": acc.vault.is_some() })
        }
        #[cfg(feature = "cloud")]
        "auth_password_login" => {
            let client = crate::cloud::CloudClient::from_store(&runtime.store)?;
            let acc = client.login_with_password(&runtime.store, get("email")?, get("password")?)?;
            json!({ "signed_in": acc.is_signed_in(), "email": acc.email, "has_vault": acc.vault.is_some() })
        }
        #[cfg(feature = "cloud")]
        "auth_start_url" => {
            let client = crate::cloud::CloudClient::from_store(&runtime.store)?;
            let info = client.build_oauth_start(get("provider")?, get("redirect_uri")?)?;
            serde_json::to_value(info)?
        }
        #[cfg(feature = "cloud")]
        "auth_complete" => {
            let client = crate::cloud::CloudClient::from_store(&runtime.store)?;
            let acc = client.exchange_code(
                &runtime.store,
                get("provider")?,
                get("code")?,
                get("code_verifier")?,
            )?;
            json!({ "signed_in": acc.is_signed_in(), "email": acc.email, "has_vault": acc.vault.is_some() })
        }
        #[cfg(feature = "cloud")]
        "auth_setup_vault" => {
            let client = crate::cloud::CloudClient::from_store(&runtime.store)?;
            let (recovery_key, _) =
                client.setup_new_vault(&runtime.store, args["passphrase"].as_str())?;
            let sync = client.sync_devices(&runtime.store).ok();
            json!({ "recovery_key": recovery_key, "sync": sync })
        }
        #[cfg(feature = "cloud")]
        "auth_unlock" => {
            let client = crate::cloud::CloudClient::from_store(&runtime.store)?;
            client.unlock_vault(
                &runtime.store,
                args["passphrase"].as_str(),
                args["recovery_key"].as_str(),
            )?;
            let sync = client.sync_devices(&runtime.store)?;
            json!({ "unlocked": true, "sync": sync })
        }
        #[cfg(feature = "cloud")]
        "auth_sync_devices" => {
            let client = crate::cloud::CloudClient::from_store(&runtime.store)?;
            serde_json::to_value(client.sync_devices(&runtime.store)?)?
        }
        #[cfg(feature = "cloud")]
        "auth_logout" => {
            let client = crate::cloud::CloudClient::from_store(&runtime.store)?;
            client.logout(&runtime.store)?;
            runtime.relay.clear_presence();
            json!({ "ok": true })
        }
        #[cfg(feature = "cloud")]
        "delete_account" => {
            let client = crate::cloud::CloudClient::from_store(&runtime.store)?;
            client.delete_account(&runtime.store)?;
            runtime.relay.clear_presence();
            json!({ "deleted": true })
        }
        _ => bail!("unknown command"),
    })
}

#[no_mangle]
pub extern "system" fn Java_local_icopy_Native_call(
    mut env: JNIEnv,
    _class: JClass,
    path: JString,
    command: JString,
    args: JString,
) -> jstring {
    let result = (|| {
        let path: String = env.get_string(&path)?.into();
        let command: String = env.get_string(&command)?.into();
        let args: String = env.get_string(&args)?.into();
        call(&path, &command, &args)
    })();
    let response = match result {
        Ok(value) => json!({ "value": value }),
        Err(error) => json!({ "error": error.to_string() }),
    };
    env.new_string(response.to_string())
        .map(JString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}
