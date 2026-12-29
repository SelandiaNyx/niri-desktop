//! Keyring audit. Reuse the local, UID-pinned session-bus probe with a
//! two-second deadline. Inspect only a lock bit and local file metadata.
//! No secret values, secret transfer sessions or privileged file writes.

use super::pam_rules::{default_login_keyring_file_path, inspect_keyring_pam_status};
use super::types::{KeyringAuditReport, KeyringPamStatus, classify_keyring_state};
use crate::passkey::hw_probe::{LOGIN_COLLECTION_PATH, LoginCollection, probe_login_collection};
use crate::system_ops::command_in_path;

pub async fn probe_keyring_audit() -> KeyringAuditReport {
    let files = tokio::task::spawn_blocking(|| {
        let daemon_installed = command_in_path("gnome-keyring-daemon")
            || std::path::Path::new("/usr/bin/gnome-keyring-daemon").is_file();
        let pam = inspect_keyring_pam_status();
        let exists = default_login_keyring_file_path()
            .is_some_and(|p| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file()));
        (daemon_installed, pam, exists)
    });
    let (files, login) = tokio::join!(files, probe_login_collection());
    let Ok((daemon, pam, exists)) = files else {
        return KeyringAuditReport::default();
    };
    report(daemon, pam, exists, login)
}

pub(super) fn report(
    daemon_installed: bool,
    pam: KeyringPamStatus,
    login_keyring_file_exists: bool,
    login: Result<LoginCollection, ()>,
) -> KeyringAuditReport {
    let (owner, collection, locked) = match login {
        Err(()) => (None, None, None),
        Ok(LoginCollection::Stopped) => (Some(false), None, None),
        // An on-disk file with no advertised collection is ambiguous.
        // Do not infer that the user needs to create a replacement.
        Ok(LoginCollection::Missing) if login_keyring_file_exists => (Some(true), None, None),
        Ok(LoginCollection::Missing) => (Some(true), Some(None), None),
        Ok(LoginCollection::Present { locked }) => {
            (Some(true), Some(Some(LOGIN_COLLECTION_PATH)), Some(locked))
        }
    };
    KeyringAuditReport {
        state: classify_keyring_state(
            daemon_installed,
            pam.pam_module_installed,
            login.is_ok(),
            owner,
            collection,
            locked,
        ),
        daemon_installed,
        service_has_owner: owner == Some(true),
        login_collection_path: collection.flatten().map(str::to_owned),
        login_keyring_file_exists,
        pam,
    }
}
