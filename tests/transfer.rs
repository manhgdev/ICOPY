use icopy::{
    lan::{Event, Listener, Store},
    protocol::{self, Kind, Offer},
    state::ClipboardState,
};
use std::{
    io::Cursor,
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
};
use uuid::Uuid;

#[test]
fn rejects_corrupt_and_truncated_transfers() {
    let data = Offer::new(Kind::Text, vec![b'a'; 100_000]).unwrap();
    let mut wire = Vec::new();
    protocol::send(&mut wire, &data).unwrap();
    let mut corrupt = wire.clone();
    *corrupt.last_mut().unwrap() ^= 1;
    wire.pop();
    for bytes in [wire, corrupt] {
        let mut input = Cursor::new(bytes);
        let metadata = protocol::read_metadata(&mut input).unwrap();
        assert!(protocol::receive(&mut input, metadata).is_err());
    }
}

#[test]
fn newer_ticket_and_local_changes_win() {
    let mut state = ClipboardState::default();
    let first = Offer::new(Kind::Text, b"first".to_vec()).unwrap();
    let second = Offer::new(Kind::Text, b"second".to_vec()).unwrap();
    let first_ticket = state.begin(first.metadata().id, 1).unwrap();
    let second_ticket = state.begin(second.metadata().id, 1).unwrap();
    assert!(!state
        .commit(first_ticket, 1, &first, |_| panic!("stale offer"))
        .unwrap());
    assert!(!state
        .commit(second_ticket, 2, &second, |_| panic!(
            "local clipboard changed"
        ))
        .unwrap());
    assert!(state.commit(second_ticket, 1, &second, |_| Ok(())).unwrap());
    assert!(state.begin(second.metadata().id, 1).is_none());
}

#[test]
fn paired_tls_round_trip_and_revocation() {
    round_trip(false);
}

#[test]
#[ignore = "requires IPv4 multicast access on the host"]
fn mdns_round_trip() {
    round_trip(true);
}

fn round_trip(advertise: bool) {
    let path = std::env::temp_dir().join(format!("icopy-test-{}", Uuid::new_v4()));
    let alice = Store::new(path.join("alice")).unwrap();
    let bob = Store::new(path.join("bob")).unwrap();
    let alice_id = alice.fingerprint().unwrap();
    let bob_id = bob.fingerprint().unwrap();
    assert!(bob.trust(&alice.pairing_code().unwrap(), &bob_id).is_err());
    bob.trust(&alice.pairing_code().unwrap(), &alice_id)
        .unwrap();
    alice.trust(&bob.pairing_code().unwrap(), &bob_id).unwrap();

    let ip = if advertise {
        [0, 0, 0, 0]
    } else {
        [127, 0, 0, 1]
    };
    let listener = Listener::bind(bob.clone(), SocketAddr::from((ip, 0)), advertise).unwrap();
    let address = listener.local_addr().unwrap();
    let (events, received) = mpsc::sync_channel(4);
    let stopped = Arc::new(AtomicBool::new(false));
    let signal = stopped.clone();
    let server = thread::spawn(move || listener.run_until(events, signal).unwrap());
    let mut text = "Tiếng Việt".repeat(200_000).into_bytes();
    text.resize(protocol::MAX_TEXT, b' ');
    let content = Offer::new(Kind::Text, text).unwrap();
    let payload = content.clone();
    let client = alice.clone();
    let target = bob_id.clone();
    let endpoint = if advertise { None } else { Some(address) };
    let sender = thread::spawn(move || client.push(&target, endpoint, &payload).unwrap());
    assert!(matches!(
        received
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap(),
        Event::Begin(_)
    ));
    match received
        .recv_timeout(std::time::Duration::from_secs(10))
        .unwrap()
    {
        Event::Ready { offer, complete } => {
            assert_eq!(offer.payload(), content.payload());
            complete.send(true).unwrap();
        }
        Event::Begin(_) => panic!("unexpected additional metadata"),
    }
    sender.join().unwrap();
    bob.revoke(&alice_id).unwrap();
    assert!(alice.push(&bob_id, endpoint, &content).is_err());
    assert!(received.try_recv().is_err());
    stopped.store(true, Ordering::Relaxed);
    server.join().unwrap();
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn full_hd_image_round_trips_and_non_http_links_are_rejected() {
    let image = image::RgbaImage::from_pixel(1920, 1080, image::Rgba([17, 33, 128, 255]));
    let mut png = Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let offer = Offer::new(Kind::Image, png.into_inner()).unwrap();
    let mut wire = Vec::new();
    protocol::send(&mut wire, &offer).unwrap();
    let mut input = Cursor::new(wire);
    let metadata = protocol::read_metadata(&mut input).unwrap();
    let received = protocol::receive(&mut input, metadata).unwrap();
    assert_eq!(
        protocol::decode_image(received.payload())
            .unwrap()
            .into_rgba8(),
        image
    );
    for url in [
        "file:///tmp/test",
        "javascript:alert(0)",
        "https://a:b@example.com",
    ] {
        assert!(Offer::new(Kind::Url, url.as_bytes().to_vec()).is_err());
    }
}

#[test]
fn wrong_chunk_id_and_offset_are_rejected() {
    let offer = Offer::new(Kind::Text, b"hello".to_vec()).unwrap();
    for (id, offset) in [(Uuid::new_v4(), 0), (offer.metadata().id, 2)] {
        let mut wire = Vec::new();
        protocol::write_json(&mut wire, offer.metadata()).unwrap();
        protocol::write_json(
            &mut wire,
            &serde_json::json!({ "id": id, "offset": offset, "bytes": 5 }),
        )
        .unwrap();
        wire.extend_from_slice(b"hello");
        let mut input = Cursor::new(wire);
        let metadata = protocol::read_metadata(&mut input).unwrap();
        assert!(protocol::receive(&mut input, metadata).is_err());
    }
}

#[test]
fn i18n_locales_complete_and_extensible() {
    use icopy::i18n::Catalog;

    let temp = std::env::temp_dir().join(format!("icopy-i18n-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&temp).unwrap();
    // Simulate dropping a new external language file without recompiling.
    std::fs::write(
        temp.join("ja.json"),
        r#"{ "_meta.code": "ja", "_meta.name": "日本語", "cli.paired": "{id} をペアリングしました" }"#,
    )
    .unwrap();

    let mut catalog = Catalog::load(Some(&temp));
    let en_keys = catalog.keys_for("en").expect("en locale exists");
    let vi_keys = catalog.keys_for("vi").expect("vi locale exists");
    assert_eq!(en_keys, vi_keys, "en.json and vi.json must have identical keys");

    assert!(catalog.has_locale("ja"));
    catalog.set_language("ja").unwrap();
    assert_eq!(
        catalog.format("cli.paired", &[("id", "abc123")]),
        "abc123 をペアリングしました"
    );
    // Missing key in partial external locale falls back cleanly to English.
    assert_eq!(catalog.get("tray.quit"), "Quit ICOPY");

    catalog.set_language("vi_VN.UTF-8").unwrap();
    assert_eq!(catalog.active().code, "vi");
    assert_eq!(catalog.get("tray.quit"), "Thoát ICOPY");

    std::fs::remove_dir_all(temp).unwrap();
}

#[test]
fn handoff_offer_round_trip_and_url_validation() {
    let valid = Offer::handoff("https://example.com/article?id=42").unwrap();
    assert_eq!(valid.metadata().kind, Kind::Handoff);
    let mut wire = Vec::new();
    protocol::send(&mut wire, &valid).unwrap();
    let mut input = Cursor::new(wire);
    let metadata = protocol::read_metadata(&mut input).unwrap();
    assert_eq!(metadata.kind, Kind::Handoff);
    let received = protocol::receive(&mut input, metadata).unwrap();
    assert_eq!(received.payload(), b"https://example.com/article?id=42");

    for bad in [
        "file:///etc/passwd",
        "javascript:alert(1)",
        "https://user:pass@example.com/",
        "not a url",
    ] {
        assert!(Offer::handoff(bad).is_err(), "expected rejection for {bad}");
    }
}

#[cfg(feature = "continuity-experimental")]
#[test]
fn continuity_ble_0x0c_round_trip() {
    use icopy::continuity::ble::{HandoffAdvertisement, FLAG_CLIPBOARD_AVAILABLE};

    let adv = HandoffAdvertisement {
        clipboard_status: FLAG_CLIPBOARD_AVAILABLE | 0x01,
        iv: 0x1234,
        auth_tag: 0xAB,
        encrypted_payload: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
    };
    assert!(adv.has_clipboard());
    let raw = adv.to_manufacturer_data();
    assert_eq!(&raw[..4], &[0x4C, 0x00, 0x0C, 0x0E]);
    let decoded = HandoffAdvertisement::from_manufacturer_data(&raw)
        .unwrap()
        .expect("handoff TLV found");
    assert_eq!(decoded, adv);

    // Non-Apple manufacturer ID returns Ok(None).
    assert_eq!(
        HandoffAdvertisement::from_manufacturer_data(&[0x06, 0x00, 0x01, 0x01, 0xFF]).unwrap(),
        None
    );
}

#[cfg(feature = "continuity-experimental")]
#[test]
fn continuity_opack_and_rapport_frame_round_trip() {
    use icopy::continuity::{
        opack::OpackValue,
        rapport::{build_handoff_payload, RapportFrame, FRAME_TYPE_PLAIN_OPACK},
    };

    let payload = build_handoff_payload("https://developer.apple.com", Some("Apple Developer"));
    let frame = RapportFrame::from_opack(FRAME_TYPE_PLAIN_OPACK, &payload).unwrap();
    let wire = frame.encode().unwrap();
    let decoded_frame = RapportFrame::decode(&wire).unwrap();
    assert_eq!(decoded_frame.frame_type, FRAME_TYPE_PLAIN_OPACK);
    let decoded_value = OpackValue::decode(&decoded_frame.payload).unwrap();
    assert_eq!(decoded_value, payload);
}

#[cfg(feature = "continuity-experimental")]
#[test]
fn continuity_ble_0x0c_aes_gcm_encrypt_decrypt_and_tamper_rejection() {
    use icopy::continuity::ble::{
        HandoffAdvertisement, HandoffPlaintext, ACTIVITY_BROWSING_WEB, FLAG_CLIPBOARD_AVAILABLE,
    };

    let plaintext = HandoffPlaintext::for_activity(ACTIVITY_BROWSING_WEB, [0x01, 0x02]);
    for key in [vec![0x42u8; 16], vec![0x7Au8; 32]] {
        let adv = HandoffAdvertisement::encrypt(
            &key,
            FLAG_CLIPBOARD_AVAILABLE | 0x01,
            0x0042,
            &plaintext,
        )
        .unwrap();
        let wire = adv.to_manufacturer_data();
        let parsed = HandoffAdvertisement::from_manufacturer_data(&wire)
            .unwrap()
            .unwrap();
        let decrypted = parsed.decrypt(&key).unwrap();
        assert_eq!(decrypted, plaintext);

        // Tampered auth tag must fail verification.
        let mut tampered = parsed.clone();
        tampered.auth_tag ^= 0xFF;
        assert!(tampered.decrypt(&key).is_err());

        // Wrong key must fail verification.
        let wrong_key = vec![0x11u8; key.len()];
        assert!(parsed.decrypt(&wrong_key).is_err());
    }
}

#[cfg(feature = "continuity-experimental")]
#[test]
fn continuity_rapport_pair_verify_and_encrypted_rpc_loopback() {
    use icopy::continuity::{
        rpc::{accept_pair_verify, connect_pair_verify, recv_rpc, send_rpc, ContinuityMessage},
        session::RapportIdentity,
    };
    use std::net::{TcpListener, TcpStream};

    let client_id = RapportIdentity::generate("WIN-CLIENT-01".to_string()).unwrap();
    let server_id = RapportIdentity::generate("APPLE-PEER-01".to_string()).unwrap();
    let client_pk = client_id.public_key_bytes().unwrap();
    let server_pk = server_id.public_key_bytes().unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();

    let server_thread = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut session = accept_pair_verify(&mut stream, &server_id, &client_pk).unwrap();
        assert_eq!(session.peer_id, "WIN-CLIENT-01");

        // Receive encrypted UAPasteboard clipboard offer from Windows client.
        let msg = recv_rpc(&mut stream, &mut session).unwrap();
        match msg {
            ContinuityMessage::Clipboard(offer) => {
                assert_eq!(offer.metadata().kind, Kind::Text);
                assert_eq!(offer.payload(), "Xin chào Continuity".as_bytes());
            }
            _ => panic!("expected Clipboard RPC"),
        }

        // Send encrypted Safari Handoff back to Windows client.
        send_rpc(
            &mut stream,
            &mut session,
            &ContinuityMessage::SafariHandoff {
                url: "https://apple.com/safari".to_string(),
                title: Some("Safari".to_string()),
            },
        )
        .unwrap();
    });

    let mut client_stream = TcpStream::connect(addr).unwrap();
    let mut client_session = connect_pair_verify(&mut client_stream, &client_id, &server_pk).unwrap();
    assert_eq!(client_session.peer_id, "APPLE-PEER-01");

    let clip = Offer::new(Kind::Text, "Xin chào Continuity".as_bytes().to_vec()).unwrap();
    send_rpc(
        &mut client_stream,
        &mut client_session,
        &ContinuityMessage::Clipboard(clip),
    )
    .unwrap();

    let reply = recv_rpc(&mut client_stream, &mut client_session).unwrap();
    match reply {
        ContinuityMessage::SafariHandoff { url, title } => {
            assert_eq!(url, "https://apple.com/safari");
            assert_eq!(title.as_deref(), Some("Safari"));
        }
        _ => panic!("expected SafariHandoff RPC"),
    }

    server_thread.join().unwrap();
}

#[test]
fn pin_pairing_loopback_trusts_both_sides_and_rejects_wrong_pin() {
    let path = std::env::temp_dir().join(format!("icopy-pin-{}", Uuid::new_v4()));
    let alice = Store::new(path.join("alice")).unwrap();
    let bob = Store::new(path.join("bob")).unwrap();

    let (pin, addr) =
        icopy::lan::start_pin_pairing_on(bob.clone(), SocketAddr::from(([127, 0, 0, 1], 0)))
            .unwrap();
    assert_eq!(pin.len(), 6);

    // Wrong PIN must be rejected.
    let wrong = if pin == "000000" { "111111" } else { "000000" };
    assert!(icopy::lan::pair_with_pin_addr(&alice, addr, wrong).is_err());

    // Correct PIN establishes mutual trust in a single step.
    let paired_bob = icopy::lan::pair_with_pin_addr(&alice, addr, &pin).unwrap();
    assert_eq!(paired_bob, bob.fingerprint().unwrap());
    assert!(alice.peers().unwrap().contains(&bob.fingerprint().unwrap()));
    assert!(bob.peers().unwrap().contains(&alice.fingerprint().unwrap()));

    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn gif_ico_bmp_images_round_trip() {
    let img = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        16,
        16,
        image::Rgba([37, 99, 235, 255]),
    ));
    for fmt in [image::ImageFormat::Gif, image::ImageFormat::Ico, image::ImageFormat::Bmp] {
        let mut buf = std::io::Cursor::new(Vec::new());
        img.write_to(&mut buf, fmt).unwrap();
        let bytes = buf.into_inner();
        let offer = Offer::new(Kind::Image, bytes).unwrap();
        let decoded = protocol::decode_image(offer.payload()).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (16, 16));
    }
}

#[test]
fn fast_path_push_uses_saved_address_and_cache_invalidates_on_revoke() {
    let path = std::env::temp_dir().join(format!("icopy-fastpath-{}", Uuid::new_v4()));
    let alice = Store::new(path.join("alice")).unwrap();
    let bob = Store::new(path.join("bob")).unwrap();
    let alice_id = alice.fingerprint().unwrap();
    let bob_id = bob.fingerprint().unwrap();

    bob.trust(&alice.pairing_code().unwrap(), &alice_id).unwrap();
    alice.trust(&bob.pairing_code().unwrap(), &bob_id).unwrap();

    let listener = Listener::bind(bob.clone(), SocketAddr::from(([127, 0, 0, 1], 0)), false).unwrap();
    let address = listener.local_addr().unwrap();
    alice.set_peer_address(&bob_id, address).unwrap();

    let (events, received) = mpsc::sync_channel(4);
    let stopped = Arc::new(AtomicBool::new(false));
    let signal = stopped.clone();
    let server = thread::spawn(move || listener.run_until(events, signal).unwrap());

    let offer = Offer::new(Kind::Text, b"fast-path hello".to_vec()).unwrap();
    let start = std::time::Instant::now();
    let client = alice.clone();
    let target = bob_id.clone();
    let payload = offer.clone();
    let sender = thread::spawn(move || client.push(&target, None, &payload).unwrap());

    assert!(matches!(
        received.recv_timeout(std::time::Duration::from_secs(3)).unwrap(),
        Event::Begin(_)
    ));
    match received.recv_timeout(std::time::Duration::from_secs(3)).unwrap() {
        Event::Ready { offer: got, complete } => {
            assert_eq!(got.payload(), b"fast-path hello");
            complete.send(true).unwrap();
        }
        Event::Begin(_) => panic!("unexpected begin"),
    }
    sender.join().unwrap();
    // Fast-path must avoid the 2-3s mDNS discovery wait when saved address is reachable.
    assert!(
        start.elapsed() < std::time::Duration::from_millis(1000),
        "fast-path push took too long: {:?}",
        start.elapsed()
    );

    // Revoking alice must immediately invalidate bob's cached ServerConfig.
    bob.revoke(&alice_id).unwrap();
    assert!(alice.push(&bob_id, Some(address), &offer).is_err());

    stopped.store(true, Ordering::Relaxed);
    server.join().unwrap();
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn parallel_push_all_delivers_to_online_peer_alongside_unreachable_peer() {
    let path = std::env::temp_dir().join(format!("icopy-fanout-{}", Uuid::new_v4()));
    let alice = Store::new(path.join("alice")).unwrap();
    let bob = Store::new(path.join("bob")).unwrap();
    let offline = Store::new(path.join("offline")).unwrap();

    let alice_id = alice.fingerprint().unwrap();
    let bob_id = bob.fingerprint().unwrap();
    let offline_id = offline.fingerprint().unwrap();

    bob.trust(&alice.pairing_code().unwrap(), &alice_id).unwrap();
    alice.trust(&bob.pairing_code().unwrap(), &bob_id).unwrap();
    alice
        .trust(&offline.pairing_code().unwrap(), &offline_id)
        .unwrap();

    let listener = Listener::bind(bob.clone(), SocketAddr::from(([127, 0, 0, 1], 0)), false).unwrap();
    let bob_addr = listener.local_addr().unwrap();
    alice.set_peer_address(&bob_id, bob_addr).unwrap();
    // Closed loopback port so offline peer fails fast without blocking bob.
    alice
        .set_peer_address(&offline_id, SocketAddr::from(([127, 0, 0, 1], 1)))
        .unwrap();

    let (events, received) = mpsc::sync_channel(4);
    let stopped = Arc::new(AtomicBool::new(false));
    let signal = stopped.clone();
    let server = thread::spawn(move || listener.run_until(events, signal).unwrap());

    let offer = Offer::new(Kind::Text, b"fanout payload".to_vec()).unwrap();
    let client = alice.clone();
    let payload = offer.clone();
    let sender = thread::spawn(move || client.push_all(&payload).unwrap());

    assert!(matches!(
        received.recv_timeout(std::time::Duration::from_secs(5)).unwrap(),
        Event::Begin(_)
    ));
    match received.recv_timeout(std::time::Duration::from_secs(5)).unwrap() {
        Event::Ready { offer: got, complete } => {
            assert_eq!(got.payload(), b"fanout payload");
            complete.send(true).unwrap();
        }
        Event::Begin(_) => panic!("unexpected begin"),
    }

    let results = sender.join().unwrap();
    assert_eq!(results.len(), 2);
    let bob_ok = results.iter().any(|(id, r)| id == &bob_id && r.is_ok());
    let offline_err = results.iter().any(|(id, r)| id == &offline_id && r.is_err());
    assert!(bob_ok, "expected online peer to succeed");
    assert!(offline_err, "expected offline peer to fail");

    stopped.store(true, Ordering::Relaxed);
    server.join().unwrap();
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn pin_service_info_probe_and_concurrent_requests() {
    let path = std::env::temp_dir().join(format!("icopy-pininfo-{}", Uuid::new_v4()));
    let store = Store::new(path.join("node")).unwrap();
    let expected_id = store.fingerprint().unwrap();
    let slot: icopy::lan::PinSlot = Arc::new(std::sync::Mutex::new(None));
    let addr =
        icopy::lan::spawn_pin_service_on(store, slot, SocketAddr::from(([127, 0, 0, 1], 0)))
            .unwrap();

    // Hold one slow/idle connection open to verify concurrent workers are not blocked.
    let _stalled = std::net::TcpStream::connect(addr).unwrap();

    let peer = icopy::lan::probe_peer_info(addr, std::time::Duration::from_secs(2))
        .expect("info probe should succeed concurrently");
    assert_eq!(peer.id, expected_id);
    assert_eq!(peer.address.port(), icopy::lan::SERVICE_PORT);
    assert!(!peer.name.is_empty());

    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn peer_registry_ttl_and_multicast_packet_round_trip() {
    use icopy::lan::{AnnouncePacket, PeerRegistry};
    use std::time::{Duration, Instant};

    let pkt = AnnouncePacket {
        id: "a".repeat(64),
        name: "MacBook Pro".to_string(),
        port: 43727,
        version: 1,
        announce: true,
    };
    let wire = serde_json::to_vec(&pkt).unwrap();
    let decoded: AnnouncePacket = serde_json::from_slice(&wire).unwrap();
    assert_eq!(decoded, pkt);

    let reg = PeerRegistry::new();
    let t0 = Instant::now();
    let addr1: SocketAddr = "192.168.1.10:43727".parse().unwrap();
    let addr2: SocketAddr = "192.168.1.20:43727".parse().unwrap();
    reg.upsert_at(&pkt.id, Some("MacBook Pro"), addr1, t0);
    reg.upsert_at(&pkt.id, None, addr2, t0 + Duration::from_secs(1));

    // Most recently seen address is prioritized first.
    let addrs = reg.addrs_for_at(&pkt.id, t0 + Duration::from_secs(2), Duration::from_secs(30));
    assert_eq!(addrs, vec![addr2, addr1]);

    // Expired entries are pruned from lookups and snapshots.
    let expired = reg.addrs_for_at(&pkt.id, t0 + Duration::from_secs(60), Duration::from_secs(30));
    assert!(expired.is_empty());
    let snap = reg.snapshot_at(&"b".repeat(64), t0 + Duration::from_secs(2), Duration::from_secs(30));
    assert_eq!(snap.len(), 1);
    assert_eq!(snap[0].name, "MacBook Pro");
}

#[test]
fn keep_alive_pool_reuses_mtls_connection_for_multiple_offers() {
    let path = std::env::temp_dir().join(format!("icopy-keepalive-{}", Uuid::new_v4()));
    let alice = Store::new(path.join("alice")).unwrap();
    let bob = Store::new(path.join("bob")).unwrap();
    let alice_id = alice.fingerprint().unwrap();
    let bob_id = bob.fingerprint().unwrap();

    bob.trust(&alice.pairing_code().unwrap(), &alice_id).unwrap();
    alice.trust(&bob.pairing_code().unwrap(), &bob_id).unwrap();

    let listener = Listener::bind(bob.clone(), SocketAddr::from(([127, 0, 0, 1], 0)), false).unwrap();
    let addr = listener.local_addr().unwrap();
    alice.set_peer_address(&bob_id, addr).unwrap();

    let (events, received) = mpsc::sync_channel(8);
    let stopped = Arc::new(AtomicBool::new(false));
    let signal = stopped.clone();
    let server = thread::spawn(move || listener.run_until(events, signal).unwrap());

    let client = alice.clone();
    let target = bob_id.clone();
    let sender = thread::spawn(move || {
        for i in 0..3 {
            let offer = Offer::new(Kind::Text, format!("keepalive-{i}").into_bytes()).unwrap();
            client.push(&target, None, &offer).unwrap();
        }
    });

    for i in 0..3 {
        assert!(matches!(
            received.recv_timeout(std::time::Duration::from_secs(5)).unwrap(),
            Event::Begin(_)
        ));
        match received.recv_timeout(std::time::Duration::from_secs(5)).unwrap() {
            Event::Ready { offer, complete } => {
                assert_eq!(offer.payload(), format!("keepalive-{i}").as_bytes());
                complete.send(true).unwrap();
            }
            Event::Begin(_) => panic!("unexpected begin"),
        }
    }
    sender.join().unwrap();
    stopped.store(true, Ordering::Relaxed);
    server.join().unwrap();
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn protocol_progress_and_cancel_stops_transfer_early() {
    let offer = Offer::new(Kind::Text, vec![b'x'; 6 * 1024 * 1024]).unwrap();
    let cancel = AtomicBool::new(false);
    let mut wire = Vec::new();
    let mut calls = 0usize;
    let res = protocol::send_with_progress(&mut wire, &offer, Some(&cancel), |done, _total| {
        calls += 1;
        if done >= 64 * 1024 {
            cancel.store(true, Ordering::Relaxed);
        }
    });
    assert!(res.is_err(), "expected cancellation error");
    assert_eq!(calls, 1);
}

#[test]
fn web_share_qr_and_http_download_upload_round_trip() {
    use std::io::{Read, Write};
    use std::net::TcpStream;

    let svg = icopy::web_share::render_qr_svg("http://192.168.1.10:43730/s/testtoken123");
    assert!(svg.starts_with("<svg ") && svg.contains("viewBox=\"0 0 41 41\""));

    let (tx, rx) = mpsc::sync_channel(4);
    let handle = icopy::web_share::WebShareHandle::new();
    let provider: Arc<dyn Fn() -> Option<icopy::web_share::SharedItem> + Send + Sync> =
        Arc::new(|| {
            Some(icopy::web_share::SharedItem {
                kind: "text".to_string(),
                filename: "note.txt".to_string(),
                mime: "text/plain; charset=utf-8".to_string(),
                text: Some("hello web share".to_string()),
                bytes: b"hello web share".to_vec(),
            })
        });
    let info = handle.start(tx, provider, 120).unwrap();
    let parsed = url::Url::parse(&info.url).unwrap();
    let port = parsed.port().unwrap();
    let path = parsed.path().to_string();

    // 1. Download shared item
    let mut sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(sock, "GET {path}/download HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
    let mut resp = String::new();
    sock.read_to_string(&mut resp).unwrap();
    assert!(resp.contains("200 OK") && resp.contains("hello web share"));

    // 2. Upload text back into ICOPY event channel
    let receiver = thread::spawn(move || {
        assert!(matches!(rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap(), Event::Begin(_)));
        match rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap() {
            Event::Ready { offer, complete } => {
                assert_eq!(offer.payload(), b"uploaded via browser");
                complete.send(true).unwrap();
            }
            _ => panic!("expected Ready"),
        }
    });
    let body = b"uploaded via browser";
    let mut sock2 = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        sock2,
        "POST {path}/upload?kind=text HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .unwrap();
    sock2.write_all(body).unwrap();
    let mut resp2 = String::new();
    sock2.read_to_string(&mut resp2).unwrap();
    assert!(resp2.contains("200 OK"));
    receiver.join().unwrap();
    handle.stop();
}

#[test]
fn localsend_v2_prepare_and_upload_delivers_to_icopy() {
    use std::io::{Read, Write};
    use std::net::TcpStream;

    let (tx, rx) = mpsc::sync_channel(4);
    let handle = icopy::localsend::spawn_on(
        SocketAddr::from(([127, 0, 0, 1], 0)),
        "a".repeat(64),
        tx,
        false,
    )
    .unwrap();
    let port = handle.local_addr.port();

    // 1. GET /api/localsend/v2/info
    let mut s1 = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(s1, "GET /api/localsend/v2/info HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
    let mut r1 = String::new();
    s1.read_to_string(&mut r1).unwrap();
    assert!(r1.contains("200 OK") && r1.contains("\"version\":\"2.1\""));

    // 2. POST /api/localsend/v2/prepare-upload
    let prep_body = serde_json::json!({
        "files": {
            "f1": {
                "fileName": "demo.pdf",
                "size": 9,
                "fileType": "application/pdf"
            }
        }
    })
    .to_string();
    let mut s2 = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        s2,
        "POST /api/localsend/v2/prepare-upload HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n{}",
        prep_body.len(),
        prep_body
    )
    .unwrap();
    let mut r2 = String::new();
    s2.read_to_string(&mut r2).unwrap();
    let json_part = r2.split("\r\n\r\n").nth(1).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(json_part).unwrap();
    let sid = parsed["sessionId"].as_str().unwrap().to_string();
    let tok = parsed["files"]["f1"].as_str().unwrap().to_string();

    // 3. POST /api/localsend/v2/upload
    let receiver = thread::spawn(move || {
        assert!(matches!(rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap(), Event::Begin(_)));
        match rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap() {
            Event::Ready { offer, complete } => {
                assert_eq!(offer.metadata().kind, Kind::File);
                let (name, data) = protocol::unpack_file(offer.payload()).unwrap();
                assert_eq!(name, "demo.pdf");
                assert_eq!(data, b"%PDF-1.4\n");
                complete.send(true).unwrap();
            }
            _ => panic!("expected Ready"),
        }
    });
    let payload = b"%PDF-1.4\n";
    let mut s3 = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        s3,
        "POST /api/localsend/v2/upload?sessionId={sid}&fileId=f1&token={tok} HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n",
        payload.len()
    )
    .unwrap();
    s3.write_all(payload).unwrap();
    let mut r3 = String::new();
    s3.read_to_string(&mut r3).unwrap();
    assert!(r3.contains("200 OK"));
    receiver.join().unwrap();
    handle.stop();
}

#[test]
fn disk_streaming_file_and_video_round_trip_no_limit() {
    assert_eq!(Kind::File.limit(), u64::MAX);
    assert_eq!(Kind::Video.limit(), u64::MAX);
    assert_eq!(Kind::File.cloud_limit(), protocol::MAX_CLOUD_MEDIA);

    let dir = std::env::temp_dir().join(format!("icopy-stream-{}", Uuid::new_v4()));
    let src_dir = dir.join("src");
    let dst_dir = dir.join("dst");
    std::fs::create_dir_all(&src_dir).unwrap();
    std::fs::create_dir_all(&dst_dir).unwrap();

    // Stream a 512 KiB file from disk -> wire -> disk and verify byte-for-byte identity.
    let src_file = src_dir.join("archive.bin");
    let expected: Vec<u8> = (0..(512 * 1024)).map(|i| (i % 251) as u8).collect();
    std::fs::write(&src_file, &expected).unwrap();

    let offer = Offer::from_disk_file(Kind::File, &src_file, Some("archive.bin")).unwrap();
    assert!(offer.payload().is_empty(), "disk offer must not hold file in RAM");
    assert_eq!(offer.disk_filename(), Some("archive.bin"));

    let mut wire = Vec::new();
    protocol::send(&mut wire, &offer).unwrap();
    let mut cursor = Cursor::new(wire);
    let meta = protocol::read_metadata(&mut cursor).unwrap();
    let received = protocol::receive_to_file(&mut cursor, meta, &dst_dir, None, |_, _| {}).unwrap();
    let saved = received.disk_path().expect("saved to disk");
    assert_eq!(std::fs::read(saved).unwrap(), expected);

    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn direct_pair_accept_and_decline_loopback() {
    let path = std::env::temp_dir().join(format!("icopy-direct-pair-{}", Uuid::new_v4()));
    let alice = Store::new(path.join("alice")).unwrap();
    let bob = Store::new(path.join("bob")).unwrap();
    let bob_slot: icopy::lan::PinSlot = Arc::new(std::sync::Mutex::new(None));
    let addr = icopy::lan::spawn_pin_service_on(
        bob.clone(),
        bob_slot.clone(),
        SocketAddr::from(([127, 0, 0, 1], 0)),
    )
    .unwrap();

    // 1. Decline flow
    let slot_decline = bob_slot.clone();
    let decider_no = thread::spawn(move || {
        for _ in 0..40 {
            if icopy::lan::respond_pair_request(&slot_decline, false) {
                return;
            }
            thread::sleep(std::time::Duration::from_millis(25));
        }
        panic!("expected pending approval request to decline");
    });
    assert!(icopy::lan::request_direct_pair_addr(&alice, addr).is_err());
    decider_no.join().unwrap();
    assert!(alice.peers().unwrap().is_empty());
    assert!(bob.peers().unwrap().is_empty());

    // 2. Accept flow -> mutually pairs both sides in 1 tap!
    let slot_accept = bob_slot.clone();
    let decider_yes = thread::spawn(move || {
        for _ in 0..40 {
            if icopy::lan::respond_pair_request(&slot_accept, true) {
                return;
            }
            thread::sleep(std::time::Duration::from_millis(25));
        }
        panic!("expected pending approval request to accept");
    });
    let paired_bob = icopy::lan::request_direct_pair_addr(&alice, addr).unwrap();
    decider_yes.join().unwrap();
    assert_eq!(paired_bob, bob.fingerprint().unwrap());
    assert!(alice.peers().unwrap().contains(&bob.fingerprint().unwrap()));
    assert!(bob.peers().unwrap().contains(&alice.fingerprint().unwrap()));

    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn qr_pairing_uri_round_trip_and_loopback_pair() {
    let ip: std::net::IpAddr = "192.168.1.151".parse().unwrap();
    let uri = icopy::lan::build_pair_qr_uri(ip, "123456", "MacBook Pro");
    assert!(uri.starts_with("icopy://pair?"));
    let (parsed_ip, parsed_pin, parsed_name) = icopy::lan::parse_pair_qr_uri(&uri).unwrap();
    assert_eq!(parsed_ip, ip);
    assert_eq!(parsed_pin, "123456");
    assert_eq!(parsed_name.as_deref(), Some("MacBook Pro"));
    assert!(icopy::lan::parse_pair_qr_uri("https://example.com").is_err());
    assert!(icopy::lan::parse_pair_qr_uri("icopy://pair?ip=127.0.0.1&pin=12").is_err());

    let path = std::env::temp_dir().join(format!("icopy-qr-pair-{}", Uuid::new_v4()));
    let alice = Store::new(path.join("alice")).unwrap();
    let bob = Store::new(path.join("bob")).unwrap();
    let (pin, addr) =
        icopy::lan::start_pin_pairing_on(bob.clone(), "127.0.0.1:0".parse().unwrap()).unwrap();
    let loop_uri = icopy::lan::build_pair_qr_uri(addr.ip(), &pin, "Bob");
    let (_, q_pin, _) = icopy::lan::parse_pair_qr_uri(&loop_uri).unwrap();
    let paired_bob = icopy::lan::pair_with_pin_addr(&alice, addr, &q_pin).unwrap();
    assert_eq!(paired_bob, bob.fingerprint().unwrap());
    assert!(alice.peers().unwrap().contains(&bob.fingerprint().unwrap()));
    assert!(bob.peers().unwrap().contains(&alice.fingerprint().unwrap()));

    std::fs::remove_dir_all(path).unwrap();
}
