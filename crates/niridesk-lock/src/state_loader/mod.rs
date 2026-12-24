//! User theme, language, privacy & wallpaper state reader
//! (`~/.local/state/niridesk/{language,appearance,wallpaper,lock}.json`)
//! and zero-dependency POSIX wall-clock / strict single-language date formatter.
//!
//! # Responsibilities
//! - `clock`: reentrant `libc::localtime_r` wall-clock & strict single-language date formatting.
//! - `json_config`: bounded non-symlink JSON state loading with traversal-safe wallpaper paths,
//!   absolute XDG/HOME checks, and finite numeric clamping.
//!
//! # Safety & Invariants
//! - Strictly zero GTK4/GDK4/libadwaita dependency.
//! - Never falls back to shared `/tmp` or untrusted CWD relative asset paths.

mod clock;
mod json_config;

#[cfg(test)]
mod tests;

pub use clock::ClockSnapshot;
pub use json_config::{
    LockVisualConfig, load_visual_config, load_visual_config_from_dir,
    load_visual_config_from_dir_with_corner_profile, load_visual_config_with_locale,
    load_visual_config_with_overrides,
};
