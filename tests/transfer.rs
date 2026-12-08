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
