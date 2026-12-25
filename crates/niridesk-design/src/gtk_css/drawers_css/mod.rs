//! 10-Domain Studio, tactile sliders, Omni-Ray launcher, Micro-OSD/lock/power popovers,
//! native GTK4 stock controls, and extended spatial shell widget CSS template section.
//!
//! ## What This Module Owns
//! - Assembling [`DRAWERS_AND_STOCK_CSS`] at compile time from four cohesive submodule fragments:
//!   `studio_omniray`, `osd_popovers`, `stock_controls`, and `shell_controls`.
//! - Preserving exact byte-for-byte template output and the `pub(super) const &str` signature
//!   expected by `gtk_css::base_tokens::render_css_template`.
//!
//! ## What This Module Does NOT Own
//! - Runtime token computation, floating-point interpolation, or CSS flattening (handled by
//!   `tokens::resolver`, `gtk_css::base_tokens`, `contrast`, and `css_flatten`).
//!
//! ## Safety & Degradation Boundaries
//! - Pure compile-time byte concatenation with zero `unsafe`, zero runtime allocations, and zero
//!   `.unwrap()` / `.expect()` calls. Every template fragment contains `{{`/`}}` literal braces
//!   and `{token}` placeholders expanded once before GTK 4.12 static flattening.

mod osd_popovers;
mod shell_controls;
mod stock_controls;
mod studio_omniray;

#[cfg(test)]
mod tests;

const PARTS: [&str; 4] = [
    studio_omniray::STUDIO_AND_OMNIRAY_CSS,
    osd_popovers::OSD_AND_POPOVERS_CSS,
    stock_controls::STOCK_CONTROLS_CSS,
    shell_controls::EXTENDED_SHELL_CONTROLS_CSS,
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

/// Full flattened-template CSS section covering 10-Domain Studio, tactile sliders, Omni-Ray
/// launcher, Micro-OSD/lock/power popovers, native GTK4 stock controls, and extended spatial
/// shell widget classes.
pub(super) const DRAWERS_AND_STOCK_CSS: &str = match core::str::from_utf8(&CONCAT_BYTES) {
    Ok(s) => s,
    Err(_) => panic!("DRAWERS_AND_STOCK_CSS segments must remain valid UTF-8"),
};
