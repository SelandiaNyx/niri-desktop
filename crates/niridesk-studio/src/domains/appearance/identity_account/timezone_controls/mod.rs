//! Domain 1 Sub-tab 4 — Dual Live Clock Preview Grid & OS / Status-Bar Timezone Controls.
//!
//! - **Owns**: `attach_dual_timezone_section` facade and shared `TzControlsState` coordinating
//!   `preview_grid` (live preview cards + `is_mapped()`-guarded 1s timer), `selectors` (OS and
//!   status-bar quick-timezone pill flows + searchable `DropDown`s), `wiring` (signal handlers,
//!   read-only guard, Polkit OS timezone application, live clock broadcast), and `sanitize`
//!   (Bidi/control sanitization and single-language feedback formatting).
//! - **Does NOT own**: Hostname / NTP / OS identity strip (`timezone_card.rs`) or user account
//!   controls (`user_account_card.rs`).
//! - **Fault-isolation & safety boundaries**: Live timer and async/widget callbacks hold `WeakRef`s
//!   so destroyed cards release cleanly (`ControlFlow::Break` + `connect_destroy` `SourceId`
//!   removal); OS timezone mutations skip cleanly in `read_only_mode`; untrusted timezone IDs and
//!   Polkit errors pass through Bidi/control sanitization before reaching GTK labels.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::runtime::StudioRuntime;

mod preview_grid;
mod sanitize;
mod selectors;
#[cfg(test)]
mod tests;
mod wiring;

/// Shared reactive state connecting the dual-clock previews, selectors, and async callbacks.
pub(super) struct TzControlsState {
    pub(super) active_sys_tz: Rc<RefCell<String>>,
    // GTimeZone construction can read /usr/share/zoneinfo. Cache worker-built
    // zones instead of reopening tzdata on every visible clock tick.
    system_zone: Rc<RefCell<Option<gtk4::glib::TimeZone>>>,
    clock_zone: Rc<RefCell<Option<gtk4::glib::TimeZone>>>,
    pub(super) selected_sys_tz: Rc<RefCell<String>>,
    pub(super) clock_sync_state: Rc<Cell<bool>>,
    pub(super) active_clock_tz: Rc<RefCell<String>>,
    /// Re-entrancy guard suppressing dropdown notify callbacks during pill-driven updates.
    pub(super) updating_ui: Rc<Cell<bool>>,
    pub(super) all_zones: Rc<Vec<String>>,
    pub(super) loc: UiLocale,
}

impl TzControlsState {
    fn new(
        init_sys_tz: &str,
        init_sync: bool,
        init_clock_tz: &str,
        all_zones: Rc<Vec<String>>,
        loc: UiLocale,
    ) -> Self {
        Self {
            system_zone: Rc::default(),
            clock_zone: Rc::default(),
            active_sys_tz: Rc::new(RefCell::new(init_sys_tz.to_string())),
            selected_sys_tz: Rc::new(RefCell::new(init_sys_tz.to_string())),
            clock_sync_state: Rc::new(Cell::new(init_sync)),
            active_clock_tz: Rc::new(RefCell::new(init_clock_tz.to_string())),
            updating_ui: Rc::new(Cell::new(false)),
            all_zones,
            loc,
        }
    }
}

/// Attach dual live clock preview grid, OS & status-bar timezone controls, and status label
/// to `tz_body`. Returns the shared status label for hostname/NTP feedback.
// Single internal call site (`timezone_card::mod`); passes 9 widget/initial-state handles to mount the dual-clock section.
#[allow(clippy::too_many_arguments)]
pub(super) fn attach_dual_timezone_section(
    runtime: &StudioRuntime,
    tz_card: &gtk4::Box,
    tz_body: &gtk4::Box,
    mode_badge: &gtk4::Label,
    init_sys_tz: &str,
    init_sync: bool,
    init_clock_tz: &str,
    all_zones: Rc<Vec<String>>,
    loc: UiLocale,
) -> gtk4::Label {
    let state = TzControlsState::new(init_sys_tz, init_sync, init_clock_tz, all_zones, loc);

    let previews =
        preview_grid::build_dual_clock_preview_grid(tz_body, init_sys_tz, init_sync, init_clock_tz, loc);
    let (sys_ui, bar_ui) = selectors::build_timezone_selectors(
        tz_body,
        init_sys_tz,
        init_sync,
        init_clock_tz,
        &state.all_zones,
        loc,
    );

    let tz_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在核实时区与时钟设置…",
        "Checking time zones and clock settings…",
    )));
    tz_status_lbl.add_css_class("nd-caption");
    tz_status_lbl.add_css_class("nd-user-content");
    tz_status_lbl.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    tz_status_lbl.set_halign(gtk4::Align::Start);
    tz_status_lbl.set_wrap(true);
    tz_body.append(&tz_status_lbl);

    let refresh_previews = preview_grid::build_refresh_previews_cb(&state, &previews, mode_badge);
    preview_grid::attach_live_refresh_timer(tz_card, Rc::clone(&refresh_previews));

    wiring::attach(runtime, tz_card, state, sys_ui, bar_ui, &tz_status_lbl, refresh_previews);
    tz_status_lbl
}
