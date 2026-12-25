//! FreeDesktop `.desktop` session discovery (`/usr/share/wayland-sessions` & `/usr/share/xsessions`),
//! spec-compliant `Exec=` command parser (quotes, escapes, field codes), and default selection.
//!
//! Zero-GTK module boundary: pure `std` + `thiserror` + `niridesk_sys::fs_safe`.
//!
//! Submodules:
//! - [`types`]: [`SessionKind`] and [`DesktopSession`] value types and helpers.
//! - [`exec_parser`]: [`SessionParseError`] and [`parse_desktop_exec`] command lexer.
//! - [`discovery`]: session directory constants, [`executable_exists`], `.desktop` parser, and
//!   bounded directory discovery.
//! - [`selection`]: [`resolve_sessions_with_override`] and [`default_session_index`] priority rules.
//!
//! - **Does NOT own**: Login account discovery (`login_users.rs`).

mod discovery;
mod exec_parser;
mod selection;
mod types;
#[cfg(test)]
mod tests;

pub use discovery::{
    WAYLAND_SESSIONS_DIR, X11_SESSIONS_DIR, discover_sessions, discover_sessions_in_dirs,
    executable_exists, parse_desktop_file_str,
};
pub use exec_parser::{SessionParseError, parse_desktop_exec};
pub use selection::{default_session_index, resolve_sessions_with_override};
pub use types::{DesktopSession, SessionKind};
