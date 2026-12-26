//! Island 1 (Nav: brand + workspaces + column pips), Island 2 (Apps dock), and
//! Island 3 (Center Dynamic Island: clock + activity capsules) for `niridesk-stage`.
//!
//! - **Submodules**:
//!   - `nav_island.rs`: Brand emblem, workspace buttons, active slide pill, and column pips.
//!   - `apps_island.rs`: Running apps dock, HiDPI icons / monogram fallback, and window pips.
//!   - `center_island.rs`: Vertical/horizontal clock, recording, cast, focus timer, media capsule,
//!     mic/awake indicators, and bounded custom capsules.
//!   - `tests.rs`: Pure unit tests for Bidi/control text sanitization and bounded capsule width.
//! - **Isolation**: Pure geometry and draw-list computation; Zero-GTK, Zero-`tokio`, zero `unsafe`.

mod apps_island;
mod center_island;
mod nav_island;

#[cfg(test)]
mod tests;

use super::builder::{RailDrawCtx, RailDrawOut};

const MAX_CAPSULE_MEASURE_CHARS: usize = 64;

/// Return `true` for Unicode invisible/format, BOM, and Bidi controls that can spoof visual order.
pub(super) fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Strip control and Unicode invisible/BOM/Bidi formatting chars, trim outer whitespace, and cap length.
pub(in crate::rail::layout) fn sanitize_rail_text(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0_usize;
    for ch in raw.chars() {
        if ch.is_control() || is_bidi_format_char(ch) {
            continue;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
    }
    out.trim().to_string()
}

/// Compute a bounded, overflow-safe capsule span from at most `MAX_CAPSULE_MEASURE_CHARS` chars.
pub(super) fn measure_capsule_span(text: &str, vertical: bool) -> i32 {
    if vertical {
        return 24;
    }
    let mut text_w = 0_i32;
    for ch in text.chars().take(MAX_CAPSULE_MEASURE_CHARS) {
        if ch.is_control() || is_bidi_format_char(ch) {
            continue;
        }
        let glyph_w = if ch.is_ascii() { 7 } else { 11 };
        text_w = text_w.saturating_add(glyph_w);
    }
    text_w.saturating_add(14).clamp(44, 112)
}

pub(super) fn emit_islands_nav_apps_center(ctx: &RailDrawCtx<'_>, out: &mut RailDrawOut<'_>) {
    nav_island::emit_nav_island(ctx, out);
    apps_island::emit_apps_island(ctx, out);
    center_island::emit_center_island(ctx, out);
}
