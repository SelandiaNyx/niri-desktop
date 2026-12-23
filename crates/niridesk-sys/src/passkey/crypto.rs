//! Pure-Rust cryptographic primitives for the NiriDesk passkey vault.
//!
//! - **What this file owns**:
//!   - [`SensitiveBytes`]: redacted `mlock` + `Zeroize`-on-drop buffer for master keys and private keys.
//!   - [`harden_passkey_process`] / [`is_process_dumpable`]: `PR_SET_DUMPABLE = 0` guard.
//!   - [`KdfParams`] + [`derive_key_argon2id`]: `Argon2id` v19 key derivation (`argon2` crate).
//!   - [`aead_seal`] / [`aead_open`]: `ChaCha20-Poly1305` AEAD (`ring`).
//!   - [`random_bytes`], [`constant_time_eq`], and [`sha256_bytes`].
//! - **Explicitly does NOT own**: Vault JSON framing (`vault.rs`), D-Bus keyring calls (`hw_probe.rs`),
//!   or WebAuthn/SSH wire protocols.
//! - **Safety invariants**: Every `unsafe` call (`mlock`, `munlock`, `prctl`) verifies non-empty
//!   bounds or fixed syscall args; `SensitiveBytes::Drop` ALWAYS zeroizes before `munlock`.

use std::fmt;

use argon2::{Algorithm, Argon2, Params, Version};
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use ring::digest::{SHA256, digest};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use zeroize::Zeroize;

use super::PasskeyError;

pub const KEY_LEN: usize = 32;
pub const SALT_LEN: usize = 32;
pub const NONCE_LEN: usize = 12;

/// Redacted byte buffer that attempts best-effort `mlock` on creation and deterministically
/// zeroizes memory before `munlock` on drop.
pub struct SensitiveBytes {
    buf: Vec<u8>,
    mlocked: bool,
}

impl SensitiveBytes {
    /// Wrap `bytes` inside a locked, zeroize-on-drop buffer.
    /// Silently falls back without failing if `RLIMIT_MEMLOCK` rejects `mlock`.
    pub fn new(bytes: Vec<u8>) -> Self {
        let mut mlocked = false;
        if !bytes.is_empty() {
            // SAFETY: `bytes.as_ptr()` is valid and readable for `bytes.len()` bytes.
            // Best-effort `mlock` never dereferences or mutates Rust memory.
            let rc = unsafe { libc::mlock(bytes.as_ptr().cast(), bytes.len()) };
            if rc == 0 {
                mlocked = true;
            }
        }
        Self { buf: bytes, mlocked }
    }

    pub fn from_slice(bytes: &[u8]) -> Self {
        Self::new(bytes.to_vec())
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.buf
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn to_key_array(&self) -> Result<[u8; KEY_LEN], PasskeyError> {
        self.buf
            .as_slice()
            .try_into()
            .map_err(|_| PasskeyError::Crypto(format!("expected {KEY_LEN}-byte key")))
    }

    /// Explicitly check if this buffer was successfully `mlock`ed into RAM.
    pub fn is_mlocked(&self) -> bool {
        self.mlocked
    }
}

impl Drop for SensitiveBytes {
    fn drop(&mut self) {
        let ptr = self.buf.as_ptr();
        let len = self.buf.len();
        self.buf.zeroize();
        if self.mlocked && len > 0 {
            // SAFETY: `ptr` and `len` match the exact live allocation previously passed to `mlock`;
            // `zeroize()` preserves buffer allocation until `self.buf` itself drops after `Drop::drop`.
            unsafe {
                let _ = libc::munlock(ptr.cast(), len);
            }
        }
    }
}

impl fmt::Debug for SensitiveBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[REDACTED {} bytes]", self.buf.len())
    }
}

/// Disable core dumps and non-privileged `ptrace` attachment (`PR_SET_DUMPABLE = 0`).
pub fn harden_passkey_process() -> Result<(), PasskeyError> {
    // SAFETY: `prctl(PR_SET_DUMPABLE, 0, ...)` modifies only the calling process dumpable flag.
    let rc = unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) };
    if rc != 0 {
        return Err(PasskeyError::Io(std::io::Error::last_os_error()));
    }
    Ok(())
}

/// Return `true` if the current process is still dumpable (`PR_GET_DUMPABLE != 0`).
pub fn is_process_dumpable() -> bool {
    // SAFETY: `prctl(PR_GET_DUMPABLE, ...)` is a read-only process attribute query.
    let rc = unsafe { libc::prctl(libc::PR_GET_DUMPABLE, 0, 0, 0, 0) };
    rc != 0
}

/// Tunable `Argon2id` v19 parameters persisted alongside the vault header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KdfParams {
    pub mem_kib: u32,
    pub iterations: u32,
    pub parallelism: u32,
}

impl KdfParams {
    /// Production OWASP-aligned parameters (`64 MiB`, `3` iterations, `1` lane).
    pub const fn production() -> Self {
        Self {
            mem_kib: 65_536,
            iterations: 3,
            parallelism: 1,
        }
    }

    /// Fast parameters strictly for deterministic unit tests.
    #[cfg(test)]
    pub const fn fast_test() -> Self {
        Self {
            mem_kib: 1_024,
            iterations: 1,
            parallelism: 1,
        }
    }

    /// Bound parameters so malicious vaults cannot trigger multi-gigabyte OOM DoS.
    pub fn validate(self) -> Result<(), PasskeyError> {
        if !(1_024..=524_288).contains(&self.mem_kib) {
            return Err(PasskeyError::Validation(format!(
                "Argon2id mem_kib out of safe range (1024..=524288): {}",
                self.mem_kib
            )));
        }
        if !(1..=16).contains(&self.iterations) {
            return Err(PasskeyError::Validation(format!(
                "Argon2id iterations out of safe range (1..=16): {}",
                self.iterations
            )));
        }
        if !(1..=8).contains(&self.parallelism) {
            return Err(PasskeyError::Validation(format!(
                "Argon2id parallelism out of safe range (1..=8): {}",
                self.parallelism
            )));
        }
        Ok(())
    }
}

/// Derive a 32-byte master key from `passphrase` and `salt` via `Argon2id` v19.
pub fn derive_key_argon2id(
    passphrase: &[u8],
    salt: &[u8; SALT_LEN],
    params: KdfParams,
) -> Result<SensitiveBytes, PasskeyError> {
    params.validate()?;
    let argon_params = Params::new(params.mem_kib, params.iterations, params.parallelism, Some(KEY_LEN))
        .map_err(|e| PasskeyError::Crypto(format!("invalid Argon2id params: {e}")))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, argon_params);
    let mut out = vec![0_u8; KEY_LEN];
    if let Err(e) = argon2.hash_password_into(passphrase, salt, &mut out) {
        out.zeroize();
        return Err(PasskeyError::Crypto(format!("Argon2id failed: {e}")));
    }
    Ok(SensitiveBytes::new(out))
}

/// Draw `N` cryptographically secure random bytes from `ring::rand::SystemRandom`.
pub fn random_bytes<const N: usize>() -> Result<[u8; N], PasskeyError> {
    let rng = SystemRandom::new();
    let mut buf = [0_u8; N];
    rng.fill(&mut buf)
        .map_err(|_| PasskeyError::Crypto("OS CSPRNG fill failed".into()))?;
    Ok(buf)
}

/// Encrypt `plaintext` with `ChaCha20-Poly1305` and authenticated `aad`, returning `(nonce, ct+tag)`.
pub fn aead_seal(
    key: &[u8; KEY_LEN],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<([u8; NONCE_LEN], Vec<u8>), PasskeyError> {
    let nonce_bytes: [u8; NONCE_LEN] = random_bytes()?;
    let unbound = UnboundKey::new(&CHACHA20_POLY1305, key)
        .map_err(|_| PasskeyError::Crypto("invalid AEAD key".into()))?;
    let less_safe = LessSafeKey::new(unbound);
    let nonce = Nonce::assume_unique_for_key(nonce_bytes);
    let mut in_out = plaintext.to_vec();
    if less_safe
        .seal_in_place_append_tag(nonce, Aad::from(aad), &mut in_out)
        .is_err()
    {
        in_out.zeroize();
        return Err(PasskeyError::Crypto("ChaCha20-Poly1305 seal failed".into()));
    }
    Ok((nonce_bytes, in_out))
}

/// Decrypt and authenticate `ciphertext` (with appended 16-byte tag) via `ChaCha20-Poly1305`.
pub fn aead_open(
    key: &[u8; KEY_LEN],
    nonce_bytes: &[u8; NONCE_LEN],
    aad: &[u8],
    ciphertext: &[u8],
) -> Result<SensitiveBytes, PasskeyError> {
    let unbound = UnboundKey::new(&CHACHA20_POLY1305, key)
        .map_err(|_| PasskeyError::Crypto("invalid AEAD key".into()))?;
    let less_safe = LessSafeKey::new(unbound);
    let nonce = Nonce::assume_unique_for_key(*nonce_bytes);
    let mut in_out = ciphertext.to_vec();
    match less_safe.open_in_place(nonce, Aad::from(aad), &mut in_out) {
        Ok(pt) => {
            let pt_len = pt.len();
            in_out.truncate(pt_len);
            Ok(SensitiveBytes::new(in_out))
        }
        Err(_) => {
            in_out.zeroize();
            Err(PasskeyError::TamperedVault)
        }
    }
}

/// Constant-time byte-slice equality using `subtle::ConstantTimeEq`.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    bool::from(a.ct_eq(b))
}

/// Compute SHA-256 digest of `data` using `ring::digest`.
pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let d = digest(&SHA256, data);
    let mut out = [0_u8; 32];
    out.copy_from_slice(d.as_ref());
    out
}
