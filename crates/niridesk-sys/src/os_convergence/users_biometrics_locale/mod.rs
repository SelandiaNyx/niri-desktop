//! Pure-`libc` multi-user & group governance, `fprintd` biometric PAM integration, and
//! lossless `/etc/locale.conf` + `/etc/vconsole.conf` management.
//!
//! - **What this module owns**:
//!   - `users_groups`: [`list_regular_users_and_groups`] via mutex-guarded
//!     `libc::{setpwent,getpwent,endpwent}` + `getgrouplist` + `getgrgid_r` (zero `id`/`getent`
//!     subprocess spawns), plus `wheel` last-admin lockout guard & Polkit `usermod`/`gpasswd`
//!     membership toggling.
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
    MANAGED_DESKTOP_GROUPS, ManagedUserAccount, build_group_membership_polkit_args,
    list_regular_users_and_groups, set_user_group_membership_via_polkit,
};
