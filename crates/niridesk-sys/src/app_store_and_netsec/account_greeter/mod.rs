//! Active Desktop User Account, Login Shell (`chsh`), and `greetd` Greeter Wallpaper
//! Governance (`niridesk-sys`).
//!
//! - **What this module owns**: Thin facade joining:
//!   1. `passwd_probe`: `UserAccountInfo`, `/etc/shells` & `/etc/passwd` parsers, thread-safe
//!      `libc::getpwuid_r` / `getgrouplist` / `getgrgid_r` group resolution, and read-only
//!      `probe_user_account_info` (`greetd` config & backdrop sync status).
//!   2. `login_shell`: Strict POSIX username & login-shell path validation
//!      (`validate_posix_username`, `build_chsh_args_with_shells`) and
//!      `set_user_login_shell_via_polkit`.
//!   3. `greeter_wallpaper`: Greeter backdrop image validation (extension, non-symlink, size,
//!      magic bytes), `install -Dm0644` arg builder, and TOCTOU-safe staged Polkit sync to
//!      [`GREETER_BG_TARGET_PATH`].
//!   4. `tests`: Isolated unit tests for parsers, validation guards, `libc` probing, and Polkit
//!      pre-flight rejections.
//! - **Explicitly does NOT touch**: `/etc/shadow`, `/etc/sudoers`, `/etc/greetd/config.toml` edits,
//!   `wheel` last-admin lockout mutations (`os_convergence::users_biometrics_locale`), desktop
//!   wallpaper engine state, or package/firewall modules.
//! - **Safety & fault-isolation boundaries**:
//!   - Read-only probes NEVER spawn `pkexec` or `id`.
//!   - `login_review` binds a change to the caller and a trusted local
//!     snapshot. Only the installed account helper may run `chsh`.
//!   - Greeter wallpaper sync stages validated `O_NOFOLLOW` bytes into a private `0o600` file
//!     before invoking `pkexec install -Dm0644` so the unprivileged `greeter` user never reads
//!     `/home` and user-path swaps cannot trick root.

mod greeter_wallpaper;
mod login_review;
mod login_shell;
mod passwd_probe;
#[cfg(test)]
mod tests;

pub use greeter_wallpaper::{
    GREETER_BG_TARGET_PATH, build_greeter_wallpaper_install_args,
    sync_wallpaper_to_greeter_via_polkit, validate_greeter_wallpaper_source,
};
pub use login_review::{LoginShellError, LoginShellOverview, LoginShellReview, LoginShellUpdate};
pub use login_shell::{
    build_chsh_args_with_shells, set_user_login_shell_via_polkit, validate_posix_username,
};
pub use passwd_probe::{
    GREETD_CONFIG_PATH, UserAccountInfo, parse_etc_passwd_for_uid, parse_etc_shells,
    probe_login_shell, probe_user_account_info, probe_user_groups_libc,
};
