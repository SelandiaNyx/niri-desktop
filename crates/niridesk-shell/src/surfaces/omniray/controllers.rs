//! Window lifecycle, entry activate, pointer click, mode switcher, and capture-phase keyboard
//! controllers for `OmniRaySurface`.
//!
//! - **Owns**: `wire_omniray_controllers`.
//! - **Does NOT own**: Widget chrome (`ui_chrome.rs`) or snippet/OCR/process actions (`callbacks/`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use niridesk_ipc::{RailStyle, ShellSurface, SurfaceAction, UiLocale};
use tokio::sync::mpsc::UnboundedSender;

use super::input_handlers::{
    activate_omni_item, collect_focusable_buttons, mode_for_ctrl_shortcut, select_listbox_index,
    should_activate_row_on_single_click, should_force_secondary_activate, step_listbox_selection,
};
use super::list_rendering::OmniPreviewCtx;
use super::query_engine::OmniItem;
use crate::state::{OmniMode, UiEvent};
use crate::surfaces::install_reliable_focus_grab;

// One-shot GTK signal wiring takes explicit widget/state refs (16 args) without adding a struct.
#[allow(clippy::too_many_arguments)]
pub(super) fn wire_omniray_controllers(
    window: &gtk4::ApplicationWindow,
    search_entry: &gtk4::Entry,
    list_scroller: &gtk4::ScrolledWindow,
    listbox: &gtk4::ListBox,
    preview_box: &gtk4::Box,
    mode_buttons: &[gtk4::Button; 4],
    mode: &Rc<Cell<OmniMode>>,
    items: &Rc<RefCell<Vec<OmniItem>>>,
    locale: &Rc<Cell<UiLocale>>,
    current_rail_style: &Rc<Cell<RailStyle>>,
    pending_signal: &Rc<Cell<Option<super::SignalPrompt>>>,
    file_search_gen: &Arc<AtomicU64>,
    pending_focus: &Rc<Cell<bool>>,
    had_active_focus: &Rc<Cell<bool>>,
    preview_ctx_base: &OmniPreviewCtx,
    ui_tx: &UnboundedSender<UiEvent>,
) {
    install_reliable_focus_grab(window, search_entry, pending_focus);

    // Auto-dismiss Omni-Ray / Clipboard if user clicks outside onto another window after focus
    // was established, and handle WM close requests safely without destroying the singleton window.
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
                    surface: ShellSurface::Launcher,
                    action: SurfaceAction::Close,
                });
            }
        });
    }
    {
        let tx = ui_tx.clone();
        window.connect_close_request(move |_| {
            let _ = tx.send(UiEvent::Surface {
                surface: ShellSurface::Launcher,
                action: SurfaceAction::Close,
            });
            glib::Propagation::Stop
        });
    }

    // Plain Enter via `Entry::connect_activate` runs ONLY after GTK `IMContext` finishes preedit!
    {
        let lb_weak = listbox.downgrade();
        let items_ref = Rc::clone(items);
        let loc_ref = Rc::clone(locale);
        let rail_ref = Rc::clone(current_rail_style);
        let ctx_base = preview_ctx_base.clone();
        let tx = ui_tx.clone();
        search_entry.connect_activate(move |_| {
            let Some(listbox_ref) = lb_weak.upgrade() else {
                return;
            };
            let selected = listbox_ref
                .selected_row()
                .and_then(|row| usize::try_from(row.index()).ok())
                .and_then(|idx| items_ref.borrow().get(idx).cloned());
            if let Some(item) = selected {
                let mut ctx = ctx_base.clone();
                ctx.current_rail_style = rail_ref.get();
                activate_omni_item(&item, false, loc_ref.get(), &tx, &ctx);
            }
        });
    }

    // Single-click activates `>` OS commands and Studio settings immediately (matching Enter
    // with zero keyboard-only trap), while deduplicating immediate double-clicks.
    let recent_single_click: Rc<Cell<Option<(usize, Instant)>>> = Rc::new(Cell::new(None));
    {
        let lb_weak = listbox.downgrade();
        let items_click = Rc::clone(items);
        let loc_click = Rc::clone(locale);
        let rail_click = Rc::clone(current_rail_style);
        let ctx_click = preview_ctx_base.clone();
        let tx_click = ui_tx.clone();
        let recent_c = Rc::clone(&recent_single_click);
        let click = gtk4::GestureClick::new();
        click.set_button(1);
        click.set_propagation_phase(gtk4::PropagationPhase::Bubble);
        click.connect_released(move |_, n_press, _, y| {
            if n_press != 1 || !y.is_finite() {
                return;
            }
            let Some(lb_click) = lb_weak.upgrade() else {
                return;
            };
            let Some(row) = lb_click.row_at_y(y.round() as i32) else {
                return;
            };
            let selected = usize::try_from(row.index())
                .ok()
                .and_then(|idx| items_click.borrow().get(idx).cloned().map(|it| (idx, it)));
            if let Some((idx, item)) = selected
                && should_activate_row_on_single_click(&item)
            {
                lb_click.select_row(Some(&row));
                recent_c.set(Some((idx, Instant::now())));
                let mut ctx = ctx_click.clone();
                ctx.current_rail_style = rail_click.get();
                activate_omni_item(&item, false, loc_click.get(), &tx_click, &ctx);
            }
        });
        listbox.add_controller(click);
    }

    // Double-click (or `row.activate()`) triggers primary action on any row
    {
        let items_ref = Rc::clone(items);
        let loc_ref = Rc::clone(locale);
        let rail_ref = Rc::clone(current_rail_style);
        let ctx_act = preview_ctx_base.clone();
        let tx = ui_tx.clone();
        let recent_act = Rc::clone(&recent_single_click);
        listbox.connect_row_activated(move |_, row| {
            let selected = usize::try_from(row.index())
                .ok()
                .and_then(|idx| items_ref.borrow().get(idx).cloned().map(|it| (idx, it)));
            if let Some((idx, item)) = selected {
                if let Some((prev_idx, ts)) = recent_act.get()
                    && prev_idx == idx
                    && ts.elapsed() < Duration::from_millis(350)
                {
                    recent_act.set(None);
                    return;
                }
                let mut ctx = ctx_act.clone();
                ctx.current_rail_style = rail_ref.get();
                activate_omni_item(&item, false, loc_ref.get(), &tx, &ctx);
            }
        });
    }

    // Mode button clicks
    for (idx, m) in OmniMode::ALL.into_iter().enumerate() {
        let tx = ui_tx.clone();
        mode_buttons[idx].connect_clicked(move |_| {
            let _ = tx.send(UiEvent::SetOmniMode(m));
        });
    }

    // Capture phase keyboard controller on window (weak refs avoid window -> ctrl -> window cycles)
    {
        let win_weak = window.downgrade();
        let lb_weak = listbox.downgrade();
        let scroller_weak = list_scroller.downgrade();
        let entry_weak = search_entry.downgrade();
        let preview_weak = preview_box.downgrade();
        let items_ref = Rc::clone(items);
        let mode_ref = Rc::clone(mode);
        let loc_ref = Rc::clone(locale);
        let rail_ref = Rc::clone(current_rail_style);
        let armed_ref = Rc::clone(pending_signal);
        let file_gen_ref = Arc::clone(file_search_gen);
        let ctx_key = preview_ctx_base.clone();
        let tx = ui_tx.clone();
        let key_ctrl = gtk4::EventControllerKey::new();
        key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
        // GTK delivers auto-repeated presses to both the entry and preview buttons.
        // A held key must not acknowledge its own termination prompt.
        let held = Rc::new(Cell::new(None::<u32>));
        let released = Rc::clone(&held);
        key_ctrl.connect_key_released(move |_, _, code, _| {
            if released.get() == Some(code) { released.set(None); }
        });
        let reset = Rc::clone(&held);
        window.connect_unmap(move |_| reset.set(None));
        key_ctrl.connect_key_pressed(move |_, keyval, keycode, state| {
            let (Some(win_ref), Some(listbox_ref), Some(scroller_ref), Some(entry_ref), Some(preview_ref)) = (
                win_weak.upgrade(),
                lb_weak.upgrade(),
                scroller_weak.upgrade(),
                entry_weak.upgrade(),
                preview_weak.upgrade(),
            ) else {
                return glib::Propagation::Proceed;
            };
            if matches!(keyval, gdk4::Key::Return | gdk4::Key::KP_Enter | gdk4::Key::space)
                && (held.get() == Some(keycode) || listbox_ref.selected_row()
                    .and_then(|row| usize::try_from(row.index()).ok())
                    .is_some_and(|idx| match items_ref.borrow().get(idx) {
                        Some(OmniItem::Process(_)) => true,
                        Some(OmniItem::App(app)) => niridesk_sys::WaydroidLaunch::requires_review(app),
                        _ => false,
                    }))
                && held.replace(Some(keycode)) == Some(keycode)
            {
                return glib::Propagation::Stop;
            }
            // A review page owns the keyboard while the normal card is inert.
            // Never send a second launch through the hidden selection.
            if !entry_ref.is_sensitive() {
                return glib::Propagation::Proceed;
            }
            let ctrl = state.contains(gdk4::ModifierType::CONTROL_MASK);
            let shift = state.contains(gdk4::ModifierType::SHIFT_MASK);
            let alt = state.contains(gdk4::ModifierType::ALT_MASK);

            if keyval == gdk4::Key::Escape {
                armed_ref.set(None);
                file_gen_ref.fetch_add(1, Ordering::Relaxed);
                if !entry_ref.text().is_empty() {
                    entry_ref.set_text("");
                    let _ = entry_ref.grab_focus();
                    return glib::Propagation::Stop;
                }
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::Launcher,
                    action: SurfaceAction::Close,
                });
                return glib::Propagation::Stop;
            }

            if let Some(target_mode) = mode_for_ctrl_shortcut(ctrl, keyval) {
                let _ = tx.send(UiEvent::SetOmniMode(target_mode));
                return glib::Propagation::Stop;
            }

            if keyval == gdk4::Key::Tab || keyval == gdk4::Key::ISO_Left_Tab {
                let backward = shift || keyval == gdk4::Key::ISO_Left_Tab;
                if !ctrl && !alt {
                    let btns = collect_focusable_buttons(&preview_ref);
                    if !btns.is_empty() {
                        let focused_idx = GtkWindowExt::focus(&win_ref).and_then(|f| {
                            btns.iter().position(|b| {
                                f == *b.upcast_ref::<gtk4::Widget>() || f.is_ancestor(b)
                            })
                        });
                        if let Some(pos) = focused_idx {
                            // Step cleanly across all preview buttons, wrapping back to search entry.
                            if backward {
                                if pos > 0 {
                                    let _ = btns[pos - 1].grab_focus();
                                } else {
                                    let _ = entry_ref.grab_focus();
                                }
                            } else if pos + 1 < btns.len() {
                                let _ = btns[pos + 1].grab_focus();
                            } else {
                                let _ = entry_ref.grab_focus();
                            }
                            return glib::Propagation::Stop;
                        } else if !backward {
                            let _ = btns[0].grab_focus();
                            return glib::Propagation::Stop;
                        }
                    }
                }
                let next_m = if backward {
                    mode_ref.get().prev()
                } else {
                    mode_ref.get().next()
                };
                let _ = tx.send(UiEvent::SetOmniMode(next_m));
                return glib::Propagation::Stop;
            }

            if keyval == gdk4::Key::Down
                || (ctrl && (keyval == gdk4::Key::j || keyval == gdk4::Key::n))
            {
                let total = items_ref.borrow().len();
                step_listbox_selection(&listbox_ref, &scroller_ref, total, 1);
                return glib::Propagation::Stop;
            }

            if keyval == gdk4::Key::Up
                || (ctrl && (keyval == gdk4::Key::k || keyval == gdk4::Key::p || keyval == gdk4::Key::P))
            {
                if ctrl
                    && (keyval == gdk4::Key::p || keyval == gdk4::Key::P)
                    && mode_ref.get() == OmniMode::Clipboard
                {
                    let clip_toggle = listbox_ref
                        .selected_row()
                        .and_then(|row| usize::try_from(row.index()).ok())
                        .and_then(|idx| match items_ref.borrow().get(idx) {
                            Some(OmniItem::Clipboard(clip)) => Some((clip.id, !clip.pinned)),
                            _ => None,
                        });
                    if let Some((row_id, pinned)) = clip_toggle {
                        let _ = tx.send(UiEvent::TogglePinClipboard { row_id, pinned });
                    }
                    return glib::Propagation::Stop;
                }
                let total = items_ref.borrow().len();
                step_listbox_selection(&listbox_ref, &scroller_ref, total, -1);
                return glib::Propagation::Stop;
            }

            if keyval == gdk4::Key::Page_Down {
                let total = items_ref.borrow().len();
                step_listbox_selection(&listbox_ref, &scroller_ref, total, 8);
                return glib::Propagation::Stop;
            }

            if keyval == gdk4::Key::Page_Up {
                let total = items_ref.borrow().len();
                step_listbox_selection(&listbox_ref, &scroller_ref, total, -8);
                return glib::Propagation::Stop;
            }

            if ctrl && keyval == gdk4::Key::Home {
                let total = items_ref.borrow().len();
                select_listbox_index(&listbox_ref, &scroller_ref, total, 0);
                return glib::Propagation::Stop;
            }

            if ctrl && keyval == gdk4::Key::End {
                let len = items_ref.borrow().len();
                if len > 0 {
                    select_listbox_index(&listbox_ref, &scroller_ref, len, len - 1);
                }
                return glib::Propagation::Stop;
            }

            // Windows mode (`Ctrl+3`): `Ctrl+W` or `Delete` (at end / Shift) closes selected window
            // non-blockingly via `UiEvent::CloseWindow` (dispatched off main thread by backend).
            if mode_ref.get() == OmniMode::Windows
                && ((ctrl && (keyval == gdk4::Key::w || keyval == gdk4::Key::W))
                    || keyval == gdk4::Key::Delete)
            {
                let is_ctrl_w = ctrl && (keyval == gdk4::Key::w || keyval == gdk4::Key::W);
                let at_end = entry_ref.position() as usize >= entry_ref.text().chars().count();
                if is_ctrl_w || shift || at_end {
                    let win_id = listbox_ref
                        .selected_row()
                        .and_then(|row| usize::try_from(row.index()).ok())
                        .and_then(|idx| match items_ref.borrow().get(idx) {
                            Some(OmniItem::Window(win)) => Some(win.id),
                            _ => None,
                        });
                    if let Some(id) = win_id {
                        let _ = tx.send(UiEvent::CloseWindow(id));
                    }
                    return glib::Propagation::Stop;
                }
                return glib::Propagation::Proceed;
            }

            if keyval == gdk4::Key::Delete && mode_ref.get() == OmniMode::Clipboard {
                let at_end = entry_ref.position() as usize >= entry_ref.text().chars().count();
                if shift || at_end {
                    let clip_id = listbox_ref
                        .selected_row()
                        .and_then(|row| usize::try_from(row.index()).ok())
                        .and_then(|idx| match items_ref.borrow().get(idx) {
                            Some(OmniItem::Clipboard(clip)) => Some(clip.id),
                            _ => None,
                        });
                    if let Some(id) = clip_id {
                        let _ = tx.send(UiEvent::DeleteClipboardRow(id));
                    }
                    return glib::Propagation::Stop;
                }
                return glib::Propagation::Proceed;
            }

            if ctrl && (keyval == gdk4::Key::c || keyval == gdk4::Key::C) {
                let has_entry_selection = entry_ref
                    .selection_bounds()
                    .is_some_and(|(start, end)| start != end);
                if !has_entry_selection {
                    let calc_item = listbox_ref
                        .selected_row()
                        .and_then(|row| usize::try_from(row.index()).ok())
                        .and_then(|idx| match items_ref.borrow().get(idx) {
                            Some(OmniItem::Calc(res)) => Some(OmniItem::Calc(res.clone())),
                            _ => None,
                        });
                    if let Some(item) = calc_item {
                        let mut ctx = ctx_key.clone();
                        ctx.current_rail_style = rail_ref.get();
                        activate_omni_item(&item, false, loc_ref.get(), &tx, &ctx);
                        return glib::Propagation::Stop;
                    }
                }
                return glib::Propagation::Proceed;
            }

            if keyval == gdk4::Key::Return || keyval == gdk4::Key::KP_Enter {
                let force_secondary = should_force_secondary_activate(shift, ctrl, alt);
                if !force_secondary
                    && (entry_ref.has_focus()
                        || GtkWindowExt::focus(&win_ref).is_some_and(|w| {
                            w.downcast_ref::<gtk4::Button>().is_some()
                                || w.ancestor(gtk4::Button::static_type()).is_some()
                        }))
                {
                    return glib::Propagation::Proceed;
                }
                let selected = listbox_ref
                    .selected_row()
                    .and_then(|row| usize::try_from(row.index()).ok())
                    .and_then(|idx| items_ref.borrow().get(idx).cloned());
                if let Some(item) = selected {
                    let mut ctx = ctx_key.clone();
                    ctx.current_rail_style = rail_ref.get();
                    activate_omni_item(&item, force_secondary, loc_ref.get(), &tx, &ctx);
                }
                return glib::Propagation::Stop;
            }

            glib::Propagation::Proceed
        });
        window.add_controller(key_ctrl);
    }
}
