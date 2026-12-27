//! OpenSSH public-key wire encoding, SHA-256 fingerprint formatting, and key generation.
//!
//! - **What this file owns**:
//!   - [`format_openssh_ed25519_pubkey`] and [`format_openssh_sk_ed25519_pubkey`].
//!   - [`ssh_sha256_fingerprint`] (`"SHA256:<unpadded base64>"`).
//!   - [`create_ssh_key`] generating Ed25519 / SK-Ed25519 keys inside an [`UnlockedVault`].
//! - **Explicitly does NOT own**: Agent wire frame dispatch (`protocol.rs`), Unix socket serving
//!   (`server.rs`), or `environment.d` drop-in management (`env_dropin.rs`).
//! - **Safety invariants**: Rejects empty or newline-containing comments and non-`ssh:` SK
//!   application strings; zeroizes the transient PKCS#8 secret byte copy immediately after encoding.

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD as B64, STANDARD_NO_PAD as NO_PAD};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use zeroize::Zeroize;

use super::super::crypto::{random_bytes, sha256_bytes};
use super::super::vault::{SshKeyAlgorithm, SshKeyPublicRecord, UnlockedVault, now_unix_ms};
use super::super::{PasskeyError, has_control_or_bidi, is_bidi_or_format_char, sanitize_label_text};
use super::{SK_SSH_ED25519_TYPE, SSH_ED25519_TYPE, write_ssh_string};

const MAX_SSH_COMMENT_CHARS: usize = 256;
const MAX_SSH_APP_BYTES: usize = 255;

/// Format OpenSSH wire public key blob and authorized_keys line for `ssh-ed25519`.
pub fn format_openssh_ed25519_pubkey(pub_bytes: &[u8; 32], comment: &str) -> (Vec<u8>, String) {
    let mut blob = Vec::with_capacity(64);
    write_ssh_string(&mut blob, SSH_ED25519_TYPE.as_bytes());
    write_ssh_string(&mut blob, pub_bytes);
    let clean_comment = sanitize_label_text(comment, MAX_SSH_COMMENT_CHARS);
    let line = format!("{SSH_ED25519_TYPE} {} {clean_comment}", B64.encode(&blob));
    (blob, line)
}

fn sanitize_sk_application(application: &str) -> String {
    let mut out = String::with_capacity(application.len().min(MAX_SSH_APP_BYTES));
    for ch in application.chars() {
        if ch.is_control() || is_bidi_or_format_char(ch) || ch.is_whitespace() {
            continue;
        }
        if out.len() + ch.len_utf8() > MAX_SSH_APP_BYTES {
            break;
        }
        out.push(ch);
    }
    out
}

/// Format OpenSSH wire public key blob and authorized_keys line for `sk-ssh-ed25519@openssh.com`.
pub fn format_openssh_sk_ed25519_pubkey(
    pub_bytes: &[u8; 32],
    application: &str,
    comment: &str,
) -> (Vec<u8>, String) {
    let clean_app = sanitize_sk_application(application);
    let mut blob = Vec::with_capacity(80 + clean_app.len());
    write_ssh_string(&mut blob, SK_SSH_ED25519_TYPE.as_bytes());
    write_ssh_string(&mut blob, pub_bytes);
    write_ssh_string(&mut blob, clean_app.as_bytes());
    let clean_comment = sanitize_label_text(comment, MAX_SSH_COMMENT_CHARS);
    let line = format!(
        "{SK_SSH_ED25519_TYPE} {} {clean_comment}",
        B64.encode(&blob)
    );
    (blob, line)
}

/// Return OpenSSH-compatible SHA-256 fingerprint (`"SHA256:<unpadded base64>"`).
pub fn ssh_sha256_fingerprint(pub_blob: &[u8]) -> String {
    format!("SHA256:{}", NO_PAD.encode(sha256_bytes(pub_blob)))
}

/// Generate and register a new `ssh-ed25519` or `sk-ssh-ed25519@openssh.com` key inside `vault`.
pub fn create_ssh_key(
    vault: &mut UnlockedVault,
    comment: &str,
    algorithm: SshKeyAlgorithm,
    application: Option<&str>,
) -> Result<SshKeyPublicRecord, PasskeyError> {
    let has_outer_non_space_ws = |s: &str| {
        s.starts_with(|c: char| c.is_whitespace() && c != ' ')
            || s.ends_with(|c: char| c.is_whitespace() && c != ' ')
    };
    let clean_comment = comment.trim();
    if has_control_or_bidi(comment)
        || has_outer_non_space_ws(comment)
        || clean_comment.is_empty()
        || clean_comment.chars().count() > MAX_SSH_COMMENT_CHARS
    {
        return Err(PasskeyError::Validation("invalid SSH key comment".into()));
    }
    let app = match algorithm {
        SshKeyAlgorithm::SshEd25519 => None,
        SshKeyAlgorithm::SkSshEd25519 => {
            let orig = application.unwrap_or("ssh:");
            if has_control_or_bidi(orig)
                || orig.is_empty()
                || orig.len() > MAX_SSH_APP_BYTES
                || !orig.starts_with("ssh:")
                || orig.chars().any(char::is_whitespace)
            {
                return Err(PasskeyError::Validation(
                    "SK SSH application must start with 'ssh:' without whitespace, control, or bidi chars".into(),
                ));
            }
            Some(orig.to_string())
        }
    };

    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng)
        .map_err(|_| PasskeyError::Crypto("SSH Ed25519 keygen failed".into()))?;
    let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())
        .map_err(|_| PasskeyError::Crypto("SSH Ed25519 parse failed".into()))?;
    let pub_arr: [u8; 32] = kp
        .public_key()
        .as_ref()
        .try_into()
        .map_err(|_| PasskeyError::Crypto("invalid Ed25519 pubkey len".into()))?;

    let (blob, line) = match (algorithm, app.as_deref()) {
        (SshKeyAlgorithm::SshEd25519, _) => format_openssh_ed25519_pubkey(&pub_arr, clean_comment),
        (SshKeyAlgorithm::SkSshEd25519, Some(a)) => {
            format_openssh_sk_ed25519_pubkey(&pub_arr, a, clean_comment)
        }
        (SshKeyAlgorithm::SkSshEd25519, None) => {
            return Err(PasskeyError::Validation("missing SK application".into()));
        }
    };

    let id_raw: [u8; 16] = random_bytes()?;
    let key_id = NO_PAD.encode(id_raw);
    let record = SshKeyPublicRecord {
        key_id: key_id.clone(),
        comment: clean_comment.to_string(),
        algorithm,
        application: app,
        public_key_openssh: line,
        public_key_blob_b64: B64.encode(&blob),
        fingerprint_sha256: ssh_sha256_fingerprint(&blob),
        sign_count: 0,
        created_at_ms: now_unix_ms(),
        last_used_at_ms: None,
    };

    let mut pkcs8_vec = pkcs8.as_ref().to_vec();
    let pkcs8_b64 = B64.encode(&pkcs8_vec);
    pkcs8_vec.zeroize();

    vault.secrets.ssh_pkcs8_b64.insert(key_id, pkcs8_b64);
    vault.public_index.ssh_keys.push(record.clone());
    Ok(record)
}
