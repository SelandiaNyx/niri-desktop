//! Login account enumeration across `/etc/passwd`, `/etc/login.defs`, and bounded NSS
//! (`getent passwd` for `systemd-homed`, SSSD, and LDAP).
//!
//! - **Does NOT own**: Desktop `.desktop` session discovery (`desktop_sessions.rs`).

use std::collections::HashSet;
use std::ffi::CStr;
use std::path::Path;
use std::sync::{Mutex, mpsc};
use std::thread;
use std::time::Duration;

/// Default minimum UID when `/etc/login.defs` is absent or omits `UID_MIN`.
const DEFAULT_UID_MIN: u32 = 1000;
/// Default maximum UID when `/etc/login.defs` is absent or omits `UID_MAX`.
const DEFAULT_UID_MAX: u32 = 60_000;
/// Standard `systemd-homed` dynamic UID range (`60001..=60513` per systemd UID allocation spec).
const SYSTEMD_HOMED_UID_MIN: u32 = 60_001;
const SYSTEMD_HOMED_UID_MAX: u32 = 60_513;
/// Reserved `nobody` UID that must never appear as an interactive login user.
const NOBODY_UID: u32 = 65_534;
/// Bound NSS `getent passwd` lookup so unreachable LDAP/SSSD cannot stall the greeter UI.
const GETENT_TIMEOUT: Duration = Duration::from_millis(1500);
/// Cap `getent passwd` output (2 MiB) so massive directory listings cannot exhaust memory.
const GETENT_MAX_BYTES: usize = 2 * 1024 * 1024;

/// Universal prompt-only fallback username when `/etc/passwd` contains no regular users (`1000..65534`)
/// and neither `--user` nor greeter `default_user` config specifies an account.
pub const DEFAULT_GREETER_USER: &str = "";

/// Interactive login user discovered from `/etc/passwd` or supplied via `--user`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginUser {
    pub username: String,
    pub display_name: Option<String>,
    pub uid: Option<u32>,
}

/// Discover regular human login accounts from `/etc/passwd` and NSS (`getent passwd`, supporting
/// `systemd-homed`, SSSD, and LDAP) respecting `/etc/login.defs` UID bounds, then select the initial
/// user index. Falls back to pure username-input mode (`DEFAULT_GREETER_USER = ""`) if none exist.
pub fn discover_login_users(preferred_user: Option<&str>) -> (Vec<LoginUser>, usize) {
    let uid_range = niridesk_sys::fs_safe::read_string_bounded_strict(
        Path::new("/etc/login.defs"),
        512 * 1024,
        false,
    )
    .ok()
    .map(|s| parse_login_defs_uid_range(&s))
    .unwrap_or((DEFAULT_UID_MIN, DEFAULT_UID_MAX));

    let mut combined = niridesk_sys::fs_safe::read_string_bounded_strict(
        Path::new("/etc/passwd"),
        512 * 1024,
        false,
    )
    .unwrap_or_default();
    if let Some(nss_out) = run_getent_passwd_bounded(GETENT_TIMEOUT, GETENT_MAX_BYTES) {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(&nss_out);
    }

    parse_login_users_with_uid_range(&combined, uid_range, preferred_user)
}

/// Parse `UID_MIN` and `UID_MAX` from `/etc/login.defs`, falling back to `(1000, 60000)`.
pub fn parse_login_defs_uid_range(content: &str) -> (u32, u32) {
    let mut uid_min = DEFAULT_UID_MIN;
    let mut uid_max = DEFAULT_UID_MAX;
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else {
            continue;
        };
        let Some(val) = parts.next() else {
            continue;
        };
        match key {
            "UID_MIN" => {
                if let Ok(parsed) = val.parse::<u32>() {
                    uid_min = parsed;
                }
            }
            "UID_MAX" => {
                if let Ok(parsed) = val.parse::<u32>() {
                    uid_max = parsed;
                }
            }
            _ => {}
        }
    }
    if uid_max < uid_min {
        (DEFAULT_UID_MIN, DEFAULT_UID_MAX)
    } else {
        (uid_min, uid_max)
    }
}

fn is_human_login_uid(uid: u32, uid_range: (u32, u32)) -> bool {
    if uid == 0 || uid >= NOBODY_UID {
        return false;
    }
    (uid_range.0..=uid_range.1).contains(&uid)
        || (SYSTEMD_HOMED_UID_MIN..=SYSTEMD_HOMED_UID_MAX).contains(&uid)
}

/// Maximum passwd records pulled from NSS via `getpwent()` to keep memory bounded.
const NSS_PASSWD_MAX_ENTRIES: usize = 4096;

/// Serializes `setpwent`/`getpwent`/`endpwent` because libc's static passwd buffer is not reentrant.
static NSS_PASSWD_LOCK: Mutex<()> = Mutex::new(());

struct PwEntGuard;

impl Drop for PwEntGuard {
    fn drop(&mut self) {
        // SAFETY: Called under `NSS_PASSWD_LOCK` after `setpwent()`.
        unsafe {
            libc::endpwent();
        }
    }
}

/// Enumerate NSS `passwd` records purely via `libc::{setpwent, getpwent, endpwent}` (zero `getent`).
#[cfg(test)]
pub(super) fn enumerate_nss_passwd_bounded(max_entries: usize) -> Option<String> {
    enumerate_nss_passwd_limited(max_entries, usize::MAX)
}

/// Enumerate NSS `passwd` records capped by both entry count and UTF-8 byte budget, stopping
/// before appending any line that would exceed `max_bytes`.
fn enumerate_nss_passwd_limited(max_entries: usize, max_bytes: usize) -> Option<String> {
    if max_entries == 0 || max_bytes == 0 {
        return None;
    }
    let _guard = NSS_PASSWD_LOCK.lock().ok()?;
    // SAFETY: Protected by `NSS_PASSWD_LOCK`; `endpwent()` always runs on drop.
    unsafe {
        libc::setpwent();
    }
    let _pw_guard = PwEntGuard;
    let mut out = String::new();
    for _ in 0..max_entries {
        // SAFETY: Protected by `NSS_PASSWD_LOCK`; returned pointers remain valid until the next
        // `getpwent()`/`endpwent()` call, and all strings are copied into `out` immediately.
        let ptr = unsafe { libc::getpwent() };
        if ptr.is_null() {
            break;
        }
        // SAFETY: Non-null `ptr` points to a valid `libc::passwd` populated by libc.
        let pw = unsafe { &*ptr };
        if pw.pw_name.is_null() {
            continue;
        }
        let cstr_lossy = |p: *mut libc::c_char| -> String {
            if p.is_null() {
                String::new()
            } else {
                // SAFETY: Non-null libc passwd fields are NUL-terminated strings.
                unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
            }
        };
        let name = cstr_lossy(pw.pw_name);
        let gecos = cstr_lossy(pw.pw_gecos);
        let dir = cstr_lossy(pw.pw_dir);
        let shell = cstr_lossy(pw.pw_shell);
        let line = format!(
            "{name}:x:{}:{}:{gecos}:{dir}:{shell}\n",
            pw.pw_uid, pw.pw_gid
        );
        if out.len().saturating_add(line.len()) > max_bytes {
            break;
        }
        out.push_str(&line);
    }
    if out.is_empty() { None } else { Some(out) }
}

/// Query NSS passwd records on a worker thread with a bounded wall-clock timeout and byte budget
/// so unreachable LDAP/SSSD backends or huge directories cannot stall or bloat the greeter UI.
pub(super) fn run_getent_passwd_bounded(timeout: Duration, max_bytes: usize) -> Option<String> {
    if max_bytes == 0 {
        return None;
    }
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("niridesk-greeter-nss".to_string())
        .spawn(move || {
            let _ = tx.send(enumerate_nss_passwd_limited(
                NSS_PASSWD_MAX_ENTRIES,
                max_bytes,
            ));
        })
        .ok()?;
    rx.recv_timeout(timeout).ok().flatten()
}

/// Parse regular human login accounts (`1000 <= uid < 65534` with interactive shell) from
/// `/etc/passwd` content, preferring `preferred_user`, then the first discovered regular account,
/// or an empty prompt-only fallback (`DEFAULT_GREETER_USER`) when none exist.
pub fn parse_login_users_from_passwd(
    passwd_content: &str,
    preferred_user: Option<&str>,
) -> (Vec<LoginUser>, usize) {
    // Preserve backward-compatible 1000..65534 window when invoked directly without login.defs.
    parse_login_users_with_uid_range(passwd_content, (DEFAULT_UID_MIN, NOBODY_UID - 1), preferred_user)
}

/// Parse deduplicated human login accounts from passwd/NSS text using an explicit `UID_MIN..=UID_MAX`
/// range (always also admitting `systemd-homed` UIDs `60001..=60513` and excluding `nobody`).
pub fn parse_login_users_with_uid_range(
    passwd_content: &str,
    uid_range: (u32, u32),
    preferred_user: Option<&str>,
) -> (Vec<LoginUser>, usize) {
    let mut users = Vec::new();
    let mut seen = HashSet::new();

    for line in passwd_content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = trimmed.split(':').collect();
        if fields.len() < 7 {
            continue;
        }
        let username = fields[0].trim();
        let Ok(uid) = fields[2].trim().parse::<u32>() else {
            continue;
        };
        let gecos = fields[4].split(',').next().unwrap_or("").trim();
        let shell = fields[6].trim();

        if username.is_empty()
            || !is_human_login_uid(uid, uid_range)
            || !is_interactive_shell(shell)
        {
            continue;
        }
        if seen.insert(username.to_string()) {
            users.push(LoginUser {
                username: username.to_string(),
                display_name: (!gecos.is_empty()).then(|| gecos.to_string()),
                uid: Some(uid),
            });
        }
    }

    if let Some(pref) = preferred_user.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(idx) = users.iter().position(|u| u.username == pref) {
            return (users, idx);
        }
        users.insert(
            0,
            LoginUser {
                username: pref.to_string(),
                display_name: None,
                uid: None,
            },
        );
        return (users, 0);
    }

    if !DEFAULT_GREETER_USER.is_empty()
        && let Some(idx) = users
            .iter()
            .position(|u| u.username == DEFAULT_GREETER_USER)
    {
        return (users, idx);
    }

    if users.is_empty() {
        users.push(LoginUser {
            username: DEFAULT_GREETER_USER.to_string(),
            display_name: None,
            uid: None,
        });
    }

    (users, 0)
}

fn is_interactive_shell(shell: &str) -> bool {
    if shell.is_empty() {
        return false;
    }
    let lower = shell.to_ascii_lowercase();
    !(lower.ends_with("/nologin")
        || lower.ends_with("/false")
        || lower.ends_with("/sync")
        || lower.ends_with("/halt")
        || lower.ends_with("/shutdown"))
}
