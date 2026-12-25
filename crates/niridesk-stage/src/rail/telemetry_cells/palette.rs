//! Semantic theme palette, pure cell geometry queries, and sanitization helpers for the
//! `niridesk-stage` Instrument Strip telemetry cells.
//!
//! ## Responsibilities
//! - [`TelemPalette`]: Converts [`ResolvedTheme`] roles into `u8` text colors and `f32` fill tints.
//! - [`hw_cell_span`], [`net_cell_span`], [`telem_core_span`], [`choose_compact`]: Pure const
//!   geometry helpers consumed by the Stage 5-island adaptive solver.
//! - [`sanitize_radius`] & [`meter_fill_fraction`]: Finite-float clamping guards preventing
//!   `NaN`/`Inf` or out-of-range values from entering GPU draw commands.
//! - [`sanitize_telem_label`]: Strips ASCII/Unicode control chars and Unicode Bidi formatting
//!   controls from external telemetry label strings before rasterization.
//!
//! ## Isolation
//! Pure functions and value types; Zero-GTK, Zero-`tokio`, zero `unsafe`, zero I/O.

use niridesk_design::ResolvedTheme;
use niridesk_design::telemetry_policy::{TelemKind, TempTone, temp_tone};

/// Gap (in logical px) separating adjacent telemetry cells (`CPU`, `GPU`, `MEM`, `NET`).
pub(super) const TELEM_GAP: i32 = 2;

/// Upper bound (in logical px) for clamped telemetry cell corner radii.
const MAX_CELL_RADIUS_PX: f32 = 64.0;

#[inline]
fn rgb_to_f32(r: u8, g: u8, b: u8, a: f32) -> [f32; 4] {
    [
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
        a,
    ]
}

#[inline]
fn rgb_to_u8(r: u8, g: u8, b: u8, a: u8) -> [u8; 4] {
    [r, g, b, a]
}

/// Semantic color tokens for the Stage Instrument Strip derived strictly from `theme.roles`.
pub(in crate::rail) struct TelemPalette {
    pub ink_u8: [u8; 4],
    pub ink2_u8: [u8; 4],
    pub muted_u8: [u8; 4],
    pub accent_u8: [u8; 4],
    pub warn_u8: [u8; 4],
    pub err_u8: [u8; 4],
    pub accent_f: [f32; 4],
    pub warn_f: [f32; 4],
    pub err_f: [f32; 4],
    pub trough_f: [f32; 4],
    pub hover_f: [f32; 4],
    pub telem_warn_chip_f: [f32; 4],
    pub telem_hot_chip_f: [f32; 4],
}

impl TelemPalette {
    pub fn from_theme(theme: &ResolvedTheme) -> Self {
        let r = &theme.roles;
        let dark = theme.mode.is_dark();
        Self {
            ink_u8: rgb_to_u8(r.ink.r, r.ink.g, r.ink.b, 255),
            ink2_u8: rgb_to_u8(r.ink_secondary.r, r.ink_secondary.g, r.ink_secondary.b, 255),
            muted_u8: rgb_to_u8(r.ink_muted.r, r.ink_muted.g, r.ink_muted.b, 225),
            accent_u8: rgb_to_u8(r.accent.r, r.accent.g, r.accent.b, 255),
            warn_u8: rgb_to_u8(r.warning.r, r.warning.g, r.warning.b, 255),
            err_u8: rgb_to_u8(r.error.r, r.error.g, r.error.b, 255),
            accent_f: rgb_to_f32(r.accent.r, r.accent.g, r.accent.b, 0.94),
            warn_f: rgb_to_f32(r.warning.r, r.warning.g, r.warning.b, 0.94),
            err_f: rgb_to_f32(r.error.r, r.error.g, r.error.b, 0.94),
            trough_f: rgb_to_f32(r.ink.r, r.ink.g, r.ink.b, if dark { 0.15 } else { 0.13 }),
            hover_f: rgb_to_f32(r.ink.r, r.ink.g, r.ink.b, if dark { 0.11 } else { 0.08 }),
            telem_warn_chip_f: rgb_to_f32(
                r.warning.r,
                r.warning.g,
                r.warning.b,
                if dark { 0.16 } else { 0.14 },
            ),
            telem_hot_chip_f: rgb_to_f32(
                r.error.r,
                r.error.g,
                r.error.b,
                if dark { 0.20 } else { 0.16 },
            ),
        }
    }
}

/// Major-axis span of a single hardware telemetry cell (`CPU` / `GPU` / `MEM`).
pub(super) const fn hw_cell_span(vertical: bool, compact: bool) -> i32 {
    if vertical {
        54
    } else if compact {
        58
    } else {
        64
    }
}

/// Major-axis span of the `NET` cell.
pub(super) const fn net_cell_span(vertical: bool) -> i32 {
    if vertical { 40 } else { 52 }
}

/// Total major-axis span of all 4 telemetry cells (`CPU` + `GPU` + `MEM` + `NET` + 3×2px gaps).
pub(in crate::rail) const fn telem_core_span(vertical: bool, compact: bool) -> i32 {
    3 * hw_cell_span(vertical, compact) + net_cell_span(vertical) + 3 * TELEM_GAP
}

/// Pure predicate deciding whether a horizontal rail must drop vertical level gauges (`-18px`)
/// to protect the centered clock island without colliding with left/right bounds.
pub(in crate::rail) const fn choose_compact(room: i32, full_len: i32) -> bool {
    full_len > room
}

/// Map a thermal reading to its semantic text color.
pub(super) fn temp_color_u8(kind: TelemKind, temp_c: i16, pal: &TelemPalette) -> [u8; 4] {
    match temp_tone(kind, temp_c) {
        TempTone::Cool => pal.muted_u8,
        TempTone::Nominal => pal.ink2_u8,
        TempTone::Warn => pal.warn_u8,
        TempTone::Hot => pal.err_u8,
    }
}

/// Clamp cell corner radius to a safe finite range (`0.0..=MAX_CELL_RADIUS_PX`).
///
/// Non-finite inputs (`NaN`, `±Inf`) collapse to `0.0` so downstream GL rounded-rect shaders
/// never propagate undefined fragments.
#[inline]
pub(super) fn sanitize_radius(radius: f32) -> f32 {
    if radius.is_finite() {
        radius.clamp(0.0, MAX_CELL_RADIUS_PX)
    } else {
        0.0
    }
}

/// Convert a percentage reading (`0..=100`, saturated above `100`) to a finite `[0.0, 1.0]`
/// meter fill fraction.
#[inline]
pub(super) fn meter_fill_fraction(pct: u8) -> f32 {
    (f32::from(pct.min(100)) / 100.0).clamp(0.0, 1.0)
}

/// Return `true` for Unicode invisible/format, BOM, and Bidirectional formatting characters that
/// could spoof displayed telemetry units or readings (Trojan Source / RLO-style injection).
#[inline]
pub(super) const fn is_bidi_format_char(c: char) -> bool {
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

/// Collapse whitespace runs BEFORE stripping control and Unicode Bidi formatting chars,
/// trim outer spaces, and cap output to `max_chars` without letting leading spaces eat the budget.
pub(super) fn sanitize_telem_label(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut prev_ws = true;
    let mut count = 0_usize;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !prev_ws && count < max_chars {
                out.push(' ');
                count += 1;
                prev_ws = true;
            }
            continue;
        }
        if ch.is_control() || is_bidi_format_char(ch) {
            continue;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
        prev_ws = false;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}
