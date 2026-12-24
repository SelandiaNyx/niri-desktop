//! Canonical 6-state GNOME Keyring unlock models, PAM status structs, and state classifier.
//!
//! - **Owns**: [`PAM_GNOME_KEYRING_MODULE_PATH`], [`GREETD_GREETER_PAM_TEMPLATE`],
//!   [`KeyringUnlockState`], [`KeyringPamStatus`], [`KeyringAuditReport`],
//!   [`KeyringPamApplyOutcome`], and [`classify_keyring_state`].
//! - **Does NOT own**: PAM text parsing/rendering (`pam_rules.rs`) or D-Bus/Polkit I/O
//!   (`probe_and_apply.rs`).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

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

pub(super) const LOGIN_COLLECTION_PATH: &str = "/org/freedesktop/secrets/collection/login";
pub(super) const MAX_PAM_FILE_BYTES: usize = 64 * 1024;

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
