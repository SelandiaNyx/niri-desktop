//! Whitespace-first bounded Bidi/control sanitization and pure display/copy helpers for
//! `packages_security::firewall_ports::ports_card`.
//!
//! - **Owns**:
//!   - `sanitize_display_text`: Re-export of canonical `domains::sanitize::sanitize_single_line`
//!     so CR/LF/TAB/VT/FF/NEL and Unicode whitespace collapse to `' '` before stripping remaining
//!     C0/C1 controls and Bidi/zero-width format characters, bounded in-loop with `'…'`.
//!   - Pure listening endpoint and exposure badges. Rule prompts live in changes.rs.
//! - **Does NOT own**: GTK widgets, Polkit execution, or port validation (`helpers.rs`).
//! - **Safety invariant**: Never pass sanitized output into Polkit mutation helpers; raw parsed
//!   `port: u16` and static `proto` strings are sent verbatim.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;

/// Maximum Unicode scalar values displayed for a listening endpoint (`addr:port`).
pub(super) const MAX_ENDPOINT_DISPLAY_CHARS: usize = 80;
/// Maximum Unicode scalar values displayed for an owning process label.
pub(super) const MAX_OWNER_DISPLAY_CHARS: usize = 96;

/// Sanitize untrusted text strictly for single-line GTK display (canonical whitespace-first
/// Bidi/control stripper with scalar-bounded `'…'` truncation).
///
/// **Never** pass the returned string to Polkit or shell helpers.
pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_display_text;

pub(super) fn format_proto_badge(proto: &str) -> &'static str {
    if proto.eq_ignore_ascii_case("tcp") {
        "TCP"
    } else {
        "UDP"
    }
}

pub(super) fn format_exposure_badge_text(is_public_bind: bool, loc: UiLocale) -> &'static str {
    if is_public_bind {
        tr(loc, "公网监听", "Public")
    } else {
        tr(loc, "仅本机", "Loopback")
    }
}
