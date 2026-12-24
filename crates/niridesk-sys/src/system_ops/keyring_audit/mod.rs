//! GNOME Keyring (`org.freedesktop.secrets`) 6-state unlock diagnostics and idempotent
//! `greetd` / `passwd` PAM auto-unlock governance for `niridesk-sys`.
//!
//! - **Owns**: Thin facade coordinating [`types`], [`pam_rules`], and [`probe_and_apply`].
//! - **Explicitly does NOT own**:
//!   - Polkit service / agent remediation (kept strictly independent from Keyring remediation).
//!   - Creating, deleting, or resetting `~/.local/share/keyrings/login.keyring` (never touches
//!     user secret databases — only diagnoses and repairs the PAM unlock pipeline).
//! - **Fault-isolation & safety boundaries**:
//!   - Read-only probes run FS checks via `spawn_blocking` and bound D-Bus probes to `2 s`.
//!   - Privileged PAM installs re-verify `[ ! -L "$dst" ]` immediately before `mv -f` and install a
//!     cleanup trap removing temp files on error.

mod pam_rules;
mod probe_and_apply;
mod types;

#[cfg(test)]
mod tests;

pub use pam_rules::{
    default_login_keyring_file_path, inspect_keyring_pam_status_in, pam_text_has_keyring_rule,
    render_greetd_pam_with_keyring, render_passwd_pam_with_keyring,
};
pub use probe_and_apply::{configure_greetd_keyring_pam_via_polkit, probe_keyring_audit};
pub use types::{
    GREETD_GREETER_PAM_TEMPLATE, KeyringAuditReport, KeyringPamApplyOutcome, KeyringPamStatus,
    KeyringUnlockState, PAM_GNOME_KEYRING_MODULE_PATH, classify_keyring_state,
};
