//! Six-state login-collection model independent of local PAM rules.
//! Lock state describes only the sampled collection. It cannot predict
//! future requests for a password or which login stack the host runs.

use serde::{Deserialize, Serialize};

use crate::passkey::hw_probe::LOGIN_COLLECTION_PATH;
use crate::system_ops::PamRuleState;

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
    /// Login Collection exists, but its `Locked` property is `true`.
    Locked,
    /// Login Collection exists and its `Locked` property is `false`.
    Unlocked,
    /// D-Bus session bus or Secret Service properties could not be queried reliably.
    #[default]
    Indeterminate,
}

impl KeyringUnlockState {
    /// Short localized status label (pure single-language `zh_CN` / `en_US`).
    pub fn short_label(self, is_zh: bool) -> &'static str {
        match (self, is_zh) {
            (Self::NotInstalled, true) => "未检测到组件",
            (Self::NotInstalled, false) => "components not detected",
            (Self::ServiceInactive, true) => "服务未运行",
            (Self::ServiceInactive, false) => "service inactive",
            (Self::LoginCollectionMissing, true) => "未找到登录密钥环",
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

/// Evidence in the three named local files. Older boolean snapshots
/// default to unknown instead of granting a positive policy verdict.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeyringPamStatus {
    pub pam_module_installed: bool,
    pub login_auth: PamRuleState,
    pub login_session: PamRuleState,
    pub greeter_auth: PamRuleState,
    pub greeter_session: PamRuleState,
    pub password: PamRuleState,
}

/// Complete read-only audit report for Session Secret Keyring unlock health and local PAM evidence.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyringAuditReport {
    pub state: KeyringUnlockState,
    pub daemon_installed: bool,
    pub service_has_owner: bool,
    pub login_collection_path: Option<String>,
    pub login_keyring_file_exists: bool,
    pub pam: KeyringPamStatus,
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
        return KeyringUnlockState::Indeterminate;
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
            Some(None) if collection_locked.is_none() => KeyringUnlockState::LoginCollectionMissing,
            Some(None) => KeyringUnlockState::Indeterminate,
            Some(Some(LOGIN_COLLECTION_PATH)) => match collection_locked {
                Some(true) => KeyringUnlockState::Locked,
                Some(false) => KeyringUnlockState::Unlocked,
                None => KeyringUnlockState::Indeterminate,
            },
            Some(Some(_)) => KeyringUnlockState::Indeterminate,
        },
    }
}
