//! Frozen Spatial Glass v2 domain widget kit facade: status badges, confirmation dialogs,
//! safe icon loaders, responsive `DomainFrame` header, hero banners, empty states, and
//! `.nd-domain-card` containers.
//!
//! Responsibilities:
//! - Organize shared Studio domain UI primitives into focused submodules:
//!   - `badges_dialogs`: `BadgeKind`, atomic `set_badge_state`, and `libadwaita::AlertDialog`
//!     confirmation helpers (`confirm_action`, `confirm_destructive`).
//!   - `icons_text`: pointer cursor helper, theme-safe icon loaders (`safe_icon`,
//!     `app_icon_widget`), and Pango single-line ellipsize configuration.
//!   - `layout_frames`: canonical `1120px/900px` clamp constants, domain/sub-tab scrollers,
//!     and `DomainFrame` (`build_domain_frame`) with 32px Context Bar.
//!   - `section_cards`: `Home` single-row header, empty-state placeholder, editorial hero
//!     banner, and structured `.nd-domain-card` section card.
//! - Re-export the exact public API surface consumed by `domains/mod.rs`, `subtabs.rs`, and
//!   `disclosure_segmented/*`.
//!
//! Does NOT own domain-specific business logic, navigation routing, or system writes.
//! Safety & ABI invariants:
//! - Locked to `gtk4` `v4_12` and `libadwaita` `v1_5` APIs (zero higher-ABI static symbols).
//! - Zero `.unwrap()` / `.expect()` calls, zero `unsafe` blocks, and zero strong GTK/`Rc` cycles.

mod badges_dialogs;
mod compact_dropdown;
mod icons_text;
mod layout_frames;
mod section_cards;

#[cfg(test)]
mod tests;

pub use badges_dialogs::{BadgeKind, confirm_action, confirm_destructive, set_badge_state};
pub(super) use compact_dropdown::build_compact_dropdown;
pub use icons_text::{app_icon_widget, configure_ellipsize, safe_icon, set_pointer};
pub use layout_frames::{
    DomainFrame, STUDIO_CLAMP_MAX_PX, STUDIO_CLAMP_TIGHTEN_PX, build_domain_frame,
    create_domain_scroller, create_subtab_scroller,
};
pub use section_cards::{
    build_domain_hero, build_empty_state, build_home_header, build_section_card,
};
