//! Pure-Rust OpenSSH agent protocol bridge (`ssh-ed25519` & `sk-ssh-ed25519@openssh.com`),
//! `SO_PEERCRED` UID-enforced Unix socket server, and `environment.d/62-niridesk-ssh-agent.conf`.
//!
//! - **What this module owns**:
//!   - `keys`: OpenSSH wire public-key encoding, SHA-256 fingerprint formatting, and key creation.
//!   - `protocol`: Pure [`handle_ssh_agent_frame`] (`REQUEST_IDENTITIES`, `SIGN_REQUEST`, `LOCK`,
//!     `UNLOCK`) and standalone [`verify_ssh_signature`].
//!   - `server`: [`SshAgentServer`] bounded Unix domain socket server (`0o600`, peer UID == `geteuid()`).
//!   - `env_dropin`: Isolated `environment.d/62-niridesk-ssh-agent.conf` drop-in writer/reader.
//! - **Explicitly does NOT own**: UI confirmation overlays (`niridesk-shell`) or vault encryption (`vault.rs`).
//! - **Safety invariants**: Rejects frames `> 256 KiB` and cross-UID peer connections; zeroizes
//!   decoded PKCS#8 secret bytes immediately after signing; rejects symlinked sockets and drop-ins.

mod env_dropin;
mod keys;
mod protocol;
mod server;

#[cfg(test)]
mod tests;

use super::PasskeyError;

pub use env_dropin::{
    SSH_AGENT_ENV_DROPIN_REL, is_ssh_agent_env_dropin_enabled_in, write_ssh_agent_env_dropin_in,
};
pub use keys::{
    create_ssh_key, format_openssh_ed25519_pubkey, format_openssh_sk_ed25519_pubkey,
    ssh_sha256_fingerprint,
};
pub use protocol::{
    SshSignRequestContext, SshUserVerifyOutcome, handle_ssh_agent_frame, verify_ssh_signature,
};
pub use server::SshAgentServer;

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

/// Encode a length-prefixed OpenSSH wire string (`u32` big-endian length followed by bytes).
fn write_ssh_string(out: &mut Vec<u8>, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(data);
}

/// Decode a length-prefixed OpenSSH wire string with checked arithmetic bounds validation.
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
