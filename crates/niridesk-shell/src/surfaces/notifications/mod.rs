//! Surface 4A: `Notification & Calendar Drawer` (`Mod+N`, `namespace = "niridesk-notifications"`,
//! `Layer::Overlay`, `KeyboardMode::Exclusive`).
//!
//! Modular architecture (`AGENTS.md` Rule 3.1):
//! - `mod.rs`: surface struct, re-exports, and `NotificationDrawerSurface::new`.
//! - `drawer_shell.rs`: layer-shell window/revealer setup and `DrawerRenderCtx` factory.
//! - `header_controls.rs`: unread label, DND/Read/Clear controls, snooze pills, and quiet-hours UI.
//! - `input_wiring.rs`: search bar, outside-dismiss handlers, and WeakRef capture-phase key routing.
//! - `sync_and_lifecycle.rs`: runtime anchoring, animations, sync, and synthetic input handlers.
//! - `controls_and_keys.rs`: OTP copy pill, snooze/quiet controls, and keyboard dispatcher.
//! - `card_widgets/`: `DrawerRenderCtx`, stack headers, notification cards, and widget diffing.
//! - `format_and_sig.rs`: filtering, localized badge strings, and row/group diff signatures.
//! - `calendar_panel/`, `dnd_schedule.rs`, `grouping.rs`, `otp_extract.rs`, `tests.rs`.

pub(crate) mod calendar_panel;
mod card_widgets;
mod controls_and_keys;
pub(crate) mod dnd_schedule;
mod drawer_shell;
mod format_and_sig;
pub(crate) mod grouping;
mod header_controls;
mod input_wiring;
pub(crate) mod otp_extract;
mod sync_and_lifecycle;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[cfg(test)]
use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{ShellModel, UiEvent};
use crate::surfaces::install_reliable_focus_grab;

use self::calendar_panel::CalendarPanel;
use self::card_widgets::DrawerRenderCtx;
#[cfg(test)]
use self::controls_and_keys::SelectableItem;
use self::dnd_schedule::{DndScheduleController, DndSnoozePreset};
use self::drawer_shell::{build_drawer_shell, mount_drawer_layout, new_render_ctx};
use self::header_controls::build_header_controls;
use self::input_wiring::{
    build_search_and_scroller, connect_search_changed_handler, install_drawer_key_controller,
    install_outside_dismiss_handlers,
};

pub(crate) use self::controls_and_keys::build_otp_copy_button;
#[cfg(test)]
pub(crate) use self::controls_and_keys::step_notification_selection;
#[cfg(test)]
pub(crate) use self::format_and_sig::{filter_notifications_by_query, format_drawer_unread_label};
#[cfg(test)]
pub(crate) use self::format_and_sig::format_group_badge;
pub(crate) use self::otp_extract::extract_otp_code;

/// Load the full retained notification history into the scrollable viewport so dismissing a card
/// never causes hidden older records to back-fill ("越删越多").
pub(super) const MAX_DRAWER_CARDS: usize = niridesk_sys::MAX_NOTIFICATION_ENTRIES;

pub struct NotificationDrawerSurface {
    pub window: gtk4::ApplicationWindow,
    drawer_revealer: gtk4::Revealer,
    anim_gen: Rc<Cell<u64>>,
    calendar: CalendarPanel,
    #[cfg(test)]
    cal_grid: gtk4::Grid,
    dnd_btn: gtk4::Button,
    snooze_label: gtk4::Label,
    snooze_buttons: Vec<(DndSnoozePreset, gtk4::Button)>,
    quiet_label: gtk4::Label,
    quiet_toggle_btn: gtk4::Button,
    quiet_window_btn: gtk4::Button,
    dnd_schedule: Rc<DndScheduleController>,
    read_btn: gtk4::Button,
    clear_btn: gtk4::Button,
    clear_armed: Rc<Cell<bool>>,
    clear_arm_timer: Rc<RefCell<Option<glib::SourceId>>>,
    unread_label: gtk4::Label,
    search_entry: gtk4::SearchEntry,
    last_unread_count: Rc<Cell<u32>>,
    scroller: gtk4::ScrolledWindow,
    render_ctx: DrawerRenderCtx,
    header_loc_dnd: Cell<Option<(UiLocale, bool)>>,
    last_unread: Cell<Option<u32>>,
    prewarm_active: Rc<Cell<bool>>,
    pending_focus: Rc<Cell<bool>>,
    had_active_focus: Rc<Cell<bool>>,
    ui_tx: UnboundedSender<UiEvent>,
}

impl NotificationDrawerSurface {
    pub fn new(
        app: &gtk4::Application,
        model: &ShellModel,
        ui_tx: UnboundedSender<UiEvent>,
    ) -> Self {
        let loc = model.locale();
        let reduced = model.theme.reduced_motion;
        let shell = build_drawer_shell(app, loc, model.snapshot.rail_edge, reduced);
        let locale = Rc::new(Cell::new(loc));
        let pending_focus = Rc::new(Cell::new(false));
        let had_active_focus = Rc::new(Cell::new(false));
        let last_dnd_enabled = Rc::new(Cell::new(model.snapshot.dnd_enabled));
        let last_unread_count = Rc::new(Cell::new(model.snapshot.unread_notifications));
        let dnd_schedule = Rc::new(DndScheduleController::new(model.ephemeral));

        let calendar = CalendarPanel::new(loc, reduced, Rc::clone(&locale), ui_tx.clone());
        #[cfg(test)]
        let cal_grid = calendar.cal_grid().clone();
        let hdr = build_header_controls(loc, &locale, &last_dnd_enabled, &dnd_schedule, &ui_tx);
        let (search_entry, scroller, cards_box) = build_search_and_scroller(loc);
        mount_drawer_layout(&shell, calendar.card(), &hdr, &search_entry, &scroller);
        install_outside_dismiss_handlers(
            &shell.window, &shell.outer, &shell.drawer, &had_active_focus, &ui_tx,
        );
        install_reliable_focus_grab(&shell.window, &hdr.dnd_btn, &pending_focus);

        let render_ctx =
            new_render_ctx(cards_box, locale, last_dnd_enabled, model.ephemeral, ui_tx.clone());
        install_drawer_key_controller(
            &shell.window, &calendar, &render_ctx, &scroller,
            &search_entry, &hdr.dnd_btn, &hdr.clear_btn,
        );
        calendar.sync_from_store(&model.store);

        let prewarm_active = Rc::new(Cell::new(false));
        connect_search_changed_handler(
            &search_entry, &render_ctx, &prewarm_active, &hdr.unread_label, &last_unread_count,
        );

        let surface = Self {
            window: shell.window,
            drawer_revealer: shell.drawer_revealer,
            anim_gen: Rc::new(Cell::new(0)),
            calendar,
            #[cfg(test)]
            cal_grid,
            dnd_btn: hdr.dnd_btn,
            snooze_label: hdr.snooze_label,
            snooze_buttons: hdr.snooze_buttons,
            quiet_label: hdr.quiet_label,
            quiet_toggle_btn: hdr.quiet_toggle_btn,
            quiet_window_btn: hdr.quiet_window_btn,
            dnd_schedule,
            read_btn: hdr.read_btn,
            clear_btn: hdr.clear_btn,
            clear_armed: hdr.clear_armed,
            clear_arm_timer: hdr.clear_arm_timer,
            unread_label: hdr.unread_label,
            search_entry,
            last_unread_count,
            scroller,
            render_ctx,
            header_loc_dnd: Cell::new(None),
            last_unread: Cell::new(None),
            prewarm_active,
            pending_focus,
            had_active_focus,
            ui_tx,
        };
        surface.sync_from_model(model);
        surface
    }
}

impl Drop for NotificationDrawerSurface {
    fn drop(&mut self) {
        if let Some(src) = self.clear_arm_timer.borrow_mut().take() {
            src.remove();
        }
        self.dnd_schedule.cancel_timers();
    }
}
