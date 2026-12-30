//! Vault Argon2id/AEAD/AAD tamper guards, process dumpable hardening,
//! WebAuthn ES256/Ed25519 verification, strict RP ID isolation, and CTAP2 fuzz tests.

use std::fs;

use super::super::*;
use super::TempDirGuard;

#[test]
fn vault_argon2id_aead_aad_tamper_and_backup_roundtrip() {
    let td = TempDirGuard::new("vault");
    let vault_path = td.path().join("passkeys.vault");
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
    let vault_path = td.path().join("passkeys.vault");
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
        &td.path().join("passkeys.vault"),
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
