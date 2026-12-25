//! Default session priority and `--session` override resolution.
//!
//! Guarantees a non-empty session list (falling back to [`DesktopSession::default_niri`]), matches
//! overrides against existing entries by id/name/raw `Exec=` line, prepends custom commands when
//! unmatched, and selects `Niri` -> first Wayland -> index `0` by default.
//!
//! Zero-GTK module boundary: depends only on `std::path`.
//!
//! - **Does NOT own**: Filesystem scanning (`discovery.rs`) or low-level `Exec=` lexing
//!   (`exec_parser.rs`).

use std::path::Path;

use super::exec_parser::{SessionParseError, parse_desktop_exec};
use super::types::{DesktopSession, SessionKind};

/// Resolve the default active session list and selected index, honoring an optional `--session <cmd>`
/// override (matching an existing session by id/name/exec or prepending a custom session command).
pub fn resolve_sessions_with_override(
    mut sessions: Vec<DesktopSession>,
    session_override: Option<&str>,
) -> Result<(Vec<DesktopSession>, usize), SessionParseError> {
    if sessions.is_empty() {
        sessions.push(DesktopSession::default_niri());
    }

    if let Some(raw) = session_override.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(idx) = sessions.iter().position(|s| {
            s.id.eq_ignore_ascii_case(raw)
                || s.name.eq_ignore_ascii_case(raw)
                || s.exec_raw.eq_ignore_ascii_case(raw)
        }) {
            return Ok((sessions, idx));
        }

        let cmd = parse_desktop_exec(raw)?;
        let bin_name = cmd
            .first()
            .and_then(|c| Path::new(c).file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("Custom");
        let is_niri = bin_name == "niri-session" || bin_name == "niri";
        let display_name = if is_niri {
            "Niri".to_string()
        } else {
            bin_name.to_string()
        };
        let desktop_names = if is_niri {
            vec!["niri".to_string()]
        } else {
            Vec::new()
        };
        sessions.insert(
            0,
            DesktopSession {
                id: "custom".to_string(),
                name: display_name,
                exec_raw: raw.to_string(),
                command: cmd,
                desktop_names,
                kind: if is_niri {
                    SessionKind::Wayland
                } else {
                    SessionKind::Custom
                },
                source_path: None,
            },
        );
        return Ok((sessions, 0));
    }

    let idx = default_session_index(&sessions);
    Ok((sessions, idx))
}

/// Choose the default session index (`Niri` preferred, else first Wayland session, else `0`).
pub fn default_session_index(sessions: &[DesktopSession]) -> usize {
    if let Some(niri_idx) = sessions.iter().position(DesktopSession::is_niri) {
        return niri_idx;
    }
    if let Some(wl_idx) = sessions
        .iter()
        .position(|s| s.kind == SessionKind::Wayland)
    {
        return wl_idx;
    }
    0
}
