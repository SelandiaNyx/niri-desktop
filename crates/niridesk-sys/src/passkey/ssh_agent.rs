//! Pure-Rust OpenSSH agent protocol bridge (`ssh-ed25519` & `sk-ssh-ed25519@openssh.com`),
//! `SO_PEERCRED` UID-enforced Unix socket server, and `environment.d/62-niridesk-ssh-agent.conf`.
//!
//! - **What this file owns**:
//!   - OpenSSH public-key wire encoding, SHA-256 fingerprint formatting, and key creation.
//!   - Pure [`handle_ssh_agent_frame`] covering `REQUEST_IDENTITIES (11)`, `SIGN_REQUEST (13)`,
//!     `LOCK (22)`, and `UNLOCK (23)`.
//!   - [`verify_ssh_signature`] standalone verifier for both standard and SK signatures.
//!   - [`SshAgentServer`]: bounded Unix domain socket server (`0o600`, peer UID == `geteuid()`).
//!   - Isolated `environment.d/62-niridesk-ssh-agent.conf` drop-in writer/reader.
//! - **Explicitly does NOT own**: UI confirmation overlays (`niridesk-shell`) or vault encryption (`vault.rs`).
//! - **Safety invariants**: Rejects frames `> 256 KiB` and cross-UID peer connections; zeroizes
//!   decoded PKCS#8 secret bytes immediately after signing.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD as B64, STANDARD_NO_PAD as NO_PAD};
use ring::rand::SystemRandom;
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Mutex, watch};
use zeroize::Zeroize;

use crate::fs_safe;

use super::PasskeyError;
use super::crypto::{constant_time_eq, random_bytes, sha256_bytes};
use super::vault::{SshKeyAlgorithm, SshKeyPublicRecord, UnlockedVault, now_unix_ms};

const SSH_AGENT_FAILURE: u8 = 5;
const SSH_AGENT_SUCCESS: u8 = 6;
const SSH_AGENTC_REQUEST_IDENTITIES: u8 = 11;
const SSH_AGENT_IDENTITIES_ANSWER: u8 = 12;
const SSH_AGENTC_SIGN_REQUEST: u8 = 13;
const SSH_AGENT_SIGN_RESPONSE: u8 = 14;
const SSH_AGENTC_LOCK: u8 = 22;
const SSH_AGENTC_UNLOCK: u8 = 23;

const SSH_ED25519_TYPE: &str = "ssh-ed25519";
const SK_SSH_ED25519_TYPE: &str = "sk-ssh-ed25519@openssh.com";
const SK_FLAG_UP_UV: u8 = 0x05; // User Present (0x01) | User Verified (0x04)
const MAX_SSH_FRAME_BYTES: usize = 256 * 1024;

/// Isolated `environment.d` drop-in configuring `SSH_AUTH_SOCK` for user sessions.
pub const SSH_AGENT_ENV_DROPIN_REL: &str = "environment.d/62-niridesk-ssh-agent.conf";
const SSH_AGENT_ENV_CONTENT: &str = "SSH_AUTH_SOCK=%t/niridesk-ssh-agent.sock\n";

fn write_ssh_string(out: &mut Vec<u8>, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(data);
}

fn read_ssh_string<'a>(buf: &'a [u8], pos: &mut usize) -> Result<&'a [u8], PasskeyError> {
    let hdr_end = pos
        .checked_add(4)
        .ok_or_else(|| PasskeyError::InvalidSshFrame("length overflow".into()))?;
    let hdr = buf
        .get(*pos..hdr_end)
        .ok_or_else(|| PasskeyError::InvalidSshFrame("truncated string length".into()))?;
    let len = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
    let end = hdr_end
        .checked_add(len)
        .ok_or_else(|| PasskeyError::InvalidSshFrame("string overflow".into()))?;
    let data = buf
        .get(hdr_end..end)
        .ok_or_else(|| PasskeyError::InvalidSshFrame("truncated string data".into()))?;
    *pos = end;
    Ok(data)
}

/// Format OpenSSH wire public key blob and authorized_keys line for `ssh-ed25519`.
pub fn format_openssh_ed25519_pubkey(pub_bytes: &[u8; 32], comment: &str) -> (Vec<u8>, String) {
    let mut blob = Vec::with_capacity(64);
    write_ssh_string(&mut blob, SSH_ED25519_TYPE.as_bytes());
    write_ssh_string(&mut blob, pub_bytes);
    let line = format!("{SSH_ED25519_TYPE} {} {}", B64.encode(&blob), comment.trim());
    (blob, line)
}

/// Format OpenSSH wire public key blob and authorized_keys line for `sk-ssh-ed25519@openssh.com`.
pub fn format_openssh_sk_ed25519_pubkey(
    pub_bytes: &[u8; 32],
    application: &str,
    comment: &str,
) -> (Vec<u8>, String) {
    let mut blob = Vec::with_capacity(80 + application.len());
    write_ssh_string(&mut blob, SK_SSH_ED25519_TYPE.as_bytes());
    write_ssh_string(&mut blob, pub_bytes);
    write_ssh_string(&mut blob, application.as_bytes());
    let line = format!("{SK_SSH_ED25519_TYPE} {} {}", B64.encode(&blob), comment.trim());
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
    let clean_comment = comment.trim();
    if clean_comment.is_empty() || clean_comment.contains('\n') || clean_comment.contains('\r') {
        return Err(PasskeyError::Validation("invalid SSH key comment".into()));
    }
    let app = match algorithm {
        SshKeyAlgorithm::SshEd25519 => None,
        SshKeyAlgorithm::SkSshEd25519 => {
            let raw = application.unwrap_or("ssh:").trim();
            if raw.is_empty() || !raw.starts_with("ssh:") {
                return Err(PasskeyError::Validation(
                    "SK SSH application must start with 'ssh:'".into(),
                ));
            }
            Some(raw.to_string())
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
            out.extend_from_slice(&(entries.len() as u32).to_be_bytes());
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
            if payload.len() < pos + 4 {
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
    let _ktype = read_ssh_string(&pub_blob, &mut ppos)?;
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
            if sig_type != SSH_ED25519_TYPE.as_bytes() || spos != sig_blob.len() {
                return Err(PasskeyError::Crypto("invalid ssh-ed25519 signature blob".into()));
            }
            verifier
                .verify(data, raw_sig)
                .map_err(|_| PasskeyError::Crypto("ssh-ed25519 signature invalid".into()))
        }
        SshKeyAlgorithm::SkSshEd25519 => {
            if sig_type != SK_SSH_ED25519_TYPE.as_bytes() || sig_blob.len() != spos + 5 {
                return Err(PasskeyError::Crypto("invalid sk-ssh-ed25519 signature blob".into()));
            }
            let flags = sig_blob[spos];
            let counter = u32::from_be_bytes([
                sig_blob[spos + 1],
                sig_blob[spos + 2],
                sig_blob[spos + 3],
                sig_blob[spos + 4],
            ]);
            let app = record.application.as_deref().unwrap_or("ssh:");
            let msg = build_sk_signed_payload(app, flags, counter, data);
            verifier
                .verify(&msg, raw_sig)
                .map_err(|_| PasskeyError::Crypto("sk-ssh-ed25519 signature invalid".into()))
        }
    }
}

/// Async Tokio Unix domain socket OpenSSH agent server enforcing `SO_PEERCRED` same-UID access.
pub struct SshAgentServer {
    socket_path: PathBuf,
    stop_tx: watch::Sender<bool>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl SshAgentServer {
    /// Bind `socket_path` (`0o600`, refusing symlinks) and serve requests until dropped or stopped.
    pub fn bind<F>(
        socket_path: PathBuf,
        vault: Arc<Mutex<UnlockedVault>>,
        verify_fn: Arc<Mutex<F>>,
    ) -> Result<Self, PasskeyError>
    where
        F: FnMut(&SshSignRequestContext) -> SshUserVerifyOutcome + Send + 'static,
    {
        if let Ok(meta) = fs::symlink_metadata(&socket_path) {
            if meta.file_type().is_symlink() {
                return Err(PasskeyError::Validation(
                    "refusing to replace symlink at SSH_AUTH_SOCK".into(),
                ));
            }
            let _ = fs::remove_file(&socket_path);
        }
        if let Some(parent) = socket_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs_safe::ensure_owned_private_dir(parent)?;
        }
        let listener = UnixListener::bind(&socket_path)?;
        fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600))?;

        let my_uid = fs_safe::effective_uid();
        let (stop_tx, mut stop_rx) = watch::channel(false);
        let locked = Arc::new(Mutex::new(false));

        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else { break };
                        let Ok(cred) = stream.peer_cred() else { continue };
                        if cred.uid() != my_uid {
                            continue;
                        }
                        let peer_pid = cred.pid().and_then(|p| u32::try_from(p).ok());
                        let v_clone = Arc::clone(&vault);
                        let l_clone = Arc::clone(&locked);
                        let f_clone = Arc::clone(&verify_fn);
                        tokio::spawn(async move {
                            let _ = serve_ssh_client(stream, peer_pid, v_clone, l_clone, f_clone).await;
                        });
                    }
                }
            }
        });

        Ok(Self {
            socket_path,
            stop_tx,
            task: Some(task),
        })
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    pub async fn shutdown(mut self) {
        let _ = self.stop_tx.send(true);
        if let Some(t) = self.task.take() {
            let _ = t.await;
        }
        let _ = fs::remove_file(&self.socket_path);
    }
}

impl Drop for SshAgentServer {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(true);
        let _ = fs::remove_file(&self.socket_path);
    }
}

async fn serve_ssh_client<F>(
    mut stream: UnixStream,
    peer_pid: Option<u32>,
    vault: Arc<Mutex<UnlockedVault>>,
    locked: Arc<Mutex<bool>>,
    verify_fn: Arc<Mutex<F>>,
) -> Result<(), PasskeyError>
where
    F: FnMut(&SshSignRequestContext) -> SshUserVerifyOutcome + Send + 'static,
{
    let mut len_buf = [0_u8; 4];
    loop {
        if stream.read_exact(&mut len_buf).await.is_err() {
            break;
        }
        let len = u32::from_be_bytes(len_buf) as usize;
        if len == 0 || len > MAX_SSH_FRAME_BYTES {
            let fail = [SSH_AGENT_FAILURE];
            let _ = stream.write_all(&(fail.len() as u32).to_be_bytes()).await;
            let _ = stream.write_all(&fail).await;
            break;
        }
        let mut req = vec![0_u8; len];
        if stream.read_exact(&mut req).await.is_err() {
            break;
        }
        let resp = {
            let mut v = vault.lock().await;
            let mut l = locked.lock().await;
            let mut f = verify_fn.lock().await;
            handle_ssh_agent_frame(&mut v, &mut l, &req, peer_pid, |ctx| (*f)(ctx))
        };
        if stream.write_all(&(resp.len() as u32).to_be_bytes()).await.is_err() {
            break;
        }
        if stream.write_all(&resp).await.is_err() {
            break;
        }
    }
    Ok(())
}

/// Enable or remove the isolated `$XDG_CONFIG_HOME/environment.d/62-niridesk-ssh-agent.conf`.
pub fn write_ssh_agent_env_dropin_in(xdg_config_dir: &Path, enabled: bool) -> Result<(), PasskeyError> {
    let target = xdg_config_dir.join(SSH_AGENT_ENV_DROPIN_REL);
    if enabled {
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs_safe::atomic_write_bytes_strict(&target, SSH_AGENT_ENV_CONTENT.as_bytes(), 0o600, true)?;
    } else {
        match fs::symlink_metadata(&target) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err(PasskeyError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "refusing to remove symlinked ssh-agent drop-in",
                )));
            }
            Ok(m) if m.is_file() => fs::remove_file(&target)?,
            Ok(_) => {
                return Err(PasskeyError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "refusing to remove non-regular ssh-agent drop-in",
                )));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// Return `true` if `environment.d/62-niridesk-ssh-agent.conf` currently exists and points to our socket.
pub fn is_ssh_agent_env_dropin_enabled_in(xdg_config_dir: &Path) -> bool {
    let target = xdg_config_dir.join(SSH_AGENT_ENV_DROPIN_REL);
    fs_safe::read_string_bounded_strict(&target, 16 * 1024, true)
        .ok()
        .is_some_and(|s| s.contains("SSH_AUTH_SOCK=%t/niridesk-ssh-agent.sock"))
}
