//! Shared domain UI primitives, scroll-and-flash card anchor registry, and cross-domain hooks
//! across the `Home` overview dashboard and all 10 complete NiriDesk Studio domains.
//!
//! Coordinates `coordinator`, `app_index`, `widgets_kit`, `disclosure_segmented`, and `subtabs`.
//! Does NOT own any domain's business logic (each lives in `domains/<name>/`) or system writes.

pub mod appearance;
pub mod audio_capture;
pub mod configs_audit;
pub mod display_input;
pub mod home_dashboard;
pub mod network_remote;
pub mod notifications_keybinds;
pub mod packages_security;
pub mod performance_gaming;
pub mod sanitize;
pub mod storage_services;
pub mod wallpapers;

pub(crate) mod app_controls;
mod app_index;
mod config_write_error;
mod coordinator;
mod disclosure_segmented;
mod niri_settings;
mod pam_evidence;
pub(crate) mod process_actions;
mod subtabs;
mod widgets_kit;

#[cfg(test)]
mod tests;

pub use app_index::{DesktopAppIndex, score_search_match};
pub(crate) use config_write_error::{config_write_cancelled, config_write_error_text};
pub use coordinator::{
    DomainCoordinator, LocaleHook, NavigateCardHook, SimpleHook, StrHook, SubtabSwitchFn,
};
pub use disclosure_segmented::{
    ListRow, SegmentedControl, WeakSegmentedControl, append_tile_to_grid, build_disclosure, build_form_grid,
    build_group_label, build_list, build_list_row, build_radio_dot, build_segmented,
    build_tile_grid, clear_box_children, is_disclosure_expanded, labeled_field, make_pill_button,
    set_disclosure_expanded, set_pill_active,
};
pub use subtabs::{SubtabPane, SubtabSpec, build_subtab_bar, build_subtab_workspace};
pub use widgets_kit::{
    BadgeKind, DomainFrame, STUDIO_CLAMP_MAX_PX, STUDIO_CLAMP_TIGHTEN_PX, app_icon_widget,
    build_domain_frame, build_domain_hero, build_empty_state, build_home_header,
    build_section_card, configure_ellipsize, confirm_action, confirm_destructive,
    create_domain_scroller, create_subtab_scroller, safe_icon, set_badge_state, set_pointer,
};
