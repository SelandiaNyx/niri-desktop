//! Active `niridesk-design` theme & locale loader + Spatial Glass v2 GTK 4.12 flattened CSS
//! facade for `niridesk-capture`'s floating annotation toolbar, inline text popover, toast, and
//! Pin-to-Screen sticker windows.
//!
//! # Responsibilities
//! - Re-exports [`CaptureTheme`] with the exact public API consumed by `niridesk-capture` modules
//!   and downstream callers (`is_zh`, `load_active`, `build_gtk4_css`).
//! - Delegates strict-absolute XDG state resolution and `O_NOFOLLOW | O_NONBLOCK` bounded JSON
//!   loading to [`loader`].
//! - Delegates non-finite metric clamping, CSS token sanitization, and GTK 4.12 flattened Spatial
//!   Glass v2 stylesheet generation to [`css`] and [`css_templates`].
//!
//! # Managed State Paths
//! - `$XDG_STATE_HOME/niridesk/language.json` (read-only, bounded regular file)
//! - `$XDG_STATE_HOME/niridesk/appearance.json` (read-only, bounded regular file)
//!
//! # Non-Responsibilities
//! - Does NOT own Cairo canvas painting, pointer/keyboard interaction (`overlay`), or Pin window
//!   lifecycle (`pin_window`).
//! - Does NOT write theme state files or fall back to world-writable `/tmp`.

mod css;
mod css_templates;
mod loader;

use niridesk_design::{ResolvedTheme, UiLocale};

/// Active visual configuration loaded from `$XDG_STATE_HOME/niridesk/`.
#[derive(Debug, Clone)]
pub struct CaptureTheme {
    pub theme: ResolvedTheme,
    pub locale: UiLocale,
}

impl CaptureTheme {
    /// Return `true` when the active UI locale is Simplified Chinese (`zh_CN`).
    pub fn is_zh(&self) -> bool {
        matches!(self.locale, UiLocale::ZhCn)
    }

    /// Load the active NiriDesk desktop theme & UI locale, gracefully falling back to
    /// `niridesk_design::default_preset()` when state JSON is absent, relative, symlinked,
    /// oversized, or malformed.
    pub fn load_active() -> Self {
        loader::load_active()
    }

    /// Generate warning-free GTK 4.12 Spatial Glass v2 CSS combining `niridesk-design` shell
    /// tokens with dedicated `niridesk-capture` floating toolbar, swatch, toast, popover, and
    /// pin-window styles.
    ///
    /// Optical invariants:
    /// - Sanitizes non-finite float metrics before computing opacities, shadows, and font sizes.
    /// - Honors `theme.elevation` (`deck_opacity`, `osd_opacity`, `niri_blur_enabled`,
    ///   `shadow_alpha`) and `theme.geometry` (`island_radius_px`, `card_radius_px`,
    ///   `control_radius_px`, `border_width_px`, `accent_spine_px`).
    /// - Applies polarity-aware Liquid Glass top specular rims (`inset 0 1px 0 ...`) matching
    ///   `niridesk-design::generate_shell_gtk4_css`.
    /// - Emits zero GTK 4.16+ tokens (`var(--*)`, `color-mix()`) and zero Web-only CSS properties
    ///   forbidden by GTK 4.12 (never `cursor:` or `gap:`).
    pub fn build_gtk4_css(&self) -> String {
        css::build_gtk4_css(&self.theme)
    }
}

#[cfg(test)]
mod tests;
