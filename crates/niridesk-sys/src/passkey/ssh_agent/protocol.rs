//! Pure OpenSSH agent frame dispatcher and standalone signature verifier.
//!
//! - **What this file owns**:
//!   - [`SshSignRequestContext`] and [`SshUserVerifyOutcome`] user-verification callback types.
//!   - [`handle_ssh_agent_frame`] covering `REQUEST_IDENTITIES (11)`, `SIGN_REQUEST (13)`,
//!     `LOCK (22)`, and `UNLOCK (23)`.
//!   - [`verify_ssh_signature`] standalone verifier for `ssh-ed25519` and `sk-ssh-ed25519@openssh.com`.
//! - **Explicitly does NOT own**: Socket transport (`server.rs`), key generation (`keys.rs`), or
//!   `environment.d` drop-ins (`env_dropin.rs`).
//! - **Safety invariants**: Rejects empty and `> 256 KiB` frames; compares requested public-key
//!   blobs in constant time; zeroizes decoded PKCS#8 secret bytes immediately after `from_pkcs8`
//!   even when parsing fails; uses checked arithmetic for `sign_count` updates.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use ring::signature::{ED25519, Ed25519KeyPair, UnparsedPublicKey};
use zeroize::Zeroize;

use super::super::PasskeyError;
use super::super::crypto::{constant_time_eq, sha256_bytes};
use super::super::vault::{SshKeyAlgorithm, SshKeyPublicRecord, UnlockedVault, now_unix_ms};
use super::{
    MAX_SSH_FRAME_BYTES, SK_FLAG_UP_UV, SK_SSH_ED25519_TYPE, SSH_AGENT_FAILURE,
    SSH_AGENT_IDENTITIES_ANSWER, SSH_AGENT_SIGN_RESPONSE, SSH_AGENT_SUCCESS, SSH_AGENTC_LOCK,
    SSH_AGENTC_REQUEST_IDENTITIES, SSH_AGENTC_SIGN_REQUEST, SSH_AGENTC_UNLOCK, SSH_ED25519_TYPE,
    read_ssh_string, write_ssh_string,
};

/// Context passed to the desktop user-verification callback on every `SIGN_REQUEST`.
#[derive(Debug, Clone)]
pub struct SshSignRequestContext {
    pub key_id: String,
    pub comment: String,
    pub fingerprint_sha256: String,
    pub algorithm: SshKeyAlgorithm,
    pub peer_pid: Option<u32>,
}

/// Result of a user-verification decision for an SSH sign request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SshUserVerifyOutcome {
    Approved,
    Denied,
}

fn build_sk_signed_payload(application: &str, flags: u8, counter: u32, data: &[u8]) -> [u8; 69] {
    let mut out = [0_u8; 69];
    out[0..32].copy_from_slice(&sha256_bytes(application.as_bytes()));
    out[32] = flags;
    out[33..37].copy_from_slice(&counter.to_be_bytes());
    out[37..69].copy_from_slice(&sha256_bytes(data));
    out
}

/// Process one OpenSSH agent message payload (without the 4-byte outer length prefix) and
/// return the response message payload (also without the 4-byte outer length prefix).
pub fn handle_ssh_agent_frame<F>(
    vault: &mut UnlockedVault,
    locked: &mut bool,
    frame: &[u8],
    peer_pid: Option<u32>,
    mut verify_fn: F,
) -> Vec<u8>
where
    F: FnMut(&SshSignRequestContext) -> SshUserVerifyOutcome,
{
    if frame.is_empty() || frame.len() > MAX_SSH_FRAME_BYTES {
        return vec![SSH_AGENT_FAILURE];
    }
    let msg_type = frame[0];
    let payload = &frame[1..];

    match msg_type {
        SSH_AGENTC_REQUEST_IDENTITIES => {
            let mut out = vec![SSH_AGENT_IDENTITIES_ANSWER];
            if *locked {
                out.extend_from_slice(&0_u32.to_be_bytes());
                return out;
            }
            let mut entries = Vec::new();
            for rec in &vault.public_index.ssh_keys {
                if let Ok(blob) = B64.decode(&rec.public_key_blob_b64) {
                    entries.push((blob, rec.comment.as_bytes().to_vec()));
                }
            }
            let Ok(count) = u32::try_from(entries.len()) else {
                return vec![SSH_AGENT_FAILURE];
            };
            out.extend_from_slice(&count.to_be_bytes());
            for (blob, comment) in entries {
                write_ssh_string(&mut out, &blob);
                write_ssh_string(&mut out, &comment);
            }
            out
        }
        SSH_AGENTC_SIGN_REQUEST => {
            if *locked {
                return vec![SSH_AGENT_FAILURE];
            }
            let mut pos = 0;
            let Ok(req_blob) = read_ssh_string(payload, &mut pos) else {
                return vec![SSH_AGENT_FAILURE];
            };
            let Ok(data) = read_ssh_string(payload, &mut pos) else {
                return vec![SSH_AGENT_FAILURE];
            };
            let Some(flags_end) = pos.checked_add(4) else {
                return vec![SSH_AGENT_FAILURE];
            };
            if payload.len() < flags_end {
                return vec![SSH_AGENT_FAILURE];
            }
            let idx = vault.public_index.ssh_keys.iter().position(|rec| {
                B64.decode(&rec.public_key_blob_b64)
                    .ok()
                    .is_some_and(|b| constant_time_eq(&b, req_blob))
            });
            let Some(idx) = idx else {
                return vec![SSH_AGENT_FAILURE];
            };
            let ctx = {
                let rec = &vault.public_index.ssh_keys[idx];
                SshSignRequestContext {
                    key_id: rec.key_id.clone(),
                    comment: rec.comment.clone(),
                    fingerprint_sha256: rec.fingerprint_sha256.clone(),
                    algorithm: rec.algorithm,
                    peer_pid,
                }
            };
            if verify_fn(&ctx) != SshUserVerifyOutcome::Approved {
                return vec![SSH_AGENT_FAILURE];
            }

            let Some(pkcs8_b64) = vault.secrets.ssh_pkcs8_b64.get(&ctx.key_id) else {
                return vec![SSH_AGENT_FAILURE];
            };
            let Ok(mut pkcs8) = B64.decode(pkcs8_b64) else {
                return vec![SSH_AGENT_FAILURE];
            };
            // Always wipe decoded PKCS#8 secret material immediately after parsing, even on error.
            let kp_res = Ed25519KeyPair::from_pkcs8(&pkcs8);
            pkcs8.zeroize();
            let Ok(kp) = kp_res else {
                return vec![SSH_AGENT_FAILURE];
            };

            let rec = &mut vault.public_index.ssh_keys[idx];
            let Some(next_count) = rec.sign_count.checked_add(1) else {
                return vec![SSH_AGENT_FAILURE];
            };
            rec.sign_count = next_count;
            rec.last_used_at_ms = Some(now_unix_ms());

            let mut sig_blob = Vec::with_capacity(96);
            match rec.algorithm {
                SshKeyAlgorithm::SshEd25519 => {
                    let sig = kp.sign(data);
                    write_ssh_string(&mut sig_blob, SSH_ED25519_TYPE.as_bytes());
                    write_ssh_string(&mut sig_blob, sig.as_ref());
                }
                SshKeyAlgorithm::SkSshEd25519 => {
                    let app = rec.application.as_deref().unwrap_or("ssh:");
                    let msg = build_sk_signed_payload(app, SK_FLAG_UP_UV, next_count, data);
                    let sig = kp.sign(&msg);
                    write_ssh_string(&mut sig_blob, SK_SSH_ED25519_TYPE.as_bytes());
                    write_ssh_string(&mut sig_blob, sig.as_ref());
                    sig_blob.push(SK_FLAG_UP_UV);
                    sig_blob.extend_from_slice(&next_count.to_be_bytes());
                }
            }

            let mut out = vec![SSH_AGENT_SIGN_RESPONSE];
            write_ssh_string(&mut out, &sig_blob);
            out
        }
        SSH_AGENTC_LOCK => {
            *locked = true;
            vec![SSH_AGENT_SUCCESS]
        }
        SSH_AGENTC_UNLOCK => {
            *locked = false;
            vec![SSH_AGENT_SUCCESS]
        }
        _ => vec![SSH_AGENT_FAILURE],
    }
}

/// Verify an OpenSSH `ssh-ed25519` or `sk-ssh-ed25519@openssh.com` signature blob end-to-end.
pub fn verify_ssh_signature(
    record: &SshKeyPublicRecord,
    data: &[u8],
    sig_blob: &[u8],
) -> Result<(), PasskeyError> {
    let pub_blob = B64
        .decode(&record.public_key_blob_b64)
        .map_err(|_| PasskeyError::TamperedVault)?;
    let mut ppos = 0;
    let ktype = read_ssh_string(&pub_blob, &mut ppos)?;
    let pub_bytes = read_ssh_string(&pub_blob, &mut ppos)?;
    let pub_arr: [u8; 32] = pub_bytes
        .try_into()
        .map_err(|_| PasskeyError::Crypto("invalid SSH Ed25519 public key len".into()))?;

    let mut spos = 0;
    let sig_type = read_ssh_string(sig_blob, &mut spos)?;
    let raw_sig = read_ssh_string(sig_blob, &mut spos)?;
    let verifier = UnparsedPublicKey::new(&ED25519, pub_arr);

    match record.algorithm {
        SshKeyAlgorithm::SshEd25519 => {
            if ktype != SSH_ED25519_TYPE.as_bytes() || ppos != pub_blob.len() {
                return Err(PasskeyError::Crypto(
                    "invalid ssh-ed25519 public key blob".into(),
                ));
            }
            if sig_type != SSH_ED25519_TYPE.as_bytes() || spos != sig_blob.len() {
                return Err(PasskeyError::Crypto(
                    "invalid ssh-ed25519 signature blob".into(),
                ));
            }
            verifier
                .verify(data, raw_sig)
                .map_err(|_| PasskeyError::Crypto("ssh-ed25519 signature invalid".into()))
        }
        SshKeyAlgorithm::SkSshEd25519 => {
            let app = record.application.as_deref().unwrap_or("ssh:");
            let blob_app = read_ssh_string(&pub_blob, &mut ppos)?;
            if ktype != SK_SSH_ED25519_TYPE.as_bytes()
                || blob_app != app.as_bytes()
                || ppos != pub_blob.len()
            {
                return Err(PasskeyError::Crypto(
                    "invalid sk-ssh-ed25519 public key blob".into(),
                ));
            }
            if sig_type != SK_SSH_ED25519_TYPE.as_bytes()
                || spos.checked_add(5) != Some(sig_blob.len())
            {
                return Err(PasskeyError::Crypto(
                    "invalid sk-ssh-ed25519 signature blob".into(),
                ));
            }
            let flags = sig_blob[spos];
            let counter = u32::from_be_bytes([
                sig_blob[spos + 1],
                sig_blob[spos + 2],
                sig_blob[spos + 3],
                sig_blob[spos + 4],
            ]);
            let msg = build_sk_signed_payload(app, flags, counter, data);
            verifier
                .verify(&msg, raw_sig)
                .map_err(|_| PasskeyError::Crypto("sk-ssh-ed25519 signature invalid".into()))
        }
    }
}
