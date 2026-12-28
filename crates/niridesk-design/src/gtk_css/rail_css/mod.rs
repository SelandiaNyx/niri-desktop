//! Shell base surface, Spatial Glass v2 multi-island rail, Classic Edge Spine, tray/dock pods,
//! Quick Control Deck, Dynamic Island, and AI Drawer GTK 4.12 CSS template section.
//!
//! ## What This Module Owns
//! - Assembling [`SHELL_BASE_AND_RAIL_CSS`] at compile time from four cohesive submodule
//!   fragments: `base_and_spine`, `floating_islands`, `tray_and_dock`, and `deck_island_ai`.
//! - Preserving exact byte-for-byte template output and the `pub(super) const &str` signature
//!   expected by `gtk_css::base_tokens::render_css_template`.
//!
//! ## What This Module Does NOT Own
//! - Runtime token resolution, contrast enforcement, or static CSS flattening (handled by
//!   `tokens::resolver`, `gtk_css::base_tokens`, `contrast`, and `css_flatten`).
//!
//! ## Safety & Degradation Boundaries
//! - Pure compile-time byte concatenation with zero `unsafe`, zero runtime allocations, and zero
//!   `.unwrap()` / `.expect()` calls. Every fragment uses `{{`/`}}` literal braces and `{token}`
//!   placeholders expanded once before GTK 4.12 static flattening.

mod base_and_spine;
mod deck_island_ai;
mod floating_islands;
mod tray_and_dock;

#[cfg(test)]
mod tests;

const PARTS: [&str; 4] = [
    base_and_spine::BASE_AND_SPINE_CSS,
    floating_islands::FLOATING_ISLANDS_CSS,
    tray_and_dock::TRAY_AND_DOCK_CSS,
    deck_island_ai::DECK_ISLAND_AI_CSS,
];

const fn total_len(parts: &[&str]) -> usize {
    let mut sum = 0;
    let mut i = 0;
    while i < parts.len() {
        sum += parts[i].len();
        i += 1;
    }
    sum
}

const fn concat_parts<const N: usize>(parts: &[&str]) -> [u8; N] {
    let mut buf = [0u8; N];
    let mut cursor = 0;
    let mut i = 0;
    while i < parts.len() {
        let bytes = parts[i].as_bytes();
        let mut j = 0;
        while j < bytes.len() {
            buf[cursor] = bytes[j];
            cursor += 1;
            j += 1;
        }
        i += 1;
    }
    buf
}

const TOTAL_LEN: usize = total_len(&PARTS);
const CONCAT_BYTES: [u8; TOTAL_LEN] = concat_parts(&PARTS);

/// Full template CSS section covering the transparent shell base window, tabular typography,
/// recording pulse keyframes, unified edge spine rail, floating islands, tray/app dock pods,
/// Quick Control Deck, Dynamic Island, AI Drawer, and Bento cards.
pub(super) const SHELL_BASE_AND_RAIL_CSS: &str = match core::str::from_utf8(&CONCAT_BYTES) {
    Ok(s) => s,
    Err(_) => panic!("SHELL_BASE_AND_RAIL_CSS segments must remain valid UTF-8"),
};

// A fling can request GTK's double radial gradient during a map. Reuse the
// existing interaction tint just for that transient edge. Keeping this small
// override separate preserves the byte-level contract of the base template.
pub(super) const SCROLL_EDGE_CSS: &str = r#"
window.nd-layer-transparent scrolledwindow > overshoot {
  background-image: none;
  background-color: var(--nd-glass-hover);
}
"#;
