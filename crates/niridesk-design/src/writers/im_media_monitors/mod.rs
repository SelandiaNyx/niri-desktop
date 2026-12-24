//! Input-method, media-player, and TUI system/audio-monitor theme renderers:
//! Fcitx5 `classicui` vector theme + `classicui.conf`, `btop`, `cava`, and `mpv` OSD/OSC.
//!
//! # Responsibilities
//! - `btop_cava`: `btop` theme & non-destructive `btop.conf` merge, plus `cava` spectrum theme.
//! - `mpv`: `mpv` OSD/OSC managed appearance blocks with NaN-safe alpha formatting.
//! - `fcitx5`: Fcitx5 `classicui` vector bundle and injection-safe `classicui.conf` merge.
//!
//! # Safety & Invariants
//! - Pure renderers with zero filesystem I/O.
//! - `render_fcitx5_theme` validates finite `output_scale` (`0.5..=4.0`) and clamps font `pt`.
//! - `sync_fcitx5_classicui_conf` sanitizes keys and values via `sanitize_ini_unquoted`.

mod btop_cava;
mod fcitx5;
mod mpv;

#[cfg(test)]
mod tests;

pub use btop_cava::{render_btop_theme, render_cava_theme};
pub(crate) use btop_cava::sync_btop_conf;
pub use fcitx5::{Fcitx5ThemeBundle, render_fcitx5_theme};
pub(crate) use fcitx5::sync_fcitx5_classicui_conf;
pub use mpv::{render_mpv_conf, render_mpv_osc_conf};
