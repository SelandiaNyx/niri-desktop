//! Process security hardening (`PR_SET_DUMPABLE = 0`), volatile-zeroized password buffer,
//! and multi-service PAM unlock authentication (`niridesk-lock` -> `swaylock` -> `login`).

use std::ffi::CStr;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{Ordering, compiler_fence};

use niridesk_sys::pam::{PamError, verify_user_password};
use thiserror::Error;

/// Ordered fallback list of `/etc/pam.d` service definitions for session unlock.
///
/// Probing `niridesk-lock` -> `swaylock` -> `login` -> `system-login` guarantees that
/// uninstalling legacy `swaylock` never breaks session unlock!
pub const PAM_SERVICE_CANDIDATES: [&str; 4] =
    ["niridesk-lock", "swaylock", "login", "system-login"];

/// Maximum UTF-8 byte length accepted into the in-memory password buffer.
pub const MAX_PASSWORD_BYTES: usize = 512;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum LockAuthError {
    #[error("unable to resolve current POSIX username for UID")]
    MissingUsername,

    #[error("authentication failed: {message}")]
    Rejected { message: String },
}

/// Harden the locker process immediately on startup:
/// disables core dumps and blocks unprivileged same-UID `ptrace` memory inspection.
pub fn harden_locker_process() -> Result<(), std::io::Error> {
    // SAFETY: `prctl(PR_SET_DUMPABLE, 0, ...)` is a safe kernel process attribute toggle.
    let rc = unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Query `PR_GET_DUMPABLE` (returns `0` after [`harden_locker_process`]).
pub fn is_process_dumpable() -> bool {
    // SAFETY: `prctl(PR_GET_DUMPABLE, ...)` reads a scalar integer flag without pointer args.
    let rc = unsafe { libc::prctl(libc::PR_GET_DUMPABLE, 0, 0, 0, 0) };
    rc != 0
}

/// Select the highest-priority installed `/etc/pam.d` service file.
pub fn resolve_pam_service() -> &'static str {
    for candidate in PAM_SERVICE_CANDIDATES {
        if Path::new("/etc/pam.d").join(candidate).is_file() {
            return candidate;
        }
    }
    "login"
}

/// Return all installed PAM service candidates in priority order, always ending with `"login"`.
pub fn candidate_pam_services() -> Vec<&'static str> {
    let mut list: Vec<&'static str> = PAM_SERVICE_CANDIDATES
        .into_iter()
        .filter(|c| Path::new("/etc/pam.d").join(c).is_file())
        .collect();
    if !list.contains(&"login") {
        list.push("login");
    }
    list
}

/// Resolve the current POSIX username via `getuid()` + reentrant `getpwuid_r`
/// (retrying with doubled buffer capacity on `ERANGE`, never trusting `$USER` / `$LOGNAME`).
pub fn current_unix_username() -> Option<String> {
    // SAFETY: `getuid()` is thread-safe and infallible.
    let uid = unsafe { libc::getuid() };
    resolve_unix_username_with_initial_cap(uid, 4096)
}

/// Resolve the current POSIX home directory via `getuid()` + reentrant `getpwuid_r`
/// (retrying with doubled buffer capacity on `ERANGE`, never trusting `$HOME` when unset).
pub(crate) fn current_unix_home_dir() -> Option<PathBuf> {
    // SAFETY: `getuid()` is thread-safe and infallible.
    let uid = unsafe { libc::getuid() };
    resolve_unix_passwd_field(uid, 4096, |pwd| pwd.pw_dir).map(PathBuf::from)
}

fn resolve_unix_username_with_initial_cap(uid: libc::uid_t, initial_cap: usize) -> Option<String> {
    resolve_unix_passwd_field(uid, initial_cap, |pwd| pwd.pw_name)
}

fn resolve_unix_passwd_field(
    uid: libc::uid_t,
    initial_cap: usize,
    pick: fn(&libc::passwd) -> *mut libc::c_char,
) -> Option<String> {
    // SAFETY: `libc::passwd` is a plain C struct where all-zero bytes are valid before `getpwuid_r`.
    let mut pwd = unsafe { std::mem::zeroed::<libc::passwd>() };
    let mut result: *mut libc::passwd = ptr::null_mut();
    let mut cap = initial_cap.max(1);
    const MAX_CAP: usize = 1024 * 1024;

    loop {
        let mut buf = vec![0_u8; cap];
        // SAFETY: `pwd`, `buf`, and `result` are valid stack/heap allocations for `getpwuid_r`.
        let rc = unsafe {
            libc::getpwuid_r(
                uid,
                &raw mut pwd,
                buf.as_mut_ptr().cast::<libc::c_char>(),
                buf.len(),
                &raw mut result,
            )
        };
        if rc == libc::ERANGE {
            let next = cap.checked_mul(2)?;
            if next > MAX_CAP {
                return None;
            }
            cap = next;
            continue;
        }
        let field_ptr = pick(&pwd);
        if rc != 0 || result.is_null() || field_ptr.is_null() {
            return None;
        }
        // SAFETY: `field_ptr` points to a NUL-terminated C string inside `buf`.
        let text = unsafe { CStr::from_ptr(field_ptr) }
            .to_string_lossy()
            .into_owned();
        return (!text.is_empty()).then_some(text);
    }
}

/// Overwrite `buf` with zeros using volatile byte writes + compiler fence so dead-store
/// elimination never elides secret wiping.
pub fn volatile_zeroize(buf: &mut [u8]) {
    for slot in buf.iter_mut() {
        // SAFETY: `slot` is a valid mutable byte reference.
        unsafe {
            ptr::write_volatile(slot, 0);
        }
    }
    compiler_fence(Ordering::SeqCst);
}

/// Authenticate the current UID user via `niridesk_sys::pam`, probing `niridesk-lock` ->
/// `swaylock` -> `login` (automatically falling back to `login` if an earlier PAM config was
/// removed while locked) and unconditionally zeroizing `password` before returning.
pub fn authenticate_current_user(password: &mut [u8]) -> Result<(), LockAuthError> {
    let Some(username) = current_unix_username() else {
        volatile_zeroize(password);
        return Err(LockAuthError::MissingUsername);
    };

    let services = candidate_pam_services();
    let mut last_err: Option<PamError> = None;

    for (idx, &service) in services.iter().enumerate() {
        match verify_user_password(service, &username, password) {
            Ok(_) => {
                volatile_zeroize(password);
                return Ok(());
            }
            Err(PamError::Rejected { code, message, prompts_info }) => {
                // PAM_OPEN_ERR (1), PAM_SYMBOL_ERR (2), PAM_SERVICE_ERR (3), PAM_SYSTEM_ERR (4),
                // or PAM_ABORT (26): if a service file disappeared (e.g. `swaylock` uninstalled
                // mid-session), seamlessly retry the next candidate (`login`)!
                let is_config_missing = matches!(code, 1..=4 | 26 | 28);
                last_err = Some(PamError::Rejected {
                    code,
                    message,
                    prompts_info,
                });
                if !is_config_missing || idx + 1 == services.len() {
                    break;
                }
            }
            Err(other) => {
                last_err = Some(other);
                break;
            }
        }
    }

    volatile_zeroize(password);
    let msg = last_err
        .map(|e| e.to_string())
        .unwrap_or_else(|| "Authentication rejected".to_string());
    Err(LockAuthError::Rejected { message: msg })
}

/// Fixed-capacity UTF-8 password buffer that volatile-zeroizes every byte on backspace,
/// clear, submission extraction, and `Drop`.
pub struct SecretPasswordBuffer {
    storage: Box<[u8; MAX_PASSWORD_BYTES]>,
    len: usize,
    char_count: usize,
}

impl Default for SecretPasswordBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl SecretPasswordBuffer {
    pub fn new() -> Self {
        Self {
            storage: Box::new([0_u8; MAX_PASSWORD_BYTES]),
            len: 0,
            char_count: 0,
        }
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub const fn byte_len(&self) -> usize {
        self.len
    }

    /// Number of Unicode scalar characters currently entered (used to render masked dots).
    pub const fn char_count(&self) -> usize {
        self.char_count
    }

    /// Append printable UTF-8 characters (ignoring control characters `< 0x20` and `DEL`).
    /// Returns `true` if at least one character was appended.
    pub fn push_utf8(&mut self, text: &str) -> bool {
        let mut changed = false;
        for ch in text.chars() {
            if ch.is_control() {
                continue;
            }
            let mut tmp = [0_u8; 4];
            let encoded = ch.encode_utf8(&mut tmp).as_bytes();
            if self.len + encoded.len() > MAX_PASSWORD_BYTES {
                volatile_zeroize(&mut tmp);
                break;
            }
            self.storage[self.len..self.len + encoded.len()].copy_from_slice(encoded);
            self.len += encoded.len();
            self.char_count += 1;
            volatile_zeroize(&mut tmp);
            changed = true;
        }
        changed
    }

    /// Remove the last UTF-8 character and volatile-zeroize its vacated bytes.
    pub fn pop_char(&mut self) -> bool {
        if self.len == 0 {
            return false;
        }
        let mut new_len = self.len - 1;
        while new_len > 0 && (self.storage[new_len] & 0b1100_0000) == 0b1000_0000 {
            new_len -= 1;
        }
        volatile_zeroize(&mut self.storage[new_len..self.len]);
        self.len = new_len;
        self.char_count = self.char_count.saturating_sub(1);
        true
    }

    /// Volatile-zeroize the entire password buffer.
    pub fn clear(&mut self) {
        volatile_zeroize(&mut self.storage[..]);
        self.len = 0;
        self.char_count = 0;
    }

    /// Extract a heap buffer for background PAM verification and immediately zeroize `self`.
    pub fn take_secret_bytes(&mut self) -> Vec<u8> {
        let out = self.storage[..self.len].to_vec();
        self.clear();
        out
    }

    #[cfg(test)]
    pub(crate) fn raw_storage_bytes(&self) -> &[u8] {
        &self.storage[..]
    }
}

impl Drop for SecretPasswordBuffer {
    fn drop(&mut self) {
        self.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_password_buffer_handles_multibyte_utf8_and_zeroizes_tail() {
        let mut buf = SecretPasswordBuffer::new();
        assert!(buf.is_empty());

        assert!(buf.push_utf8("pwd"));
        assert!(buf.push_utf8("锁"));
        assert!(buf.push_utf8("🔑"));
        assert_eq!(buf.char_count(), 5);
        assert_eq!(buf.byte_len(), 3 + 3 + 4);

        // Ignore control characters like \n or \x1b.
        assert!(!buf.push_utf8("\n\r\x1b\x07"));
        assert_eq!(buf.char_count(), 5);

        // Pop 4-byte emoji and verify vacated bytes are strictly zeroed.
        assert!(buf.pop_char());
        assert_eq!(buf.char_count(), 4);
        assert_eq!(buf.byte_len(), 6);
        assert!(buf.storage[6..16].iter().all(|&b| b == 0));

        // Extract secret and verify internal storage is completely zeroed.
        let mut secret = buf.take_secret_bytes();
        assert_eq!(secret, "pwd锁".as_bytes());
        assert!(buf.is_empty());
        assert!(buf.storage.iter().all(|&b| b == 0));
        volatile_zeroize(&mut secret);
        assert!(secret.iter().all(|&b| b == 0));
    }

    #[test]
    fn prctl_dumpable_hardening_succeeds_without_root() {
        harden_locker_process().expect("PR_SET_DUMPABLE=0 must succeed unprivileged");
        assert!(!is_process_dumpable());
    }

    #[test]
    fn getpwuid_r_retries_cleanly_on_erange() {
        // SAFETY: `libc::getuid()` is thread-safe and infallible.
        let uid = unsafe { libc::getuid() };
        let expected = current_unix_username();
        let retried = resolve_unix_username_with_initial_cap(uid, 2);
        assert_eq!(retried, expected);
        assert!(retried.is_some());
    }
}
