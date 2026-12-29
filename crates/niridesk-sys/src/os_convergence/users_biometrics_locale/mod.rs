//! Local multi-user & group governance, `fprintd` biometric policy inspection, and
//! lossless `/etc/locale.conf` + `/etc/vconsole.conf` management.
//!
//! - **What this module owns**:
//!   - `users_groups`: Local account snapshots, guarded supplemental-group
//!     changes and verified session inverses via the dedicated helper.
//!   - `fprintd_pam`: Passive service and per-file PAM checks. No authentication changes.
//!   - `locale_vconsole`: Lossless `/etc/locale.conf` & `/etc/vconsole.conf` read/render/Polkit
//!     save.
//! - **Explicitly does NOT own**: Login greeter wallpaper/shell (`app_store_and_netsec`) or
//!   GNOME Keyring PAM inspection (`system_ops/keyring_audit/`).
//! - **Safety invariants**: Refuse changes to the last administrator and leave PAM files untouched.

mod fprintd_pam;
mod locale_vconsole;
mod users_groups;

#[cfg(test)]
mod tests;

pub use fprintd_pam::{FprintdPosture, probe_fprintd_posture};
pub use locale_vconsole::{
    SystemLocaleConsole, read_system_locale_vconsole, read_system_locale_vconsole_in,
    render_kv_conf_lossless, save_system_locale_vconsole_via_polkit,
};
pub use users_groups::{
    AccountError, AccountsOverview, GroupError, GroupReview, GroupUpdate,
    MANAGED_DESKTOP_GROUPS, ManagedUserAccount, Membership,
};
