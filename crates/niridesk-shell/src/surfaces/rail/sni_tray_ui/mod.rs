//! `Spatial Rail` End Zone: Native SNI System Tray Pod & `com.canonical.dbusmenu` Popover UI.
//!
//! ## What This Module Owns
//! - [`TraySection`] container lifecycle (`build`, signature-deduplicated `rebuild`, GTK4 popover
//!   `present_menu`, and `Drop` teardown of standalone overlay menus).
//! - Thin module facade over cohesive sibling submodules:
//!   - `button`: rebuild signature hashing, `.nd-tray-btn` construction with `WeakRef` handlers.
//!   - `dbusmenu`: recursive `com.canonical.dbusmenu` row builder & Bidi text sanitization.
//!   - `icon_resolve`: safe icon lookup/path bounds (`MAX_DYNAMIC_ICON_THEME_PATHS = 32`) & pixmap fallback.
//!   - `placement`: pure geometry for standalone Stage tray menu anchoring across all 4 `DockEdge`s.
//!   - `standalone_menu`: transient `Layer::Overlay` `KeyboardMode::Exclusive` popup window.
//!
//! ## What This Module Does NOT Own
//! - D-Bus `StatusNotifierWatcher` / `StatusNotifierItem` background hosting (`niridesk-sys`).
//! - Shared popover `KeyboardMode` cleanup (`super::present_rail_popover`).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_ipc::{DockEdge, UiLocale};
use niridesk_sys::{SniItemStatus, TrayMenuNode};
use tokio::sync::mpsc::UnboundedSender;

use super::ActiveRailPopoverSlot;
use super::layout_reflow::RailCellDims;
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::{clear_box_children, retire_and_destroy_transient_window};

mod button;
mod dbusmenu;
mod icon_resolve;
mod placement;
mod standalone_menu;

#[cfg(test)]
mod tests;

use button::{build_tray_button, compute_tray_signature};
pub(crate) use icon_resolve::{
    is_safe_absolute_icon_file, is_safe_icon_lookup_name, should_register_icon_theme_path,
};
#[cfg(test)]
pub(crate) use placement::compute_standalone_tray_menu_placement;

/// Native SNI system tray pod and dynamic icon search path cache.
pub(super) struct TraySection {
    pub tray_box: gtk4::Box,
    tray_buttons: Rc<RefCell<HashMap<String, gtk4::Button>>>,
    tray_sig: Rc<Cell<u64>>,
    added_icon_search_paths: Rc<RefCell<HashSet<PathBuf>>>,
    standalone_menu: Rc<RefCell<Option<gtk4::Window>>>,
    ui_tx: UnboundedSender<UiEvent>,
}

impl Drop for TraySection {
    fn drop(&mut self) {
        // Never orphan an active `Layer::Overlay` `KeyboardMode::Exclusive` tray menu window.
        self.dismiss_standalone_menu();
    }
}

/// Build the initially hidden `.nd-tray-pod` container.
pub(super) fn build(ui_tx: &UnboundedSender<UiEvent>) -> TraySection {
    let tray_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    tray_box.add_css_class("nd-tray-pod");
    tray_box.set_halign(gtk4::Align::Center);
    tray_box.set_valign(gtk4::Align::Center);
    tray_box.set_visible(false);

    TraySection {
        tray_box,
        tray_buttons: Rc::new(RefCell::new(HashMap::new())),
        tray_sig: Rc::new(Cell::new(0)),
        added_icon_search_paths: Rc::new(RefCell::new(HashSet::new())),
        standalone_menu: Rc::new(RefCell::new(None)),
        ui_tx: ui_tx.clone(),
    }
}

impl TraySection {
    /// Incrementally rebuild tray icon buttons when `model.tray_items` or `rail_w` changes
    /// (skipped while a tray/dock popover is open so active popover anchors remain valid).
    pub fn rebuild(
        &self,
        model: &ShellModel,
        rail_w: i32,
        active_popover: &ActiveRailPopoverSlot,
    ) {
        if active_popover.borrow().is_some() {
            return;
        }
        let loc = model.locale();
        let sig = compute_tray_signature(&model.tray_items, model.desktop_apps_gen, loc, rail_w);
        if self.tray_sig.get() == sig {
            return;
        }
        self.tray_sig.set(sig);

        clear_box_children(&self.tray_box);
        self.tray_buttons.borrow_mut().clear();

        let has_visible_items = model
            .tray_items
            .iter()
            .any(|item| item.status != SniItemStatus::Passive);
        if !has_visible_items {
            self.tray_box.set_visible(false);
            return;
        }
        self.tray_box.set_visible(true);

        let dims = RailCellDims::for_rail(rail_w);
        let mut added_paths = self.added_icon_search_paths.borrow_mut();

        for item in &model.tray_items {
            if item.status == SniItemStatus::Passive {
                // Honor Freedesktop StatusNotifierItem spec: `Passive` items stay hidden on the bar.
                continue;
            }
            let btn = build_tray_button(
                &self.ui_tx,
                item,
                &model.desktop_apps,
                loc,
                dims,
                &mut added_paths,
            );
            self.tray_box.append(&btn);
            self.tray_buttons
                .borrow_mut()
                .insert(item.registered_id.clone(), btn);
        }
    }

    /// Open a styled GTK4 `Popover` menu for a fetched `com.canonical.dbusmenu` tree.
    pub fn present_menu(
        &self,
        registered_id: &str,
        menu_path: &str,
        root: &TrayMenuNode,
        locale: UiLocale,
        rail_window: &gtk4::ApplicationWindow,
        active_popover: &ActiveRailPopoverSlot,
    ) {
        let Some(anchor_btn) = self.tray_buttons.borrow().get(registered_id).cloned() else {
            return;
        };
        dbusmenu::present_popover_menu(
            &self.ui_tx,
            &anchor_btn,
            registered_id,
            menu_path,
            root,
            locale,
            rail_window,
            active_popover,
        );
    }

    /// Dismiss any transient standalone Stage tray menu window cleanly.
    pub fn dismiss_standalone_menu(&self) {
        if let Some(win) = self.standalone_menu.borrow_mut().take() {
            retire_and_destroy_transient_window(win);
        }
    }

    /// Open a lightweight transient Layer-Shell popup window for `com.canonical.dbusmenu` when
    /// `niridesk-stage --role full` owns the optical rail (so GTK4 rail islands remain unrealized).
    // Flat forwarding wrapper (7 args + &self) matching the standalone menu layer-shell helper.
    #[allow(clippy::too_many_arguments)]
    pub fn present_standalone_menu(
        &self,
        registered_id: &str,
        menu_path: &str,
        root: &TrayMenuNode,
        locale: UiLocale,
        edge: DockEdge,
        _rail_w: i32,
        anchor_xy: Option<(i32, i32)>,
    ) {
        standalone_menu::present_standalone_menu(
            &self.standalone_menu,
            &self.ui_tx,
            registered_id,
            menu_path,
            root,
            locale,
            edge,
            anchor_xy,
        );
    }
}
