//! Monitor-adaptive `AdwApplicationWindow` (`org.niridesk.Studio`) with fixed `240px`
//! grouped left rail, 11-page non-homogeneous stack, instant `Ctrl+K` jump overlay,
//! `<10ms` live locale re-rendering, and GSK PNG screenshot capture.
//!
//! Coordinates `nav_history`, `window_build`, `rebuild_ui`, `wire_hooks`,
//! `ctrl_k_jump`, and `screenshot_audit`.

mod ctrl_k_jump;
mod nav_history;
mod oobe_wizard;
mod rebuild_ui;
mod screenshot_audit;
mod window_build;
mod wire_hooks;

#[cfg(test)]
mod tests;

pub use nav_history::{
    LEFT_RAIL_WIDTH, NAV_LAYOUT, NavEntry, NavGroup, STUDIO_MIN_HEIGHT, STUDIO_MIN_WIDTH,
    STUDIO_WINDOW_HEIGHT, STUDIO_WINDOW_WIDTH, StudioShell, ToggleJumpFn,
    compute_adaptive_window_size, count_widgets_recursive, domain_descriptor, tab_shortcut_label,
};
pub(crate) use screenshot_audit::render_gallery;
pub use window_build::build_studio_window;

fn brand(gallery: bool, loc: niridesk_ipc::UiLocale) -> &'static str {
    if gallery {
        niridesk_design::tr(loc, "NiriDesk Studio · 演示", "NiriDesk Studio · Demo")
    } else {
        "NiriDesk Studio"
    }
}
