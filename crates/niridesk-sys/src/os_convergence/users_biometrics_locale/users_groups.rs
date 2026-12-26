//! Pure-`libc` multi-user enumeration and allowlisted desktop group membership governance.
//!
//! - **What this file owns**:
//!   - [`MANAGED_DESKTOP_GROUPS`] allowlist and [`ManagedUserAccount`] snapshot model.
//!   - Mutex-guarded `libc::{setpwent,getpwent,endpwent}` + `getgrouplist` + `getgrgid_r`
//!     enumeration (with `ERANGE` retry growth up to `MAX_GROUP_BUF_BYTES`).
//!   - `wheel` last-administrator lockout guard and Polkit `usermod`/`gpasswd` mutation path.
//! - **Explicitly does NOT own**: `fprintd` PAM governance (`fprintd_pam`), locale/vconsole files
//!   (`locale_vconsole`), or login greeter configuration (`app_store_and_netsec`).
//! - **Safety invariants**: Serializes `setpwent`/`getpwent`/`endpwent` with `PWENT_LOCK`, bounds
//!   `getgrgid_r` buffer doubling, and refuses removing the final `wheel` administrator.

use std::ffi::{CStr, CString};
use std::ptr;
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::app_store_and_netsec::validate_posix_username;
use crate::passkey::{has_control_or_bidi, is_bidi_or_format_char, sanitize_label_text};
use crate::polkit::run_pkexec_sync;
use crate::system_ops::SystemOpsError;

use super::super::map_pkexec_err;

/// Security-relevant desktop groups managed safely from Studio Domain 1.
pub const MANAGED_DESKTOP_GROUPS: &[&str] = &[
    "wheel", "input", "video", "audio", "render", "storage", "docker", "libvirt", "plugdev", "tss",
];

static PWENT_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagedUserAccount {
    pub username: String,
    pub uid: u32,
    pub gid: u32,
    pub gecos: String,
    pub home: String,
    pub shell: String,
    pub groups: Vec<String>,
}

/// # Safety
/// `p` must be either null or a valid pointer to a NUL-terminated C string that remains live for
/// the duration of this call.
unsafe fn cstr_lossy(p: *const libc::c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        // SAFETY: Caller guarantees non-null NUL-terminated C string from libc passwd/group buffer.
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

const MAX_GROUP_BUF_BYTES: usize = 1024 * 1024;
const MAX_USER_GROUPS: libc::c_int = 4096;
const MAX_MANAGED_USERS: usize = 1024;

fn strip_control_and_bidi(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control() && !is_bidi_or_format_char(*c))
        .collect()
}

pub(super) fn resolve_group_name_with_initial_cap(
    gid: libc::gid_t,
    initial_cap: usize,
) -> Option<String> {
    let mut cap = initial_cap.clamp(1, MAX_GROUP_BUF_BYTES);
    loop {
        let mut str_buf = vec![0 as libc::c_char; cap];
        let mut grp = libc::group {
            gr_name: ptr::null_mut(),
            gr_passwd: ptr::null_mut(),
            gr_gid: 0,
            gr_mem: ptr::null_mut(),
        };
        let mut result: *mut libc::group = ptr::null_mut();
        // SAFETY: Valid output struct, buffer, and pointer passed to reentrant `getgrgid_r`.
        let r = unsafe {
            libc::getgrgid_r(gid, &mut grp, str_buf.as_mut_ptr(), str_buf.len(), &mut result)
        };
        if r == libc::ERANGE {
            let next = cap.checked_mul(2)?;
            if next > MAX_GROUP_BUF_BYTES {
                return None;
            }
            cap = next;
            continue;
        }
        if r == 0 && !result.is_null() {
            // SAFETY: `getgrgid_r` succeeded with non-null `result`, so `grp.gr_name` points to a
            // valid NUL-terminated C string within `str_buf` (or NULL, which `cstr_lossy` handles).
            let gname = unsafe { cstr_lossy(grp.gr_name) };
            return (!gname.is_empty() && !has_control_or_bidi(&gname)).then_some(gname);
        }
        return None;
    }
}

fn groups_for_user(name: &str, primary_gid: libc::gid_t) -> Vec<String> {
    let Ok(cname) = CString::new(name) else {
        return Vec::new();
    };
    let mut ngroups: libc::c_int = 64;
    let mut gids = vec![0 as libc::gid_t; ngroups as usize];
    // SAFETY: `cname` is valid NUL-terminated; `gids` holds `ngroups` elements.
    let rc = unsafe { libc::getgrouplist(cname.as_ptr(), primary_gid, gids.as_mut_ptr(), &mut ngroups) };
    if rc < 0 {
        if ngroups <= 0 || ngroups > MAX_USER_GROUPS {
            return Vec::new();
        }
        gids.resize(ngroups as usize, 0);
        // SAFETY: Resized to bounded libc-reported required count.
        let rc2 = unsafe { libc::getgrouplist(cname.as_ptr(), primary_gid, gids.as_mut_ptr(), &mut ngroups) };
        if rc2 < 0 {
            return Vec::new();
        }
    }
    let count = ngroups.clamp(0, MAX_USER_GROUPS) as usize;
    let mut out = Vec::new();
    for &gid in gids.iter().take(count) {
        if let Some(gname) = resolve_group_name_with_initial_cap(gid, 4096)
            && !out.contains(&gname)
        {
            out.push(gname);
        }
    }
    out.sort();
    out
}

/// Enumerate all regular local users (`1000..65534`) and their supplementary groups purely via `libc`.
pub fn list_regular_users_and_groups() -> Vec<ManagedUserAccount> {
    let _guard = PWENT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut raw_users = Vec::new();
    // SAFETY: Serialized by `PWENT_LOCK`; `endpwent()` always runs before returning.
    unsafe {
        libc::setpwent();
        loop {
            let pw = libc::getpwent();
            if pw.is_null() {
                break;
            }
            let entry = &*pw;
            if (1000..65534).contains(&entry.pw_uid) && raw_users.len() < MAX_MANAGED_USERS {
                let username = cstr_lossy(entry.pw_name);
                if !username.is_empty() && !has_control_or_bidi(&username) {
                    raw_users.push((
                        username,
                        entry.pw_uid,
                        entry.pw_gid,
                        sanitize_label_text(&cstr_lossy(entry.pw_gecos), 128),
                        strip_control_and_bidi(&cstr_lossy(entry.pw_dir)),
                        strip_control_and_bidi(&cstr_lossy(entry.pw_shell)),
                    ));
                }
            }
        }
        libc::endpwent();
    }
    let mut out: Vec<ManagedUserAccount> = raw_users
        .into_iter()
        .map(|(username, uid, gid, gecos, home, shell)| {
            let groups = groups_for_user(&username, gid);
            ManagedUserAccount {
                username,
                uid,
                gid,
                gecos,
                home,
                shell,
                groups,
            }
        })
        .collect();
    out.sort_by_key(|u| u.uid);
    out
}

/// Build validated Polkit arguments to add or remove a user from an allowlisted desktop group.
/// Hard-refuses removing `wheel` if `current_wheel_admins <= 1` to prevent lockout.
pub fn build_group_membership_polkit_args(
    username: &str,
    group: &str,
    add: bool,
    current_wheel_admins: usize,
) -> Result<Vec<String>, SystemOpsError> {
    let user = username.trim();
    validate_posix_username(user)
        .map_err(|e| SystemOpsError::Validation(e.to_string()))?;
    let grp = group.trim();
    if !MANAGED_DESKTOP_GROUPS.contains(&grp) {
        return Err(SystemOpsError::PermissionDenied(format!(
            "group '{grp}' is not in managed desktop allowlist"
        )));
    }
    if grp == "wheel" && !add && current_wheel_admins <= 1 {
        return Err(SystemOpsError::PermissionDenied(
            "cannot remove the last administrator from the wheel group".into(),
        ));
    }
    if add {
        Ok(vec![
            "usermod".to_string(),
            "-aG".to_string(),
            grp.to_string(),
            "--".to_string(),
            user.to_string(),
        ])
    } else {
        Ok(vec![
            "gpasswd".to_string(),
            "-d".to_string(),
            user.to_string(),
            grp.to_string(),
        ])
    }
}

/// Add or remove `username` from allowlisted `group` via Polkit.
pub fn set_user_group_membership_via_polkit(
    username: &str,
    group: &str,
    add: bool,
) -> Result<(), SystemOpsError> {
    let users = list_regular_users_and_groups();
    let wheel_admins = users
        .iter()
        .filter(|u| u.groups.iter().any(|g| g == "wheel"))
        .count();
    let args = build_group_membership_polkit_args(username, group, add, wheel_admins)?;
    let out = run_pkexec_sync(&args, Duration::from_secs(20), "group membership update")
        .map_err(map_pkexec_err)?;
    if !out.status.success() {
        return Err(SystemOpsError::CommandFailed(sanitize_label_text(
            &String::from_utf8_lossy(&out.stderr),
            256,
        )));
    }
    Ok(())
}
