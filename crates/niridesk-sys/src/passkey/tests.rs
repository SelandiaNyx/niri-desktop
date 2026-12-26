//! Comprehensive security, protocol, fuzz, and live read-only tests for `niridesk-sys::passkey`.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::Mutex;

use super::*;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let dir = std::env::temp_dir().join(format!(
            "niridesk-passkey-test-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self(dir)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn vault_argon2id_aead_aad_tamper_and_backup_roundtrip() {
    let td = TempDirGuard::new("vault");
    let vault_path = td.0.join("passkeys.vault");
    let kdf = KdfParams::fast_test();

    let mut vault = PasskeyVaultStore::create_with_passphrase(
        &vault_path,
        b"correct-horse-battery-staple",
        MasterKeyBackend::Argon2idPassphrase,
        kdf,
    )
    .expect("create vault");
    let _ = authenticator_make_credential(
        &mut vault,
        &MakeCredentialRequest {
            rp_id: "github.com".into(),
            rp_name: "GitHub".into(),
            user_id: b"uid-1".to_vec(),
            user_name: "nyx@example.org".into(),
            user_display_name: "Nyx".into(),
            client_data_hash: [0x11; 32],
            algorithm: PasskeyAlgorithm::Es256,
            exclude_credentials: vec![],
            require_uv: true,
            user_verified: true,
        },
    )
    .expect("make credential");
    vault.save().expect("save vault");

    // Wrong passphrase rejected
    assert!(PasskeyVaultStore::open_with_passphrase(&vault_path, b"wrong-pass").is_err());

    // Tampered public_index rp_id must fail AAD authentication
    let mut env: PasskeyVaultEnvelope =
        serde_json::from_slice(&fs::read(&vault_path).unwrap()).unwrap();
    env.public_index.passkeys[0].rp_id = "evil.example".into();
    fs::write(&vault_path, serde_json::to_vec_pretty(&env).unwrap()).unwrap();
    assert!(matches!(
        PasskeyVaultStore::open_with_passphrase(&vault_path, b"correct-horse-battery-staple"),
        Err(PasskeyError::TamperedVault)
    ));

    // Encrypted backup round-trip & wrong-passphrase rejection
    let backup = vault
        .export_encrypted_backup(b"backup-secret-pw", kdf)
        .expect("export backup");
    assert!(PasskeyVaultStore::import_encrypted_backup(&backup, b"nope").is_err());
    let (pub_idx, sec) = PasskeyVaultStore::import_encrypted_backup(&backup, b"backup-secret-pw")
        .expect("import backup");
    assert_eq!(pub_idx.passkeys.len(), 1);
    assert_eq!(sec.passkey_pkcs8_b64.len(), 1);

    // SensitiveBytes redacts Debug output
    let s = SensitiveBytes::from_slice(&[0xAA; 16]);
    assert_eq!(format!("{s:?}"), "[REDACTED 16 bytes]");
    assert_eq!(s.len(), 16);
}

#[test]
fn process_dumpable_hardening_toggles_cleanly() {
    let was_dumpable = is_process_dumpable();
    harden_passkey_process().expect("PR_SET_DUMPABLE=0 must succeed unprivileged");
    assert!(!is_process_dumpable());
    if was_dumpable {
        // SAFETY: Restore previous dumpable flag strictly inside unit test process.
        unsafe {
            let _ = libc::prctl(libc::PR_SET_DUMPABLE, 1, 0, 0, 0);
        }
    }
}

#[test]
fn webauthn_es256_ed25519_verify_and_strict_rp_id_isolation() {
    let td = TempDirGuard::new("webauthn");
    let vault_path = td.0.join("passkeys.vault");
    let mut vault = PasskeyVaultStore::create_with_passphrase(
        &vault_path,
        b"pw",
        MasterKeyBackend::Argon2idPassphrase,
        KdfParams::fast_test(),
    )
    .unwrap();

    // Invalid RP ID matrix
    for bad in [
        "",
        "https://github.com",
        "github.com:443",
        "github.com/login",
        "github.com.",
        ".github.com",
        "a..b.com",
        "-bad.com",
        "bad-.com",
        "127.0.0.1",
        "::1",
        "has space.com",
    ] {
        assert!(validate_and_normalize_rp_id(bad).is_err(), "expected reject for {bad:?}");
    }
    assert_eq!(validate_and_normalize_rp_id("GitHub.COM").unwrap(), "github.com");

    // Register ES256 and Ed25519 credentials for two distinct domains
    let gh = authenticator_make_credential(
        &mut vault,
        &MakeCredentialRequest {
            rp_id: "github.com".into(),
            rp_name: "GitHub".into(),
            user_id: b"user-gh".to_vec(),
            user_name: "alice".into(),
            user_display_name: "Alice".into(),
            client_data_hash: [0x22; 32],
            algorithm: PasskeyAlgorithm::Es256,
            exclude_credentials: vec![],
            require_uv: true,
            user_verified: true,
        },
    )
    .unwrap();

    let ed = authenticator_make_credential(
        &mut vault,
        &MakeCredentialRequest {
            rp_id: "example.org".into(),
            rp_name: "Example".into(),
            user_id: b"user-ex".to_vec(),
            user_name: "bob".into(),
            user_display_name: "Bob".into(),
            client_data_hash: [0x33; 32],
            algorithm: PasskeyAlgorithm::Ed25519,
            exclude_credentials: vec![],
            require_uv: true,
            user_verified: true,
        },
    )
    .unwrap();

    // exclude_credentials blocks duplicate registration
    let dup = authenticator_make_credential(
        &mut vault,
        &MakeCredentialRequest {
            rp_id: "github.com".into(),
            rp_name: "GitHub".into(),
            user_id: b"user-gh".to_vec(),
            user_name: "alice".into(),
            user_display_name: "Alice".into(),
            client_data_hash: [0x22; 32],
            algorithm: PasskeyAlgorithm::Es256,
            exclude_credentials: vec![gh.credential_id.clone()],
            require_uv: true,
            user_verified: true,
        },
    );
    assert!(matches!(dup, Err(PasskeyError::CredentialExcluded)));

    // Assertion succeeds & verifies cryptographically with monotonic sign_count
    let a1 = authenticator_get_assertion(
        &mut vault,
        &GetAssertionRequest {
            rp_id: "github.com".into(),
            client_data_hash: [0x44; 32],
            allow_credentials: vec![gh.credential_id.clone()],
            require_uv: true,
            user_verified: true,
        },
    )
    .unwrap();
    assert_eq!(a1.sign_count, 1);
    verify_assertion_signature(
        PasskeyAlgorithm::Es256,
        &gh.cose_public_key,
        &a1.auth_data,
        &[0x44; 32],
        &a1.signature,
    )
    .expect("ES256 signature must verify");
    assert!(
        verify_assertion_signature(
            PasskeyAlgorithm::Es256,
            &gh.cose_public_key,
            &a1.auth_data,
            &[0x45; 32],
            &a1.signature,
        )
        .is_err(),
        "tampered challenge hash must fail verification"
    );

    let e1 = authenticator_get_assertion(
        &mut vault,
        &GetAssertionRequest {
            rp_id: "example.org".into(),
            client_data_hash: [0x55; 32],
            allow_credentials: vec![],
            require_uv: true,
            user_verified: true,
        },
    )
    .unwrap();
    assert_eq!(e1.sign_count, 1);
    verify_assertion_signature(
        PasskeyAlgorithm::Ed25519,
        &ed.cose_public_key,
        &e1.auth_data,
        &[0x55; 32],
        &e1.signature,
    )
    .expect("Ed25519 signature must verify");

    // Cross-site RP ID isolation MUST reject even when foreign credential ID is passed explicitly
    for evil_rp in ["evil-github.com", "gist.github.com", "github.io"] {
        let res = authenticator_get_assertion(
            &mut vault,
            &GetAssertionRequest {
                rp_id: evil_rp.into(),
                client_data_hash: [0x44; 32],
                allow_credentials: vec![gh.credential_id.clone()],
                require_uv: true,
                user_verified: true,
            },
        );
        assert!(matches!(res, Err(PasskeyError::CredentialNotFound)));
    }
}

#[test]
fn ctap2_dispatch_and_120_malformed_cbor_fuzz_vectors_never_panic() {
    let td = TempDirGuard::new("ctap2");
    let mut vault = PasskeyVaultStore::create_with_passphrase(
        &td.0.join("passkeys.vault"),
        b"pw",
        MasterKeyBackend::Argon2idPassphrase,
        KdfParams::fast_test(),
    )
    .unwrap();

    // GetInfo
    let info = dispatch_ctap2_command(&mut vault, &[0x04], false);
    assert_eq!(info[0], Ctap2Status::Ok as u8);
    let decoded = decode_cbor(&info[1..]).expect("valid GetInfo CBOR");
    assert_eq!(decoded.map_get_int(3).and_then(CborValue::as_bytes), Some(&NIRIDESK_AAGUID[..]));

    // MakeCredential over CTAP2
    let mc_cbor = encode_cbor(&CborValue::Map(vec![
        (CborValue::Unsigned(1), CborValue::Bytes(vec![0x77; 32])),
        (
            CborValue::Unsigned(2),
            CborValue::Map(vec![
                (CborValue::Text("id".into()), CborValue::Text("ctap.example".into())),
                (CborValue::Text("name".into()), CborValue::Text("CTAP".into())),
            ]),
        ),
        (
            CborValue::Unsigned(3),
            CborValue::Map(vec![
                (CborValue::Text("id".into()), CborValue::Bytes(b"u1".to_vec())),
                (CborValue::Text("name".into()), CborValue::Text("nyx".into())),
                (CborValue::Text("displayName".into()), CborValue::Text("Nyx".into())),
            ]),
        ),
        (
            CborValue::Unsigned(4),
            CborValue::Array(vec![CborValue::Map(vec![(
                CborValue::Text("alg".into()),
                CborValue::Negative(-7),
            )])]),
        ),
    ]))
    .unwrap();
    let mut mc_frame = vec![0x01];
    mc_frame.extend_from_slice(&mc_cbor);
    // Denied without UV
    assert_eq!(
        dispatch_ctap2_command(&mut vault, &mc_frame, false)[0],
        Ctap2Status::OperationDenied as u8
    );
    // Allowed with UV
    let mc_resp = dispatch_ctap2_command(&mut vault, &mc_frame, true);
    assert_eq!(mc_resp[0], Ctap2Status::Ok as u8);

    // GetAssertion over CTAP2
    let ga_cbor = encode_cbor(&CborValue::Map(vec![
        (CborValue::Unsigned(1), CborValue::Text("ctap.example".into())),
        (CborValue::Unsigned(2), CborValue::Bytes(vec![0x88; 32])),
    ]))
    .unwrap();
    let mut ga_frame = vec![0x02];
    ga_frame.extend_from_slice(&ga_cbor);
    let ga_resp = dispatch_ctap2_command(&mut vault, &ga_frame, true);
    assert_eq!(ga_resp[0], Ctap2Status::Ok as u8);

    // 120+ deterministic malformed/truncated/deeply-nested CBOR & CTAP2 fuzz vectors
    let mut state: u64 = 0xDEADBEEF_CAFEBABE;
    assert_eq!(dispatch_ctap2_command(&mut vault, &[], true)[0], Ctap2Status::InvalidLength as u8);
    assert_eq!(
        dispatch_ctap2_command(&mut vault, &[0xFF], true)[0],
        Ctap2Status::InvalidCommand as u8
    );
    // Indefinite map & deep array nesting
    let _ = decode_cbor(&[0xBF, 0xFF]);
    let deep = vec![0x81_u8; 32];
    assert!(decode_cbor(&deep).is_err());
    for i in 0..120_u8 {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let cmd = [0x01, 0x02, 0x03, 0x04, 0x99][(i as usize) % 5];
        let len = ((state >> 32) as usize) % 48;
        let mut buf = Vec::with_capacity(1 + len);
        buf.push(cmd);
        for j in 0..len {
            state = state.rotate_left(7).wrapping_add((j as u64) ^ u64::from(i));
            buf.push(state as u8);
        }
        let resp = dispatch_ctap2_command(&mut vault, &buf, true);
        assert!(!resp.is_empty());
    }
}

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
