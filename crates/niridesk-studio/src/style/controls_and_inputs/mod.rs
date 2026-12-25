//! Process tree rows, T2b grid tiles, T2c insets, segmented radio bars, progressive disclosure,
//! legacy subcards, archetype/preset/wallpaper cards, pills, action buttons, and swatches.
//!
//! - **Owns**: Thin facade dispatching CSS rule emission in strict order across
//!   `process_and_surfaces`, `selection_and_cards`, and `actions_and_chips`.
//! - **Does NOT own**: Chrome/rail layout (`chrome_and_nav`) or overlays/previews (`domain_widgets`).
//! - **Fault-isolation & safety boundaries**: Concatenation order and whitespace are kept
//!   byte-for-byte identical to the pre-split stylesheet; every rule uses only GTK 4.12-safe
//!   properties and `var(--nd-*)` placeholders flattened by `niridesk_design::flatten_niridesk_css`.

mod actions_and_chips;
mod process_and_surfaces;
mod selection_and_cards;

#[cfg(test)]
mod tests;

use super::tokens::StyleVars;

/// Append all Studio control, surface, selection, card, and action CSS rules into `out`.
pub(super) fn append_css(out: &mut String, v: &StyleVars<'_>) {
    process_and_surfaces::append_css(out, v);
    selection_and_cards::append_css(out, v);
    actions_and_chips::append_css(out, v);
}
