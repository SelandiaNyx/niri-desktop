//! Window-level capture keyboard controller for `ai_drawer::widgets_and_wire`.
//!
//! ## What This Module Owns
//! - [`install_window_key_controller`]: handles `Esc` (popover passthrough -> collapse settings ->
//!   cancel active stream -> close drawer), `Ctrl+N` (new conversation), and `Ctrl+L` (focus
//!   prompt view).
//!
//! ## What This Module Does NOT Own
//! - Prompt `TextView` submit/newline/recall key handling (`prompt_input.rs`).
//! - Layer-Shell window setup (`super::super::builder`).
//!
//! ## Reference-Cycle Safety
//! Captures weak handles (`window.downgrade()`, `prompt_view.downgrade()`) so the capture-phase
//! `EventControllerKey` never creates an `ApplicationWindow -> Controller -> ApplicationWindow`
//! strong reference cycle.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_ipc::{ShellSurface, SurfaceAction};
use niridesk_sys::AiCancelHandle;
use tokio::sync::mpsc::UnboundedSender;

use super::super::settings_panel::AiSettingsPanel;
use crate::state::UiEvent;

pub(in super::super) fn install_window_key_controller(
    window: &gtk4::ApplicationWindow,
    prompt_view: &gtk4::TextView,
    settings: &AiSettingsPanel,
    connecting: &Rc<Cell<bool>>,
    active_cancel: &Rc<RefCell<Option<AiCancelHandle>>>,
    ui_tx: &UnboundedSender<UiEvent>,
) {
    // Weak handles avoid `ApplicationWindow -> EventControllerKey -> ApplicationWindow` cycles.
    let win_weak = window.downgrade();
    let pv_weak = prompt_view.downgrade();
    let conn_ref = Rc::clone(connecting);
    let cancel_ref = Rc::clone(active_cancel);
    let tx = ui_tx.clone();
    let collapse_settings = settings.escape_collapser(prompt_view);
    let win_keys = gtk4::EventControllerKey::new();
    win_keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
    win_keys.connect_key_pressed(move |_, keyval, _, state| {
        let ctrl = state.contains(gdk4::ModifierType::CONTROL_MASK);

        if keyval == gdk4::Key::Escape {
            if let Some(win) = win_weak.upgrade()
                && GtkWindowExt::focus(&win)
                    .is_some_and(|w| w.ancestor(gtk4::Popover::static_type()).is_some())
            {
                return glib::Propagation::Proceed;
            }
            if collapse_settings() {
                return glib::Propagation::Stop;
            }
            if conn_ref.get() || cancel_ref.borrow().is_some() {
                let _ = tx.send(UiEvent::AiCancelStream);
            } else {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::AiDrawer,
                    action: SurfaceAction::Close,
                });
            }
            return glib::Propagation::Stop;
        }

        if ctrl && (keyval == gdk4::Key::n || keyval == gdk4::Key::N) {
            let _ = tx.send(UiEvent::AiNewConversation);
            return glib::Propagation::Stop;
        }

        if ctrl && (keyval == gdk4::Key::l || keyval == gdk4::Key::L) {
            if let Some(pv) = pv_weak.upgrade() {
                let _ = pv.grab_focus();
            }
            return glib::Propagation::Stop;
        }

        glib::Propagation::Proceed
    });
    window.add_controller(win_keys);
}
