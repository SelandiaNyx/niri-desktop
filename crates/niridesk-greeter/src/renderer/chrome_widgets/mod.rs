//! Chrome captions, battery/layout/status badges, selector pills, footer hint & power action
//! pill renderers for `niridesk-greeter::renderer`.
//!
//! - **Owns**:
//!   - `guards.rs`: Finite-float Cairo/Pango guards and Unicode Bidi/control text sanitization.
//!   - `captions_and_badges.rs`: Centered text proxy, corner captions, battery & layout micro-pill.
//!   - `status_badges.rs`: Status overline badge and frosted status/PAM/error/CapsLock badge.
//!   - `selector_pill.rs`: Frosted user/session selector pill with vector icon and keycap.
//!   - `footer_and_power.rs`: Footer hint pill and armed/hoverable reboot/power-off pills.
//!   - `tests.rs`: Unit tests for sanitization rules and non-finite geometry/scale guards.
//! - **Does NOT own**: Frame composition (`frame.rs`), password capsule (`capsule_icons.rs`), or
//!   localized copy tables (`types_copy.rs`).
//! - **Safety & degradation boundary**: Zero `unsafe`, zero GTK/Adw dependencies, zero panicking
//!   `.unwrap()`/`.expect()`. Non-finite coordinates/scales/radii degrade to safe no-ops without
//!   poisoning the Cairo context, and external text strips Bidi/control codepoints before Pango.

mod captions_and_badges;
mod footer_and_power;
mod guards;
mod selector_pill;
mod status_badges;
#[cfg(test)]
mod tests;

pub(super) use self::captions_and_badges::{
    draw_battery_badge, draw_layout_short_pill, draw_top_corner_captions,
    draw_vertically_centered_text,
};
pub(super) use self::footer_and_power::{draw_footer_hint_pill, draw_power_action_pill};
pub(super) use self::guards::sanitize_display_text;
pub(super) use self::selector_pill::draw_selector_pill;
pub(super) use self::status_badges::{draw_frosted_status_badge, draw_status_overline_badge};
