//! Comprehensive security, protocol, fuzz, and live read-only tests for `niridesk-sys::passkey`.
//!
//! Split by responsibility to keep each test module focused and maintainable:
//! - [`vault_and_crypto`]: Vault Argon2id/AEAD/AAD tamper guards, dumpable hardening,
//!   WebAuthn ES256/Ed25519 verification, RP ID isolation, and CTAP2 fuzz vectors.
//! - [`sanitize_and_backup`]: SSH agent socket & drop-in guards, hardware probes,
//!   Bidi/control sanitization, CBOR/COSE edge cases, and vault/backup envelope checks.

mod sanitize_and_backup;
mod vault_and_crypto;

use crate::fs_safe::transaction::PrivateStage;

struct TempDirGuard(PrivateStage);

impl TempDirGuard {
    fn new(label: &str) -> Self {
        Self(PrivateStage::in_runtime(label).unwrap())
    }

    fn path(&self) -> &std::path::Path {
        self.0.path()
    }
}
