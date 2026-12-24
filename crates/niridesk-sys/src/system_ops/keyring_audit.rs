//! GNOME Keyring (`org.freedesktop.secrets`) 6-state unlock diagnostics and idempotent
//! `greetd` / `passwd` PAM auto-unlock governance for `niridesk-sys`.
//!
//! - **Owns**:
//!   - True 6-state session keyring classification ([`KeyringUnlockState`]): `NotInstalled`,
//!     `ServiceInactive`, `LoginCollectionMissing`, `Locked`, `Unlocked`, and `Indeterminate`
//!     via D-Bus `org.freedesktop.Secret.Service` (`Collections` / `ReadAlias("default")`) and
//!     `org.freedesktop.Secret.Collection::Locked`.
//!   - Read-only inspection of `/etc/pam.d/{greetd,passwd,greetd-greeter}` and
//!     `/usr/lib/security/pam_gnome_keyring.so` ([`KeyringPamStatus`]).
//!   - Idempotent, custom-rule-preserving PAM patchers ([`render_greetd_pam_with_keyring`],
//!     [`render_passwd_pam_with_keyring`]) and single-Polkit transactional remediation
//!     ([`configure_greetd_keyring_pam_via_polkit`]) with automatic backup under
//!     `$XDG_STATE_HOME/niridesk/config-backups/`.
//! - **Explicitly does NOT own**:
//!   - Polkit service / agent remediation (kept strictly independent from Keyring remediation).
//!   - Creating, deleting, or resetting `~/.local/share/keyrings/login.keyring` (never touches
//!     user secret databases — only diagnoses and repairs the PAM unlock pipeline).
//! - **Fault-isolation & degradation**:
//!   - Read-only probes never trigger `pkexec` and never fail the overall audit when D-Bus or
//!     `gnome-keyring` is absent (gracefully resolves `NotInstalled` or `Indeterminate`).
//!   - Rejects symlinks on target `/etc/pam.d/*` paths, rejects NUL bytes / oversized PAM files,
//!     and skips cleanly on Arch derivatives without `/usr/lib/security/pam_gnome_keyring.so`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zbus::{Connection, OwnedObjectPath, Proxy};

use super::{
    SystemOpsError, command_in_path, create_config_backup_bytes, run_pkexec_args,
    write_staged_polkit_file,
};
use crate::db::state_root_dir;

/// Standard Arch Linux x86_64 location for the GNOME Keyring PAM module.
pub const PAM_GNOME_KEYRING_MODULE_PATH: &str = "/usr/lib/security/pam_gnome_keyring.so";

/// Dedicated PAM stack for the unprivileged `greeter` display-manager session (no keyring init).
pub const GREETD_GREETER_PAM_TEMPLATE: &str = "\
#%PAM-1.0
# NiriDesk · Isolated PAM stack for the unprivileged `greeter` display-manager session.
# Install target: /etc/pam.d/greetd-greeter

auth       required     pam_securetty.so
auth       requisite    pam_nologin.so
auth       include      system-local-login
account    include      system-local-login
session    include      system-local-login
";

const LOGIN_COLLECTION_PATH: &str = "/org/freedesktop/secrets/collection/login";
const MAX_PAM_FILE_BYTES: usize = 64 * 1024;

/// Accurate 6-state GNOME Keyring / Secret Service unlock status.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyringUnlockState {
    /// Neither `gnome-keyring-daemon` nor `pam_gnome_keyring.so` is installed, and no Secret Service owns the bus name.
    NotInstalled,
    /// Keyring components are installed, but `org.freedesktop.secrets` has no active D-Bus owner.
    ServiceInactive,
    /// Secret Service is active, but no Login Collection exists on D-Bus (nor `login.keyring` on disk).
    LoginCollectionMissing,
    /// Login Collection exists, but its `Locked` property is `true` (browsers/apps will prompt for a password).
    Locked,
    /// Login Collection exists and its `Locked` property is `false` (ready without password prompts).
    Unlocked,
    /// D-Bus session bus or Secret Service properties could not be queried reliably.
    #[default]
    Indeterminate,
}

impl KeyringUnlockState {
    /// Short localized status label (pure single-language `zh_CN` / `en_US`).
    pub fn short_label(self, is_zh: bool) -> &'static str {
        match (self, is_zh) {
            (Self::NotInstalled, true) => "未安装",
            (Self::NotInstalled, false) => "not installed",
            (Self::ServiceInactive, true) => "服务未运行",
            (Self::ServiceInactive, false) => "service inactive",
            (Self::LoginCollectionMissing, true) => "未创建登录密钥环",
            (Self::LoginCollectionMissing, false) => "login collection missing",
            (Self::Locked, true) => "已锁定",
            (Self::Locked, false) => "locked",
            (Self::Unlocked, true) => "已解锁",
            (Self::Unlocked, false) => "unlocked",
            (Self::Indeterminate, true) => "无法判定",
            (Self::Indeterminate, false) => "indeterminate",
        }
    }
}

/// Read-only inspection of host PAM stacks relevant to login keyring auto-unlock and password sync.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyringPamStatus {
    pub pam_module_installed: bool,
    pub greetd_pam_present: bool,
    pub greetd_auth_configured: bool,
    pub greetd_session_configured: bool,
    pub greeter_pam_isolated: bool,
    pub passwd_pam_present: bool,
    pub passwd_sync_configured: bool,
}

impl KeyringPamStatus {
    /// Returns `true` when `/etc/pam.d/greetd` exists and hooks `pam_gnome_keyring.so` for both
    /// `auth` and `session ... auto_start`.
    pub fn greetd_autounlock_ready(&self) -> bool {
        self.pam_module_installed
            && self.greetd_pam_present
            && self.greetd_auth_configured
            && self.greetd_session_configured
    }

    /// Returns `true` when `pam_gnome_keyring.so` is installed and at least one managed PAM
    /// integration (`/etc/pam.d/greetd`, `/etc/pam.d/greetd-greeter`, `/etc/pam.d/passwd`) can
    /// be safely upgraded without overwriting user rules.
    pub fn can_apply_pam_remediation(&self) -> bool {
        if !self.pam_module_installed {
            return false;
        }
        let greetd_needs = self.greetd_pam_present
            && (!self.greetd_auth_configured
                || !self.greetd_session_configured
                || !self.greeter_pam_isolated);
        let passwd_needs = self.passwd_pam_present && !self.passwd_sync_configured;
        greetd_needs || passwd_needs
    }
}

/// Complete read-only audit report for Session Secret Keyring unlock health and PAM auto-unlock.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyringAuditReport {
    pub state: KeyringUnlockState,
    pub daemon_installed: bool,
    pub service_has_owner: bool,
    pub login_collection_path: Option<String>,
    pub login_keyring_file_exists: bool,
    pub pam: KeyringPamStatus,
}

/// Transactional outcome returned after applying PAM keyring auto-unlock remediation via Polkit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyringPamApplyOutcome {
    pub updated_files: Vec<String>,
    pub backup_paths: Vec<PathBuf>,
    pub already_configured: bool,
}

/// Pure classifier translating probed installation, D-Bus, and collection signals into the
/// canonical 6-state [`KeyringUnlockState`].
pub fn classify_keyring_state(
    daemon_installed: bool,
    pam_module_installed: bool,
    dbus_connected: bool,
    service_has_owner: Option<bool>,
    collection_resolved: Option<Option<&str>>,
    collection_locked: Option<bool>,
) -> KeyringUnlockState {
    if !dbus_connected {
        return if !daemon_installed && !pam_module_installed {
            KeyringUnlockState::NotInstalled
        } else {
            KeyringUnlockState::Indeterminate
        };
    }

    match service_has_owner {
        Some(false) => {
            if !daemon_installed && !pam_module_installed {
                KeyringUnlockState::NotInstalled
            } else {
                KeyringUnlockState::ServiceInactive
            }
        }
        None => KeyringUnlockState::Indeterminate,
        Some(true) => match collection_resolved {
            None => KeyringUnlockState::Indeterminate,
            Some(None) => KeyringUnlockState::LoginCollectionMissing,
            Some(Some(_)) => match collection_locked {
                Some(true) => KeyringUnlockState::Locked,
                Some(false) => KeyringUnlockState::Unlocked,
                None => KeyringUnlockState::Indeterminate,
            },
        },
    }
}

/// Check whether `pam_text` contains an uncommented rule of `rule_type` (`auth`, `session`,
/// `password`) referencing `pam_gnome_keyring.so` (and optionally `auto_start`).
pub fn pam_text_has_keyring_rule(
    pam_text: &str,
    rule_type: &str,
    require_auto_start: bool,
) -> bool {
    for raw in pam_text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 3 {
            continue;
        }
        let kind = tokens[0].trim_start_matches('-');
        if kind != rule_type {
            continue;
        }
        let has_module = tokens[1..].iter().any(|tok| {
            *tok == "pam_gnome_keyring.so" || tok.ends_with("/pam_gnome_keyring.so")
        });
        if !has_module {
            continue;
        }
        if !require_auto_start || tokens[1..].contains(&"auto_start") {
            return true;
        }
    }
    false
}

/// Preserve every existing line in `/etc/pam.d/greetd`, inserting only missing
/// `pam_gnome_keyring.so` `auth` and `session ... auto_start` lines immediately after
/// `system-local-login` (or after the final rule of that type). Strictly idempotent.
pub fn render_greetd_pam_with_keyring(existing: &str) -> Result<String, SystemOpsError> {
    if existing.contains('\0') {
        return Err(SystemOpsError::Validation(
            "PAM config contains NUL bytes".to_string(),
        ));
    }
    if existing.len() > MAX_PAM_FILE_BYTES {
        return Err(SystemOpsError::Validation(
            "PAM config exceeds 64 KiB safety limit".to_string(),
        ));
    }

    let mut need_auth = !pam_text_has_keyring_rule(existing, "auth", false);
    let mut need_session = !pam_text_has_keyring_rule(existing, "session", true);
    if !need_auth && !need_session {
        return Ok(existing.to_string());
    }

    let lines: Vec<&str> = existing.lines().collect();
    let mut last_auth: Option<usize> = None;
    let mut anchor_auth: Option<usize> = None;
    let mut last_session: Option<usize> = None;
    let mut anchor_session: Option<usize> = None;

    for (idx, raw) in lines.iter().enumerate() {
        let clean = raw.split('#').next().unwrap_or("").trim();
        let mut parts = clean.split_whitespace();
        let Some(first) = parts.next() else {
            continue;
        };
        if parts.next().is_none() {
            continue;
        }
        let kind = first.trim_start_matches('-');
        if kind == "auth" {
            last_auth = Some(idx);
            if clean.contains("system-local-login") {
                anchor_auth = Some(idx);
            }
        } else if kind == "session" {
            last_session = Some(idx);
            if clean.contains("system-local-login") {
                anchor_session = Some(idx);
            }
        }
    }

    let ins_auth = anchor_auth.or(last_auth);
    let ins_session = anchor_session.or(last_session);

    let mut out = String::with_capacity(existing.len() + 128);
    for (idx, raw) in lines.iter().enumerate() {
        out.push_str(raw);
        out.push('\n');
        if need_auth && ins_auth == Some(idx) {
            out.push_str("auth       optional     pam_gnome_keyring.so\n");
            need_auth = false;
        }
        if need_session && ins_session == Some(idx) {
            out.push_str("session    optional     pam_gnome_keyring.so auto_start\n");
            need_session = false;
        }
    }
    if need_auth {
        out.push_str("auth       optional     pam_gnome_keyring.so\n");
    }
    if need_session {
        out.push_str("session    optional     pam_gnome_keyring.so auto_start\n");
    }

    Ok(out)
}

/// Preserve every existing line in `/etc/pam.d/passwd`, inserting
/// `password\toptional\tpam_gnome_keyring.so` after `system-auth` (or the final `password` line)
/// when missing. Strictly idempotent.
pub fn render_passwd_pam_with_keyring(existing: &str) -> Result<String, SystemOpsError> {
    if existing.contains('\0') {
        return Err(SystemOpsError::Validation(
            "PAM config contains NUL bytes".to_string(),
        ));
    }
    if existing.len() > MAX_PAM_FILE_BYTES {
        return Err(SystemOpsError::Validation(
            "PAM config exceeds 64 KiB safety limit".to_string(),
        ));
    }
    if pam_text_has_keyring_rule(existing, "password", false) {
        return Ok(existing.to_string());
    }

    let lines: Vec<&str> = existing.lines().collect();
    let mut last_pw: Option<usize> = None;
    let mut anchor_pw: Option<usize> = None;

    for (idx, raw) in lines.iter().enumerate() {
        let clean = raw.split('#').next().unwrap_or("").trim();
        let mut parts = clean.split_whitespace();
        let Some(first) = parts.next() else {
            continue;
        };
        if parts.next().is_none() {
            continue;
        }
        if first.trim_start_matches('-') == "password" {
            last_pw = Some(idx);
            if clean.contains("system-auth") {
                anchor_pw = Some(idx);
            }
        }
    }

    let ins_pw = anchor_pw.or(last_pw);
    let mut out = String::with_capacity(existing.len() + 64);
    let mut inserted = false;
    for (idx, raw) in lines.iter().enumerate() {
        out.push_str(raw);
        out.push('\n');
        if !inserted && ins_pw == Some(idx) {
            out.push_str("password\toptional\tpam_gnome_keyring.so\n");
            inserted = true;
        }
    }
    if !inserted {
        out.push_str("password\toptional\tpam_gnome_keyring.so\n");
    }

    Ok(out)
}

/// Inspect PAM directory and module file at arbitrary roots (enables isolated temp-dir unit tests).
pub fn inspect_keyring_pam_status_in(pam_dir: &Path, pam_module_path: &Path) -> KeyringPamStatus {
    let pam_module_installed = pam_module_path.is_file();
    let greetd_path = pam_dir.join("greetd");
    let greeter_path = pam_dir.join("greetd-greeter");
    let passwd_path = pam_dir.join("passwd");

    let greetd_text =
        crate::fs_safe::read_string_bounded_strict(&greetd_path, 256 * 1024, false).ok();
    let passwd_text =
        crate::fs_safe::read_string_bounded_strict(&passwd_path, 256 * 1024, false).ok();

    KeyringPamStatus {
        pam_module_installed,
        greetd_pam_present: greetd_path.is_file(),
        greetd_auth_configured: greetd_text
            .as_deref()
            .is_some_and(|t| pam_text_has_keyring_rule(t, "auth", false)),
        greetd_session_configured: greetd_text
            .as_deref()
            .is_some_and(|t| pam_text_has_keyring_rule(t, "session", true)),
        greeter_pam_isolated: greeter_path.is_file(),
        passwd_pam_present: passwd_path.is_file(),
        passwd_sync_configured: passwd_text
            .as_deref()
            .is_some_and(|t| pam_text_has_keyring_rule(t, "password", false)),
    }
}

/// Resolve `$XDG_DATA_HOME/keyrings/login.keyring` (defaulting to `$HOME/.local/share/keyrings/login.keyring`).
pub fn default_login_keyring_file_path() -> Option<PathBuf> {
    if let Some(data_home) = env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(data_home).join("keyrings/login.keyring"));
    }
    env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|home| PathBuf::from(home).join(".local/share/keyrings/login.keyring"))
}

/// Probe host GNOME Keyring / Secret Service 6-state unlock status and PAM configuration.
///
/// Purely read-only: never invokes `pkexec`, never unlocks or mutates user keyrings, and
/// gracefully returns [`KeyringUnlockState::NotInstalled`] or [`KeyringUnlockState::Indeterminate`]
/// in headless/minimal environments.
pub async fn probe_keyring_audit() -> KeyringAuditReport {
    let daemon_installed =
        command_in_path("gnome-keyring-daemon") || Path::new("/usr/bin/gnome-keyring-daemon").is_file();
    let pam = inspect_keyring_pam_status_in(
        Path::new("/etc/pam.d"),
        Path::new(PAM_GNOME_KEYRING_MODULE_PATH),
    );
    let login_keyring_file_exists =
        default_login_keyring_file_path().is_some_and(|p| p.is_file());

    let Ok(conn) = Connection::session().await else {
        let state = classify_keyring_state(
            daemon_installed,
            pam.pam_module_installed,
            false,
            None,
            None,
            None,
        );
        return KeyringAuditReport {
            state,
            daemon_installed,
            service_has_owner: false,
            login_collection_path: None,
            login_keyring_file_exists,
            pam,
        };
    };

    let service_has_owner = if let Ok(dbus) = zbus::fdo::DBusProxy::new(&conn).await
        && let Ok(name) = zbus::names::BusName::try_from("org.freedesktop.secrets")
    {
        dbus.name_has_owner(name).await.ok()
    } else {
        None
    };

    if service_has_owner != Some(true) {
        let state = classify_keyring_state(
            daemon_installed,
            pam.pam_module_installed,
            true,
            service_has_owner,
            None,
            None,
        );
        return KeyringAuditReport {
            state,
            daemon_installed,
            service_has_owner: false,
            login_collection_path: None,
            login_keyring_file_exists,
            pam,
        };
    }

    // Query `org.freedesktop.Secret.Service` for the Login collection (or `default` alias).
    let (collection_resolved, login_collection_path) =
        match Proxy::new(
            &conn,
            "org.freedesktop.secrets",
            "/org/freedesktop/secrets",
            "org.freedesktop.Secret.Service",
        )
        .await
        {
            Ok(svc_proxy) => {
                let mut resolved: Option<Option<String>> = None;
                if let Ok(cols) = svc_proxy
                    .get_property::<Vec<OwnedObjectPath>>("Collections")
                    .await
                {
                    if cols
                        .iter()
                        .any(|p| p.as_str() == LOGIN_COLLECTION_PATH)
                    {
                        resolved = Some(Some(LOGIN_COLLECTION_PATH.to_string()));
                    } else {
                        // Fall back to `ReadAlias("default")` for non-standard default collection names.
                        match svc_proxy
                            .call::<_, _, OwnedObjectPath>("ReadAlias", &("default",))
                            .await
                        {
                            Ok(alias_path) if alias_path.as_str() != "/" => {
                                resolved = Some(Some(alias_path.as_str().to_string()));
                            }
                            Ok(_) => {
                                resolved = Some(None);
                            }
                            Err(_) => {
                                resolved = Some(None);
                            }
                        }
                    }
                }
                let path_clone = resolved.as_ref().and_then(|inner| inner.clone());
                (resolved, path_clone)
            }
            Err(_) => (None, None),
        };

    let collection_locked = if let Some(ref col_path) = login_collection_path {
        if let Ok(col_proxy) = Proxy::new(
            &conn,
            "org.freedesktop.secrets",
            col_path.as_str(),
            "org.freedesktop.Secret.Collection",
        )
        .await
        {
            col_proxy.get_property::<bool>("Locked").await.ok()
        } else {
            None
        }
    } else {
        None
    };

    let state = classify_keyring_state(
        daemon_installed,
        pam.pam_module_installed,
        true,
        Some(true),
        collection_resolved
            .as_ref()
            .map(|opt| opt.as_deref()),
        collection_locked,
    );

    KeyringAuditReport {
        state,
        daemon_installed,
        service_has_owner: true,
        login_collection_path,
        login_keyring_file_exists,
        pam,
    }
}

fn reject_symlink_path(path: &Path) -> Result<(), SystemOpsError> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to overwrite symlinked PAM file: {}",
            path.display()
        )));
    }
    Ok(())
}

/// Configure GNOME Keyring PAM login auto-unlock (`/etc/pam.d/greetd`), isolated greeter stack
/// (`/etc/pam.d/greetd-greeter`), and password sync (`/etc/pam.d/passwd`) in a single Polkit
/// transaction with automatic backup under `$XDG_STATE_HOME/niridesk/config-backups/`.
///
/// Strictly independent of Polkit agent/service remediation and never modifies
/// `~/.local/share/keyrings/login.keyring`.
pub async fn configure_greetd_keyring_pam_via_polkit() -> Result<KeyringPamApplyOutcome, SystemOpsError>
{
    let pam_module = Path::new(PAM_GNOME_KEYRING_MODULE_PATH);
    if !pam_module.is_file() {
        return Err(SystemOpsError::Validation(format!(
            "GNOME Keyring PAM module not found at {PAM_GNOME_KEYRING_MODULE_PATH}"
        )));
    }

    let pam_dir = Path::new("/etc/pam.d");
    let greetd_path = pam_dir.join("greetd");
    let greeter_path = pam_dir.join("greetd-greeter");
    let passwd_path = pam_dir.join("passwd");

    reject_symlink_path(&greetd_path)?;
    reject_symlink_path(&greeter_path)?;
    reject_symlink_path(&passwd_path)?;

    let backups_root = state_root_dir().join("config-backups");
    let mut staged_ops: Vec<(super::config_manager::StagedPolkitFile, String)> = Vec::new();
    let mut backup_paths: Vec<PathBuf> = Vec::new();
    let mut updated_files: Vec<String> = Vec::new();

    if greetd_path.is_file() {
        let orig = crate::fs_safe::read_string_bounded_strict(&greetd_path, 256 * 1024, true)?;
        let patched = render_greetd_pam_with_keyring(&orig)?;
        if patched != orig {
            let bak = create_config_backup_bytes(&backups_root, "pam-greetd", orig.as_bytes())?;
            backup_paths.push(bak.backup_path);
            let staged = write_staged_polkit_file(patched.as_bytes())?;
            staged_ops.push((staged, "/etc/pam.d/greetd".to_string()));
            updated_files.push("/etc/pam.d/greetd".to_string());
        }
        if !greeter_path.exists() {
            let staged = write_staged_polkit_file(GREETD_GREETER_PAM_TEMPLATE.as_bytes())?;
            staged_ops.push((staged, "/etc/pam.d/greetd-greeter".to_string()));
            updated_files.push("/etc/pam.d/greetd-greeter".to_string());
        }
    }

    if passwd_path.is_file() {
        let orig = crate::fs_safe::read_string_bounded_strict(&passwd_path, 256 * 1024, true)?;
        let patched = render_passwd_pam_with_keyring(&orig)?;
        if patched != orig {
            let bak = create_config_backup_bytes(&backups_root, "pam-passwd", orig.as_bytes())?;
            backup_paths.push(bak.backup_path);
            let staged = write_staged_polkit_file(patched.as_bytes())?;
            staged_ops.push((staged, "/etc/pam.d/passwd".to_string()));
            updated_files.push("/etc/pam.d/passwd".to_string());
        }
    }

    if staged_ops.is_empty() {
        return Ok(KeyringPamApplyOutcome {
            updated_files,
            backup_paths,
            already_configured: true,
        });
    }

    // Single Polkit elevation: install every staged PAM file atomically (`.tmp` -> `mv -f`).
    let mut args = vec![
        "/usr/bin/sh".to_string(),
        "-eu".to_string(),
        "-c".to_string(),
        r#"while [ "$#" -ge 2 ]; do
  src="$1"; dst="$2"; shift 2
  tmp="${dst}.niridesk-tmp.$$"
  install -m 0644 -o root -g root -- "$src" "$tmp"
  mv -f -- "$tmp" "$dst"
done"#
            .to_string(),
        "_".to_string(),
    ];
    for (staged, dst) in &staged_ops {
        args.push(staged.file_path.to_string_lossy().into_owned());
        args.push(dst.clone());
    }

    run_pkexec_args(&args).await?;

    Ok(KeyringPamApplyOutcome {
        updated_files,
        backup_paths,
        already_configured: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_pam_dir(tag: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "niridesk-keyring-audit-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn classifies_all_six_keyring_states_accurately() {
        assert_eq!(
            classify_keyring_state(false, false, false, None, None, None),
            KeyringUnlockState::NotInstalled
        );
        assert_eq!(
            classify_keyring_state(false, false, true, Some(false), None, None),
            KeyringUnlockState::NotInstalled
        );
        assert_eq!(
            classify_keyring_state(true, true, true, Some(false), None, None),
            KeyringUnlockState::ServiceInactive
        );
        assert_eq!(
            classify_keyring_state(true, true, true, Some(true), Some(None), None),
            KeyringUnlockState::LoginCollectionMissing
        );
        assert_eq!(
            classify_keyring_state(
                true,
                true,
                true,
                Some(true),
                Some(Some(LOGIN_COLLECTION_PATH)),
                Some(true)
            ),
            KeyringUnlockState::Locked
        );
        assert_eq!(
            classify_keyring_state(
                true,
                true,
                true,
                Some(true),
                Some(Some(LOGIN_COLLECTION_PATH)),
                Some(false)
            ),
            KeyringUnlockState::Unlocked
        );
        assert_eq!(
            classify_keyring_state(true, true, false, None, None, None),
            KeyringUnlockState::Indeterminate
        );
        assert_eq!(
            classify_keyring_state(true, true, true, Some(true), None, None),
            KeyringUnlockState::Indeterminate
        );
        assert_eq!(
            classify_keyring_state(
                true,
                true,
                true,
                Some(true),
                Some(Some(LOGIN_COLLECTION_PATH)),
                None
            ),
            KeyringUnlockState::Indeterminate
        );
    }

    #[test]
    fn pam_rule_parser_ignores_comments_and_handles_optional_dash_prefix() {
        let commented = "\
# auth optional pam_gnome_keyring.so
# session optional pam_gnome_keyring.so auto_start
auth include system-local-login
session optional pam_gnome_keyring.so
";
        assert!(!pam_text_has_keyring_rule(commented, "auth", false));
        assert!(pam_text_has_keyring_rule(commented, "session", false));
        assert!(!pam_text_has_keyring_rule(commented, "session", true));

        let dashed = "\
-auth optional /usr/lib/security/pam_gnome_keyring.so
-session optional pam_gnome_keyring.so auto_start
-password optional pam_gnome_keyring.so
";
        assert!(pam_text_has_keyring_rule(dashed, "auth", false));
        assert!(pam_text_has_keyring_rule(dashed, "session", true));
        assert!(pam_text_has_keyring_rule(dashed, "password", false));
    }

    #[test]
    fn greetd_and_passwd_pam_patchers_preserve_custom_rules_and_are_idempotent() {
        let custom_greetd = "\
#%PAM-1.0
auth       required     pam_securetty.so
auth       sufficient   pam_u2f.so cue
auth       include      system-local-login
account    include      system-local-login
session    include      system-local-login
";
        let once = render_greetd_pam_with_keyring(custom_greetd).unwrap();
        let twice = render_greetd_pam_with_keyring(&once).unwrap();
        assert_eq!(once, twice, "greetd patcher must be strictly idempotent");
        assert!(once.contains("pam_u2f.so cue"));
        assert!(pam_text_has_keyring_rule(&once, "auth", false));
        assert!(pam_text_has_keyring_rule(&once, "session", true));
        // Ensure auth keyring line lands after `system-local-login`
        let auth_sys_pos = once.find("auth       include      system-local-login").unwrap();
        let auth_kr_pos = once.find("auth       optional     pam_gnome_keyring.so").unwrap();
        assert!(auth_kr_pos > auth_sys_pos);

        let custom_passwd = "\
#%PAM-1.0
auth\t\tinclude\t\tsystem-auth
account\t\tinclude\t\tsystem-auth
password\tinclude\t\tsystem-auth
";
        let pw_once = render_passwd_pam_with_keyring(custom_passwd).unwrap();
        let pw_twice = render_passwd_pam_with_keyring(&pw_once).unwrap();
        assert_eq!(pw_once, pw_twice, "passwd patcher must be strictly idempotent");
        assert!(pam_text_has_keyring_rule(&pw_once, "password", false));
    }

    #[test]
    fn inspects_temp_pam_dir_with_and_without_module_and_greeter_isolation() {
        let dir = temp_pam_dir("inspect");
        let pam_dir = dir.join("pam.d");
        let mod_path = dir.join("pam_gnome_keyring.so");
        fs::create_dir_all(&pam_dir).unwrap();
        fs::write(
            pam_dir.join("greetd"),
            "auth include system-local-login\nsession include system-local-login\n",
        )
        .unwrap();
        fs::write(pam_dir.join("passwd"), "password include system-auth\n").unwrap();

        // Missing module -> cannot remediate, degrades cleanly.
        let no_mod = inspect_keyring_pam_status_in(&pam_dir, &mod_path);
        assert!(!no_mod.pam_module_installed);
        assert!(!no_mod.can_apply_pam_remediation());

        // Present module -> detects missing greetd/passwd rules & greeter isolation.
        fs::write(&mod_path, b"elf").unwrap();
        let missing = inspect_keyring_pam_status_in(&pam_dir, &mod_path);
        assert!(missing.pam_module_installed);
        assert!(missing.greetd_pam_present);
        assert!(!missing.greetd_autounlock_ready());
        assert!(!missing.greeter_pam_isolated);
        assert!(missing.can_apply_pam_remediation());

        // After applying rendered patches + greeter isolation -> fully ready.
        let g = render_greetd_pam_with_keyring(&fs::read_to_string(pam_dir.join("greetd")).unwrap())
            .unwrap();
        let p = render_passwd_pam_with_keyring(&fs::read_to_string(pam_dir.join("passwd")).unwrap())
            .unwrap();
        fs::write(pam_dir.join("greetd"), g).unwrap();
        fs::write(pam_dir.join("passwd"), p).unwrap();
        fs::write(pam_dir.join("greetd-greeter"), GREETD_GREETER_PAM_TEMPLATE).unwrap();

        let ready = inspect_keyring_pam_status_in(&pam_dir, &mod_path);
        assert!(ready.greetd_autounlock_ready());
        assert!(ready.greeter_pam_isolated);
        assert!(ready.passwd_sync_configured);
        assert!(!ready.can_apply_pam_remediation());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_nul_bytes_and_oversized_pam_inputs() {
        assert!(render_greetd_pam_with_keyring("auth\0bad").is_err());
        assert!(render_passwd_pam_with_keyring(&"a".repeat(MAX_PAM_FILE_BYTES + 1)).is_err());
    }
}
