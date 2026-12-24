//! Dynamic wallpaper color-field engine & OKLCH constant-hue WCAG AAA + APCA theme solver.
//!
//! ## Submodules
//! - [`quantize`]: Wu + OKLab WSMeans + saliency 5-seed extraction.
//! - [`damping`]: OKLCH geodesic temporal damping + scene-cut detection.
//! - [`cache`]: Shared SHA-256 disk-cached extraction helper.
//! - [`variants`]: 8 mood profiles, request/id helpers, contrast shield metrics, and seed nudging.
//! - [`solver`]: OKLCH constant-hue contrast solver and dual-polarity theme synthesizer.
//!
//! ## Hard Contrast & Semantic Invariants
//! - Primary `ink` achieves **WCAG 2.1 AAA `>= 7.0:1`** against all 6 opaque elevation tiers AND
//!   worst-case glass compositing.
//! - Light mode maintains a **strictly ascending 6-tier luminance ladder**.
//! - Terminal ANSI 6 chromatic slots remain locked within `±12°` of their canonical semantic hues.

pub mod cache;
pub mod damping;
pub mod quantize;
mod solver;
mod variants;

#[cfg(test)]
mod tests;

pub use cache::{
    COLOR_CACHE_SCHEMA_VERSION, default_color_cache_dir, extract_or_load_cached_color_field,
    sha256_bytes, sha256_file,
};
pub use damping::{
    ColorFieldDamper, ColorFieldDampingConfig, DampedColorOutput, bhattacharyya_distance,
    lerp_hue_shortest_deg,
};
pub use quantize::{
    ColorFieldFrame, MAX_CANDIDATE_SEEDS, MIN_SEED_HUE_SEPARATION_DEG, SAMPLE_HEIGHT, SAMPLE_WIDTH,
    extract_color_field_from_rgba, hue_distance_deg,
};
pub use solver::{resolve_dynamic_theme, resolve_dynamic_theme_pair, solve_dynamic_theme_tuned};
pub use variants::{
    ContrastShieldReport, ContrastTierMetric, DynamicThemeRequest, DynamicVariant,
    MAX_CHROMA_SCALE, MAX_HUE_NUDGE_DEG, MIN_CHROMA_SCALE, MIN_HUE_NUDGE_DEG,
    compute_contrast_shield, format_dynamic_preset_id, nudge_and_scale_seed,
    parse_dynamic_preset_id,
};
