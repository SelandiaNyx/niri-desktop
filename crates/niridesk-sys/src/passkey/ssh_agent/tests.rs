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
    MAX_SSH_FRAME_BYTES, SSH_AGENT_ENV_DROPIN_REL, SSH_AGENT_FAILURE, SSH_AGENT_SIGN_RESPONSE,
    SSH_AGENT_SUCCESS, SSH_AGENTC_LOCK, SSH_AGENTC_SIGN_REQUEST, SSH_AGENTC_UNLOCK, SshAgentServer,
    SshSignRequestContext, SshUserVerifyOutcome, create_ssh_key, format_openssh_ed25519_pubkey,
    format_openssh_sk_ed25519_pubkey, handle_ssh_agent_frame, is_ssh_agent_env_dropin_enabled_in,
    read_ssh_string, ssh_sha256_fingerprint, verify_ssh_signature, write_ssh_agent_env_dropin_in,
    write_ssh_string,
};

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

    // Direct formatters sanitize Bidi/control chars from comments
    let (_, ed_line) = format_openssh_ed25519_pubkey(&[0x42; 32], &format!("a{bidi}\x07\nb"));
    assert!(ed_line.ends_with(" a b"));
    let (_, sk_line) =
        format_openssh_sk_ed25519_pubkey(&[0x42; 32], "ssh:git", &format!("u{bidi}\x1b"));
    assert!(sk_line.ends_with(" u"));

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
