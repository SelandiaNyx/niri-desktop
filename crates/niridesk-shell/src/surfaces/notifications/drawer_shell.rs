//! Layer-shell window shell, revealer container, and initial [`DrawerRenderCtx`]
//! construction for [`NotificationDrawerSurface`](super::NotificationDrawerSurface).
//!
//! Responsibilities:
//! - Initializes the `niridesk-notifications` `Layer::Overlay` / `KeyboardMode::Exclusive`
//!   window, anchors it for the configured rail edge, and sets up the crossfade revealer.
//! - Constructs a fresh [`DrawerRenderCtx`] with empty diff caches and shared state handles.
//! - Does not attach header controls, keyboard controllers, or signal handlers.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer};
use niridesk_design::tr;
use niridesk_ipc::{DockEdge, UiLocale};
use niridesk_sys::NotificationRow;
use tokio::sync::mpsc::UnboundedSender;

use super::card_widgets::DrawerRenderCtx;
use super::header_controls::HeaderControls;
use crate::state::UiEvent;
use crate::surfaces::{FlyoutKind, anchor_flyout_for_kind, init_layer_window};

/// Crossfade reveal animation duration (ms) when reduced motion is disabled.
const DRAWER_TRANSITION_MS: u32 = 140;

/// Core container hierarchy for the notification & calendar drawer surface.
pub(super) struct DrawerShell {
    pub(super) window: gtk4::ApplicationWindow,
    pub(super) outer: gtk4::Box,
    pub(super) drawer_revealer: gtk4::Revealer,
    pub(super) drawer: gtk4::Box,
}

/// Returns the revealer crossfade duration for the drawer (`0` under reduced motion).
pub(super) fn drawer_transition_duration_ms(reduced_motion: bool) -> u32 {
    if reduced_motion {
        0
    } else {
        DRAWER_TRANSITION_MS
    }
}

/// Builds the layer-shell overlay window, outer click-catcher box, revealer, and drawer root box.
pub(super) fn build_drawer_shell(
    app: &gtk4::Application,
    loc: UiLocale,
    rail_edge: DockEdge,
    reduced_motion: bool,
) -> DrawerShell {
    let window = gtk4::ApplicationWindow::new(app);
    window.set_title(Some(tr(
        loc,
        "NiriDesk 通知与日历",
        "NiriDesk Notifications & Calendar",
    )));
    init_layer_window(
        &window,
        "niridesk-notifications",
        Layer::Overlay,
        KeyboardMode::Exclusive,
    );
    anchor_flyout_for_kind(&window, rail_edge, FlyoutKind::NotificationDrawer);

    let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    let drawer_revealer = gtk4::Revealer::new();
    drawer_revealer.set_transition_type(gtk4::RevealerTransitionType::Crossfade);
    drawer_revealer.set_transition_duration(drawer_transition_duration_ms(reduced_motion));
    drawer_revealer.set_reveal_child(true);
    drawer_revealer.set_vexpand(true);

    let drawer = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    drawer.add_css_class("nd-notification-drawer");
    drawer.set_size_request(400, -1);
    drawer.set_vexpand(true);

    DrawerShell {
        window,
        outer,
        drawer_revealer,
        drawer,
    }
}

/// Mounts the calendar card, header control rows, search entry, and scroller into the
/// revealer shell and sets the outer container as the layer window's child.
pub(super) fn mount_drawer_layout(
    shell: &DrawerShell,
    calendar_card: &impl IsA<gtk4::Widget>,
    hdr: &HeaderControls,
    search_entry: &gtk4::SearchEntry,
    scroller: &gtk4::ScrolledWindow,
) {
    shell.drawer.append(calendar_card);
    shell.drawer.append(&hdr.ctrl_row);
    shell.drawer.append(&hdr.snooze_row);
    shell.drawer.append(&hdr.quiet_row);
    shell.drawer.append(search_entry);
    shell.drawer.append(scroller);
    shell.drawer_revealer.set_child(Some(&shell.drawer));
    shell.outer.append(&shell.drawer_revealer);
    crate::surfaces::frame_clock::set_reusable_layer_child(&shell.window, &shell.outer);
}

/// Creates a fresh [`DrawerRenderCtx`] sharing the surface's locale, DND flag, and event sender.
pub(super) fn new_render_ctx(
    cards_box: gtk4::Box,
    locale: Rc<Cell<UiLocale>>,
    last_dnd_enabled: Rc<Cell<bool>>,
    ephemeral: bool,
    ui_tx: UnboundedSender<UiEvent>,
) -> DrawerRenderCtx {
    DrawerRenderCtx {
        cards_box,
        card_widgets: Rc::new(RefCell::new(Vec::new())),
        rendered_cards: Rc::new(RefCell::new(HashMap::new())),
        selectable_items: Rc::new(RefCell::new(Vec::new())),
        selected_card_idx: Rc::new(Cell::new(0)),
        expanded_groups: Rc::new(RefCell::new(HashSet::new())),
        all_rows: Rc::new(RefCell::new(Vec::<NotificationRow>::new())),
        filter_query: Rc::new(RefCell::new(String::new())),
        cards_sig: Rc::new(Cell::new(0)),
        locale,
        last_dnd_enabled,
        ephemeral,
        ui_tx,
    }
}

#[cfg(test)]
mod tests {
    use super::{DRAWER_TRANSITION_MS, drawer_transition_duration_ms};

    #[test]
    fn drawer_transition_respects_reduced_motion() {
        assert_eq!(drawer_transition_duration_ms(true), 0);
        assert_eq!(drawer_transition_duration_ms(false), DRAWER_TRANSITION_MS);
    }
}
