//! Comprehensive security, protocol, fuzz, and live read-only tests for `niridesk-sys::passkey`.
//!
//! Split by responsibility to keep each test module focused and maintainable:
//! - [`vault_and_crypto`]: Vault Argon2id/AEAD/AAD tamper guards, dumpable hardening,
//!   WebAuthn ES256/Ed25519 verification, RP ID isolation, and CTAP2 fuzz vectors.
//! - [`sanitize_and_backup`]: SSH agent socket & drop-in guards, hardware probes,
//!   Bidi/control sanitization, CBOR/COSE edge cases, and vault/backup envelope checks.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

mod sanitize_and_backup;
mod vault_and_crypto;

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
