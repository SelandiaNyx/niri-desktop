//! Core value types for discovered desktop sessions (`SessionKind` and `DesktopSession`).
//!
//! Owns session protocol classification, the built-in Niri fallback entry, Niri identity checks,
//! and `XDG_*` environment variable generation passed to `greetd` `start_session.env`.
//!
//! Zero-GTK module boundary: depends only on `std::path`.
//!
//! - **Does NOT own**: `Exec=` parsing (`exec_parser.rs`), filesystem discovery (`discovery.rs`),
//!   or default/override selection (`selection.rs`).

use std::path::{Path, PathBuf};

/// Display server protocol class of a discovered desktop session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionKind {
    Wayland,
    X11,
    Custom,
}

impl SessionKind {
    pub const fn xdg_session_type(self) -> &'static str {
        match self {
            Self::Wayland | Self::Custom => "wayland",
            Self::X11 => "x11",
        }
    }
}

/// Parsed desktop session entry ready for UI display and `greetd` `start_session`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopSession {
    pub id: String,
    pub name: String,
    pub exec_raw: String,
    pub command: Vec<String>,
    pub desktop_names: Vec<String>,
    pub kind: SessionKind,
    pub source_path: Option<PathBuf>,
}

impl DesktopSession {
    /// Guaranteed built-in fallback session for NiriDesk (`Niri` -> `niri-session`).
    pub fn default_niri() -> Self {
        Self {
            id: "niri".to_string(),
            name: "Niri".to_string(),
            exec_raw: "niri-session".to_string(),
            command: vec!["niri-session".to_string()],
            desktop_names: vec!["niri".to_string()],
            kind: SessionKind::Wayland,
            source_path: None,
        }
    }

    /// Return `true` if this entry represents Niri (`niri` / `niri-session`).
    pub fn is_niri(&self) -> bool {
        if self.id.eq_ignore_ascii_case("niri") || self.name.eq_ignore_ascii_case("niri") {
            return true;
        }
        if self
            .desktop_names
            .iter()
            .any(|d| d.eq_ignore_ascii_case("niri"))
        {
            return true;
        }
        self.command
            .first()
            .and_then(|c| Path::new(c).file_name())
            .and_then(|n| n.to_str())
            .is_some_and(|bin| {
                bin.eq_ignore_ascii_case("niri-session") || bin.eq_ignore_ascii_case("niri")
            })
    }

    /// Build `KEY=VALUE` environment variables passed to `greetd` `start_session.env`.
    pub fn session_env(&self) -> Vec<String> {
        let mut vars = vec![format!("XDG_SESSION_TYPE={}", self.kind.xdg_session_type())];
        if !self.desktop_names.is_empty() {
            vars.push(format!(
                "XDG_CURRENT_DESKTOP={}",
                self.desktop_names.join(":")
            ));
            vars.push(format!("XDG_SESSION_DESKTOP={}", self.desktop_names[0]));
        }
        vars
    }
}
