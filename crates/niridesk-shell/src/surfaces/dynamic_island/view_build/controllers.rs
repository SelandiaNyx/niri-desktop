//! Input and focus controllers for the Dynamic Island: hover pointer tracking (bridged with rail
//! hover timers), capture-phase keyboard shortcuts (`Esc` / `Space` / `Left` / `Right`), and
//! click-outside auto-dismiss on active-focus loss.
//!
//! - **Does NOT own**: daemon hover debounce timers or window map/unmap reveal animations.
//! - **Cycle safety**: keyboard controller captures `WeakRef`s to `window` and `seek_scale` so
//!   `window -> controller -> closure` holds zero strong widget reference cycles.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_ipc::{ShellSurface, SurfaceAction};
use tokio::sync::mpsc::UnboundedSender;

use super::state::IslandUiState;
use super::transport::TransportWidgets;
use crate::state::UiEvent;

/// Action resolved for a key press arriving at the Dynamic Island capture controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum IslandKeyAction {
    Close,
    PlayPause,
    Left,
    Right,
    Ignore,
}

/// Maps a keyval onto its Dynamic Island action while preserving native Left/Right adjustment
/// when keyboard focus is explicitly inside the progress scrubber scale.
pub(super) fn classify_island_key(keyval: gdk4::Key, on_slider: bool) -> IslandKeyAction {
    if keyval == gdk4::Key::Escape {
        IslandKeyAction::Close
    } else if keyval == gdk4::Key::space {
        IslandKeyAction::PlayPause
    } else if !on_slider && keyval == gdk4::Key::Left {
        IslandKeyAction::Left
    } else if !on_slider && keyval == gdk4::Key::Right {
        IslandKeyAction::Right
    } else {
        IslandKeyAction::Ignore
    }
}

/// Pure focus-loss transition tracker: returns `true` when the island should auto-dismiss
/// because it transitioned from actively focused to unfocused while still visible.
pub(super) fn should_dismiss_on_active_change(
    is_visible: bool,
    is_active: bool,
    had_active_focus: &Cell<bool>,
) -> bool {
    if !is_visible {
        had_active_focus.set(false);
        return false;
    }
    if is_active {
        had_active_focus.set(true);
        false
    } else {
        had_active_focus.replace(false)
    }
}

/// Installs hover motion tracking, keyboard shortcuts, and click-outside focus dismissal.
pub(super) fn install_input_controllers(
    window: &gtk4::ApplicationWindow,
    card: &gtk4::Box,
    seek_scale: &gtk4::Scale,
    state: &IslandUiState,
    transport: &TransportWidgets,
    ui_tx: &UnboundedSender<UiEvent>,
) {
    install_hover_controller(card, state, ui_tx);
    install_keyboard_controller(window, seek_scale, transport, ui_tx);
    install_focus_dismiss(window, state, ui_tx);
}

fn install_hover_controller(
    card: &gtk4::Box,
    state: &IslandUiState,
    ui_tx: &UnboundedSender<UiEvent>,
) {
    let motion = gtk4::EventControllerMotion::new();
    let inside_enter = Rc::clone(&state.pointer_inside);
    let tx_enter = ui_tx.clone();
    motion.connect_enter(move |_, _, _| {
        inside_enter.set(true);
        let _ = tx_enter.send(UiEvent::DynamicIslandSurfaceHover(true));
    });
    let inside_leave = Rc::clone(&state.pointer_inside);
    let tx_leave = ui_tx.clone();
    motion.connect_leave(move |_| {
        inside_leave.set(false);
        let _ = tx_leave.send(UiEvent::DynamicIslandSurfaceHover(false));
    });
    card.add_controller(motion);
}

fn install_keyboard_controller(
    window: &gtk4::ApplicationWindow,
    seek_scale: &gtk4::Scale,
    transport: &TransportWidgets,
    ui_tx: &UnboundedSender<UiEvent>,
) {
    let key_ctrl = gtk4::EventControllerKey::new();
    key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);

    let tx_key = ui_tx.clone();
    let cb_play = Rc::clone(&transport.dispatch_play_pause);
    let cb_left = Rc::clone(&transport.dispatch_left);
    let cb_right = Rc::clone(&transport.dispatch_right);
    let scale_weak = seek_scale.downgrade();
    let win_weak = window.downgrade();

    key_ctrl.connect_key_pressed(move |_, keyval, _, _| {
        let on_slider = win_weak
            .upgrade()
            .zip(scale_weak.upgrade())
            .and_then(|(win, sc)| GtkWindowExt::focus(&win).map(|f| (f, sc)))
            .is_some_and(|(f, sc)| f == sc || f.is_ancestor(&sc) || sc.is_ancestor(&f));

        match classify_island_key(keyval, on_slider) {
            IslandKeyAction::Close => {
                let _ = tx_key.send(UiEvent::Surface {
                    surface: ShellSurface::DynamicIsland,
                    action: SurfaceAction::Close,
                });
                glib::Propagation::Stop
            }
            IslandKeyAction::PlayPause => {
                cb_play();
                glib::Propagation::Stop
            }
            IslandKeyAction::Left => {
                cb_left();
                glib::Propagation::Stop
            }
            IslandKeyAction::Right => {
                cb_right();
                glib::Propagation::Stop
            }
            IslandKeyAction::Ignore => glib::Propagation::Proceed,
        }
    });
    window.add_controller(key_ctrl);
}

fn install_focus_dismiss(
    window: &gtk4::ApplicationWindow,
    state: &IslandUiState,
    ui_tx: &UnboundedSender<UiEvent>,
) {
    let had_focus = Rc::clone(&state.had_active_focus);
    let tx = ui_tx.clone();
    window.connect_is_active_notify(move |win| {
        if should_dismiss_on_active_change(win.is_visible(), win.is_active(), &had_focus) {
            let _ = tx.send(UiEvent::Surface {
                surface: ShellSurface::DynamicIsland,
                action: SurfaceAction::Close,
            });
        }
    });
}
