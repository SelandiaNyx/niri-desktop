//! Local keyring rules at three fixed service names. Read-only evidence.
//! An included stack, custom greeter service or passwordless login can
//! affect the result. Never infer password sync or greeter isolation.

use std::path::PathBuf;

use super::super::pam_audit::{Policy, Rule, Service};
use super::types::KeyringPamStatus;

pub(super) fn inspect_keyring_pam_status() -> KeyringPamStatus {
    let policy = Policy::system();
    let login = policy.read(Service::Greetd);
    let greeter = policy.read(Service::Greeter);
    KeyringPamStatus {
        pam_module_installed: Rule::LoginKeyring.module_present(),
        login_auth: login.evidence(Rule::LoginKeyring),
        login_session: login.evidence(Rule::SessionKeyring),
        greeter_auth: greeter.evidence(Rule::LoginKeyring),
        greeter_session: greeter.evidence(Rule::SessionKeyring),
        password: policy.read(Service::Passwd).evidence(Rule::PasswordKeyring),
    }
}

/// Resolve `$XDG_DATA_HOME/keyrings/login.keyring` strictly via `fs_safe::resolve_xdg_dir_strict`.
pub fn default_login_keyring_file_path() -> Option<PathBuf> {
    crate::fs_safe::resolve_xdg_dir_strict("XDG_DATA_HOME", ".local/share")
        .ok()
        .map(|d| d.join("keyrings/login.keyring"))
}
