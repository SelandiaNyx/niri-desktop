//! Read-Only User Account, `/etc/shells`, `/etc/passwd`, and `libc` Group Probe (`niridesk-sys`).
//!
//! - **What this file owns**:
//!   - `UserAccountInfo`, `GREETD_CONFIG_PATH`, and `ETC_SHELLS_PATH`.
//!   - Pure text parsers `parse_etc_shells` and `parse_etc_passwd_for_uid`.
//!   - Thread-safe `libc::getpwuid_r` fallback and zero-spawn `probe_user_groups_libc`
//!     (`getpwuid_r` + `getgrouplist` + `getgrgid_r`).
//!   - Async read-only `probe_user_account_info` reporting `wheel`/`sudo` admin membership,
//!     available executable shells, `greetd` presence, and greeter wallpaper sync state.
//! - **Explicitly does NOT touch**: Privileged `pkexec` mutations, `/etc/shadow`, `/etc/sudoers`,
//!   or `chsh` / wallpaper staging logic (`login_shell`, `greeter_wallpaper`).
//! - **Safety & fault-isolation boundaries**:
//!   - Never invokes `pkexec` or spawns `id`; every `unsafe` `libc` call uses caller-owned buffers
//!     and validates return codes / non-null output pointers before reading strings.
//!   - Falls back cleanly to `$USER`/`$SHELL` defaults if `/etc/passwd` and `getpwuid_r` fail.

use std::env;
use std::ffi::CStr;
use std::fs;
use std::path::Path;
use std::ptr;

use serde::{Deserialize, Serialize};

use crate::app_store_and_netsec::{command_in_path, is_bidi_or_format_char};

use super::greeter_wallpaper::{GREETER_BG_TARGET_PATH, LEGACY_GREETER_BG_TARGET_PATH};

const ETC_PASSWD_PATH: &str = "/etc/passwd";
pub(super) const ETC_SHELLS_PATH: &str = "/etc/shells";
const MAX_SHELL_PATH_BYTES: usize = 256;

/// Default `greetd` configuration file checked to detect whether `greetd` is configured.
pub const GREETD_CONFIG_PATH: &str = "/etc/greetd/config.toml";

/// Active desktop user account, shell, group membership, and login greeter sync summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserAccountInfo {
    pub username: String,
    pub uid: u32,
    pub real_name: String,
    pub login_shell: String,
    pub available_shells: Vec<String>,
    pub groups: Vec<String>,
    pub is_admin_wheel: bool,
    pub greetd_installed: bool,
    pub greeter_bg_synced: bool,
}

/// Parse `/etc/shells` into deduplicated absolute shell executable paths (`<= 256` bytes),
/// ignoring comments and blank lines.
pub fn parse_etc_shells(raw: &str) -> Vec<String> {
    let mut shells = Vec::new();
    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.len() > MAX_SHELL_PATH_BYTES
            || !line.starts_with('/')
            || line
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || is_bidi_or_format_char(c))
        {
            continue;
        }
        if !shells.iter().any(|existing| existing == line) {
            shells.push(line.to_string());
        }
    }
    shells
}

/// Parse `(username, real_name, login_shell)` for `target_uid` from `/etc/passwd` text.
pub fn parse_etc_passwd_for_uid(raw: &str, target_uid: u32) -> Option<(String, String, String)> {
    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split(':').collect();
        if fields.len() < 7 {
            continue;
        }
        let uid_field = fields[2].trim();
        if uid_field.is_empty() || !uid_field.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(uid) = uid_field.parse::<u32>() else {
            continue;
        };
        if uid != target_uid {
            continue;
        }
        let username = fields[0].trim().to_string();
        let gecos = fields[4].split(',').next().unwrap_or("").trim();
        let real_name = if gecos.is_empty() {
            username.clone()
        } else {
            gecos.to_string()
        };
        let login_shell = fields[6].trim().to_string();
        return Some((username, real_name, login_shell));
    }
    None
}

pub(super) fn is_admin_wheel_member(groups: &[String]) -> bool {
    groups.iter().any(|g| g == "wheel" || g == "sudo")
}

fn lookup_pwuid_libc(target_uid: u32) -> Option<(String, String, String)> {
    let mut pwd = libc::passwd {
        pw_name: ptr::null_mut(),
        pw_passwd: ptr::null_mut(),
        pw_uid: 0,
        pw_gid: 0,
        pw_gecos: ptr::null_mut(),
        pw_dir: ptr::null_mut(),
        pw_shell: ptr::null_mut(),
    };
    let mut result: *mut libc::passwd = ptr::null_mut();
    let mut buf = vec![0_u8; 4096];

    // SAFETY: `pwd`, `buf`, and `result` are valid writable buffers for `libc::getpwuid_r`.
    let rc = unsafe {
        libc::getpwuid_r(
            target_uid,
            &raw mut pwd,
            buf.as_mut_ptr().cast::<libc::c_char>(),
            buf.len(),
            &raw mut result,
        )
    };
    if rc != 0 || result.is_null() || pwd.pw_name.is_null() {
        return None;
    }

    // SAFETY: Non-null pointers inside `pwd` point into `buf` as NUL-terminated C strings.
    let username = unsafe { CStr::from_ptr(pwd.pw_name) }
        .to_string_lossy()
        .into_owned();
    let gecos = if pwd.pw_gecos.is_null() {
        String::new()
    } else {
        // SAFETY: Non-null `pw_gecos` is NUL-terminated in `buf`.
        unsafe { CStr::from_ptr(pwd.pw_gecos) }
            .to_string_lossy()
            .split(',')
            .next()
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let login_shell = if pwd.pw_shell.is_null() {
        String::new()
    } else {
        // SAFETY: Non-null `pw_shell` is NUL-terminated in `buf`.
        unsafe { CStr::from_ptr(pwd.pw_shell) }
            .to_string_lossy()
            .into_owned()
    };

    let real_name = if gecos.is_empty() {
        username.clone()
    } else {
        gecos
    };
    Some((username, real_name, login_shell))
}

/// Resolve all supplementary group names for `uid` using pure-Rust `libc::getpwuid_r`,
/// `libc::getgrouplist`, and `libc::getgrgid_r` (zero `id` subprocesses).
pub fn probe_user_groups_libc(uid: u32) -> Vec<String> {
    let mut pwd = std::mem::MaybeUninit::<libc::passwd>::zeroed();
    let mut pw_buf = vec![0_i8; 4096];
    let mut pw_result: *mut libc::passwd = ptr::null_mut();
    // SAFETY: `pw_buf` and `pwd` are valid writable buffers matching `pw_buf.len()`;
    // `getpwuid_r` writes pointers strictly inside `pw_buf`.
    let rc = unsafe {
        libc::getpwuid_r(
            uid,
            pwd.as_mut_ptr(),
            pw_buf.as_mut_ptr(),
            pw_buf.len(),
            &mut pw_result,
        )
    };
    if rc != 0 || pw_result.is_null() {
        return Vec::new();
    }
    // SAFETY: `getpwuid_r` succeeded with non-null `pw_result`, initializing `pwd`.
    let pwd = unsafe { pwd.assume_init() };
    if pwd.pw_name.is_null() {
        return Vec::new();
    }

    let mut ngroups: libc::c_int = 32;
    let mut gids = vec![0 as libc::gid_t; ngroups as usize];
    // SAFETY: `pwd.pw_name` is a NUL-terminated C string inside `pw_buf`, and `gids` has
    // length `ngroups`.
    let first = unsafe { libc::getgrouplist(pwd.pw_name, pwd.pw_gid, gids.as_mut_ptr(), &mut ngroups) };
    if first < 0 {
        let needed = (ngroups as usize).clamp(1, 1024);
        gids.resize(needed, 0);
        ngroups = needed as libc::c_int;
        // SAFETY: Same preconditions as above with resized `gids`.
        let second =
            unsafe { libc::getgrouplist(pwd.pw_name, pwd.pw_gid, gids.as_mut_ptr(), &mut ngroups) };
        if second < 0 {
            return Vec::new();
        }
    }
    gids.truncate(ngroups.max(0) as usize);

    let mut names = Vec::with_capacity(gids.len());
    let mut gr_buf = vec![0_i8; 4096];
    for gid in gids {
        let mut grp = std::mem::MaybeUninit::<libc::group>::zeroed();
        let mut gr_result: *mut libc::group = ptr::null_mut();
        // SAFETY: `gr_buf` and `grp` are valid writable buffers matching `gr_buf.len()`.
        let grc = unsafe {
            libc::getgrgid_r(
                gid,
                grp.as_mut_ptr(),
                gr_buf.as_mut_ptr(),
                gr_buf.len(),
                &mut gr_result,
            )
        };
        if grc == 0 && !gr_result.is_null() {
            // SAFETY: `getgrgid_r` succeeded with non-null `gr_result`, initializing `grp`.
            let grp = unsafe { grp.assume_init() };
            if !grp.gr_name.is_null() {
                // SAFETY: Non-null `gr_name` points into NUL-terminated `gr_buf`.
                let name = unsafe { CStr::from_ptr(grp.gr_name) }
                    .to_string_lossy()
                    .into_owned();
                if !name.is_empty() && !names.iter().any(|existing| existing == &name) {
                    names.push(name);
                }
            }
        }
    }
    names
}

/// Read-only probe of current user account metadata, login shell, `/etc/shells`, groups (`libc`),
/// `greetd` presence, and greeter wallpaper sync status.
pub async fn probe_user_account_info() -> UserAccountInfo {
    let fs_fut = tokio::task::spawn_blocking(|| {
        // SAFETY: `getuid()` is thread-safe and infallible.
        let uid = unsafe { libc::getuid() };
        let passwd_info = crate::fs_safe::read_string_bounded_strict(
            Path::new(ETC_PASSWD_PATH),
            512 * 1024,
            false,
        )
        .ok()
            .and_then(|raw| parse_etc_passwd_for_uid(&raw, uid))
            .or_else(|| lookup_pwuid_libc(uid))
            .unwrap_or_else(|| {
                let fallback_user = env::var("USER").unwrap_or_else(|_| "user".to_string());
                let fallback_shell = env::var("SHELL").unwrap_or_else(|_| "/bin/bash".to_string());
                (fallback_user.clone(), fallback_user, fallback_shell)
            });

        let groups = probe_user_groups_libc(uid);

        let available_shells: Vec<String> = crate::fs_safe::read_string_bounded_strict(
            Path::new(ETC_SHELLS_PATH),
            512 * 1024,
            false,
        )
        .map(|raw| parse_etc_shells(&raw))
            .unwrap_or_default()
            .into_iter()
            .filter(|s| Path::new(s).is_file())
            .collect();

        let greetd_installed =
            Path::new(GREETD_CONFIG_PATH).is_file() || command_in_path("greetd");
        let greeter_bg_synced = [GREETER_BG_TARGET_PATH, LEGACY_GREETER_BG_TARGET_PATH]
            .iter()
            .any(|p| fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() > 0));

        (
            uid,
            passwd_info,
            groups,
            available_shells,
            greetd_installed,
            greeter_bg_synced,
        )
    });

    let (
        uid,
        (username, real_name, login_shell),
        groups,
        available_shells,
        greetd_installed,
        greeter_bg_synced,
    ) = fs_fut.await.unwrap_or_else(|_| {
        (
            1000,
            ("user".to_string(), "user".to_string(), "/bin/bash".to_string()),
            Vec::new(),
            Vec::new(),
            false,
            false,
        )
    });
    let is_admin_wheel = is_admin_wheel_member(&groups);

    UserAccountInfo {
        username,
        uid,
        real_name,
        login_shell,
        available_shells,
        groups,
        is_admin_wheel,
        greetd_installed,
        greeter_bg_synced,
    }
}
