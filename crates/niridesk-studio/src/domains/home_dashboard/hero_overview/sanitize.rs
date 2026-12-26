//! Whitespace-first Bidi and control-character sanitization for `"home-overview"` display text.
//!
//! - **Owns**: [`sanitize_display_text`] and pure display formatters for OS name, hostname,
//!   kernel release, CPU model, GPU model/driver caption, and Niri version token rendered inside
//!   `.nd-user-content` overview tiles.
//! - **Does NOT own**: GTK widgets (`tiles.rs`, `card_build.rs`), procfs/os-release parsing
//!   (`probes.rs`), or locale purity validation (`niridesk_design::validate_single_language_copy`).
//! - **Safety invariant**: All whitespace (including `\r`, `\n`, `\t`, `\u{000B}`, `\u{000C}`,
//!   `\u{0085}`, NBSP, and ideographic space) is collapsed to a single ASCII `' '` *before*
//!   `char::is_control()` runs, so line breaks and tabs never fuse adjacent tokens. Bidi
//!   overrides/isolates/marks and zero-width format characters are stripped, output is bounded
//!   inside the loop to `max_chars` Unicode scalar values, and trailing spaces are trimmed before
//!   appending `'…'`.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;

/// Maximum displayed character count (including trailing `'…'`) for raw tile labels/tooltips.
pub(super) const RAW_TEXT_MAX_CHARS: usize = 128;
/// Maximum displayed character count (including trailing `'…'`) for OS pretty name.
pub(super) const OS_NAME_MAX_CHARS: usize = 64;
/// Maximum displayed character count (including trailing `'…'`) for system hostname.
pub(super) const HOSTNAME_MAX_CHARS: usize = 64;
/// Maximum displayed character count (including trailing `'…'`) for kernel release string.
pub(super) const KERNEL_MAX_CHARS: usize = 64;
/// Maximum displayed character count (including trailing `'…'`) for CPU model name.
pub(super) const CPU_MODEL_MAX_CHARS: usize = 96;
/// Maximum displayed character count (including trailing `'…'`) for GPU model / DRM card name.
pub(super) const GPU_MODEL_MAX_CHARS: usize = 96;
/// Maximum displayed character count (including trailing `'…'`) for GPU driver name.
pub(super) const GPU_DRIVER_MAX_CHARS: usize = 32;
/// Maximum displayed character count (including trailing `'…'`) for the Niri version token.
pub(super) const NIRI_VERSION_MAX_CHARS: usize = 32;

/// Re-export the shared single-line sanitizer for overview tile labels and formatters.
pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_display_text;

/// Sanitize OS `PRETTY_NAME` / `NAME` for display, falling back to `"Linux"`.
pub(super) fn format_os_name_display(raw: Option<&str>) -> String {
    raw.map(|s| sanitize_display_text(s, OS_NAME_MAX_CHARS))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Linux".to_string())
}

/// Sanitize system hostname and format the OS tile caption (`None` if empty after sanitization).
pub(super) fn format_hostname_caption(raw: &str, loc: UiLocale) -> Option<String> {
    let host = sanitize_display_text(raw, HOSTNAME_MAX_CHARS);
    if host.is_empty() {
        return None;
    }
    let cap = match loc {
        UiLocale::ZhCn => format!("主机名 {host}"),
        UiLocale::EnUs => format!("Hostname {host}"),
    };
    Some(cap)
}

/// Sanitize kernel release string for display, falling back to `"?"`.
pub(super) fn format_kernel_display(raw: Option<&str>) -> String {
    raw.map(|s| sanitize_display_text(s, KERNEL_MAX_CHARS))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "?".to_string())
}

/// Sanitize CPU model name for display, falling back to localized unknown-processor copy.
pub(super) fn format_cpu_model_display(raw: Option<&str>, loc: UiLocale) -> String {
    raw.map(|s| sanitize_display_text(s, CPU_MODEL_MAX_CHARS))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| tr(loc, "未知处理器", "Unknown processor").to_string())
}

/// Sanitize primary GPU model (falling back to DRM card name, then `"?"`) and driver caption.
pub(super) fn format_gpu_display(
    model_name: &str,
    card_name: &str,
    driver: &str,
    gpu_count: usize,
    loc: UiLocale,
) -> (String, String) {
    let model = {
        let clean_model = sanitize_display_text(model_name, GPU_MODEL_MAX_CHARS);
        if !clean_model.is_empty() {
            clean_model
        } else {
            let clean_card = sanitize_display_text(card_name, GPU_MODEL_MAX_CHARS);
            if clean_card.is_empty() {
                "?".to_string()
            } else {
                clean_card
            }
        }
    };
    let clean_driver = sanitize_display_text(driver, GPU_DRIVER_MAX_CHARS);
    let drv = if clean_driver.is_empty() {
        "?"
    } else {
        clean_driver.as_str()
    };
    let caption = match (loc, gpu_count) {
        (UiLocale::ZhCn, n) if n > 1 => format!("驱动 {drv}，共 {n} 块显卡"),
        (UiLocale::ZhCn, _) => format!("驱动 {drv}"),
        (UiLocale::EnUs, n) if n > 1 => format!("Driver {drv}, {n} GPUs total"),
        (UiLocale::EnUs, _) => format!("Driver {drv}"),
    };
    (model, caption)
}

/// Sanitize `niri --version` *before* taking the first whitespace-delimited token, falling back
/// to `"Niri Wayland"` when missing or empty after sanitization.
pub(super) fn format_niri_version_display(raw: Option<&str>) -> String {
    raw.map(|v| sanitize_display_text(v, NIRI_VERSION_MAX_CHARS))
        .and_then(|clean| {
            clean
                .split_whitespace()
                .next()
                .filter(|tok| !tok.is_empty())
                .map(|tok| format!("Niri {tok}"))
        })
        .unwrap_or_else(|| "Niri Wayland".to_string())
}
