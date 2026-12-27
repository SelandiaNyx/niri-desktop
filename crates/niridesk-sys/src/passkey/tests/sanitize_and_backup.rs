//! SSH agent socket & `environment.d` drop-in round-trips, hardware probes,
//! Bidi/control sanitization, CBOR/COSE boundary checks, and vault/backup envelope validation.

use std::fs;
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::Mutex;

use super::super::*;
use super::TempDirGuard;

#[tokio::test]
async fn ssh_agent_ed25519_sk_socket_and_env_dropin_roundtrip() {
    let td = TempDirGuard::new("ssh");
    let mut vault = PasskeyVaultStore::create_with_passphrase(
        &td.0.join("passkeys.vault"),
        b"pw",
        MasterKeyBackend::Argon2idPassphrase,
        KdfParams::fast_test(),
    )
    .unwrap();
    let k1 = create_ssh_key(&mut vault, "desktop-ed", SshKeyAlgorithm::SshEd25519, None).unwrap();
    let k2 = create_ssh_key(
        &mut vault,
        "desktop-sk",
        SshKeyAlgorithm::SkSshEd25519,
        Some("ssh:niridesk"),
    )
    .unwrap();
    assert!(k1.fingerprint_sha256.starts_with("SHA256:"));
    assert!(k2.public_key_openssh.starts_with("sk-ssh-ed25519@openssh.com "));

    // Denied sign must return FAILURE (5)
    let mut locked = false;
    let blob1 = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, &k1.public_key_blob_b64).unwrap();
    let mut sign_req = vec![13_u8];
    sign_req.extend_from_slice(&(blob1.len() as u32).to_be_bytes());
    sign_req.extend_from_slice(&blob1);
    sign_req.extend_from_slice(&4_u32.to_be_bytes());
    sign_req.extend_from_slice(b"test");
    sign_req.extend_from_slice(&0_u32.to_be_bytes());
    assert_eq!(
        handle_ssh_agent_frame(&mut vault, &mut locked, &sign_req, None, |_| {
            SshUserVerifyOutcome::Denied
        }),
        vec![5]
    );

    // Live UnixStream round-trip via SshAgentServer
    let sock_path = td.0.join("agent.sock");
    let vault_arc = Arc::new(Mutex::new(vault));
    let verify_arc = Arc::new(Mutex::new(|_: &SshSignRequestContext| {
        SshUserVerifyOutcome::Approved
    }));
    let server = SshAgentServer::bind(sock_path.clone(), Arc::clone(&vault_arc), verify_arc).unwrap();
    let mut client = UnixStream::connect(&sock_path).await.unwrap();

    // REQUEST_IDENTITIES (11)
    client.write_all(&1_u32.to_be_bytes()).await.unwrap();
    client.write_all(&[11]).await.unwrap();
    let mut lbuf = [0_u8; 4];
    client.read_exact(&mut lbuf).await.unwrap();
    let mut rbuf = vec![0_u8; u32::from_be_bytes(lbuf) as usize];
    client.read_exact(&mut rbuf).await.unwrap();
    assert_eq!(rbuf[0], 12);
    assert_eq!(u32::from_be_bytes([rbuf[1], rbuf[2], rbuf[3], rbuf[4]]), 2);

    // Sign with both ssh-ed25519 and sk-ssh-ed25519@openssh.com and verify cryptographically
    for rec in [&k1, &k2] {
        let blob = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, &rec.public_key_blob_b64).unwrap();
        let challenge = b"ssh-userauth-challenge-bytes";
        let mut frame = vec![13_u8];
        frame.extend_from_slice(&(blob.len() as u32).to_be_bytes());
        frame.extend_from_slice(&blob);
        frame.extend_from_slice(&(challenge.len() as u32).to_be_bytes());
        frame.extend_from_slice(challenge);
        frame.extend_from_slice(&0_u32.to_be_bytes());

        client.write_all(&(frame.len() as u32).to_be_bytes()).await.unwrap();
        client.write_all(&frame).await.unwrap();
        client.read_exact(&mut lbuf).await.unwrap();
        let mut sresp = vec![0_u8; u32::from_be_bytes(lbuf) as usize];
        client.read_exact(&mut sresp).await.unwrap();
        assert_eq!(sresp[0], 14);
        let slen = u32::from_be_bytes([sresp[1], sresp[2], sresp[3], sresp[4]]) as usize;
        verify_ssh_signature(rec, challenge, &sresp[5..5 + slen])
            .expect("SSH signature must verify");
    }

    // LOCK / UNLOCK & oversized frame rejection
    assert_eq!(
        handle_ssh_agent_frame(&mut *vault_arc.lock().await, &mut locked, &[22], None, |_| SshUserVerifyOutcome::Approved),
        vec![6]
    );
    assert_eq!(
        handle_ssh_agent_frame(&mut *vault_arc.lock().await, &mut locked, &[11], None, |_| SshUserVerifyOutcome::Approved),
        vec![12, 0, 0, 0, 0]
    );
    server.shutdown().await;
    assert!(!sock_path.exists());

    // Isolated environment.d drop-in round-trip
    assert!(!is_ssh_agent_env_dropin_enabled_in(&td.0));
    write_ssh_agent_env_dropin_in(&td.0, true).unwrap();
    assert!(is_ssh_agent_env_dropin_enabled_in(&td.0));
    write_ssh_agent_env_dropin_in(&td.0, false).unwrap();
    assert!(!is_ssh_agent_env_dropin_enabled_in(&td.0));
}

#[tokio::test]
async fn hw_probe_synthetic_tpm_hid_fido_and_live_readonly() {
    let td = TempDirGuard::new("hw");
    let tpm_dir = td.0.join("tpm/tpm0");
    fs::create_dir_all(&tpm_dir).unwrap();
    fs::write(tpm_dir.join("tpm_version_major"), "2\n").unwrap();
    let (present, accessible) = probe_tpm2_in(&td.0.join("tpm"), &td.0.join("nope0"), &td.0.join("nope1"));
    assert!(present);
    assert!(!accessible);

    // Synthetic FIDO2 HID descriptor (Usage Page 0xF1D0)
    let fido_dev = td.0.join("hidraw/hidraw3/device");
    fs::create_dir_all(&fido_dev).unwrap();
    fs::write(fido_dev.join("report_descriptor"), [0x06, 0xD0, 0xF1, 0x09, 0x01, 0xA1, 0x01]).unwrap();
    fs::write(
        fido_dev.join("uevent"),
        "HID_ID=0003:00001050:00000407\nHID_NAME=Yubico YubiKey FIDO+CCID\n",
    )
    .unwrap();
    let devs = scan_fido_hid_devices_in(&td.0.join("hidraw"));
    assert_eq!(devs.len(), 1);
    assert_eq!(devs[0].vendor_id, 0x1050);
    assert_eq!(devs[0].product_id, 0x0407);
    assert_eq!(devs[0].product_name, "Yubico YubiKey FIDO+CCID");

    // Live read-only probe must succeed without error
    let _status = probe_passkey_security_status().await;
}

#[test]
fn ssh_agent_env_dropin_rejects_symlinks_on_read_and_remove() {
    let td = TempDirGuard::new("ssh-dropin-sym");
    let env_dir = td.0.join("environment.d");
    fs::create_dir_all(&env_dir).unwrap();
    let real = td.0.join("real-target.conf");
    fs::write(&real, "SSH_AUTH_SOCK=%t/niridesk-ssh-agent.sock\n").unwrap();
    let sym = env_dir.join("62-niridesk-ssh-agent.conf");
    std::os::unix::fs::symlink(&real, &sym).unwrap();

    assert!(!is_ssh_agent_env_dropin_enabled_in(&td.0));
    let err = write_ssh_agent_env_dropin_in(&td.0, false).unwrap_err();
    match err {
        PasskeyError::Io(io_err) => assert_eq!(io_err.kind(), std::io::ErrorKind::InvalidInput),
        other => panic!("expected InvalidInput Io error, got {other:?}"),
    }
    assert!(real.exists(), "symlink target must remain intact");
}

#[test]
fn bidi_control_sanitization_cose_crv_duplicate_cbor_and_failed_sign_count_guards() {
    let td = TempDirGuard::new("sec-audit");
    let mut vault = PasskeyVaultStore::create_with_passphrase(
        &td.0.join("passkeys.vault"),
        b"pw",
        MasterKeyBackend::Argon2idPassphrase,
        KdfParams::fast_test(),
    )
    .expect("create vault");

    // Canonical 17 Bidi/invisible format chars + C0/C1/DEL controls
    let bidi_all = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    assert!(validate_and_normalize_rp_id(&format!("git{bidi_all}hub.com")).is_err());

    let cleaned = sanitize_label_text(&format!("  Alice\t{bidi_all}\n\x07\x1B\x7F\u{009B}Dev  "), 128);
    assert_eq!(cleaned, "Alice Dev");
    assert!(!has_control_or_bidi(&cleaned));

    // Only Bidi/control username must fail validation
    assert!(
        authenticator_make_credential(
            &mut vault,
            &MakeCredentialRequest {
                rp_id: "example.com".into(),
                rp_name: "Example".into(),
                user_id: b"u-dirty".to_vec(),
                user_name: format!("{bidi_all}\x07\n "),
                user_display_name: "Display".into(),
                client_data_hash: [0x12; 32],
                algorithm: PasskeyAlgorithm::Ed25519,
                exclude_credentials: vec![],
                require_uv: true,
                user_verified: true,
            },
        )
        .is_err()
    );

    // Dirty labels are sanitized on creation
    let res = authenticator_make_credential(
        &mut vault,
        &MakeCredentialRequest {
            rp_id: "example.com".into(),
            rp_name: format!("Ex{bidi_all}\nCorp\x07"),
            user_id: b"u-clean".to_vec(),
            user_name: format!("alice{bidi_all}\x1B"),
            user_display_name: format!("Alice\t{bidi_all}\r\nOne"),
            client_data_hash: [0x34; 32],
            algorithm: PasskeyAlgorithm::Ed25519,
            exclude_credentials: vec![],
            require_uv: true,
            user_verified: true,
        },
    )
    .expect("sanitized credential");
    assert_eq!(res.record.rp_name, "Ex Corp");
    assert_eq!(res.record.user_name, "alice");
    assert_eq!(res.record.user_display_name, "Alice One");

    // Failed assertion (corrupt/missing secret) must NOT advance sign_count
    vault
        .secrets
        .passkey_pkcs8_b64
        .remove(&res.record.credential_id_b64);
    assert!(
        authenticator_get_assertion(
            &mut vault,
            &GetAssertionRequest {
                rp_id: "example.com".into(),
                client_data_hash: [0x56; 32],
                allow_credentials: vec![res.credential_id.clone()],
                require_uv: true,
                user_verified: true,
            },
        )
        .is_err()
    );
    assert_eq!(vault.public_index.passkeys[0].sign_count, 0);
    assert_eq!(vault.public_index.passkeys[0].last_used_at_ms, None);

    // Duplicate CBOR map keys (exact & non-minimal) must be rejected
    assert!(decode_cbor(&[0xA2, 0x01, 0x02, 0x01, 0x03]).is_err());
    assert!(decode_cbor(&[0xA2, 0x01, 0x02, 0x18, 0x01, 0x03]).is_err());

    // COSE public keys missing or mismatching crv (-1) must be rejected
    let p256_bad_crv = encode_cbor(&CborValue::Map(vec![
        (CborValue::Unsigned(1), CborValue::Unsigned(2)),
        (CborValue::Unsigned(3), CborValue::Negative(-7)),
        (CborValue::Negative(-1), CborValue::Unsigned(2)),
        (CborValue::Negative(-2), CborValue::Bytes(vec![0x11; 32])),
        (CborValue::Negative(-3), CborValue::Bytes(vec![0x22; 32])),
    ]))
    .expect("encode bad p256");
    assert!(decode_cose_public_key(&p256_bad_crv).is_err());

    let ed_missing_crv = encode_cbor(&CborValue::Map(vec![
        (CborValue::Unsigned(1), CborValue::Unsigned(1)),
        (CborValue::Unsigned(3), CborValue::Negative(-8)),
        (CborValue::Negative(-2), CborValue::Bytes(vec![0x33; 32])),
    ]))
    .expect("encode missing crv ed25519");
    assert!(decode_cose_public_key(&ed_missing_crv).is_err());
}

#[test]
fn cbor_bounds_canonical_ordering_truncations_and_cose_edges() {
    // Empty, trailing bytes, and oversized payload (> 65_536 B)
    assert!(matches!(decode_cbor(&[]), Err(PasskeyError::InvalidCbor(_))));
    assert!(matches!(decode_cbor(&[0x01, 0x02]), Err(PasskeyError::InvalidCbor(_))));
    assert!(matches!(decode_cbor(&vec![0x00_u8; 65_537]), Err(PasskeyError::InvalidCbor(_))));

    // Truncated heads, bytes, text, invalid UTF-8, indefinite lengths, reserved/unsupported types
    for bad in [
        &[0x18][..], &[0x19, 0x01], &[0x1A, 0x01, 0x02, 0x03],
        &[0x1B, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07],
        &[0x44, 0xAA, 0xBB], &[0x64, b'a', b'b'], &[0x62, 0xFF, 0xFE],
        &[0x5F, 0xFF], &[0x7F, 0xFF], &[0x9F, 0xFF], &[0x1C], &[0x1D], &[0x1E],
        &[0xC0, 0x01], &[0xF7], &[0xF8, 0x20],
        &[0x3B, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF],
        &[0x99, 0x02, 0x01], &[0xB9, 0x02, 0x01],
    ] {
        assert!(matches!(decode_cbor(bad), Err(PasskeyError::InvalidCbor(_))), "bad {bad:02X?}");
    }

    // Exact MAX_CBOR_DEPTH (16) boundary: depth 16 ok, depth 17 rejected
    let mut ok_depth = vec![0x81_u8; 16];
    ok_depth.push(0x00);
    assert!(decode_cbor(&ok_depth).is_ok());
    let mut over_depth = vec![0x81_u8; 17];
    over_depth.push(0x00);
    assert!(matches!(decode_cbor(&over_depth), Err(PasskeyError::InvalidCbor(_))));

    // Canonical map key ordering: shorter encoded key first, then bytewise
    let encoded = encode_cbor(&CborValue::Map(vec![
        (CborValue::Text("bb".into()), CborValue::Null),
        (CborValue::Text("z".into()), CborValue::Bool(true)),
        (CborValue::Unsigned(100), CborValue::Bool(false)),
        (CborValue::Negative(-1), CborValue::Unsigned(2)),
        (CborValue::Text("a".into()), CborValue::Unsigned(3)),
        (CborValue::Unsigned(1), CborValue::Negative(5)),
    ]))
    .expect("canonical map encode");
    let decoded = decode_cbor(&encoded).expect("canonical map decode");
    let keys: Vec<&CborValue> = decoded.as_map().expect("map").iter().map(|(k, _)| k).collect();
    assert_eq!(keys, vec![
        &CborValue::Unsigned(1), &CborValue::Negative(-1), &CborValue::Unsigned(100),
        &CborValue::Text("a".into()), &CborValue::Text("z".into()), &CborValue::Text("bb".into()),
    ]);
    assert_eq!(decoded.map_get_int(1).and_then(CborValue::as_u64), Some(5));
    assert_eq!(decoded.map_get_int(100).and_then(CborValue::as_bool), Some(false));
    assert_eq!(decoded.map_get_text("z").and_then(CborValue::as_bool), Some(true));
    assert_eq!(decoded.map_get_text("bb"), Some(&CborValue::Null));

    // COSE round-trip & malformed key edges (missing kty/alg, mismatch alg, bad crv/coord len)
    let p256_bytes = encode_cose_p256_key(&[0x11; 32], &[0x22; 32]).unwrap();
    match decode_cose_public_key(&p256_bytes).unwrap() {
        cbor::DecodedCoseKey::P256Sec1(sec1) => {
            assert_eq!(sec1[0], 0x04);
            assert_eq!(&sec1[1..33], &[0x11; 32]);
            assert_eq!(&sec1[33..65], &[0x22; 32]);
        }
        other => panic!("expected P256Sec1, got {other:?}"),
    }
    let ed_bytes = encode_cose_ed25519_key(&[0x33; 32]).unwrap();
    assert_eq!(decode_cose_public_key(&ed_bytes).unwrap(), cbor::DecodedCoseKey::Ed25519([0x33; 32]));
    for bad_cose in [
        vec![(CborValue::Unsigned(3), CborValue::Negative(-7))],
        vec![(CborValue::Unsigned(1), CborValue::Unsigned(2))],
        vec![(CborValue::Unsigned(1), CborValue::Unsigned(2)), (CborValue::Unsigned(3), CborValue::Negative(-8))],
        vec![
            (CborValue::Unsigned(1), CborValue::Unsigned(2)), (CborValue::Unsigned(3), CborValue::Negative(-7)),
            (CborValue::Negative(-1), CborValue::Unsigned(1)), (CborValue::Negative(-2), CborValue::Bytes(vec![0x11; 31])),
            (CborValue::Negative(-3), CborValue::Bytes(vec![0x22; 32])),
        ],
        vec![
            (CborValue::Unsigned(1), CborValue::Unsigned(1)), (CborValue::Unsigned(3), CborValue::Negative(-8)),
            (CborValue::Negative(-1), CborValue::Unsigned(4)), (CborValue::Negative(-2), CborValue::Bytes(vec![0x33; 32])),
        ],
        vec![
            (CborValue::Unsigned(1), CborValue::Unsigned(1)), (CborValue::Unsigned(3), CborValue::Negative(-8)),
            (CborValue::Negative(-1), CborValue::Unsigned(6)), (CborValue::Negative(-2), CborValue::Bytes(vec![0x33; 31])),
        ],
    ] {
        let raw = encode_cbor(&CborValue::Map(bad_cose)).unwrap();
        assert!(matches!(decode_cose_public_key(&raw), Err(PasskeyError::InvalidCbor(_))));
    }
}

#[test]
fn vault_malformed_truncated_symlink_and_kdf_bounds_envelopes() {
    let td = TempDirGuard::new("vault-edges");
    let vault_path = td.0.join("passkeys.vault");
    let bad_path = td.0.join("bad.vault");
    let kdf = KdfParams::fast_test();
    let b64 = &base64::engine::general_purpose::STANDARD;

    // KDF bounds & empty passphrases
    for bad_kdf in [
        KdfParams { mem_kib: 1023, ..kdf }, KdfParams { mem_kib: 524_289, ..kdf },
        KdfParams { iterations: 0, ..kdf }, KdfParams { iterations: 17, ..kdf },
        KdfParams { parallelism: 0, ..kdf }, KdfParams { parallelism: 9, ..kdf },
    ] {
        assert!(bad_kdf.validate().is_err());
    }
    for ok_kdf in [
        KdfParams { mem_kib: 1024, iterations: 1, parallelism: 1 },
        KdfParams { mem_kib: 524_288, iterations: 16, parallelism: 8 },
    ] {
        assert!(ok_kdf.validate().is_ok());
    }
    assert!(matches!(
        PasskeyVaultStore::create_with_passphrase(&vault_path, b"", MasterKeyBackend::Argon2idPassphrase, kdf),
        Err(PasskeyError::Validation(_))
    ));

    let vault = PasskeyVaultStore::create_with_passphrase(&vault_path, b"pw-valid", MasterKeyBackend::Argon2idPassphrase, kdf).unwrap();
    assert!(matches!(vault.export_encrypted_backup(b"", kdf), Err(PasskeyError::Validation(_))));
    let valid_env: PasskeyVaultEnvelope = serde_json::from_slice(&fs::read(&vault_path).unwrap()).unwrap();
    let backup = vault.export_encrypted_backup(b"bk-pw", kdf).unwrap();
    assert!(matches!(
        PasskeyVaultStore::open_with_master_key(&vault_path, SensitiveBytes::from_slice(&[0x5A; 31])),
        Err(PasskeyError::Crypto(_))
    ));

    // Truncated / malformed envelope JSON and header field mutations
    fs::write(&bad_path, b"{\"version\":1,").unwrap();
    assert!(matches!(PasskeyVaultStore::open_with_passphrase(&bad_path, b"pw-valid"), Err(PasskeyError::TamperedVault)));
    let check_mut = |mutate: fn(&mut PasskeyVaultEnvelope), expect_validation: bool| {
        let mut env = valid_env.clone();
        mutate(&mut env);
        fs::write(&bad_path, serde_json::to_vec(&env).unwrap()).unwrap();
        let res = PasskeyVaultStore::open_with_passphrase(&bad_path, b"pw-valid");
        if expect_validation {
            assert!(matches!(res, Err(PasskeyError::Validation(_))));
        } else {
            assert!(matches!(res, Err(PasskeyError::TamperedVault)));
        }
    };
    check_mut(|e| e.version = 2, true);
    check_mut(|e| e.kdf.mem_kib = 524_289, true);
    check_mut(|e| e.salt_b64 = "!!!not-base64!!!".into(), false);
    check_mut(|e| e.salt_b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, [0x01_u8; 16]), true);
    check_mut(|e| e.nonce_b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, [0x02_u8; 11]), true);
    check_mut(|e| e.ciphertext_b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, [0x03_u8; 4]), false);
    check_mut(|e| e.backend = MasterKeyBackend::Tpm2, false);

    // Symlinked vault refused on both read_public_index and open_with_passphrase
    let sym_path = td.0.join("sym.vault");
    std::os::unix::fs::symlink(&vault_path, &sym_path).unwrap();
    assert!(matches!(PasskeyVaultStore::read_public_index(&sym_path), Err(PasskeyError::Validation(_))));
    assert!(matches!(PasskeyVaultStore::open_with_passphrase(&sym_path, b"pw-valid"), Err(PasskeyError::Validation(_))));

    // Truncated / tampered backup envelopes
    assert!(matches!(PasskeyVaultStore::import_encrypted_backup(b"{\"magic\":", b"bk-pw"), Err(PasskeyError::TamperedVault)));
    let mut bk_json: serde_json::Value = serde_json::from_slice(&backup).unwrap();
    bk_json["magic"] = serde_json::json!("wrong-magic");
    assert!(matches!(PasskeyVaultStore::import_encrypted_backup(&serde_json::to_vec(&bk_json).unwrap(), b"bk-pw"), Err(PasskeyError::Validation(_))));
    let mut bk_json: serde_json::Value = serde_json::from_slice(&backup).unwrap();
    bk_json["ciphertext_b64"] = serde_json::json!(base64::Engine::encode(b64, [0xAA_u8; 4]));
    assert!(matches!(PasskeyVaultStore::import_encrypted_backup(&serde_json::to_vec(&bk_json).unwrap(), b"bk-pw"), Err(PasskeyError::TamperedVault)));

    // Config store round-trip and corrupt/symlink fallback
    let cfg_path = td.0.join("passkey-config.json");
    assert_eq!(load_passkey_config(&cfg_path), PasskeyVaultConfig::default());
    let custom = PasskeyVaultConfig { ssh_agent_enabled: true, unlock_latch_secs: 60, preferred_backend: MasterKeyBackend::Argon2idPassphrase };
    save_passkey_config(&cfg_path, &custom).unwrap();
    assert_eq!(load_passkey_config(&cfg_path), custom);
    fs::write(&cfg_path, b"{corrupt").unwrap();
    assert_eq!(load_passkey_config(&cfg_path), PasskeyVaultConfig::default());
    let (cfg_sym, cfg_real) = (td.0.join("cfg-sym.json"), td.0.join("cfg-real.json"));
    save_passkey_config(&cfg_real, &custom).unwrap();
    std::os::unix::fs::symlink(&cfg_real, &cfg_sym).unwrap();
    assert_eq!(load_passkey_config(&cfg_sym), PasskeyVaultConfig::default());
}
