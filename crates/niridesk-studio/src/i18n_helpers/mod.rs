//! Strict single-language (`UiLocale::ZhCn` vs `UiLocale::EnUs`) UI copy helpers,
//! dynamic system-data localizers, and recursive GTK4 widget-tree copy auditor.
//!
//! ## Module Map
//! - `media_and_apps`: Byte units, perf modes, default apps, GPU labels, wallpapers, audio, devices.
//! - `keybinds_and_systemd`: Niri keybinds/chords, `/proc` process labels, and systemd unit text.
//! - `gtk_audit`: GTK stock widget chrome localization and recursive single-language tree auditor.

mod gtk_audit;
mod keybinds_and_systemd;
mod media_and_apps;

#[cfg(test)]
mod tests;

pub use gtk_audit::{
    WidgetCopyViolation, audit_widget_tree_single_language, localize_gtk_stock_chrome,
};
pub use keybinds_and_systemd::{
    localize_keybind_category, localize_keybind_title, localize_keychord_badge,
    localize_process_label, localize_systemd_description, localize_systemd_unit_label,
};
pub use media_and_apps::{
    default_app_role_copy, format_bytes_compact, format_desktop_app_label, gpu_launch_mode_label,
    localize_audio_device_name, localize_audio_stream_name, localize_wallpaper_tags,
    localize_wallpaper_title, perf_mode_copy, sanitize_external_device_label,
    wallpaper_aspect_label, wallpaper_kind_label, wallpaper_resolution_label,
    wallpaper_source_label,
};
