//! FreeDesktop `.desktop` session discovery (`/usr/share/wayland-sessions` & `/usr/share/xsessions`),
//! spec-compliant `Exec=` command parser, and login account enumeration across `/etc/passwd`,
//! `/etc/login.defs`, and bounded NSS (`getent passwd`).
//!
//! Submodules:
//! - [`desktop_sessions`]: [`SessionKind`], [`DesktopSession`], [`SessionParseError`], `.desktop`
//!   `Exec=` parser, directory scanner, and default-session resolver.
//! - [`login_users`]: [`LoginUser`], `/etc/login.defs` UID range parser, `/etc/passwd` + bounded
//!   `getent passwd` account enumeration.

mod desktop_sessions;
mod login_users;
#[cfg(test)]
mod tests;

pub use desktop_sessions::{
    DesktopSession, SessionKind, SessionParseError, WAYLAND_SESSIONS_DIR, X11_SESSIONS_DIR,
    default_session_index, discover_sessions, discover_sessions_in_dirs, executable_exists,
    parse_desktop_exec, parse_desktop_file_str, resolve_sessions_with_override,
};
#[cfg(test)]
use login_users::enumerate_nss_passwd_bounded;
pub use login_users::{
    DEFAULT_GREETER_USER, LoginUser, discover_login_users, parse_login_defs_uid_range,
    parse_login_users_from_passwd, parse_login_users_with_uid_range,
};
