//! XDG `.desktop` application directory discovery, bounded filesystem walker, Freedesktop INI
//! parser, and `Exec=` field-code tokenizer.
//!
//! - **Submodules**:
//!   - `mod.rs`: `DesktopAppEntry`, scan limits, strict-absolute `xdg_application_dirs`, re-exports.
//!   - `current.rs`: bounded priority and ambiguity checks for one selected desktop ID.
//!   - `walker_and_dedup.rs`: Bounded symlink-cycle-safe walker (`O_NONBLOCK` + fd `metadata`),
//!     deterministic duplicate folding, and `scan_desktop_apps{,_in}`.
//!   - `ini_parser.rs`: Freedesktop `[Desktop Entry]` parser with Bidi/control text sanitization
//!     and absolute `Path=` validation.
//!   - `exec_argv.rs`: XDG `Exec=` tokenizer rejecting embedded NUL bytes.
//!   - `tests.rs`: Focused unit tests for sanitization, relative `Path=`, bounded reads, and NUL.
//! - **Does NOT own**: Frecency/fuzzy ranking (`frecency_rank.rs`), GPU/CPU process spawning
//!   (`launch_spec.rs`), or `.desktop` autostart toggling (`autostart.rs`).
//! - **Safety**: Zero `unsafe`; caps files to `256 KiB`, depth to `4`, dirs to `512`, and files per
//!   root to `4096`.

mod current;
mod exec_argv;
mod ini_parser;
mod walker_and_dedup;

#[cfg(test)]
mod tests;

use std::env;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub(crate) use current::current_launcher;
pub use self::exec_argv::parse_xdg_exec_argv;
pub(in crate::apps_and_store) use self::ini_parser::parse_desktop_entry_with_path;
pub use self::ini_parser::parse_desktop_entry_str;
pub use self::walker_and_dedup::{scan_desktop_apps, scan_desktop_apps_in};

pub(super) const MAX_DESKTOP_SCAN_DEPTH: usize = 4;
pub(super) const MAX_DESKTOP_FILE_BYTES: usize = 256 * 1024;
pub(super) const MAX_DESKTOP_FILES_PER_ROOT: usize = 4096;
pub(super) const MAX_VISITED_DIRS: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopAppEntry {
    /// E.g. `"Alacritty.desktop"` or `"org.gnome.Nautilus.desktop"`.
    pub desktop_id: String,
    pub desktop_path: PathBuf,
    pub name_en: String,
    pub name_zh: Option<String>,
    pub generic_name: Option<String>,
    pub comment_en: Option<String>,
    pub comment_zh: Option<String>,
    pub icon: Option<String>,
    pub exec_raw: String,
    pub exec_argv: Vec<String>,
    pub working_dir: Option<PathBuf>,
    pub terminal: bool,
    pub categories: Vec<String>,
    pub keywords: Vec<String>,
    pub startup_wm_class: Option<String>,
    pub prefers_dgpu: bool,
}

impl DesktopAppEntry {
    /// Return localized display title according to active `ui_language` (`"zh_CN"` vs `"en_US"`).
    pub fn localized_name(&self, locale: &str) -> &str {
        if locale.starts_with("zh")
            && let Some(ref zh) = self.name_zh
            && !zh.is_empty()
        {
            return zh.as_str();
        }
        &self.name_en
    }

    pub fn localized_comment(&self, locale: &str) -> Option<&str> {
        if locale.starts_with("zh")
            && let Some(ref zh) = self.comment_zh
            && !zh.is_empty()
        {
            return Some(zh.as_str());
        }
        self.comment_en
            .as_deref()
            .or(self.generic_name.as_deref())
    }
}

/// Discover standard XDG `.desktop` search directories in override priority order
/// (`~/.local/share/applications` -> Flatpak exports -> `/usr/local/share/applications` -> `/usr/share/applications`).
/// Enforces the XDG Base Directory specification rule that env paths must be absolute.
pub fn xdg_application_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();

    let abs_data_home = env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());
    if let Some(base) = abs_data_home {
        dirs.push(base.join("applications"));
        dirs.push(base.join("flatpak/exports/share/applications"));
    } else if let Some(home) = env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        let base = home.join(".local/share");
        dirs.push(base.join("applications"));
        dirs.push(base.join("flatpak/exports/share/applications"));
    }

    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));

    let mut added_from_env = false;
    if let Some(data_dirs) = env::var_os("XDG_DATA_DIRS").filter(|v| !v.is_empty()) {
        for raw in env::split_paths(&data_dirs) {
            if !raw.is_absolute() {
                continue;
            }
            let candidate = raw.join("applications");
            if !dirs.contains(&candidate) {
                dirs.push(candidate);
            }
            added_from_env = true;
        }
    }
    if !added_from_env {
        for fallback in [
            "/usr/local/share/applications",
            "/usr/share/applications",
        ] {
            let p = PathBuf::from(fallback);
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }

    dirs
}
