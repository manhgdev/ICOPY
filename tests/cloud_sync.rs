#![cfg(feature = "cloud")]

use icopy::cloud::{
    crypto::{
        decrypt_chunk, encrypt_chunk, generate_pkce, sign_device_cert, unwrap_amk,
        verify_device_cert, wrap_amk, AccountMasterKey,
    },
    AccountState, SyncMode,
};
use uuid::Uuid;

#[test]
fn recovery_key_round_trip_and_checksum_rejection() {
    let amk = AccountMasterKey::generate().unwrap();
    let rk = amk.to_recovery_key();
    assert!(rk.starts_with("ICOPY-"));

    let restored = AccountMasterKey::from_recovery_key(&rk).unwrap();
    assert_eq!(amk.as_bytes(), restored.as_bytes());

    // Lowercase & whitespace tolerant.
    let relaxed = rk.to_lowercase().replace('-', " ");
    let restored2 = AccountMasterKey::from_recovery_key(&relaxed).unwrap();
    assert_eq!(amk.as_bytes(), restored2.as_bytes());

    // Flipping any character must fail checksum.
    let mut bad: Vec<char> = rk.chars().collect();
    let last = bad.len() - 1;
    bad[last] = if bad[last] == 'A' { 'B' } else { 'A' };
    let bad_str: String = bad.into_iter().collect();
    assert!(AccountMasterKey::from_recovery_key(&bad_str).is_err());
}

#[test]
fn pbkdf2_vault_wrap_unwrap_and_wrong_passphrase_rejected() {
    let amk = AccountMasterKey::generate().unwrap();
    let vault = wrap_amk(&amk, "my-strong-sync-passphrase!", 100_000).unwrap();
    assert!(vault.wrapped_amk.is_some());
    assert!(vault.kdf_salt.is_some());

    let unwrapped = unwrap_amk(&vault, "my-strong-sync-passphrase!").unwrap();
    assert_eq!(amk.as_bytes(), unwrapped.as_bytes());

    assert!(unwrap_amk(&vault, "wrong-passphrase").is_err());
}

#[test]
fn device_cert_hmac_blocks_rogue_server_injection() {
    let amk = AccountMasterKey::generate().unwrap();
    let subkeys = amk.derive_subkeys().unwrap();

    let device_id = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let cert_der = b"mock-der-certificate-bytes";
    let mac = sign_device_cert(&subkeys.device_auth_key, device_id, cert_der);

    verify_device_cert(&subkeys.device_auth_key, device_id, cert_der, &mac).unwrap();

    // Tampered certificate (attacker swaps cert_der on compromised server) must fail.
    assert!(
        verify_device_cert(&subkeys.device_auth_key, device_id, b"evil-cert-bytes", &mac).is_err()
    );

    // Different account's key must fail.
    let other_amk = AccountMasterKey::generate().unwrap();
    let other_subkeys = other_amk.derive_subkeys().unwrap();
    assert!(verify_device_cert(&other_subkeys.device_auth_key, device_id, cert_der, &mac).is_err());
}

#[test]
fn relay_chunk_aead_round_trip_and_aad_tamper_rejection() {
    let amk = AccountMasterKey::generate().unwrap();
    let subkeys = amk.derive_subkeys().unwrap();

    let offer_id = Uuid::new_v4().to_string();
    let sender = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let payload = "Xin chào ICOPY E2EE Cloud Sync 🚀".as_bytes();

    let ct = encrypt_chunk(&subkeys.relay_key, &offer_id, sender, 0, 2, payload).unwrap();
    let pt = decrypt_chunk(&subkeys.relay_key, &offer_id, sender, 0, 2, &ct).unwrap();
    assert_eq!(pt, payload);

    // Reordering chunk_index must fail AAD verification.
    assert!(decrypt_chunk(&subkeys.relay_key, &offer_id, sender, 1, 2, &ct).is_err());

    // Spoofing sender_device_id must fail AAD verification.
    assert!(decrypt_chunk(
        &subkeys.relay_key,
        &offer_id,
        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        0,
        2,
        &ct
    )
    .is_err());

    // Bit-flip in ciphertext must fail GCM tag verification.
    let mut tampered = ct.clone();
    let idx = tampered.len() - 1;
    tampered[idx] ^= 0x01;
    assert!(decrypt_chunk(&subkeys.relay_key, &offer_id, sender, 0, 2, &tampered).is_err());
}

static RUNTIME_AMK_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn account_state_persistence_and_pkce() {
    let _guard = RUNTIME_AMK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    icopy::cloud::account::clear_runtime_amk();
    let dir = std::env::temp_dir().join(format!("icopy-acc-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();

    let (verifier, challenge) = generate_pkce().unwrap();
    assert!(verifier.len() >= 43);
    assert!(challenge.len() >= 43);
    assert_ne!(verifier, challenge);

    let mut state = AccountState::load(&dir).unwrap();
    assert!(!state.is_signed_in());
    assert_eq!(state.sync_mode, SyncMode::Auto);

    state.set_server_url("https://my-worker.workers.dev/").unwrap();
    assert_eq!(state.server_url, "https://my-worker.workers.dev");
    state.user_id = Some("user-123".to_string());
    state.access_token = Some("jwt-token".to_string());
    let amk = AccountMasterKey::generate().unwrap();
    state.set_amk(&amk);
    state.save(&dir).unwrap();

    let reloaded = AccountState::load(&dir).unwrap();
    assert!(reloaded.is_signed_in());
    assert!(reloaded.is_unlocked());
    assert_eq!(reloaded.amk().unwrap().as_bytes(), amk.as_bytes());

    let mut cleared = reloaded;
    cleared.clear_session();
    cleared.save(&dir).unwrap();
    assert!(!AccountState::load(&dir).unwrap().is_signed_in());

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn biometric_mode_never_writes_plaintext_amk_to_disk() {
    let _guard = RUNTIME_AMK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    icopy::cloud::account::clear_runtime_amk();
    let dir = std::env::temp_dir().join(format!("icopy-bio-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();

    let amk = AccountMasterKey::generate().unwrap();
    let amk_b64 = amk.to_base64();
    let vault = wrap_amk(&amk, "pass-for-vault", 100_000).unwrap();

    let mut state = AccountState::load(&dir).unwrap();
    state.user_id = Some("u-bio".to_string());
    state.access_token = Some("tok".to_string());
    state.vault = Some(vault);
    state.unlock_with_hardware_amk(&amk_b64).unwrap();
    state.save(&dir).unwrap();

    // On-disk JSON must NOT contain amk_b64 when biometric_unlock_enabled is true.
    let raw = std::fs::read_to_string(AccountState::path(&dir)).unwrap();
    assert!(!raw.contains(&amk_b64));

    // Wrong hardware AMK must be rejected against vault.key_check_hash.
    let wrong_amk = AccountMasterKey::generate().unwrap();
    assert!(state.unlock_with_hardware_amk(&wrong_amk.to_base64()).is_err());

    icopy::cloud::account::clear_runtime_amk();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn dotenv_controls_cloud_configured_visibility() {
    struct CwdGuard(std::path::PathBuf);
    impl Drop for CwdGuard {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.0);
        }
    }

    let dir = std::env::temp_dir().join(format!("icopy-dotenv-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let _cwd = CwdGuard(std::env::current_dir().unwrap());
    std::env::set_current_dir(&dir).unwrap();

    // Without .env or env var, cloud sync is unconfigured -> login button stays hidden.
    let unconfigured = AccountState::load(&dir).unwrap();
    assert!(!unconfigured.is_cloud_configured());

    // With ICOPY_SYNC_SERVER in .env, cloud sync becomes configured -> login button appears.
    std::fs::write(
        dir.join(".env"),
        "# comment\nICOPY_SYNC_SERVER=\"https://icopy-sync.demo.workers.dev/\"\n",
    )
    .unwrap();
    let configured = AccountState::load(&dir).unwrap();
    assert!(configured.is_cloud_configured());
    assert_eq!(configured.server_url, "https://icopy-sync.demo.workers.dev");

    drop(_cwd);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn transferit_chunkmap_and_crypto_primitives() {
    use icopy::cloud::transferit::{
        condense_macs, decrypt_key_ecb, encrypt_attr, encrypt_chunk_and_mac, encrypt_key_ecb,
        iter_chunks,
    };

    // Chunkmap: 128K + 256K + 384K + ... + 1M, plus empty tail when exact boundary
    let (chunks, empty_tail) = iter_chunks(128 * 1024 + 256 * 1024);
    assert_eq!(chunks, vec![(0, 131_072), (131_072, 262_144)]);
    assert!(empty_tail);

    let (chunks2, empty_tail2) = iter_chunks(100);
    assert_eq!(chunks2, vec![(0, 100)]);
    assert!(!empty_tail2);

    // ECB key wrap round-trip
    let pw = [0x11223344u32, 0x55667788, 0x99aabbcc, 0xddeeff00];
    let mk = [0x01020304u32, 0x05060708, 0x090a0b0c, 0x0d0e0f10];
    let pw_bytes: Vec<u8> = pw.iter().flat_map(|w| w.to_be_bytes()).collect();
    let wrapped = encrypt_key_ecb(&pw_bytes, &mk).unwrap();
    let unwrapped = decrypt_key_ecb(&pw_bytes, &wrapped).unwrap();
    assert_eq!(unwrapped, mk);

    // Attr encryption produces 16-byte aligned MEGA blob
    let attr = encrypt_attr(&serde_json::json!({"n": "demo.mp4"}), &mk).unwrap();
    assert_eq!(attr.len() % 16, 0);
    assert!(!attr.is_empty());

    // Chunk CTR + CBC-MAC + condense_macs
    let ul_key = [1u32, 2, 3, 4, 5, 6];
    let (ct, mac) = encrypt_chunk_and_mac(b"hello transfer.it world!", &ul_key, 0).unwrap();
    assert_eq!(ct.len(), 24);
    assert_ne!(ct, b"hello transfer.it world!");
    let condensed = condense_macs(&[mac], &ul_key).unwrap();
    assert_ne!(condensed, [0u32; 4]);
}

#[test]
#[ignore = "live network test against transfer.it"]
fn transferit_live_upload_smoke() {
    let path = std::env::temp_dir().join(format!("icopy-ti-{}.bin", Uuid::new_v4()));
    std::fs::write(&path, vec![0x42u8; 256 * 1024]).unwrap();
    let res = icopy::cloud::transferit::upload_file(&path, "icopy-smoke.bin", None, |_, _| {});
    let _ = std::fs::remove_file(&path);
    let url = res.expect("transfer.it upload failed");
    println!("TRANSFERIT_LIVE_URL={url}");
    assert!(url.starts_with("https://transfer.it/t/"));
}
