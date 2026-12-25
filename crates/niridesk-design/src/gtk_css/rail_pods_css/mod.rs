//! Redesigned Spatial Rail architectural dividers, grouped control/action pods, telemetry
//! instrument strip, badges, notification stacks, calendar/reminders, and power/OSD CSS template.
//!
//! ## What This Module Owns
//! - Assembling [`RAIL_PODS_AND_TELEM_CSS`] at compile time from four cohesive submodule
//!   fragments: `rail_telemetry`, `notif_tooltip`, `calendar`, and `power_osd`.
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

mod calendar;
mod notif_tooltip;
mod power_osd;
mod rail_telemetry;

#[cfg(test)]
mod tests;

const PARTS: [&str; 4] = [
    rail_telemetry::RAIL_TELEMETRY_CSS,
    notif_tooltip::NOTIF_TOOLTIP_CSS,
    calendar::CALENDAR_CSS,
    power_osd::POWER_OSD_CSS,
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

/// Full template CSS section covering Spatial Rail dividers/pods/telemetry, notification stacks,
/// rail tooltip pills, calendar/reminders, power overlay cards, and OSD levelbar styles.
pub(super) const RAIL_PODS_AND_TELEM_CSS: &str = match core::str::from_utf8(&CONCAT_BYTES) {
    Ok(s) => s,
    Err(_) => panic!("RAIL_PODS_AND_TELEM_CSS segments must remain valid UTF-8"),
};
