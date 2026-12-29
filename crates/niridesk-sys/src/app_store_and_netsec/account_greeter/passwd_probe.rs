//! Read-Only User Account, `/etc/shells`, `/etc/passwd`, and `libc` Group Probe (`niridesk-sys`).
//!
//! - **What this file owns**:
//!   - `UserAccountInfo` and `GREETD_CONFIG_PATH`.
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
//!   - Never consults USER or SHELL. NSS is display-only. An unresolved
//!     identity cannot supply choices or a mutation request.

use std::ffi::CStr;
use std::fs;
use std::path::Path;
use std::ptr;

use serde::{Deserialize, Serialize};

use crate::app_store_and_netsec::{command_in_path, is_bidi_or_format_char};

use super::greeter_wallpaper::{GREETER_BG_TARGET_PATH, LEGACY_GREETER_BG_TARGET_PATH};
use super::login_review::{LoginShellError, LoginShellOverview};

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
    let account = crate::fs_safe::lookup_user_passwd(target_uid).ok()?;
    let name = account.gecos.split(',').next().unwrap_or("").trim();
    let real_name = if name.is_empty() {
        account.username.clone()
    } else {
        name.to_owned()
    };
    Some((
        account.username,
        real_name,
        account.login_shell.to_string_lossy().into_owned(),
    ))
}

/// The compatibility group probe uses libc on a worker. The account
/// review itself uses only the verified local snapshot.
pub fn probe_user_groups_libc(uid: u32) -> Vec<String> {
    let mut buffer = [0_i8; 4096];
    user_groups_from(
        uid,
        |uid| {
            crate::fs_safe::lookup_user_passwd(uid)
                .ok()
                .map(|user| (user.username, user.primary_gid))
        },
        |name, primary, groups| {
            let mut count = groups.len() as libc::c_int;
            // SAFETY: name is NUL-terminated, the exclusive gid slice
            // contains exactly count slots, and count is at most 1024.
            let result = unsafe {
                libc::getgrouplist(name.as_ptr(), primary, groups.as_mut_ptr(), &mut count)
            };
            let count = usize::try_from(count).unwrap_or(0);
            if result < 0 { Err(count) } else { Ok(count) }
        },
        |gid| lookup_group(gid, &mut buffer),
    )
}

fn lookup_group(gid: libc::gid_t, buffer: &mut [libc::c_char]) -> Option<String> {
    let mut grp = std::mem::MaybeUninit::<libc::group>::zeroed();
    let mut result: *mut libc::group = ptr::null_mut();
    // SAFETY: grp, result and the caller-owned buffer remain valid and
    // exclusively borrowed until the returned name is copied.
    let code = unsafe {
        libc::getgrgid_r(
            gid,
            grp.as_mut_ptr(),
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut result,
        )
    };
    if code != 0 || result.is_null() {
        return None;
    }
    // SAFETY: A successful non-null result initializes grp, whose name
    // points into buffer until the next lookup.
    let record = unsafe { grp.assume_init() };
    if record.gr_name.is_null() {
        return None;
    }
    // SAFETY: The libc contract provides a terminated string in buffer.
    Some(
        unsafe { CStr::from_ptr(record.gr_name) }
            .to_str()
            .ok()?
            .to_owned(),
    )
}

/// Isolate the NSS boundary so missing users, growth between lookups and
/// duplicate names can be tested without consulting a real account.
pub(super) fn user_groups_from(
    uid: u32,
    lookup: impl FnOnce(u32) -> Option<(String, libc::gid_t)>,
    mut enumerate: impl FnMut(&CStr, libc::gid_t, &mut [libc::gid_t]) -> Result<usize, usize>,
    mut resolve: impl FnMut(libc::gid_t) -> Option<String>,
) -> Vec<String> {
    let Some((username, primary)) = lookup(uid) else {
        return Vec::new();
    };
    let Ok(username) = std::ffi::CString::new(username) else {
        return Vec::new();
    };
    let mut groups = vec![0; 32];
    let count = match enumerate(&username, primary, &mut groups) {
        Ok(value) => value,
        Err(needed) if (33..=1024).contains(&needed) => {
            groups.resize(needed, 0);
            let Ok(count) = enumerate(&username, primary, &mut groups) else {
                return Vec::new();
            };
            count
        }
        Err(_) => return Vec::new(),
    };
    let Some(ids) = groups.get(..count) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for &gid in ids {
        if let Some(name) = resolve(gid)
            && !name.is_empty()
            && !names.contains(&name)
        {
            names.push(name);
        }
    }
    names
}

/// Make the displayed identity and the selectable paths come from one
/// snapshot. A missing local record or failed lookup leaves no authority,
/// even when the desktop environment advertises a plausible username.
fn project(
    uid: u32,
    local: Option<&LoginShellOverview>,
    display_only: impl FnOnce(u32) -> Option<(String, String, String)>,
    greetd_installed: bool,
    greeter_bg_synced: bool,
) -> UserAccountInfo {
    let (username, real_name, login_shell, groups, available_shells) = if let Some(snapshot) = local
    {
        let user = snapshot.account();
        let name = user.gecos.split(',').next().unwrap_or_default().trim();
        (
            user.username.clone(),
            if name.is_empty() {
                user.username.clone()
            } else {
                name.to_owned()
            },
            user.shell.clone(),
            user.groups.clone(),
            snapshot.shells().map(str::to_owned).collect(),
        )
    } else {
        let (username, real_name, login_shell) = display_only(uid).unwrap_or_default();
        (username, real_name, login_shell, Vec::new(), Vec::new())
    };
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

/// The account card receives display data even if local editing is
/// unsupported. Optional NSS data never enables the login shell controls.
pub async fn probe_login_shell() -> (UserAccountInfo, Result<LoginShellOverview, LoginShellError>) {
    let uid = crate::fs_safe::real_uid();
    let work = tokio::task::spawn_blocking(move || {
        let local = LoginShellOverview::open();
        let greetd_installed = Path::new(GREETD_CONFIG_PATH).is_file() || command_in_path("greetd");
        let greeter_bg_synced = [GREETER_BG_TARGET_PATH, LEGACY_GREETER_BG_TARGET_PATH]
            .iter()
            .any(|p| fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() > 0));
        let info = project(
            uid,
            local.as_ref().ok(),
            lookup_pwuid_libc,
            greetd_installed,
            greeter_bg_synced,
        );
        (info, local)
    });
    // A remote NSS provider may be offline. The detached worker has no
    // write path and no access to widgets or a newer UI generation.
    match tokio::time::timeout(std::time::Duration::from_secs(5), work).await {
        Ok(Ok(result)) => result,
        _ => (
            project(uid, None, |_| None, false, false),
            Err(LoginShellError::Unreadable),
        ),
    }
}

/// Read-only legacy projection used by greeter wallpaper synchronization.
pub async fn probe_user_account_info() -> UserAccountInfo {
    probe_login_shell().await.0
}

#[cfg(test)]
mod fallback_tests {
    use super::*;

    #[test]
    fn absent_or_nss_only_identity_never_synthesizes_shell_authority() {
        let absent = project(3201, None, |_| None, false, true);
        assert_eq!(absent.uid, 3201);
        assert!(absent.username.is_empty() && absent.login_shell.is_empty());
        assert!(absent.available_shells.is_empty() && !absent.is_admin_wheel);
        let remote = project(
            3202,
            None,
            |uid| {
                assert_eq!(uid, 3202);
                Some(("guest".into(), "Guest".into(), "/bin/sh".into()))
            },
            true,
            false,
        );
        assert_eq!(remote.username, "guest");
        assert_eq!(remote.login_shell, "/bin/sh");
        assert!(remote.available_shells.is_empty() && remote.groups.is_empty());
        assert!(remote.greetd_installed && !remote.greeter_bg_synced);
    }
}
