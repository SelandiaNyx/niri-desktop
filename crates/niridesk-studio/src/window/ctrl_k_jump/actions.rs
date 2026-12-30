//! Overlay open/close/toggle state transitions, scrim click dismissal, and jump-hit
//! execution for the `Ctrl+K` jump overlay.
//!
//! - **Owns**: `JumpOverlayState`, `build_close_fn`, `install_scrim_click_dismiss`,
//!   `build_execute_hit_fn`, and `build_toggle_fn`.
//! - **Does NOT own**: Widget construction (`view`), keyboard shortcuts (`shortcuts`),
//!   or Bidi/control sanitization rules (`sanitize`).
//! - **Lifecycle & focus invariants**:
//!   - `prev_focus` stores a `glib::WeakRef<gtk4::Widget>` so previously focused widgets are
//!     never kept alive if destroyed while the overlay is open.
//!   - All closures capture `glib::WeakRef` handles to overlay widgets and the window.
//!   - `execute_hit` resets the `Revealer` alongside scrim visibility and clears
//!     `prev_focus` so subsequent `Ctrl+K` opens crossfade cleanly and focus lands on the
//!     target card rather than jumping back to the prior widget.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use libadwaita::prelude::*;
use niridesk_ipc::StudioTab;

use super::applications::Hit;
use super::sanitize::sanitize_query_seed;
use super::view::OverlayWidgets;
use crate::domains::DomainCoordinator;
use crate::runtime::applications::Library;
use crate::search_jump::{JumpAction, installed_section};
use crate::window::nav_history::{CloseJumpFn, NavigateCardFn, RecordHistoryFn, ToggleJumpFn};

/// Shared mutable overlay state shared across actions, view, and key controllers.
pub(super) struct JumpOverlayState {
    pub prev_focus: Rc<RefCell<Option<glib::WeakRef<gtk4::Widget>>>>,
    pub current_hits: Rc<RefCell<Vec<Hit>>>,
    pub applications: Rc<Library>,
    pub rendered: Rc<RefCell<Option<String>>>,
}

impl JumpOverlayState {
    pub(super) fn new(applications: Rc<Library>) -> Self {
        Self {
            applications,
            prev_focus: Rc::new(RefCell::new(None)),
            current_hits: Rc::new(RefCell::new(Vec::new())),
            rendered: Rc::default(),
        }
    }
}

/// Capture the currently focused widget in `win` as a `glib::WeakRef`.
fn save_prev_focus(
    win: &libadwaita::ApplicationWindow,
    slot: &RefCell<Option<glib::WeakRef<gtk4::Widget>>>,
) {
    let weak = gtk4::prelude::GtkWindowExt::focus(win).map(|w| w.downgrade());
    *slot.borrow_mut() = weak;
}

/// Build the close closure that hides the overlay and safely restores prior focus.
pub(super) fn build_close_fn(widgets: &OverlayWidgets, state: &JumpOverlayState) -> CloseJumpFn {
    let scrim_c = widgets.scrim.downgrade();
    let rev_c = widgets.dialog_revealer.downgrade();
    let prev_c = Rc::clone(&state.prev_focus);

    Rc::new(move || {
        let (Some(scrim_w), Some(rev_w)) = (scrim_c.upgrade(), rev_c.upgrade()) else {
            return;
        };
        if !scrim_w.is_visible() {
            return;
        }
        rev_w.set_reveal_child(false);
        scrim_w.set_visible(false);
        if let Some(weak) = prev_c.borrow_mut().take()
            && let Some(w) = weak.upgrade()
            && w.is_mapped()
            && w.is_sensitive()
        {
            let _ = w.grab_focus();
        }
    })
}

/// Dismiss the jump overlay when clicking on the translucent scrim outside `dialog`.
pub(super) fn install_scrim_click_dismiss(widgets: &OverlayWidgets, close_jump: &CloseJumpFn) {
    let click = gtk4::GestureClick::new();
    let scrim_w = widgets.scrim.downgrade();
    let dialog_w = widgets.dialog.downgrade();
    let close_c = Rc::clone(close_jump);

    click.connect_released(move |_, _, x, y| {
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        let (Some(scrim_now), Some(dialog_now)) = (scrim_w.upgrade(), dialog_w.upgrade()) else {
            return;
        };
        let inside = dialog_now
            .compute_bounds(&scrim_now)
            .is_some_and(|b| b.contains_point(&gtk4::graphene::Point::new(x as f32, y as f32)));
        if !inside {
            close_c();
        }
    });

    widgets.scrim.add_controller(click);
}

/// Build the closure that executes the jump action at `idx` in `current_hits`.
// Single internal call site (`ctrl_k_jump::mod`); wires the overlay/navigation/hydration handles into the hit closure.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_execute_hit_fn(
    widgets: &OverlayWidgets,
    state: &JumpOverlayState,
    coord: &DomainCoordinator,
    activate_tab_fn: Rc<dyn Fn(StudioTab)>,
    navigate_card_fn: NavigateCardFn,
    record_history_fn: RecordHistoryFn,
    hydrated_once: Rc<Cell<bool>>,
    pending_post_hydrate_card: Rc<RefCell<Option<(StudioTab, String)>>>,
    refresh: Rc<dyn Fn(&str)>,
) -> Rc<dyn Fn(usize)> {
    let hits_ref = Rc::clone(&state.current_hits);
    let rendered = Rc::clone(&state.rendered);
    let entry = widgets.search_entry.downgrade();
    let scrim_c = widgets.scrim.downgrade();
    let rev_c = widgets.dialog_revealer.downgrade();
    let prev_c = Rc::clone(&state.prev_focus);
    let coord_c = coord.clone();

    Rc::new(move |idx: usize| {
        let Some(entry) = entry.upgrade() else {
            return;
        };
        let query = sanitize_query_seed(&entry.text());
        if !entry.is_mapped()
            || coord_c.active_oobe.get()
            || rendered.borrow().as_deref() != Some(query.as_str())
        {
            return;
        }
        let selected = hits_ref.borrow().get(idx).cloned();
        let (action, section, app) = match selected {
            Some(Hit::Setting(item)) => {
                let section = installed_section(&item, &query);
                (item.action, section, None)
            }
            Some(Hit::Application(pick)) => {
                if !pick.current() {
                    // The same desktop filename may now be owned by a
                    // different launcher. Refresh but never follow a new row
                    // on behalf of this old keyboard or pointer event.
                    refresh(&query);
                    coord_c.toast(niridesk_design::tr(
                        coord_c.locale.get(),
                        "应用列表已更新，请重新选择。",
                        "The app list changed. Choose the app again.",
                    ));
                    return;
                }
                (
                    JumpAction::NavigateCard {
                        tab: StudioTab::PackagesSecurity,
                        card_id: "pkg-browser",
                    },
                    None,
                    Some(pick),
                )
            }
            None => return,
        };
        // Reset Revealer state alongside scrim visibility so subsequent Ctrl+K opens
        // replay the crossfade transition cleanly instead of popping in abruptly.
        if let Some(rev) = rev_c.upgrade() {
            rev.set_reveal_child(false);
        }
        if let Some(scrim_w) = scrim_c.upgrade() {
            scrim_w.set_visible(false);
        }
        *prev_c.borrow_mut() = None;

        match action {
            JumpAction::NavigateCard { tab, card_id } => {
                navigate_card_fn(tab, card_id, false);
                if app.is_some() || section.is_some() {
                    let found = match app {
                        Some(pick) => coord_c.select_installed_app(pick),
                        None => section.is_some_and(|s| coord_c.select_installed_section(s)),
                    };
                    if !found {
                        coord_c.toast(niridesk_design::tr(
                            coord_c.locale.get(),
                            "当前无法打开该软件列表，请重新选择。",
                            "That software list is unavailable. Select it again.",
                        ));
                    }
                } else if matches!(
                    card_id,
                    "services-systemd" | "perf-processes" | "configs-editor"
                ) && let Some(card) = coord_c.active_card_widget(card_id)
                    && let Some(entry) = super::shortcuts::find_visible_search_entry(&card)
                {
                    // Let the user continue typing, without selecting a
                    // PID, opening a document or changing a service.
                    let _ = entry.grab_focus();
                }
            }
            JumpAction::ApplyThemePreset { preset_id } => {
                record_history_fn(StudioTab::Appearance, Some("appearance-presets"));
                activate_tab_fn(StudioTab::Appearance);
                if !hydrated_once.get() {
                    *pending_post_hydrate_card.borrow_mut() =
                        Some((StudioTab::Appearance, "appearance-presets".to_string()));
                }
                let hook = coord_c.apply_preset_hook.borrow().clone();
                if let Some(hook) = hook {
                    hook(preset_id);
                }
                coord_c.scroll_and_flash_card("appearance-presets");
            }
            JumpAction::InspectKeybind { chord } => {
                record_history_fn(StudioTab::NotificationsKeybinds, Some("keybinds-table"));
                activate_tab_fn(StudioTab::NotificationsKeybinds);
                if !hydrated_once.get() {
                    *pending_post_hydrate_card.borrow_mut() = Some((
                        StudioTab::NotificationsKeybinds,
                        "keybinds-table".to_string(),
                    ));
                }
                let hook = coord_c.inspect_keybind_hook.borrow().clone();
                if let Some(hook) = hook {
                    hook(&chord);
                } else {
                    coord_c.scroll_and_flash_card("keybinds-table");
                }
            }
        }
    })
}

/// Build the toggle closure that opens/closes the overlay or opens it with a sanitized seed.
pub(super) fn build_toggle_fn(
    window: &libadwaita::ApplicationWindow,
    widgets: &OverlayWidgets,
    state: &JumpOverlayState,
    theme_state: &Rc<RefCell<crate::runtime::ActiveThemeConfig>>,
    repopulate: &Rc<dyn Fn(&str)>,
    close_jump: &CloseJumpFn,
) -> ToggleJumpFn {
    let win_f = window.downgrade();
    let scrim_t = widgets.scrim.downgrade();
    let rev_t = widgets.dialog_revealer.downgrade();
    let entry_t = widgets.search_entry.downgrade();
    let theme_t = Rc::clone(theme_state);
    let repop = Rc::clone(repopulate);
    let prev_f = Rc::clone(&state.prev_focus);
    let close_t = Rc::clone(close_jump);

    Rc::new(move |seed_query: Option<&str>| {
        let (Some(win_now), Some(scrim_now), Some(rev_now), Some(entry_now)) = (
            win_f.upgrade(),
            scrim_t.upgrade(),
            rev_t.upgrade(),
            entry_t.upgrade(),
        ) else {
            return;
        };
        let dur = if theme_t.borrow().reduced_motion {
            0
        } else {
            110
        };
        rev_now.set_transition_duration(dur);

        if let Some(q) = seed_query {
            let clean_q = sanitize_query_seed(q);
            if !scrim_now.is_visible() {
                save_prev_focus(&win_now, &prev_f);
            }
            scrim_now.set_visible(true);
            rev_now.set_reveal_child(true);
            entry_now.set_text(&clean_q);
            repop(&clean_q);
            let _ = entry_now.grab_focus();
            return;
        }

        if !scrim_now.is_visible() {
            save_prev_focus(&win_now, &prev_f);
            scrim_now.set_visible(true);
            rev_now.set_reveal_child(true);
            entry_now.set_text("");
            repop("");
            let _ = entry_now.grab_focus();
        } else {
            close_t();
        }
    })
}
