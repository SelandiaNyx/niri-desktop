//! Local multi-user & group governance, `fprintd` biometric PAM integration, and
//! lossless `/etc/locale.conf` + `/etc/vconsole.conf` management.
//!
//! - **What this module owns**:
//!   - `users_groups`: Local account snapshots, guarded supplemental-group
//!     changes and verified session inverses via the dedicated helper.
//!   - `fprintd_pam`: `fprintd` enrollment probe (`zbus`) & idempotent `pam_fprintd.so` PAM drop-in
//!     patching.
//!   - `locale_vconsole`: Lossless `/etc/locale.conf` & `/etc/vconsole.conf` read/render/Polkit
//!     save.
//! - **Explicitly does NOT own**: Login greeter wallpaper/shell (`app_store_and_netsec`) or
//!   GNOME Keyring PAM auto-unlock (`system_ops/keyring_audit/`).
//! - **Safety invariants**: Hard-refuses removing the last `wheel` administrator; backs up every
//!   `/etc/pam.d/*`, `locale.conf`, and `vconsole.conf` before Polkit replacement.

mod fprintd_pam;
mod locale_vconsole;
mod users_groups;

#[cfg(test)]
mod tests;

pub use fprintd_pam::{
    FprintdPosture, configure_fprintd_pam_via_polkit, patch_pam_fprintd_text,
    probe_fprintd_posture,
};
pub use locale_vconsole::{
    SystemLocaleConsole, read_system_locale_vconsole, read_system_locale_vconsole_in,
    render_kv_conf_lossless, save_system_locale_vconsole_via_polkit,
};
pub use users_groups::{
    AccountError, AccountsOverview, GroupError, GroupReview, GroupUpdate,
    MANAGED_DESKTOP_GROUPS, ManagedUserAccount, Membership,
};
