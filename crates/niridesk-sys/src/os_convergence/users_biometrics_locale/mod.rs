//! Local accounts and passive fingerprint policy. System language and
//! console settings now share the reviewed configuration editor.
//!
//! - **What this module owns**:
//!   - `users_groups`: Local account snapshots, guarded supplemental-group
//!     changes and verified session inverses via the dedicated helper.
//!   - `fprintd_pam`: Passive service and per-file PAM checks. No authentication changes.
//! - **Explicitly does NOT own**: Login greeter wallpaper/shell (`app_store_and_netsec`) or
//!   GNOME Keyring PAM inspection (`system_ops/keyring_audit/`).
//! - **Safety invariants**: Refuse changes to the last administrator and leave PAM files untouched.

mod fprintd_pam;
mod users_groups;

#[cfg(test)]
mod tests;

pub use fprintd_pam::{FprintdPosture, probe_fprintd_posture};
pub use users_groups::{
    AccountError, AccountsOverview, GroupError, GroupReview, GroupUpdate,
    MANAGED_DESKTOP_GROUPS, ManagedUserAccount, Membership,
};
