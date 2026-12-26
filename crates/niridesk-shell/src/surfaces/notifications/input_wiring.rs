//! Input, search filter, outside-click dismissal, and capture-phase keyboard wiring
//! for [`NotificationDrawerSurface`](super::NotificationDrawerSurface).
//!
//! Ownership & safety invariants:
//! - Holds a `WeakRef` (`calendar.downgrade()`) inside the capture-phase key controller
//!   to avoid reference cycles keeping the calendar subtree alive after window teardown.
//! - Preserves IME safety inside `Editable`/`TextView` entries (`Return`/`KP_Enter`/`1`/`2`/`3`
//!   proceed unmodified while `Esc` unwinds add-entry -> search filter -> drawer close).
//! - Leaves Bidi/control character sanitization inside `calendar_panel::parsing` and
//!   `card_widgets::sanitize_and_icon`.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{ShellSurface, SurfaceAction, UiLocale};
use tokio::sync::mpsc::UnboundedSender;

use super::calendar_panel::CalendarPanel;
use super::card_widgets::{DrawerRenderCtx, sync_drawer_card_widgets};
use super::controls_and_keys::dispatch_notification_key;
use super::format_and_sig::{filter_notifications_by_query, format_drawer_unread_label};
use crate::state::UiEvent;

/// Pure routing decision for capture-phase key events inside the notification drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyInterceptAction {
    FocusSearch,
    CloseAddEntry { refocus_dnd: bool },
    ClearFilter { refocus_dnd: bool },
    Proceed,
    Dispatch,
}

/// Classifies a capture-phase key press without touching GTK widgets.
///
/// Priority order matches the drawer's UX contract:
/// 1. `Ctrl+F` focuses the notification search entry.
/// 2. `Escape` closes the inline calendar add-entry bar, then clears an active search filter.
/// 3. Inside text entries, all keys except `Up`/`Down` (when add-entry is closed) and
///    fallthrough `Escape` proceed untouched so IME composition never triggers shortcuts.
/// 4. On focused buttons, `Return`/`KP_Enter`/`Space` proceed so native button click fires.
/// 5. Everything else delegates to `dispatch_notification_key`.
fn classify_capture_key(
    keyval: gdk4::Key,
    ctrl: bool,
    in_entry: bool,
    add_entry_open: bool,
    has_filter: bool,
    on_button: bool,
) -> KeyInterceptAction {
    if ctrl && (keyval == gdk4::Key::f || keyval == gdk4::Key::F) {
        return KeyInterceptAction::FocusSearch;
    }

    if in_entry {
        if keyval == gdk4::Key::Escape {
            if add_entry_open {
                return KeyInterceptAction::CloseAddEntry { refocus_dnd: true };
            }
            if has_filter {
                return KeyInterceptAction::ClearFilter { refocus_dnd: true };
            }
        } else if !matches!(keyval, gdk4::Key::Up | gdk4::Key::Down) || add_entry_open {
            return KeyInterceptAction::Proceed;
        }
    } else if keyval == gdk4::Key::Escape {
        if add_entry_open {
            return KeyInterceptAction::CloseAddEntry { refocus_dnd: false };
        }
        if has_filter {
            return KeyInterceptAction::ClearFilter { refocus_dnd: false };
        }
    }

    if (keyval == gdk4::Key::Return || keyval == gdk4::Key::KP_Enter || keyval == gdk4::Key::space)
        && on_button
    {
        return KeyInterceptAction::Proceed;
    }

    KeyInterceptAction::Dispatch
}

/// Builds the localized notification search entry, vertical scroller, and cards container.
pub(super) fn build_search_and_scroller(
    loc: UiLocale,
) -> (gtk4::SearchEntry, gtk4::ScrolledWindow, gtk4::Box) {
    let search_entry = gtk4::SearchEntry::new();
    search_entry.add_css_class("nd-omniray-entry");
    search_entry.set_search_delay(120);
    let search_tip = tr(
        loc,
        "按应用名称、标题或正文筛选通知 (Ctrl+F)…",
        "Filter by app, summary, or body (Ctrl+F)…",
    );
    search_entry.set_placeholder_text(Some(search_tip));
    search_entry.set_tooltip_text(Some(search_tip));
    search_entry.update_property(&[gtk4::accessible::Property::Label(search_tip)]);

    let scroller = gtk4::ScrolledWindow::new();
    scroller.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    scroller.set_vexpand(true);
    scroller.set_min_content_height(220);

    let cards_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    scroller.set_child(Some(&cards_box));

    (search_entry, scroller, cards_box)
}

/// Wires pointer-outside clicks and window deactivation to close the notification drawer.
pub(super) fn install_outside_dismiss_handlers(
    window: &gtk4::ApplicationWindow,
    outer: &gtk4::Box,
    drawer: &gtk4::Box,
    had_active_focus: &Rc<Cell<bool>>,
    ui_tx: &UnboundedSender<UiEvent>,
) {
    {
        let outer_w = outer.downgrade();
        let drawer_w = drawer.downgrade();
        let tx_c = ui_tx.clone();
        let click = gtk4::GestureClick::new();
        click.set_button(1);
        click.connect_released(move |_, _, x, y| {
            let (Some(outer_c), Some(drawer_c)) = (outer_w.upgrade(), drawer_w.upgrade()) else {
                return;
            };
            let inside_drawer = outer_c
                .pick(x, y, gtk4::PickFlags::DEFAULT)
                .is_some_and(|w| w == drawer_c || w.is_ancestor(&drawer_c));
            if !inside_drawer {
                let _ = tx_c.send(UiEvent::Surface {
                    surface: ShellSurface::Notifications,
                    action: SurfaceAction::Close,
                });
            }
        });
        outer.add_controller(click);
    }

    // Auto-dismiss drawer if user clicks outside onto another window / desktop.
    {
        let had_focus = Rc::clone(had_active_focus);
        let tx = ui_tx.clone();
        window.connect_is_active_notify(move |win| {
            if !win.is_visible() {
                had_focus.set(false);
                return;
            }
            if win.is_active() {
                had_focus.set(true);
            } else if had_focus.replace(false) {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::Notifications,
                    action: SurfaceAction::Close,
                });
            }
        });
    }
}

/// Installs the capture-phase keyboard controller (`Mod+N`) with weak lifetime guards.
pub(super) fn install_drawer_key_controller(
    window: &gtk4::ApplicationWindow,
    calendar: &CalendarPanel,
    render_ctx: &DrawerRenderCtx,
    scroller: &gtk4::ScrolledWindow,
    search_entry: &gtk4::SearchEntry,
    dnd_btn: &gtk4::Button,
    clear_btn: &gtk4::Button,
) {
    let cal_weak = calendar.downgrade();
    let rctx_weak = render_ctx.downgrade();
    let scroller_weak = scroller.downgrade();
    let win_weak = window.downgrade();
    let search_weak = search_entry.downgrade();
    let dnd_focus_weak = dnd_btn.downgrade();
    let clear_btn_weak = clear_btn.downgrade();

    let key_ctrl = gtk4::EventControllerKey::new();
    key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
    key_ctrl.connect_key_pressed(move |_, keyval, _, state| {
        let (
            Some(cal_ref),
            Some(rctx),
            Some(scroller_ref),
            Some(win_ref),
            Some(search_ref),
            Some(dnd_focus_ref),
            Some(clear_btn_ref),
        ) = (
            cal_weak.upgrade(),
            rctx_weak.upgrade(),
            scroller_weak.upgrade(),
            win_weak.upgrade(),
            search_weak.upgrade(),
            dnd_focus_weak.upgrade(),
            clear_btn_weak.upgrade(),
        )
        else {
            return glib::Propagation::Proceed;
        };
        let ctrl = state.contains(gdk4::ModifierType::CONTROL_MASK);
        let focused = GtkWindowExt::focus(&win_ref);
        let in_entry = focused.as_ref().is_some_and(|w| {
            w.is::<gtk4::Editable>()
                || w.ancestor(gtk4::Editable::static_type()).is_some()
                || w.is::<gtk4::TextView>()
                || w.ancestor(gtk4::TextView::static_type()).is_some()
        });
        let on_button = focused.as_ref().is_some_and(|w| {
            w.downcast_ref::<gtk4::Button>().is_some()
                || w.ancestor(gtk4::Button::static_type()).is_some()
        });
        let has_filter = !rctx.filter_query.borrow().is_empty() || !search_ref.text().is_empty();

        match classify_capture_key(
            keyval,
            ctrl,
            in_entry,
            cal_ref.is_add_entry_open(),
            has_filter,
            on_button,
        ) {
            KeyInterceptAction::FocusSearch => {
                let _ = search_ref.grab_focus();
                glib::Propagation::Stop
            }
            KeyInterceptAction::CloseAddEntry { refocus_dnd } => {
                cal_ref.close_add_entry();
                if refocus_dnd {
                    let _ = dnd_focus_ref.grab_focus();
                }
                glib::Propagation::Stop
            }
            KeyInterceptAction::ClearFilter { refocus_dnd } => {
                search_ref.set_text("");
                if refocus_dnd {
                    let _ = dnd_focus_ref.grab_focus();
                }
                glib::Propagation::Stop
            }
            KeyInterceptAction::Proceed => glib::Propagation::Proceed,
            KeyInterceptAction::Dispatch => {
                if dispatch_notification_key(
                    keyval,
                    &cal_ref,
                    &rctx,
                    &scroller_ref,
                    &clear_btn_ref,
                ) {
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            }
        }
    });
    window.add_controller(key_ctrl);
}

/// Connects live query filtering from `search_entry` to the unread label and card list.
pub(super) fn connect_search_changed_handler(
    search_entry: &gtk4::SearchEntry,
    render_ctx: &DrawerRenderCtx,
    prewarm_active: &Rc<Cell<bool>>,
    unread_label: &gtk4::Label,
    last_unread_count: &Rc<Cell<u32>>,
) {
    let rctx_weak = render_ctx.downgrade();
    let pactive = Rc::clone(prewarm_active);
    let unread_weak = unread_label.downgrade();
    let last_unread = Rc::clone(last_unread_count);
    search_entry.connect_search_changed(move |entry| {
        let (Some(rctx), Some(unread_lbl)) = (rctx_weak.upgrade(), unread_weak.upgrade()) else {
            return;
        };
        let q = entry.text().trim().to_string();
        *rctx.filter_query.borrow_mut() = q.clone();
        let total_rows = rctx.all_rows.borrow().clone();
        if pactive.get() && total_rows.is_empty() {
            return;
        }
        pactive.set(false);
        let filtered = filter_notifications_by_query(&total_rows, &q);
        let loc = rctx.locale.get();
        unread_lbl.set_text(&format_drawer_unread_label(
            loc,
            last_unread.get(),
            &q,
            filtered.len(),
            total_rows.len(),
        ));
        sync_drawer_card_widgets(
            &rctx,
            &filtered,
            total_rows.is_empty(),
            &q,
            loc,
            rctx.last_dnd_enabled.get(),
        );
    });
}

#[cfg(test)]
mod tests {
    use super::{KeyInterceptAction, classify_capture_key};

    #[test]
    fn capture_key_prioritizes_ctrl_f_and_escape_unwind_order() {
        assert_eq!(
            classify_capture_key(gdk4::Key::f, true, true, true, true, true),
            KeyInterceptAction::FocusSearch
        );
        assert_eq!(
            classify_capture_key(gdk4::Key::F, true, false, false, false, false),
            KeyInterceptAction::FocusSearch
        );
        // Inside entry: Esc closes calendar add-entry first, then clears filter, then dispatches.
        assert_eq!(
            classify_capture_key(gdk4::Key::Escape, false, true, true, true, false),
            KeyInterceptAction::CloseAddEntry { refocus_dnd: true }
        );
        assert_eq!(
            classify_capture_key(gdk4::Key::Escape, false, true, false, true, false),
            KeyInterceptAction::ClearFilter { refocus_dnd: true }
        );
        assert_eq!(
            classify_capture_key(gdk4::Key::Escape, false, true, false, false, false),
            KeyInterceptAction::Dispatch
        );
        // Outside entry: Esc unwinds without refocusing DND button.
        assert_eq!(
            classify_capture_key(gdk4::Key::Escape, false, false, true, false, false),
            KeyInterceptAction::CloseAddEntry { refocus_dnd: false }
        );
        assert_eq!(
            classify_capture_key(gdk4::Key::Escape, false, false, false, true, false),
            KeyInterceptAction::ClearFilter { refocus_dnd: false }
        );
    }

    #[test]
    fn capture_key_protects_ime_entries_and_focused_buttons() {
        // Return and digit shortcuts inside entries must proceed for IME / typing.
        assert_eq!(
            classify_capture_key(gdk4::Key::Return, false, true, false, false, false),
            KeyInterceptAction::Proceed
        );
        assert_eq!(
            classify_capture_key(gdk4::Key::_1, false, true, false, false, false),
            KeyInterceptAction::Proceed
        );
        // Up/Down inside search entry navigate cards only when calendar add-entry is closed.
        assert_eq!(
            classify_capture_key(gdk4::Key::Down, false, true, false, false, false),
            KeyInterceptAction::Dispatch
        );
        assert_eq!(
            classify_capture_key(gdk4::Key::Down, false, true, true, false, false),
            KeyInterceptAction::Proceed
        );
        // Focused buttons receive Return/KP_Enter/Space natively.
        for key in [gdk4::Key::Return, gdk4::Key::KP_Enter, gdk4::Key::space] {
            assert_eq!(
                classify_capture_key(key, false, false, false, false, true),
                KeyInterceptAction::Proceed
            );
        }
        assert_eq!(
            classify_capture_key(gdk4::Key::Return, false, false, false, false, false),
            KeyInterceptAction::Dispatch
        );
    }
}
