//! Focused unit tests for `niridesk-sys::passkey::ssh_agent` submodules.
//!
//! - **What this file owns**: Pure wire codec boundary tests, key validation checks, frame error
//!   paths, signature tamper rejection, and symlink/non-regular file guards on socket & drop-in.
//! - **Explicitly does NOT own**: End-to-end vault/CTAP2/socket integration suites (`../tests.rs`).
//! - **Safety invariants**: All filesystem tests run inside isolated per-test temp directories.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use tokio::sync::Mutex;

use super::super::PasskeyError;
use super::super::crypto::KdfParams;
use super::super::hw_probe::MasterKeyBackend;
use super::super::vault::{PasskeyVaultStore, SshKeyAlgorithm, UnlockedVault};
use super::{
    MAX_SSH_FRAME_BYTES, SSH_AGENT_ENV_DROPIN_REL, SSH_AGENT_FAILURE, SSH_AGENT_IDENTITIES_ANSWER,
    SSH_AGENT_SIGN_RESPONSE, SSH_AGENT_SUCCESS, SSH_AGENTC_LOCK, SSH_AGENTC_REQUEST_IDENTITIES,
    SSH_AGENTC_SIGN_REQUEST, SSH_AGENTC_UNLOCK, SshAgentServer, SshSignRequestContext,
    SshUserVerifyOutcome, create_ssh_key, format_openssh_ed25519_pubkey,
    format_openssh_sk_ed25519_pubkey, handle_ssh_agent_frame, is_ssh_agent_env_dropin_enabled_in,
    read_ssh_string, ssh_sha256_fingerprint, verify_ssh_signature, write_ssh_agent_env_dropin_in,
    write_ssh_string,
};

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format characters.
const BIDI_17: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Canonical 18 non-ASCII non-control Unicode `White_Space` characters (plus ASCII `' '`).
const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_c0_c1_controls_65() -> Vec<char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect()
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let dir = std::env::temp_dir().join(format!(
            "niridesk-ssh-agent-test-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn new_test_vault(td: &TempDir) -> UnlockedVault {
    PasskeyVaultStore::create_with_passphrase(
        &td.0.join("passkeys.vault"),
        b"test-pw",
        MasterKeyBackend::Argon2idPassphrase,
        KdfParams::fast_test(),
    )
    .expect("create vault")
}

#[test]
fn wire_string_codec_roundtrip_and_bounds() {
    let mut buf = Vec::new();
    write_ssh_string(&mut buf, b"ssh-ed25519");
    write_ssh_string(&mut buf, b"key");
    let mut pos = 0;
    assert_eq!(read_ssh_string(&buf, &mut pos).expect("first"), b"ssh-ed25519");
    assert_eq!(read_ssh_string(&buf, &mut pos).expect("second"), b"key");
    assert_eq!(pos, buf.len());

    let mut trunc_len = 0;
    assert!(matches!(
        read_ssh_string(&[0, 1], &mut trunc_len),
        Err(PasskeyError::InvalidSshFrame(_))
    ));

    let mut trunc_data = 0;
    assert!(matches!(
        read_ssh_string(&[0, 0, 0, 4, 1, 2], &mut trunc_data),
        Err(PasskeyError::InvalidSshFrame(_))
    ));

    let mut overflow = usize::MAX;
    assert!(matches!(
        read_ssh_string(&buf, &mut overflow),
        Err(PasskeyError::InvalidSshFrame(_))
    ));
}

#[test]
fn key_formatting_fingerprint_and_validation() {
    let (ed_blob, ed_line) = format_openssh_ed25519_pubkey(&[0x42; 32], "  alice@host  ");
    assert!(ed_line.starts_with("ssh-ed25519 "));
    assert!(ed_line.ends_with(" alice@host"));
    assert!(ssh_sha256_fingerprint(&ed_blob).starts_with("SHA256:"));

    let (sk_blob, sk_line) =
        format_openssh_sk_ed25519_pubkey(&[0x42; 32], "ssh:git", "alice@sk");
    assert!(sk_line.starts_with("sk-ssh-ed25519@openssh.com "));
    assert_ne!(
        ssh_sha256_fingerprint(&ed_blob),
        ssh_sha256_fingerprint(&sk_blob)
    );

    let td = TempDir::new("validate");
    let mut vault = new_test_vault(&td);
    assert!(create_ssh_key(&mut vault, "   ", SshKeyAlgorithm::SshEd25519, None).is_err());
    assert!(create_ssh_key(&mut vault, "a\nb", SshKeyAlgorithm::SshEd25519, None).is_err());
    assert!(
        create_ssh_key(&mut vault, "ok", SshKeyAlgorithm::SkSshEd25519, Some("https:bad")).is_err()
    );
}

#[test]
fn frame_edge_cases_and_signature_tamper_rejection() {
    let td = TempDir::new("proto");
    let mut vault = new_test_vault(&td);
    let rec = create_ssh_key(&mut vault, "dev", SshKeyAlgorithm::SshEd25519, None)
        .expect("create key");
    let mut locked = false;

    // Empty, oversized, and unknown opcode frames must fail cleanly.
    assert_eq!(
        handle_ssh_agent_frame(&mut vault, &mut locked, &[], None, |_| SshUserVerifyOutcome::Approved),
        vec![SSH_AGENT_FAILURE]
    );
    let oversized = vec![SSH_AGENTC_LOCK; MAX_SSH_FRAME_BYTES + 1];
    assert_eq!(
        handle_ssh_agent_frame(&mut vault, &mut locked, &oversized, None, |_| {
            SshUserVerifyOutcome::Approved
        }),
        vec![SSH_AGENT_FAILURE]
    );
    assert_eq!(
        handle_ssh_agent_frame(&mut vault, &mut locked, &[255], None, |_| {
            SshUserVerifyOutcome::Approved
        }),
        vec![SSH_AGENT_FAILURE]
    );

    // Valid sign request succeeds, then tampering or trailing bytes fail verification.
    let pub_blob = B64.decode(&rec.public_key_blob_b64).expect("decode pub blob");
    let mut sign_req = vec![SSH_AGENTC_SIGN_REQUEST];
    write_ssh_string(&mut sign_req, &pub_blob);
    write_ssh_string(&mut sign_req, b"payload");
    sign_req.extend_from_slice(&0_u32.to_be_bytes());

    let resp = handle_ssh_agent_frame(&mut vault, &mut locked, &sign_req, Some(1234), |ctx| {
        assert_eq!(ctx.peer_pid, Some(1234));
        SshUserVerifyOutcome::Approved
    });
    assert_eq!(resp[0], SSH_AGENT_SIGN_RESPONSE);
    let mut pos = 1;
    let sig_blob = read_ssh_string(&resp, &mut pos).expect("sig blob");
    verify_ssh_signature(&rec, b"payload", sig_blob).expect("valid signature");

    let mut tampered = sig_blob.to_vec();
    if let Some(last) = tampered.last_mut() {
        *last ^= 0x01;
    }
    assert!(verify_ssh_signature(&rec, b"payload", &tampered).is_err());

    let mut trailing = sig_blob.to_vec();
    trailing.push(0);
    assert!(verify_ssh_signature(&rec, b"payload", &trailing).is_err());

    // Lock rejects signing; unlock restores signing.
    assert_eq!(
        handle_ssh_agent_frame(&mut vault, &mut locked, &[SSH_AGENTC_LOCK], None, |_| {
            SshUserVerifyOutcome::Approved
        }),
        vec![SSH_AGENT_SUCCESS]
    );
    assert_eq!(
        handle_ssh_agent_frame(&mut vault, &mut locked, &sign_req, None, |_| {
            SshUserVerifyOutcome::Approved
        }),
        vec![SSH_AGENT_FAILURE]
    );
    assert_eq!(
        handle_ssh_agent_frame(&mut vault, &mut locked, &[SSH_AGENTC_UNLOCK], None, |_| {
            SshUserVerifyOutcome::Approved
        }),
        vec![SSH_AGENT_SUCCESS]
    );
}

#[test]
fn socket_bind_and_env_dropin_refuse_symlink_and_non_regular() {
    let td = TempDir::new("guards");
    let vault = Arc::new(Mutex::new(new_test_vault(&td)));
    let verify_fn = Arc::new(Mutex::new(|_: &SshSignRequestContext| {
        SshUserVerifyOutcome::Approved
    }));

    let real_file = td.0.join("real.sock");
    fs::write(&real_file, b"keep").expect("write target");
    let sym_sock = td.0.join("agent.sock");
    symlink(&real_file, &sym_sock).expect("create symlink");
    let Err(err) = SshAgentServer::bind(sym_sock, vault, verify_fn) else {
        panic!("expected bind to refuse symlink");
    };
    assert!(matches!(err, PasskeyError::Validation(_)));
    assert!(real_file.exists());

    // Non-regular directory at env drop-in path must be rejected on disable.
    let dropin = td.0.join(SSH_AGENT_ENV_DROPIN_REL);
    fs::create_dir_all(&dropin).expect("create dir at dropin path");
    assert!(!is_ssh_agent_env_dropin_enabled_in(&td.0));
    match write_ssh_agent_env_dropin_in(&td.0, false) {
        Err(PasskeyError::Io(io_err)) => {
            assert_eq!(io_err.kind(), std::io::ErrorKind::InvalidInput);
        }
        other => panic!("expected InvalidInput Io error, got {other:?}"),
    }
    assert!(dropin.is_dir());
}

#[test]
fn ssh_key_rejects_bidi_control_and_bind_refuses_regular_file() {
    let td = TempDir::new("bidi-sock");
    let mut vault = new_test_vault(&td);
    let bidi = "\u{061C}\u{200B}\u{202E}\u{2066}\u{2069}\u{FEFF}";

    // Comments and SK application strings containing controls or Bidi marks must be rejected
    assert!(create_ssh_key(&mut vault, &format!("dev{bidi}"), SshKeyAlgorithm::SshEd25519, None).is_err());
    assert!(create_ssh_key(&mut vault, "dev\x1b[31m", SshKeyAlgorithm::SshEd25519, None).is_err());
    assert!(
        create_ssh_key(
            &mut vault,
            "dev",
            SshKeyAlgorithm::SkSshEd25519,
            Some(&format!("ssh:git{bidi}")),
        )
        .is_err()
    );
    assert!(
        create_ssh_key(
            &mut vault,
            "dev",
            SshKeyAlgorithm::SkSshEd25519,
            Some("ssh:bad app"),
        )
        .is_err()
    );

    // Direct formatters sanitize Bidi/control/ws chars from comments and SK applications.
    let (_, ed_line) = format_openssh_ed25519_pubkey(&[0x42; 32], &format!("a{bidi}\x07\nb"));
    assert!(ed_line.ends_with(" a b"));
    let (sk_blob, sk_line) = format_openssh_sk_ed25519_pubkey(&[0x42; 32], &format!("ssh:g{bidi}\x1b\n t"), &format!("u{bidi}\x1b"));
    assert!(sk_line.ends_with(" u"));
    assert_eq!(sk_blob, format_openssh_sk_ed25519_pubkey(&[0x42; 32], "ssh:gt", "u").0);

    // Regular non-socket file at socket_path must NOT be unlinked by bind()
    let regular = td.0.join("existing.sock");
    fs::write(&regular, b"do-not-delete").expect("write regular file");
    let vault_arc = Arc::new(Mutex::new(vault));
    let verify_fn = Arc::new(Mutex::new(|_: &SshSignRequestContext| {
        SshUserVerifyOutcome::Approved
    }));
    let Err(err) = SshAgentServer::bind(regular.clone(), vault_arc, verify_fn) else {
        panic!("expected bind to refuse regular file");
    };
    assert!(matches!(err, PasskeyError::Validation(_)));
    assert!(regular.exists(), "regular file must remain intact");
}

#[test]
fn wire_string_codec_empty_exact_and_u32_max_bounds() {
    let mut buf = Vec::new();
    write_ssh_string(&mut buf, b"");
    write_ssh_string(&mut buf, b"abc");
    let mut pos = 0;
    assert_eq!(read_ssh_string(&buf, &mut pos).expect("empty"), b"");
    assert_eq!(read_ssh_string(&buf, &mut pos).expect("abc"), b"abc");
    assert_eq!(pos, buf.len());

    // Exact hdr_end overflow boundary (pos + 4 overflows usize).
    let mut hdr_overflow = usize::MAX - 3;
    assert!(matches!(
        read_ssh_string(&buf, &mut hdr_overflow),
        Err(PasskeyError::InvalidSshFrame(_))
    ));
    // u32::MAX declared length against short buffer must fail cleanly without panic.
    let mut max_len_pos = 0;
    let max_len_buf = [0xFF, 0xFF, 0xFF, 0xFF, 0x01];
    assert!(matches!(
        read_ssh_string(&max_len_buf, &mut max_len_pos),
        Err(PasskeyError::InvalidSshFrame(_))
    ));
    // Reading past the end returns truncated length.
    assert!(matches!(
        read_ssh_string(&buf, &mut pos),
        Err(PasskeyError::InvalidSshFrame(_))
    ));
}

#[test]
fn key_validation_and_formatters_cover_all_bidi_controls_unicode_ws_and_lengths() {
    let td = TempDir::new("unicode-matrix");
    let mut vault = new_test_vault(&td);
    let controls = all_c0_c1_controls_65();
    assert_eq!(controls.len(), 65);

    // Every canonical 17 Bidi/invisible format char must be rejected in comment and SK app,
    // and stripped cleanly by direct pubkey formatters.
    for ch in BIDI_17 {
        let comment = format!("a{ch}b");
        let app = format!("ssh:a{ch}b");
        assert!(create_ssh_key(&mut vault, &comment, SshKeyAlgorithm::SshEd25519, None).is_err());
        assert!(
            create_ssh_key(&mut vault, "ok", SshKeyAlgorithm::SkSshEd25519, Some(&app)).is_err()
        );
        let (_, ed_line) = format_openssh_ed25519_pubkey(&[0x11; 32], &comment);
        assert!(ed_line.ends_with(" ab"), "bidi U+{:04X} not stripped", ch as u32);
        let (_, sk_line) = format_openssh_sk_ed25519_pubkey(&[0x11; 32], "ssh:git", &comment);
        assert!(sk_line.ends_with(" ab"), "bidi U+{:04X} not stripped", ch as u32);
    }

    // Every C0/C1/DEL control char (65 total) embedded between 'a' and 'b' must be rejected
    // by create_ssh_key and sanitized (no control chars left) by formatters.
    for ch in &controls {
        let comment = format!("a{ch}b");
        let app = format!("ssh:a{ch}b");
        assert!(
            create_ssh_key(&mut vault, &comment, SshKeyAlgorithm::SshEd25519, None).is_err(),
            "control U+{:04X} accepted in comment",
            *ch as u32
        );
        assert!(
            create_ssh_key(&mut vault, "ok", SshKeyAlgorithm::SkSshEd25519, Some(&app)).is_err(),
            "control U+{:04X} accepted in SK app",
            *ch as u32
        );
        let (_, ed_line) = format_openssh_ed25519_pubkey(&[0x22; 32], &comment);
        let expected_tail = if ch.is_whitespace() { " a b" } else { " ab" };
        assert!(
            ed_line.ends_with(expected_tail),
            "control U+{:04X} produced {ed_line:?}",
            *ch as u32
        );
    }

    // All 18 non-ASCII non-control Unicode White_Space chars (plus ASCII space):
    // rejected inside SK application, collapsed to single ASCII space in formatter comments,
    // and whitespace-only comments are rejected.
    for ch in UNICODE_WS_18.into_iter().chain(std::iter::once(' ')) {
        let app = format!("ssh:a{ch}b");
        assert!(
            create_ssh_key(&mut vault, "ok", SshKeyAlgorithm::SkSshEd25519, Some(&app)).is_err(),
            "ws U+{:04X} accepted in SK app",
            ch as u32
        );
        let ws_only = ch.to_string().repeat(3);
        assert!(create_ssh_key(&mut vault, &ws_only, SshKeyAlgorithm::SshEd25519, None).is_err());
        let (_, ed_line) = format_openssh_ed25519_pubkey(&[0x33; 32], &format!("x{ch}{ch}y"));
        assert!(ed_line.ends_with(" x y"), "ws U+{:04X} produced {ed_line:?}", ch as u32);
    }

    // Comment length boundary (MAX_SSH_COMMENT_CHARS = 256 chars, including multibyte UTF-8).
    let max_comment = "钥".repeat(256);
    assert!(create_ssh_key(&mut vault, &max_comment, SshKeyAlgorithm::SshEd25519, None).is_ok());
    let over_comment = "钥".repeat(257);
    assert!(create_ssh_key(&mut vault, &over_comment, SshKeyAlgorithm::SshEd25519, None).is_err());
    let (_, trunc_line) = format_openssh_ed25519_pubkey(&[0x44; 32], &over_comment);
    let rendered_comment = trunc_line.rsplit(' ').next().expect("comment token");
    assert_eq!(rendered_comment.chars().count(), 256);

    // SK application byte length boundary (MAX_SSH_APP_BYTES = 255) & None default ("ssh:").
    let max_app = format!("ssh:{}", "a".repeat(251));
    assert!(create_ssh_key(&mut vault, "sk-max", SshKeyAlgorithm::SkSshEd25519, Some(&max_app)).is_ok());
    let over_app = format!("ssh:{}", "a".repeat(252));
    assert!(create_ssh_key(&mut vault, "sk-over", SshKeyAlgorithm::SkSshEd25519, Some(&over_app)).is_err());
    let default_sk =
        create_ssh_key(&mut vault, "sk-def", SshKeyAlgorithm::SkSshEd25519, None).expect("default sk");
    assert_eq!(default_sk.application.as_deref(), Some("ssh:"));

    // Outer control and non-control Unicode whitespace are rejected before `.trim()`.
    for (c, a) in [("ok\n", "ssh:ok\n"), ("\rok", "\rssh:ok"), ("ok\t", "ssh:ok\t"), ("\u{00A0}ok", "\u{00A0}ssh:ok"), ("ok\u{3000}", "ssh:ok\u{3000}"), ("ok", " ssh:ok ")] {
        if c != "ok" { assert!(create_ssh_key(&mut vault, c, SshKeyAlgorithm::SshEd25519, None).is_err()); }
        assert!(create_ssh_key(&mut vault, "ok", SshKeyAlgorithm::SkSshEd25519, Some(a)).is_err());
    }
}

#[test]
fn sk_sign_verify_identities_errors_and_counter_overflow() {
    let td = TempDir::new("sk-proto");
    let mut vault = new_test_vault(&td);
    let mut locked = false;

    // Empty vault REQUEST_IDENTITIES returns count = 0.
    let empty_id = handle_ssh_agent_frame(
        &mut vault,
        &mut locked,
        &[SSH_AGENTC_REQUEST_IDENTITIES],
        None,
        |_| SshUserVerifyOutcome::Approved,
    );
    assert_eq!(empty_id, [SSH_AGENT_IDENTITIES_ANSWER, 0, 0, 0, 0]);

    // Exact MAX_SSH_FRAME_BYTES frame with unknown opcode returns FAILURE cleanly.
    let exact_max = vec![250; MAX_SSH_FRAME_BYTES];
    assert_eq!(
        handle_ssh_agent_frame(&mut vault, &mut locked, &exact_max, None, |_| {
            SshUserVerifyOutcome::Approved
        }),
        vec![SSH_AGENT_FAILURE]
    );

    let ed = create_ssh_key(&mut vault, "ed", SshKeyAlgorithm::SshEd25519, None).expect("ed");
    let sk = create_ssh_key(&mut vault, "sk", SshKeyAlgorithm::SkSshEd25519, Some("ssh:repo"))
        .expect("sk");

    // Unlocked REQUEST_IDENTITIES lists both keys; locked lists 0 keys.
    let ids = handle_ssh_agent_frame(
        &mut vault,
        &mut locked,
        &[SSH_AGENTC_REQUEST_IDENTITIES],
        None,
        |_| SshUserVerifyOutcome::Approved,
    );
    assert_eq!(ids[0], SSH_AGENT_IDENTITIES_ANSWER);
    assert_eq!(u32::from_be_bytes([ids[1], ids[2], ids[3], ids[4]]), 2);

    locked = true;
    let locked_ids = handle_ssh_agent_frame(
        &mut vault,
        &mut locked,
        &[SSH_AGENTC_REQUEST_IDENTITIES],
        None,
        |_| SshUserVerifyOutcome::Approved,
    );
    assert_eq!(locked_ids, [SSH_AGENT_IDENTITIES_ANSWER, 0, 0, 0, 0]);
    locked = false;

    // Truncated & unknown SIGN_REQUEST frames fail cleanly.
    let sk_blob = B64.decode(&sk.public_key_blob_b64).expect("sk blob");
    let mut no_flags = vec![SSH_AGENTC_SIGN_REQUEST];
    write_ssh_string(&mut no_flags, &sk_blob);
    write_ssh_string(&mut no_flags, b"msg");
    assert_eq!(
        handle_ssh_agent_frame(&mut vault, &mut locked, &no_flags, None, |_| {
            SshUserVerifyOutcome::Approved
        }),
        vec![SSH_AGENT_FAILURE]
    );
    let mut unknown = vec![SSH_AGENTC_SIGN_REQUEST];
    write_ssh_string(&mut unknown, b"unknown-blob");
    write_ssh_string(&mut unknown, b"msg");
    unknown.extend_from_slice(&0_u32.to_be_bytes());
    assert_eq!(
        handle_ssh_agent_frame(&mut vault, &mut locked, &unknown, None, |_| {
            SshUserVerifyOutcome::Approved
        }),
        vec![SSH_AGENT_FAILURE]
    );

    // Denied verification must NOT increment sign_count or set last_used_at_ms.
    let mut sk_req = no_flags;
    sk_req.extend_from_slice(&0_u32.to_be_bytes());
    assert_eq!(
        handle_ssh_agent_frame(&mut vault, &mut locked, &sk_req, Some(77), |ctx| {
            assert_eq!(ctx.algorithm, SshKeyAlgorithm::SkSshEd25519);
            assert_eq!(ctx.key_id, sk.key_id);
            assert_eq!(ctx.peer_pid, Some(77));
            SshUserVerifyOutcome::Denied
        }),
        vec![SSH_AGENT_FAILURE]
    );
    assert_eq!(vault.public_index.ssh_keys[1].sign_count, 0);
    assert_eq!(vault.public_index.ssh_keys[1].last_used_at_ms, None);

    // Approved SK-Ed25519 sign & verify + tamper matrix (flags, counter, sig, truncation, wrong data).
    let resp = handle_ssh_agent_frame(&mut vault, &mut locked, &sk_req, None, |_| {
        SshUserVerifyOutcome::Approved
    });
    assert_eq!(resp[0], SSH_AGENT_SIGN_RESPONSE);
    let mut pos = 1;
    let sig_blob = read_ssh_string(&resp, &mut pos).expect("sk sig blob");
    verify_ssh_signature(&sk, b"msg", sig_blob).expect("valid sk sig");
    assert_eq!(vault.public_index.ssh_keys[1].sign_count, 1);
    assert!(vault.public_index.ssh_keys[1].last_used_at_ms.is_some());

    let mut bad_flags = sig_blob.to_vec();
    let last_idx = bad_flags.len() - 1;
    bad_flags[last_idx - 4] ^= 0x01;
    assert!(verify_ssh_signature(&sk, b"msg", &bad_flags).is_err());

    let mut bad_counter = sig_blob.to_vec();
    bad_counter[last_idx] ^= 0x01;
    assert!(verify_ssh_signature(&sk, b"msg", &bad_counter).is_err());

    assert!(verify_ssh_signature(&sk, b"other", sig_blob).is_err());
    assert!(verify_ssh_signature(&sk, b"msg", &sig_blob[..sig_blob.len() - 1]).is_err());
    assert!(verify_ssh_signature(&ed, b"msg", sig_blob).is_err());

    // Tampered base64 public_key_blob_b64 in record returns TamperedVault.
    let mut bad_pub = sk.clone();
    bad_pub.public_key_blob_b64 = "!!!not-b64!!!".into();
    assert!(matches!(
        verify_ssh_signature(&bad_pub, b"msg", sig_blob),
        Err(PasskeyError::TamperedVault)
    ));

    // sign_count saturation guard: u32::MAX returns FAILURE without wrapping.
    vault.public_index.ssh_keys[1].sign_count = u32::MAX;
    assert_eq!(
        handle_ssh_agent_frame(&mut vault, &mut locked, &sk_req, None, |_| {
            SshUserVerifyOutcome::Approved
        }),
        vec![SSH_AGENT_FAILURE]
    );
    assert_eq!(vault.public_index.ssh_keys[1].sign_count, u32::MAX);

    // Corrupt and missing PKCS#8 secret entries fail cleanly.
    vault.public_index.ssh_keys[1].sign_count = 1;
    vault
        .secrets
        .ssh_pkcs8_b64
        .insert(sk.key_id.clone(), B64.encode(b"not-valid-pkcs8"));
    assert_eq!(
        handle_ssh_agent_frame(&mut vault, &mut locked, &sk_req, None, |_| {
            SshUserVerifyOutcome::Approved
        }),
        vec![SSH_AGENT_FAILURE]
    );
    vault.secrets.ssh_pkcs8_b64.remove(&sk.key_id);
    assert_eq!(
        handle_ssh_agent_frame(&mut vault, &mut locked, &sk_req, None, |_| {
            SshUserVerifyOutcome::Approved
        }),
        vec![SSH_AGENT_FAILURE]
    );
}

#[test]
fn env_dropin_roundtrip_idempotency_and_symlink_rejections() {
    use std::os::unix::fs::PermissionsExt;

    let td = TempDir::new("dropin-rt");
    assert!(!is_ssh_agent_env_dropin_enabled_in(&td.0));
    // Disabling when absent is a clean no-op.
    assert!(write_ssh_agent_env_dropin_in(&td.0, false).is_ok());

    write_ssh_agent_env_dropin_in(&td.0, true).expect("enable drop-in");
    assert!(is_ssh_agent_env_dropin_enabled_in(&td.0));
    let dropin = td.0.join(SSH_AGENT_ENV_DROPIN_REL);
    let mode = fs::symlink_metadata(&dropin).expect("meta").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    // Wrong content or oversized content (> 16 KiB) reports disabled.
    fs::write(&dropin, "SSH_AUTH_SOCK=/wrong\n").expect("write wrong");
    assert!(!is_ssh_agent_env_dropin_enabled_in(&td.0));
    fs::write(&dropin, "A".repeat(16 * 1024 + 16)).expect("write huge");
    assert!(!is_ssh_agent_env_dropin_enabled_in(&td.0));

    write_ssh_agent_env_dropin_in(&td.0, false).expect("disable drop-in");
    assert!(!dropin.exists());

    // Symlinked drop-in is rejected on both read and disable without deleting target.
    let target = td.0.join("keep.conf");
    fs::write(&target, "SSH_AUTH_SOCK=%t/niridesk-ssh-agent.sock\n").expect("target");
    symlink(&target, &dropin).expect("symlink");
    assert!(!is_ssh_agent_env_dropin_enabled_in(&td.0));
    assert!(matches!(
        write_ssh_agent_env_dropin_in(&td.0, false),
        Err(PasskeyError::Io(e)) if e.kind() == std::io::ErrorKind::InvalidInput
    ));
    assert!(target.exists());
}

#[test]
fn ssh_agent_server_socket_roundtrip_and_invalid_frame_lengths() {
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixStream;

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt");
    let td = TempDir::new("sock-rt");
    fs::set_permissions(&td.0, fs::Permissions::from_mode(0o700)).expect("chmod 0700");
    let sock = td.0.join("agent.sock");
    let vault = Arc::new(Mutex::new(new_test_vault(&td)));
    let verify_fn = Arc::new(Mutex::new(|_: &SshSignRequestContext| {
        SshUserVerifyOutcome::Approved
    }));

    rt.block_on(async {
        let server = SshAgentServer::bind(sock.clone(), vault, verify_fn).expect("bind");
        assert_eq!(server.socket_path(), sock.as_path());
        let mode = fs::symlink_metadata(&sock).expect("sock meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        let mut stream = UnixStream::connect(&sock).await.expect("connect");
        stream.write_all(&1_u32.to_be_bytes()).await.expect("w len");
        stream.write_all(&[SSH_AGENTC_REQUEST_IDENTITIES]).await.expect("w op");
        let mut rlen = [0_u8; 4];
        stream.read_exact(&mut rlen).await.expect("r len");
        let mut rbuf = vec![0_u8; u32::from_be_bytes(rlen) as usize];
        stream.read_exact(&mut rbuf).await.expect("r body");
        assert_eq!(rbuf, [SSH_AGENT_IDENTITIES_ANSWER, 0, 0, 0, 0]);

        // Zero-length frame returns SSH_AGENT_FAILURE and closes stream.
        stream.write_all(&0_u32.to_be_bytes()).await.expect("w zero");
        stream.read_exact(&mut rlen).await.expect("r fail len");
        let mut fail = vec![0_u8; u32::from_be_bytes(rlen) as usize];
        stream.read_exact(&mut fail).await.expect("r fail");
        assert_eq!(fail, [SSH_AGENT_FAILURE]);

        // Oversized frame length returns SSH_AGENT_FAILURE cleanly.
        let mut s2 = UnixStream::connect(&sock).await.expect("connect 2");
        let over = (MAX_SSH_FRAME_BYTES as u32) + 1;
        s2.write_all(&over.to_be_bytes()).await.expect("w over");
        s2.read_exact(&mut rlen).await.expect("r over fail len");
        let mut fail2 = vec![0_u8; u32::from_be_bytes(rlen) as usize];
        s2.read_exact(&mut fail2).await.expect("r over fail");
        assert_eq!(fail2, [SSH_AGENT_FAILURE]);

        server.shutdown().await;
        assert!(!sock.exists(), "socket must be unlinked on shutdown");
    });
}
