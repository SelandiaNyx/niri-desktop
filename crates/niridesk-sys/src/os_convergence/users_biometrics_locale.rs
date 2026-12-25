//! Pure-`libc` multi-user & group governance, `fprintd` biometric PAM integration, and
//! lossless `/etc/locale.conf` + `/etc/vconsole.conf` management.
//!
//! - **What this file owns**:
//!   - [`list_regular_users_and_groups`] via mutex-guarded `libc::{setpwent,getpwent,endpwent}` +
//!     `getgrouplist` + `getgrgid_r` (zero `id`/`getent` subprocess spawns).
//!   - `wheel` last-admin lockout guard & Polkit `usermod`/`gpasswd` membership toggling.
//!   - `fprintd` enrollment probe (`zbus`) & idempotent `pam_fprintd.so` PAM drop-in patching.
//!   - Lossless `/etc/locale.conf` & `/etc/vconsole.conf` read/render/Polkit save.
//! - **Explicitly does NOT own**: Login greeter wallpaper/shell (`app_store_and_netsec`) or
//!   GNOME Keyring PAM auto-unlock (`system_ops/keyring_audit/`).
//! - **Safety invariants**: Hard-refuses removing the last `wheel` administrator; backs up every
//!   `/etc/pam.d/*`, `locale.conf`, and `vconsole.conf` before Polkit replacement.

use std::ffi::{CStr, CString};
use std::path::Path;
use std::ptr;
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use zbus::{Connection, OwnedObjectPath, Proxy};

use crate::app_store_and_netsec::validate_posix_username;
use crate::polkit::run_pkexec_sync;
use crate::system_ops::SystemOpsError;

use super::{map_pkexec_err, polkit_install_bytes};

/// Security-relevant desktop groups managed safely from Studio Domain 1.
pub const MANAGED_DESKTOP_GROUPS: &[&str] = &[
    "wheel", "input", "video", "audio", "render", "storage", "docker", "libvirt", "plugdev", "tss",
];
const FPRINTD_PAM_MARKER: &str = "# niridesk-fprintd";
const FPRINTD_PAM_LINE: &str = "auth sufficient pam_fprintd.so # niridesk-fprintd";
const ALLOWED_FPRINTD_PAM_SERVICES: &[&str] = &["niridesk-lock", "greetd", "polkit-1"];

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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FprintdPosture {
    pub fprintd_available: bool,
    pub enrolled_fingers: Vec<String>,
    pub pam_module_installed: bool,
    pub lock_pam_enabled: bool,
    pub greetd_pam_enabled: bool,
    pub polkit_pam_enabled: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemLocaleConsole {
    pub lang: String,
    pub keymap: String,
    pub console_font: String,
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

fn resolve_group_name_with_initial_cap(gid: libc::gid_t, initial_cap: usize) -> Option<String> {
    let mut cap = initial_cap.max(1);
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
            return (!gname.is_empty()).then_some(gname);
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
    if rc < 0 && ngroups > 0 {
        gids.resize(ngroups as usize, 0);
        // SAFETY: Resized to libc-reported required count.
        let rc2 = unsafe { libc::getgrouplist(cname.as_ptr(), primary_gid, gids.as_mut_ptr(), &mut ngroups) };
        if rc2 < 0 {
            return Vec::new();
        }
    }
    let count = ngroups.max(0) as usize;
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
            if (1000..65534).contains(&entry.pw_uid) {
                let username = cstr_lossy(entry.pw_name);
                if !username.is_empty() {
                    raw_users.push((
                        username,
                        entry.pw_uid,
                        entry.pw_gid,
                        cstr_lossy(entry.pw_gecos),
                        cstr_lossy(entry.pw_dir),
                        cstr_lossy(entry.pw_shell),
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
        return Err(SystemOpsError::CommandFailed(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(())
}

fn pam_has_fprintd(path: &Path) -> bool {
    crate::fs_safe::read_string_bounded_strict(path, 256 * 1024, false)
        .ok()
        .is_some_and(|s| {
            s.lines()
                .any(|l| !l.trim_start().starts_with('#') && l.contains("pam_fprintd.so"))
        })
}

/// Probe `fprintd` fingerprint enrollment status via `zbus` and PAM configuration files.
pub async fn probe_fprintd_posture(username: &str) -> FprintdPosture {
    let pam_module_installed = Path::new("/usr/lib/security/pam_fprintd.so").is_file();
    let lock_pam_enabled = pam_has_fprintd(Path::new("/etc/pam.d/niridesk-lock"));
    let greetd_pam_enabled = pam_has_fprintd(Path::new("/etc/pam.d/greetd"));
    let polkit_pam_enabled = pam_has_fprintd(Path::new("/etc/pam.d/polkit-1"));

    let query = async {
        let conn = Connection::system().await.ok()?;
        let mgr = Proxy::new(
            &conn,
            "net.reactivated.Fprint",
            "/net/reactivated/Fprint/Manager",
            "net.reactivated.Fprint.Manager",
        )
        .await
        .ok()?;
        let dev_path: OwnedObjectPath = mgr.call("GetDefaultDevice", &()).await.ok()?;
        let dev = Proxy::new(
            &conn,
            "net.reactivated.Fprint",
            dev_path.as_str(),
            "net.reactivated.Fprint.Device",
        )
        .await
        .ok()?;
        let fingers: Vec<String> = dev.call("ListEnrolledFingers", &(username,)).await.ok()?;
        Some(fingers)
    };
    let (fprintd_available, enrolled_fingers) = match tokio::time::timeout(
        Duration::from_millis(700),
        query,
    )
    .await
    {
        Ok(Some(f)) => (true, f),
        _ => (false, Vec::new()),
    };

    FprintdPosture {
        fprintd_available,
        enrolled_fingers,
        pam_module_installed,
        lock_pam_enabled,
        greetd_pam_enabled,
        polkit_pam_enabled,
    }
}

/// Idempotently insert or remove the managed `auth sufficient pam_fprintd.so` line.
pub fn patch_pam_fprintd_text(existing: &str, enable: bool) -> String {
    let mut lines: Vec<String> = existing
        .lines()
        .filter(|l| !l.contains(FPRINTD_PAM_MARKER))
        .map(ToOwned::to_owned)
        .collect();
    if enable {
        let already = lines
            .iter()
            .any(|l| !l.trim_start().starts_with('#') && l.contains("pam_fprintd.so"));
        if !already {
            let insert_at = lines
                .iter()
                .position(|l| l.trim_start().starts_with("auth"))
                .unwrap_or(lines.len());
            lines.insert(insert_at, FPRINTD_PAM_LINE.to_string());
        }
    }
    let mut out = lines.join("\n");
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Safely enable or disable `pam_fprintd.so` on an allowlisted PAM service with backup + Polkit.
pub fn configure_fprintd_pam_via_polkit(service: &str, enable: bool) -> Result<(), SystemOpsError> {
    if !ALLOWED_FPRINTD_PAM_SERVICES.contains(&service) {
        return Err(SystemOpsError::PermissionDenied(format!(
            "PAM service '{service}' is not allowlisted for fprintd governance"
        )));
    }
    let path = Path::new("/etc/pam.d").join(service);
    let existing = crate::fs_safe::read_string_bounded_strict(&path, 256 * 1024, false)
        .unwrap_or_default();
    let updated = patch_pam_fprintd_text(&existing, enable);
    polkit_install_bytes(
        &format!("pam-fprintd-{service}"),
        &path,
        updated.as_bytes(),
        "0644",
        "configure fprintd PAM",
    )
}

fn parse_kv_value(raw: &str, key: &str) -> String {
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=')
            && k.trim() == key
        {
            return v.trim().trim_matches('"').to_string();
        }
    }
    String::new()
}

/// Read `/etc/locale.conf` and `/etc/vconsole.conf` from `etc_dir`.
pub fn read_system_locale_vconsole_in(etc_dir: &Path) -> SystemLocaleConsole {
    let locale_raw =
        crate::fs_safe::read_string_bounded_strict(&etc_dir.join("locale.conf"), 256 * 1024, false)
            .unwrap_or_default();
    let vcon_raw =
        crate::fs_safe::read_string_bounded_strict(&etc_dir.join("vconsole.conf"), 256 * 1024, false)
            .unwrap_or_default();
    SystemLocaleConsole {
        lang: parse_kv_value(&locale_raw, "LANG"),
        keymap: parse_kv_value(&vcon_raw, "KEYMAP"),
        console_font: parse_kv_value(&vcon_raw, "FONT"),
    }
}

/// Read live system `/etc/locale.conf` and `/etc/vconsole.conf`.
pub fn read_system_locale_vconsole() -> SystemLocaleConsole {
    read_system_locale_vconsole_in(Path::new("/etc"))
}

fn validate_kv_token(val: &str, label: &str) -> Result<(), SystemOpsError> {
    if val.is_empty()
        || val.len() > 64
        || !val
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'@'))
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid {label} value: {val:?}"
        )));
    }
    Ok(())
}

/// Losslessly patch `KEY=VALUE` pairs while preserving comments and unknown keys.
pub fn render_kv_conf_lossless(
    existing: &str,
    updates: &[(&str, &str)],
) -> Result<String, SystemOpsError> {
    for (k, v) in updates {
        validate_kv_token(v, k)?;
    }
    let mut seen = vec![false; updates.len()];
    let mut out_lines = Vec::new();
    for line in existing.lines() {
        let trimmed = line.trim();
        let mut replaced = false;
        if !trimmed.starts_with('#')
            && let Some((k, _)) = trimmed.split_once('=')
        {
            let kt = k.trim();
            for (i, (uk, uv)) in updates.iter().enumerate() {
                if kt == *uk {
                    out_lines.push(format!("{uk}={uv}"));
                    seen[i] = true;
                    replaced = true;
                    break;
                }
            }
        }
        if !replaced {
            out_lines.push(line.to_string());
        }
    }
    for (i, (uk, uv)) in updates.iter().enumerate() {
        if !seen[i] {
            out_lines.push(format!("{uk}={uv}"));
        }
    }
    let mut res = out_lines.join("\n");
    if !res.ends_with('\n') {
        res.push('\n');
    }
    Ok(res)
}

/// Save `/etc/locale.conf` and `/etc/vconsole.conf` via backup + atomic Polkit install.
pub fn save_system_locale_vconsole_via_polkit(
    lang: &str,
    keymap: &str,
    font: &str,
) -> Result<(), SystemOpsError> {
    if !lang.trim().is_empty() {
        let path = Path::new("/etc/locale.conf");
        let existing = crate::fs_safe::read_string_bounded_strict(path, 256 * 1024, false)
            .unwrap_or_default();
        let rendered = render_kv_conf_lossless(&existing, &[("LANG", lang.trim())])?;
        polkit_install_bytes(
            "etc-locale-conf",
            path,
            rendered.as_bytes(),
            "0644",
            "update /etc/locale.conf",
        )?;
    }
    let mut vc_updates = Vec::new();
    if !keymap.trim().is_empty() {
        vc_updates.push(("KEYMAP", keymap.trim()));
    }
    if !font.trim().is_empty() {
        vc_updates.push(("FONT", font.trim()));
    }
    if !vc_updates.is_empty() {
        let path = Path::new("/etc/vconsole.conf");
        let existing = crate::fs_safe::read_string_bounded_strict(path, 256 * 1024, false)
            .unwrap_or_default();
        let rendered = render_kv_conf_lossless(&existing, &vc_updates)?;
        polkit_install_bytes(
            "etc-vconsole-conf",
            path,
            rendered.as_bytes(),
            "0644",
            "update /etc/vconsole.conf",
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn getgrgid_r_retries_cleanly_on_erange() {
        // SAFETY: `libc::getgid()` is infallible and thread-safe.
        let gid = unsafe { libc::getgid() };
        assert_eq!(
            resolve_group_name_with_initial_cap(gid, 1),
            resolve_group_name_with_initial_cap(gid, 4096)
        );
        assert_eq!(
            resolve_group_name_with_initial_cap(0, 1).as_deref(),
            Some("root")
        );
    }
}
