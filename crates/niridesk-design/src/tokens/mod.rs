//! Core design-system token schema and contrast-verified `ResolvedTheme` solver.
//!
//! - **What this module owns**: Thin facade re-exporting [`schema`] types/constants and
//!   [`resolver`] contrast-enforced resolution helpers.
//! - **Does NOT own**: Preset catalog (`presets/`), CSS emission (`gtk_css.rs`), or file I/O
//!   (`writers/`).
//! - **Safety boundaries**: Sanitizes user-supplied font and icon theme overrides against CSS,
//!   KDL, and INI control/metacharacter injection while preserving spaces, commas, hyphens, and
//!   CJK family names.

mod resolver;
mod schema;

#[cfg(test)]
mod tests;

pub use resolver::{
    MAX_FONT_SCALE, MAX_OPACITY_OVERRIDE, MIN_FONT_SCALE, MIN_OPACITY_OVERRIDE,
    resolve_opacity_override,
};
pub(crate) use schema::{is_bidi_format_char, is_safe_token_name};
pub use schema::{
    ColorMode, CornerGeometry, CornerProfile, DesignPreset, ElevationTokens, EyeCareMode,
    RawPalette, ResolvedTheme, SemanticRoles, TypographyPairing, spacing,
};
