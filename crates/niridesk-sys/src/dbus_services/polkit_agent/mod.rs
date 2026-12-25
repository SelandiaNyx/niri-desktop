//! Pure `zbus` Polkit Authentication Agent (`org.freedesktop.PolicyKit1.AuthenticationAgent`)
//! and hardened `polkit-agent-helper-1` stdin/stdout authentication bridge.
//!
//! - **What this module owns**:
//!   - `POLKIT_AGENT_OBJECT_PATH` and wire DTOs (`PolkitAuthPrompt`, `PolkitAgentEvent`,
//!     `PolkitHelperOutcome`).
//!   - `sanitize`: whitespace-first Bidi/control stripping for display fields, bounded field/list
//!     caps, and strict validation of raw PAM/cookie/username/password/locale/session identifiers.
//!   - `pending`: bounded concurrent session registry (`MAX_POLKIT_PENDING_SESSIONS`) with
//!     monotonic tokens so stale guards never clobber replacement sessions.
//!   - `agent_dbus`: `zbus` server interface, UID lookup (`getpwuid_r`), and `PolkitAgentRegistration`
//!     lifecycle with clean cancellation on unregister/drop.
//!   - `helper`: trusted socket/binary hygiene, bounded concurrency semaphore, cleared safe env,
//!     and bounded `polkit-agent-helper-1` conversation driver (with `libpam` fallback when absent).
//! - **Explicitly does NOT own**: GTK dialog rendering (`niridesk-shell/src/surfaces/polkit`),
//!   `pkexec` CLI wrappers (`crate::polkit`), or raw Linux-PAM FFI (`crate::pam`).
//! - **Safety invariant**: Never logs passphrases, wraps passwords in `ZeroizingBytes`, preserves
//!   raw cookies/usernames verbatim for PAM/polkitd, and sanitizes untrusted display strings.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

mod agent_dbus;
mod helper;
mod pending;
mod sanitize;

#[cfg(test)]
mod tests;

pub use agent_dbus::{PolkitAgentRegistration, extract_polkit_usernames};
pub use helper::authenticate_polkit_cookie;
#[cfg(test)]
pub(super) use helper::drive_polkit_helper_conversation;

/// D-Bus object path exported for `org.freedesktop.PolicyKit1.AuthenticationAgent`.
pub const POLKIT_AGENT_OBJECT_PATH: &str = "/org/niridesk/PolicyKit1/AuthenticationAgent";

/// Authentication prompt delivered from `polkitd` to the shell UI.
///
/// Display fields (`action_id`, `message`, `icon_name`, `details`) are sanitized and bounded;
/// `cookie`, `candidate_users`, and `default_user` remain verbatim for PAM/helper submission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolkitAuthPrompt {
    pub action_id: String,
    pub message: String,
    pub icon_name: String,
    pub details: HashMap<String, String>,
    pub cookie: String,
    pub candidate_users: Vec<String>,
    pub default_user: String,
}

/// Lifecycle events emitted by the exported Polkit D-Bus authentication agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PolkitAgentEvent {
    BeginAuthentication(PolkitAuthPrompt),
    CancelAuthentication { cookie: String },
}

/// Sanitized, bounded outcome returned by `polkit-agent-helper-1` (or PAM fallback).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolkitHelperOutcome {
    pub authorized: bool,
    pub info_messages: Vec<String>,
    pub error_messages: Vec<String>,
}
