//! `Spatial Rail` End Zone: Native SNI System Tray Pod & `com.canonical.dbusmenu` Popover UI.
//!
//! ## What This Module Owns
//! - Signature-deduplicated SNI tray icon rendering (`.nd-tray-pod` / `.nd-tray-btn`), delegated
//!   icon lookup/pixmap fallback (`icon_resolve`), and recursive `com.canonical.dbusmenu` menu
//!   rendering (`dbusmenu`).
//! - Pointer coordinate projection (`tray_anchor_coords`), left/middle/right click & wheel
//!   forwarding, and standalone `Layer::Overlay` menu anchoring with `Drop` teardown.
//!
//! ## What This Module Does NOT Own
//! - D-Bus `StatusNotifierWatcher` / `StatusNotifierItem` background hosting (`niridesk-sys`).
//! - Shared popover `KeyboardMode` cleanup (`super::present_rail_popover`).

use std::cell::{Cell, RefCell};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use niridesk_design::tr;
use niridesk_ipc::{DockEdge, UiLocale};
use niridesk_sys::{SniItemSnapshot, SniItemStatus, SniScrollOrientation, TrayMenuNode};
use tokio::sync::mpsc::UnboundedSender;

use super::layout_reflow::RailCellDims;
use super::tooltip_pill::{format_gtk4_fallback_tooltip, resolve_tray_item_identity};
use super::{
    ActiveRailPopoverSlot, present_rail_popover, retire_existing_popover, set_accessible_tooltip,
};
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::{
    clear_box_children, init_layer_window, resolve_primary_gdk_monitor, sync_window_monitor,
};

mod dbusmenu;
mod icon_resolve;

#[cfg(test)]
mod tests;

use dbusmenu::{DbusMenuRenderCtx, append_dbusmenu_children};
use icon_resolve::build_sni_tray_widget;
pub(crate) use icon_resolve::{
    is_safe_absolute_icon_file, is_safe_icon_lookup_name, should_register_icon_theme_path,
};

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
        let dims = RailCellDims::for_rail(rail_w);
        let mut hasher = DefaultHasher::new();
        loc.as_code().hash(&mut hasher);
        model.desktop_apps_gen.hash(&mut hasher);
        rail_w.hash(&mut hasher);
        model.tray_items.len().hash(&mut hasher);
        for item in &model.tray_items {
            item.registered_id.hash(&mut hasher);
            item.id.hash(&mut hasher);
            item.title.hash(&mut hasher);
            item.label.hash(&mut hasher);
            item.owner_pid.hash(&mut hasher);
            item.process_name.hash(&mut hasher);
            item.icon_name.hash(&mut hasher);
            item.attention_icon_name.hash(&mut hasher);
            item.icon_theme_path.hash(&mut hasher);
            item.menu_path.hash(&mut hasher);
            item.item_is_menu.hash(&mut hasher);
            (item.status as u8).hash(&mut hasher);
            item.effective_tooltip_text().hash(&mut hasher);
            if let Some(ref pix) = item.icon_pixmap {
                pix.width.hash(&mut hasher);
                pix.height.hash(&mut hasher);
                pix.rgba8.hash(&mut hasher);
            }
        }
        let sig = hasher.finish();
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

        let mut added_paths = self.added_icon_search_paths.borrow_mut();

        for item in &model.tray_items {
            if item.status == SniItemStatus::Passive {
                // Honor Freedesktop StatusNotifierItem spec: `Passive` items stay hidden on the bar.
                continue;
            }
            let btn = self.build_tray_button(item, &model.desktop_apps, loc, dims, &mut added_paths);
            self.tray_box.append(&btn);
            self.tray_buttons
                .borrow_mut()
                .insert(item.registered_id.clone(), btn);
        }
    }

    fn build_tray_button(
        &self,
        item: &SniItemSnapshot,
        desktop_apps: &[niridesk_sys::DesktopAppEntry],
        loc: UiLocale,
        dims: RailCellDims,
        added_paths: &mut HashSet<PathBuf>,
    ) -> gtk4::Button {
        let btn = gtk4::Button::new();
        btn.add_css_class("nd-tray-btn");
        btn.set_size_request(dims.pod_btn_dim, dims.pod_btn_dim);
        btn.set_cursor_from_name(Some("pointer"));
        if item.status == SniItemStatus::NeedsAttention {
            btn.add_css_class("attention");
        }

        let child_widget = build_sni_tray_widget(item, added_paths);
        btn.set_child(Some(&child_widget));

        let identity = resolve_tray_item_identity(item, desktop_apps, loc);
        let tip = format_gtk4_fallback_tooltip(&identity);
        set_accessible_tooltip(&btn, &tip);

        let reg_id = item.registered_id.clone();
        let menu_path = item.menu_path.clone();
        let item_is_menu = item.item_is_menu;

        // Left-click: Activate (or fetch menu when `ItemIsMenu` is true)
        {
            let tx = self.ui_tx.clone();
            let rid = reg_id.clone();
            let mp = menu_path.clone();
            let btn_ref = btn.clone();
            btn.connect_clicked(move |_| {
                let (x, y) = tray_anchor_coords(&btn_ref, None);
                if item_is_menu {
                    if let Some(ref path) = mp {
                        let _ = tx.send(UiEvent::TrayFetchMenu {
                            registered_id: rid.clone(),
                            menu_path: path.clone(),
                            x,
                            y,
                        });
                    } else {
                        let _ = tx.send(UiEvent::TrayContextMenu {
                            registered_id: rid.clone(),
                            x,
                            y,
                        });
                    }
                } else {
                    let _ = tx.send(UiEvent::TrayActivate {
                        registered_id: rid.clone(),
                        x,
                        y,
                    });
                }
            });
        }

        // Middle-click: SecondaryActivate
        {
            let tx = self.ui_tx.clone();
            let rid = reg_id.clone();
            let btn_ref = btn.clone();
            let mid = gtk4::GestureClick::new();
            mid.set_button(2);
            mid.connect_released(move |_, _, lx, ly| {
                let (x, y) = tray_anchor_coords(&btn_ref, Some((lx, ly)));
                let _ = tx.send(UiEvent::TraySecondaryActivate {
                    registered_id: rid.clone(),
                    x,
                    y,
                });
            });
            btn.add_controller(mid);
        }

        // Right-click: DBusMenu fetch -> GTK4 Popover, or fallback `ContextMenu`
        {
            let tx = self.ui_tx.clone();
            let rid = reg_id.clone();
            let mp = menu_path;
            let btn_ref = btn.clone();
            let right = gtk4::GestureClick::new();
            right.set_button(3);
            right.connect_released(move |_, _, lx, ly| {
                let (x, y) = tray_anchor_coords(&btn_ref, Some((lx, ly)));
                if let Some(ref path) = mp {
                    let _ = tx.send(UiEvent::TrayFetchMenu {
                        registered_id: rid.clone(),
                        menu_path: path.clone(),
                        x,
                        y,
                    });
                } else {
                    let _ = tx.send(UiEvent::TrayContextMenu {
                        registered_id: rid.clone(),
                        x,
                        y,
                    });
                }
            });
            btn.add_controller(right);
        }

        // Scroll wheel -> `SniItemClient::scroll`
        {
            let tx = self.ui_tx.clone();
            let rid = reg_id;
            let scroll =
                gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::BOTH_AXES);
            scroll.connect_scroll(move |_, dx, dy| {
                if dy.abs() >= 0.05 {
                    let delta = if dy > 0.0 { 1 } else { -1 };
                    let _ = tx.send(UiEvent::TrayScroll {
                        registered_id: rid.clone(),
                        delta,
                        orientation: SniScrollOrientation::Vertical,
                    });
                    return glib::Propagation::Stop;
                }
                if dx.abs() >= 0.05 {
                    let delta = if dx > 0.0 { 1 } else { -1 };
                    let _ = tx.send(UiEvent::TrayScroll {
                        registered_id: rid.clone(),
                        delta,
                        orientation: SniScrollOrientation::Horizontal,
                    });
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            btn.add_controller(scroll);
        }

        btn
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
        retire_existing_popover(active_popover);

        let popover = gtk4::Popover::new();
        popover.set_has_arrow(true);
        popover.set_autohide(true);

        let menu_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        menu_box.add_css_class("nd-tray-menu-list");
        menu_box.set_margin_top(4);
        menu_box.set_margin_bottom(4);
        menu_box.set_margin_start(4);
        menu_box.set_margin_end(4);

        let pop_close = popover.clone();
        let ctx = DbusMenuRenderCtx {
            registered_id,
            menu_path,
            on_close: Rc::new(move || pop_close.popdown()),
            tx: &self.ui_tx,
        };
        let mut added = 0usize;
        append_dbusmenu_children(&menu_box, &root.children, &ctx, 0, &mut added);

        if added == 0 {
            let empty = gtk4::Label::new(Some(tr(locale, "暂无可用菜单项", "No menu items")));
            empty.add_css_class("nd-caption");
            menu_box.append(&empty);
        }

        popover.set_child(Some(&menu_box));
        present_rail_popover(&popover, &anchor_btn, rail_window, active_popover);
    }

    /// Dismiss any transient standalone Stage tray menu window cleanly.
    pub fn dismiss_standalone_menu(&self) {
        if let Some(win) = self.standalone_menu.borrow_mut().take() {
            crate::surfaces::retire_and_destroy_transient_window(win);
        }
    }

    /// Open a lightweight transient Layer-Shell popup window for `com.canonical.dbusmenu` when
    /// `niridesk-stage --role full` owns the optical rail (so GTK4 rail islands remain unrealized).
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
        self.dismiss_standalone_menu();

        let win = gtk4::Window::new();
        win.set_decorated(false);
        win.set_resizable(false);
        win.set_hide_on_close(false);
        init_layer_window(
            &win,
            "niridesk-tray-menu",
            Layer::Overlay,
            KeyboardMode::Exclusive,
        );

        let mon = gdk4::Display::default().and_then(|d| resolve_primary_gdk_monitor(&d));
        let (mon_w, mon_h) = mon
            .as_ref()
            .map(|m| {
                let g = m.geometry();
                (g.width().max(320), g.height().max(240))
            })
            .unwrap_or((1920, 1080));

        let frame = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        frame.add_css_class("nd-tray-menu-card");

        let menu_list = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        menu_list.add_css_class("nd-tray-menu-list");

        let slot_for_close = Rc::clone(&self.standalone_menu);
        let win_weak = win.downgrade();
        let retired = Rc::new(Cell::new(false));
        let close_fn: Rc<dyn Fn()> = Rc::new(move || {
            if retired.replace(true) {
                return;
            }
            let Some(w_close) = win_weak.upgrade() else {
                return;
            };
            let matches = slot_for_close
                .borrow()
                .as_ref()
                .is_some_and(|w| w == &w_close);
            if matches {
                let _ = slot_for_close.borrow_mut().take();
            }
            crate::surfaces::retire_and_destroy_transient_window(w_close);
        });

        let ctx = DbusMenuRenderCtx {
            registered_id,
            menu_path,
            on_close: Rc::clone(&close_fn),
            tx: &self.ui_tx,
        };
        let mut added = 0usize;
        append_dbusmenu_children(&menu_list, &root.children, &ctx, 0, &mut added);
        if added == 0 {
            let empty = gtk4::Label::new(Some(tr(locale, "暂无可用菜单项", "No menu items")));
            empty.add_css_class("nd-caption");
            menu_list.append(&empty);
        }

        let max_menu_h = (mon_h * 7 / 10).clamp(240, 680);
        let scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .propagate_natural_width(true)
            .propagate_natural_height(true)
            .max_content_height(max_menu_h)
            .child(&menu_list)
            .build();
        frame.append(&scroller);

        // Measure the real rendered menu card before anchoring so centering & screen-edge clamping
        // work identically across 1080p, 1440p, and fractional-HiDPI 4K monitors.
        let (_, nat_w, _, _) = frame.measure(gtk4::Orientation::Horizontal, -1);
        let (_, nat_h, _, _) = frame.measure(gtk4::Orientation::Vertical, nat_w.max(184));
        let menu_w = nat_w.clamp(184, 340);
        let menu_h = nat_h.clamp(44, max_menu_h + 16);

        if gtk4_layer_shell::is_supported() {
            sync_window_monitor(&win, mon.as_ref());
            win.set_exclusive_zone(0);
            let placement = compute_standalone_tray_menu_placement(
                edge, mon_w, mon_h, menu_w, menu_h, anchor_xy,
            );
            win.set_anchor(Edge::Top, placement.anchor_top);
            win.set_anchor(Edge::Bottom, placement.anchor_bottom);
            win.set_anchor(Edge::Left, placement.anchor_left);
            win.set_anchor(Edge::Right, placement.anchor_right);
            win.set_margin(Edge::Top, placement.margin_top);
            win.set_margin(Edge::Bottom, placement.margin_bottom);
            win.set_margin(Edge::Left, placement.margin_left);
            win.set_margin(Edge::Right, placement.margin_right);
        }

        // Keyboard `Esc` dismissal + guarded focus-loss auto-dismiss.
        let key_ctrl = gtk4::EventControllerKey::new();
        key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let close_esc = Rc::clone(&close_fn);
        key_ctrl.connect_key_pressed(move |_, key, _, _| {
            if key == gdk4::Key::Escape {
                close_esc();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        win.add_controller(key_ctrl);

        let had_active_focus = Rc::new(Cell::new(false));
        let close_unfocus = Rc::clone(&close_fn);
        win.connect_is_active_notify(move |w| {
            if !w.is_visible() {
                had_active_focus.set(false);
                return;
            }
            if w.is_active() {
                had_active_focus.set(true);
            } else if had_active_focus.replace(false) {
                close_unfocus();
            }
        });

        win.set_child(Some(&frame));
        *self.standalone_menu.borrow_mut() = Some(win.clone());
        win.present();
    }
}

/// Layer-shell anchor flags and margins for the standalone Stage SNI tray menu (`niridesk-tray-menu`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StandaloneTrayMenuPlacement {
    pub anchor_top: bool,
    pub anchor_bottom: bool,
    pub anchor_left: bool,
    pub anchor_right: bool,
    pub margin_top: i32,
    pub margin_bottom: i32,
    pub margin_left: i32,
    pub margin_right: i32,
}

/// Compute exact Layer-Shell anchors and margins for `niridesk-tray-menu` across all 4 `DockEdge`s.
///
/// IMPORTANT: Because `niridesk-tray-menu` runs on `Layer::Overlay` with `exclusive_zone = 0`,
/// Niri already offsets it past `niridesk-stage-rail`'s reserved exclusive zone (`rail_w + margin`).
/// Never add `rail_w` again here — a crisp `6px` bridge gap places the menu right beside the tray
/// icon while centering along the rail axis and clamping strictly within monitor logical bounds.
pub(crate) fn compute_standalone_tray_menu_placement(
    edge: DockEdge,
    mon_w: i32,
    mon_h: i32,
    menu_w: i32,
    menu_h: i32,
    anchor_xy: Option<(i32, i32)>,
) -> StandaloneTrayMenuPlacement {
    const BRIDGE_GAP_PX: i32 = 6;
    const OUTER_MARGIN_PX: i32 = 8;

    let safe_w = mon_w.max(320);
    let safe_h = mon_h.max(240);
    let mw = menu_w.clamp(160, (safe_w - 2 * OUTER_MARGIN_PX).max(160));
    let mh = menu_h.clamp(44, (safe_h - 2 * OUTER_MARGIN_PX).max(44));
    let max_left = (safe_w - mw - OUTER_MARGIN_PX).max(OUTER_MARGIN_PX);
    let max_top = (safe_h - mh - OUTER_MARGIN_PX).max(OUTER_MARGIN_PX);

    match edge {
        DockEdge::Top => {
            let ax = anchor_xy
                .map(|(x, _)| x)
                .unwrap_or(safe_w - mw / 2 - OUTER_MARGIN_PX);
            StandaloneTrayMenuPlacement {
                anchor_top: true,
                anchor_bottom: false,
                anchor_left: true,
                anchor_right: false,
                margin_top: BRIDGE_GAP_PX,
                margin_bottom: 0,
                margin_left: (ax - mw / 2).clamp(OUTER_MARGIN_PX, max_left),
                margin_right: 0,
            }
        }
        DockEdge::Bottom => {
            let ax = anchor_xy
                .map(|(x, _)| x)
                .unwrap_or(safe_w - mw / 2 - OUTER_MARGIN_PX);
            StandaloneTrayMenuPlacement {
                anchor_top: false,
                anchor_bottom: true,
                anchor_left: true,
                anchor_right: false,
                margin_top: 0,
                margin_bottom: BRIDGE_GAP_PX,
                margin_left: (ax - mw / 2).clamp(OUTER_MARGIN_PX, max_left),
                margin_right: 0,
            }
        }
        DockEdge::Left => {
            let ay = anchor_xy.map(|(_, y)| y).unwrap_or(120);
            StandaloneTrayMenuPlacement {
                anchor_top: true,
                anchor_bottom: false,
                anchor_left: true,
                anchor_right: false,
                margin_top: (ay - 18).clamp(OUTER_MARGIN_PX, max_top),
                margin_bottom: 0,
                margin_left: BRIDGE_GAP_PX,
                margin_right: 0,
            }
        }
        DockEdge::Right => {
            let ay = anchor_xy.map(|(_, y)| y).unwrap_or(120);
            StandaloneTrayMenuPlacement {
                anchor_top: true,
                anchor_bottom: false,
                anchor_left: false,
                anchor_right: true,
                margin_top: (ay - 18).clamp(OUTER_MARGIN_PX, max_top),
                margin_bottom: 0,
                margin_left: 0,
                margin_right: BRIDGE_GAP_PX,
            }
        }
    }
}

fn tray_anchor_coords(btn: &gtk4::Button, local_xy: Option<(f64, f64)>) -> (i32, i32) {
    if let Some(native) = btn.native() {
        let (tx, ty) = native.surface_transform();
        let root_widget: &gtk4::Widget = native.upcast_ref();
        if let Some((lx, ly)) = local_xy {
            let pt = gtk4::graphene::Point::new(lx as f32, ly as f32);
            if let Some(mapped) = btn.compute_point(root_widget, &pt) {
                return (
                    (f64::from(mapped.x()) + tx).round() as i32,
                    (f64::from(mapped.y()) + ty).round() as i32,
                );
            }
        }
        if let Some(bounds) = btn.compute_bounds(root_widget) {
            return (
                (f64::from(bounds.x() + bounds.width() * 0.5) + tx).round() as i32,
                (f64::from(bounds.y() + bounds.height() * 0.5) + ty).round() as i32,
            );
        }
    }
    local_xy
        .map(|(lx, ly)| (lx.round() as i32, ly.round() as i32))
        .unwrap_or((0, 0))
}
