//! Passive Secret Service login-collection and local PAM diagnostics.
//! The login collection is distinct from the mutable default alias.
//! Never start a provider, unlock secrets or rewrite authentication files.

mod pam_rules;
mod probe;
#[cfg(test)]
mod tests;
mod types;

pub use pam_rules::default_login_keyring_file_path;
pub use probe::probe_keyring_audit;
pub use types::{KeyringAuditReport, KeyringPamStatus, KeyringUnlockState, classify_keyring_state};
