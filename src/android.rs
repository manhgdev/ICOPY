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
    thread::spawn(move || {
        let _ = listener.run(sender);
    });
    let latest = Arc::new(Mutex::new(None));
    let inbox = latest.clone();
    thread::spawn(move || {
        let mut state = ClipboardState::default();
        let mut tickets: HashMap<Uuid, (Ticket, Instant)> = HashMap::new();
        while let Ok(event) = receiver.recv() {
            tickets.retain(|_, (_, start)| start.elapsed() < Duration::from_secs(60));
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
                                        Ok(())
                                    })
                                    .unwrap_or(false)
                            });
                    let _ = complete.send(accepted);
                }
            }
        }
    });
    let _ = RUNTIME.set(Runtime { store, latest });
    Ok(RUNTIME.get().unwrap())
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
        "send" => {
            let offer = if let Some(image) = args["image"].as_str() {
                Offer::new(Kind::Image, STANDARD.decode(image)?)?
            } else if args["kind"].as_str() == Some("handoff") {
                Offer::handoff(get("text")?)?
            } else {
                let text = get("text")?;
                Offer::new(protocol::text_kind(text), text.as_bytes().to_vec())?
            };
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
                (_, "preview") => json!(std::str::from_utf8(offer.payload())?
                    .chars()
                    .take(280)
                    .collect::<String>()),
                _ => json!(std::str::from_utf8(offer.payload())?),
            };
            json!({ "id": id, "kind": offer.metadata().kind, "value": value })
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
