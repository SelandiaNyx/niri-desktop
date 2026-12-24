//! Domain 1 Sub-tab 1 (`"themes"`) — Live Dual "Desktop + Lock Screen" Miniature Preview Card
//! (`"appearance-preview"`).
//!
//! ## Submodules
//! - `image_prep`: dynamic wallpaper path resolver, bounded Pixbuf decoding, BGRA box blur, and clock formatters.
//! - `cairo_draw`: Cairo desktop, horizontal/vertical miniature Spatial Rail, and frosted lock-screen renderers.
//! - `card`: GTK4 card layout, async thumbnail loading, quick jumps, and reactive theme redraw hook.
//! - `tests`: single-language copy audit, 19-preset × 2-mode × 4-edge Cairo render sweep, and empty resolver test.

mod cairo_draw;
mod card;
mod image_prep;
#[cfg(test)]
mod tests;

pub(super) use self::card::build_preview_stage_card;
