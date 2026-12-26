//! Pure-Rust NiriDesk Passkeys / FIDO2 CTAP 2.1 / SSH-SK vault and protocol engine.
//!
//! - **What this module owns**:
//!   - `crypto`: `Argon2id` KDF, `ChaCha20-Poly1305` AEAD (`ring`), `mlock` + `Zeroize`
//!     [`SensitiveBytes`], constant-time compare, and `PR_SET_DUMPABLE = 0` hardening.
//!   - `hw_probe`: Dynamic read-only probes for TPM 2.0, HID Usage Page `0xF1D0` security keys,
//!     `/dev/uhid`, `fprintd` D-Bus enrollment count, and `org.freedesktop.secrets` key wrapping.
//!   - `cbor`: Strict RFC 8949 / CTAP2 canonical CBOR and COSE EC2/OKP public key codecs.
//!   - `vault`: Versioned AAD-bound `$XDG_DATA_HOME/niridesk/passkeys.vault` (`0o600`, `O_NOFOLLOW`),
//!     config store, and encrypted offline backup export/import.
//!   - `webauthn`: W3C WebAuthn `ES256` (P-256) / `Ed25519` `MakeCredential`, `GetAssertion`,
//!     strict `rp_id` isolation, and standalone signature verification.
//!   - `ctap2`: CTAP 2.1 binary command dispatcher (`GetInfo`, `MakeCredential`, `GetAssertion`).
//!   - `ssh_agent`: OpenSSH agent wire protocol (`ssh-ed25519` & `sk-ssh-ed25519@openssh.com`),
//!     `SO_PEERCRED` UID-enforced Unix socket server, and `environment.d/62-niridesk-ssh-agent.conf`.
//! - **Strict Anti-Goal (DO NOT VIOLATE)**: ZERO reads, paths, or parsers touching browser or
//!   third-party app private cookies, `Login Data`, `logins.json`, `LocalStorage`, `Session Storage`,
//!   or login caches.
//! - **Safety & degradation invariants**: Zero OpenSSL/C crypto bindings, zero hardcoded hardware
//!   paths or usernames; missing TPM2, keyring, `fprintd`, or `uhid` degrades cleanly.

pub mod cbor;
pub mod crypto;
pub mod ctap2;
pub mod hw_probe;
pub mod ssh_agent;
pub mod vault;
pub mod webauthn;

#[cfg(test)]
mod tests;

use thiserror::Error;

pub use cbor::{
    CborValue, decode_cbor, decode_cose_public_key, encode_cbor, encode_cose_ed25519_key,
    encode_cose_p256_key,
};
pub use crypto::{
    KdfParams, SensitiveBytes, aead_open, aead_seal, constant_time_eq, derive_key_argon2id,
    harden_passkey_process, is_process_dumpable, random_bytes, sha256_bytes,
};
pub use ctap2::{Ctap2Status, dispatch_ctap2_command};
pub use hw_probe::{
    FidoHidDeviceInfo, MasterKeyBackend, PasskeySecurityStatus, load_master_key_secret_service,
    probe_fprintd_enrolled_count, probe_passkey_security_status, probe_tpm2_in, probe_uhid_access,
    scan_fido_hid_devices_in, store_master_key_secret_service,
};
pub use ssh_agent::{
    SSH_AGENT_ENV_DROPIN_REL, SshAgentServer, SshSignRequestContext, SshUserVerifyOutcome,
    create_ssh_key, format_openssh_ed25519_pubkey, format_openssh_sk_ed25519_pubkey,
    handle_ssh_agent_frame, is_ssh_agent_env_dropin_enabled_in, ssh_sha256_fingerprint,
    verify_ssh_signature, write_ssh_agent_env_dropin_in,
};
pub use vault::{
    PasskeyAlgorithm, PasskeyPublicIndex, PasskeyPublicRecord, PasskeyVaultConfig,
    PasskeyVaultEnvelope, PasskeyVaultSecrets, PasskeyVaultStore, SshKeyAlgorithm,
    SshKeyPublicRecord, UnlockedVault, default_passkey_config_path, default_passkey_vault_path,
    load_passkey_config, save_passkey_config,
};
pub use webauthn::{
    GetAssertionRequest, GetAssertionResponse, MakeCredentialRequest, MakeCredentialResponse,
    NIRIDESK_AAGUID, authenticator_get_assertion, authenticator_make_credential,
    validate_and_normalize_rp_id, verify_assertion_signature,
};

/// Unified error type for all NiriDesk passkey vault, cryptographic, and protocol operations.
#[derive(Debug, Error)]
pub enum PasskeyError {
    #[error("passkey I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("passkey crypto error: {0}")]
    Crypto(String),

    #[error("invalid vault passphrase")]
    InvalidPassphrase,

    #[error("passkey vault failed integrity verification (tampered header or ciphertext)")]
    TamperedVault,

    #[error("invalid WebAuthn RP ID: {0}")]
    InvalidRpId(String),

    #[error("matching credential not found for RP ID")]
    CredentialNotFound,

    #[error("credential already registered for this RP ID")]
    CredentialExcluded,

    #[error("user verification is required for this passkey operation")]
    UserVerificationRequired,

    #[error("user cancelled passkey verification")]
    UserCancelled,

    #[error("invalid CBOR payload: {0}")]
    InvalidCbor(String),

    #[error("invalid SSH agent frame: {0}")]
    InvalidSshFrame(String),

    #[error("secret service keyring is locked")]
    KeyringLocked,

    #[error("secret service keyring is unavailable: {0}")]
    KeyringUnavailable(String),

    #[error("passkey validation error: {0}")]
    Validation(String),
}

/// Return `true` for the canonical 17 Unicode Bidi control/isolate marks and invisible format chars
/// (`U+061C`, `U+200B..=U+200F`, `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`).
pub(crate) fn is_bidi_or_format_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Return `true` if `s` contains any control char (C0/C1/DEL) or canonical 17 Bidi/format char.
pub(crate) fn has_control_or_bidi(s: &str) -> bool {
    s.chars()
        .any(|ch| ch.is_control() || is_bidi_or_format_char(ch))
}

/// Sanitize a single-line display label (RP name, username, device name, SSH comment).
///
/// Strips the canonical 17 Bidi/invisible format chars, collapses whitespace before `is_control()`
/// so `\t`/`\n`/`\r` never glue adjacent tokens together, drops remaining control chars, and
/// caps the output at `max_chars`.
pub(crate) fn sanitize_label_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut prev_ws = true;
    let mut count = 0_usize;
    for ch in raw.chars() {
        if is_bidi_or_format_char(ch) {
            continue;
        }
        // Check whitespace BEFORE `is_control()` so `\t`/`\n`/`\r`/`\x0B`/`\x0C` become spaces.
        if ch.is_whitespace() {
            if !prev_ws && count < max_chars {
                out.push(' ');
                count += 1;
                prev_ws = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
        prev_ws = false;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}
