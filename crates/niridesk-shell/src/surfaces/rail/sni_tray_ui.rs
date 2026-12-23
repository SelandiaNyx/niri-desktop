//! `Spatial Rail` End Zone: Native SNI System Tray Pod & `com.canonical.dbusmenu` Popover UI.
//!
//! ## What This Module Owns
//! - Signature-deduplicated SNI tray icon rendering (`.nd-tray-pod` / `.nd-tray-btn`) including
//!   Fcitx5 `PreferTextIcon` text badges, `IconThemePath` file lookup, HiDPI 16px symbolic caps
//!   avoiding `breeze-dark` blank-square SVGs, and validated RGBA8 `MemoryTexture` pixmap fallback.
//! - Pointer coordinate projection (`tray_anchor_coords`), left/middle/right click & wheel forwarding
//!   (`TrayActivate`, `TraySecondaryActivate`, `TrayContextMenu`, `TrayFetchMenu`, `TrayScroll`).
//! - Recursive `com.canonical.dbusmenu` GTK4 Popover menu builder (`present_menu`).
//!
//! ## What This Module Does NOT Own
//! - D-Bus `StatusNotifierWatcher` / `StatusNotifierItem` background hosting (`niridesk-sys`).
//! - Shared popover `KeyboardMode` cleanup (`super::present_rail_popover`).

use std::cell::{Cell, RefCell};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use niridesk_design::tr;
use niridesk_ipc::{DockEdge, UiLocale};
use niridesk_sys::{
    SniItemSnapshot, SniItemStatus, SniScrollOrientation, TrayMenuNode, TrayMenuToggleType,
};
use tokio::sync::mpsc::UnboundedSender;

use super::layout_reflow::RailCellDims;
use super::tooltip_pill::{format_gtk4_fallback_tooltip, resolve_tray_item_identity};
use super::{
    ActiveRailPopoverSlot, present_rail_popover, retire_existing_popover, set_accessible_tooltip,
};
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::{
    clear_box_children, init_layer_window, resolve_first_available_icon,
    resolve_primary_gdk_monitor, sync_window_monitor,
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

struct DbusMenuRenderCtx<'a> {
    registered_id: &'a str,
    menu_path: &'a str,
    on_close: Rc<dyn Fn()>,
    tx: &'a UnboundedSender<UiEvent>,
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
            let btn = gtk4::Button::new();
            btn.add_css_class("nd-tray-btn");
            btn.set_size_request(dims.pod_btn_dim, dims.pod_btn_dim);
            btn.set_cursor_from_name(Some("pointer"));
            if item.status == SniItemStatus::NeedsAttention {
                btn.add_css_class("attention");
            }

            let child_widget = build_sni_tray_widget(item, &mut added_paths);
            btn.set_child(Some(&child_widget));

            let identity = resolve_tray_item_identity(item, &model.desktop_apps, loc);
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
                let rid = reg_id.clone();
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

            self.tray_box.append(&btn);
            self.tray_buttons.borrow_mut().insert(reg_id, btn);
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
            if gtk4_layer_shell::is_supported() {
                win.set_keyboard_mode(KeyboardMode::None);
            }
            win.set_visible(false);
            win.destroy();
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
        let close_fn: Rc<dyn Fn()> = Rc::new(move || {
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
            if gtk4_layer_shell::is_supported() {
                w_close.set_keyboard_mode(KeyboardMode::None);
            }
            w_close.set_visible(false);
            w_close.destroy();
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

fn append_dbusmenu_children(
    container: &gtk4::Box,
    nodes: &[TrayMenuNode],
    ctx: &DbusMenuRenderCtx<'_>,
    depth: usize,
    added: &mut usize,
) {
    if depth > 4 {
        return;
    }
    for node in nodes {
        if !node.visible {
            continue;
        }
        if node.is_separator {
            let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
            container.append(&sep);
            continue;
        }

        if node.has_submenu && !node.children.is_empty() {
            if !node.label.trim().is_empty() {
                let hdr = gtk4::Label::new(Some(node.label.trim()));
                hdr.add_css_class("nd-overline");
                hdr.set_halign(gtk4::Align::Start);
                hdr.set_margin_start((depth * 10) as i32 + 4);
                hdr.set_margin_top(4);
                container.append(&hdr);
            }
            append_dbusmenu_children(container, &node.children, ctx, depth + 1, added);
            continue;
        }

        if node.label.trim().is_empty() {
            continue;
        }

        let row_btn = gtk4::Button::new();
        row_btn.add_css_class("nd-menu-row");
        row_btn.set_cursor_from_name(Some("pointer"));
        if node.disposition.as_deref() == Some("alert") {
            row_btn.add_css_class("destructive");
        }
        row_btn.set_sensitive(node.enabled);
        row_btn.set_margin_start((depth * 10) as i32);

        let hbox = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        if node.toggle_type != TrayMenuToggleType::None {
            let mark = match (node.toggle_type, node.toggle_state) {
                (TrayMenuToggleType::Checkmark, Some(true)) => "✓",
                (TrayMenuToggleType::Checkmark, _) => "",
                (TrayMenuToggleType::Radio, Some(true)) => "●",
                (TrayMenuToggleType::Radio, _) => "○",
                (TrayMenuToggleType::None, _) => "",
            };
            let chk = gtk4::Label::new(Some(mark));
            chk.set_width_chars(2);
            chk.set_xalign(0.5);
            hbox.append(&chk);
        }
        if let Some(ref ic) = node.icon_name {
            let img = gtk4::Image::from_icon_name(ic);
            img.set_pixel_size(16);
            hbox.append(&img);
        }
        let clean_label = node.label.trim();
        let lbl = gtk4::Label::new(Some(clean_label));
        lbl.set_halign(gtk4::Align::Start);
        lbl.set_xalign(0.0);
        lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        lbl.set_hexpand(true);
        hbox.append(&lbl);
        row_btn.set_child(Some(&hbox));
        row_btn.set_tooltip_text(Some(clean_label));

        let rid = ctx.registered_id.to_string();
        let mp = ctx.menu_path.to_string();
        let item_id = node.id;
        let close_c = Rc::clone(&ctx.on_close);
        let tx_c = ctx.tx.clone();
        row_btn.connect_clicked(move |_| {
            close_c();
            let _ = tx_c.send(UiEvent::TrayMenuClick {
                registered_id: rid.clone(),
                menu_path: mp.clone(),
                item_id,
            });
        });

        container.append(&row_btn);
        *added += 1;
    }
}

fn find_icon_in_theme_path(theme_dir: &Path, icon_name: &str) -> Option<PathBuf> {
    // Memoize theme-path lookups (including negative hits) so rebuilds never re-walk directories
    // synchronously on the GTK main thread.
    use std::cell::RefCell;
    use std::collections::HashMap;
    thread_local! {
        static ICON_PATH_CACHE: RefCell<HashMap<(PathBuf, String), Option<PathBuf>>> =
            RefCell::new(HashMap::new());
    }
    if icon_name.is_empty() {
        return None;
    }
    let cache_key = (theme_dir.to_path_buf(), icon_name.to_string());
    if let Some(hit) = ICON_PATH_CACHE.with(|c| c.borrow().get(&cache_key).cloned()) {
        return hit;
    }
    if !theme_dir.is_dir() {
        ICON_PATH_CACHE.with(|c| {
            let mut m = c.borrow_mut();
            if m.len() >= 512 {
                m.clear();
            }
            m.insert(cache_key, None);
        });
        return None;
    }
    let mut found = None;
    for ext in ["svg", "png", "xpm"] {
        let direct = theme_dir.join(format!("{icon_name}.{ext}"));
        if direct.is_file() {
            found = Some(direct);
            break;
        }
    }
    if found.is_none()
        && let Ok(entries) = std::fs::read_dir(theme_dir)
    {
        'outer: for entry in entries.flatten().take(12) {
            let sub = entry.path();
            if !sub.is_dir() {
                continue;
            }
            for ext in ["svg", "png"] {
                let candidate = sub.join(format!("{icon_name}.{ext}"));
                if candidate.is_file() {
                    found = Some(candidate);
                    break 'outer;
                }
            }
        }
    }
    ICON_PATH_CACHE.with(|c| {
        let mut m = c.borrow_mut();
        if m.len() >= 512 {
            m.clear();
        }
        m.insert(cache_key, found.clone());
    });
    found
}

fn build_sni_tray_widget(
    item: &SniItemSnapshot,
    added_paths: &mut HashSet<PathBuf>,
) -> gtk4::Widget {
    // Support text-label tray items (e.g. Fcitx5 with `PreferTextIcon=True` exposing `"中"` / `"EN"`).
    if let Some(ref raw_label) = item.label {
        let short = raw_label.trim();
        if !short.is_empty() && short.chars().count() <= 3 && item.icon_name.trim().is_empty() {
            let lbl = gtk4::Label::new(Some(short));
            lbl.add_css_class("nd-tabular");
            return lbl.upcast();
        }
    }
    let (img, pixel_size) = build_sni_tray_image(item, added_paths);
    img.set_pixel_size(pixel_size);
    img.upcast()
}

fn sni_pixmap_has_visible_pixels(rgba8: &[u8]) -> bool {
    rgba8.as_chunks::<4>().0.iter().any(|px| px[3] > 8)
}

fn build_sni_tray_image(
    item: &SniItemSnapshot,
    added_paths: &mut HashSet<PathBuf>,
) -> (gtk4::Image, i32) {
    let preferred_name = if item.status == SniItemStatus::NeedsAttention {
        item.attention_icon_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&item.icon_name)
    } else {
        item.icon_name.as_str()
    }
    .trim();

    let is_fcitx = item.id.to_ascii_lowercase().contains("fcitx")
        || item.title.contains("输入法")
        || preferred_name.to_ascii_lowercase().contains("fcitx");

    if !preferred_name.is_empty() {
        let as_path = Path::new(preferred_name);
        if as_path.is_file() {
            return (gtk4::Image::from_file(as_path), 16);
        }
        if let Some(ref theme_path) = item.icon_theme_path {
            let tp = Path::new(theme_path);
            if let Some(found) = find_icon_in_theme_path(tp, preferred_name) {
                return (gtk4::Image::from_file(found), 16);
            }
            if added_paths.insert(tp.to_path_buf())
                && let Some(display) = gdk4::Display::default()
            {
                let icon_theme = gtk4::IconTheme::for_display(&display);
                icon_theme.add_search_path(tp);
            }
        }

        // Build prioritized candidate chain:
        // IMPORTANT: In Arch `breeze-dark`, `devices/32/input-keyboard-symbolic.svg` (selected at
        // 18px @ scale=2 on fractional HiDPI displays like 1.25x) renders as a solid blank white
        // square under GTK 4.24 symbolic recoloring. Prefer crisp `fcitx-kbd` for Fcitx keyboard
        // state, and cap all `*-symbolic` tray icons at 16px (`16@2x/`).
        let mut candidates: Vec<String> = Vec::with_capacity(8);
        if is_fcitx
            && matches!(
                preferred_name,
                "input-keyboard-symbolic" | "input-keyboard" | "fcitx-kbd-symbolic"
            )
        {
            candidates.push("fcitx-kbd".to_string());
        }
        candidates.push(preferred_name.to_string());
        if let Some(stripped_sym) = preferred_name.strip_suffix("-symbolic") {
            candidates.push(stripped_sym.to_string());
        }
        if let Some(stripped_app) = preferred_name.strip_prefix("org.fcitx.Fcitx5.") {
            candidates.push(stripped_app.to_string());
            if let Some(s) = stripped_app.strip_suffix("-symbolic") {
                candidates.push(s.to_string());
            }
        }
        if is_fcitx {
            for fallback in ["fcitx", "org.fcitx.Fcitx5", "input-keyboard-symbolic"] {
                candidates.push(fallback.to_string());
            }
        }

        if let Some(display) = gdk4::Display::default() {
            let icon_theme = gtk4::IconTheme::for_display(&display);
            for cand in &candidates {
                if !cand.is_empty() && icon_theme.has_icon(cand) {
                    return (gtk4::Image::from_icon_name(cand), 16);
                }
            }
        }
    }

    if let Some(ref pix) = item.icon_pixmap
        && pix.width > 0
        && pix.height > 0
        && let Some(stride) = (pix.width as usize).checked_mul(4)
        && let Some(required_len) = stride.checked_mul(pix.height as usize)
        && let Some(slice) = pix.rgba8.get(..required_len)
        && sni_pixmap_has_visible_pixels(slice)
    {
        let bytes = glib::Bytes::from(&pix.rgba8);
        let tex = gdk4::MemoryTexture::new(
            pix.width as i32,
            pix.height as i32,
            gdk4::MemoryFormat::R8g8b8a8,
            &bytes,
            stride,
        );
        return (gtk4::Image::from_paintable(Some(&tex)), 16);
    }

    if is_fcitx {
        let fb = resolve_first_available_icon(&[
            "fcitx-kbd",
            "fcitx",
            "org.fcitx.Fcitx5",
            "input-keyboard-symbolic",
        ]);
        return (gtk4::Image::from_icon_name(fb), 16);
    }

    (
        gtk4::Image::from_icon_name("application-x-executable-symbolic"),
        16,
    )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_tray_menu_uses_crisp_bridge_gap_centers_on_icon_and_clamps_to_monitor() {
        // Top rail on 4K@1.25x (3072x1728 logical), Steam icon near x=2630, menu 240x360.
        let top = compute_standalone_tray_menu_placement(
            DockEdge::Top,
            3072,
            1728,
            240,
            360,
            Some((2630, 24)),
        );
        assert!(top.anchor_top && top.anchor_left && !top.anchor_bottom && !top.anchor_right);
        // Must NEVER double-count rail_w on top of exclusive_zone=0: strictly 6px bridge gap!
        assert_eq!(top.margin_top, 6);
        assert_eq!(top.margin_left, 2630 - 120);

        // Rightmost icon near edge on 1366x768 laptop must clamp cleanly inside monitor bounds.
        let top_edge = compute_standalone_tray_menu_placement(
            DockEdge::Top,
            1366,
            768,
            260,
            300,
            Some((1350, 20)),
        );
        assert_eq!(top_edge.margin_top, 6);
        assert_eq!(top_edge.margin_left, 1366 - 260 - 8);

        // Bottom rail preserves 6px bridge gap above bottom rail and centers on icon.
        let bottom = compute_standalone_tray_menu_placement(
            DockEdge::Bottom,
            1920,
            1080,
            220,
            280,
            Some((1600, 24)),
        );
        assert!(bottom.anchor_bottom && bottom.anchor_left && !bottom.anchor_top);
        assert_eq!(bottom.margin_bottom, 6);
        assert_eq!(bottom.margin_left, 1600 - 110);

        // Left & Right vertical rails preserve 6px perpendicular gap and clamp vertically.
        let left = compute_standalone_tray_menu_placement(
            DockEdge::Left,
            1920,
            1080,
            220,
            400,
            Some((24, 960)),
        );
        assert!(left.anchor_left && left.anchor_top && !left.anchor_right);
        assert_eq!(left.margin_left, 6);
        assert_eq!(left.margin_top, 1080 - 400 - 8);

        let right = compute_standalone_tray_menu_placement(
            DockEdge::Right,
            1920,
            1080,
            220,
            200,
            Some((24, 300)),
        );
        assert!(right.anchor_right && right.anchor_top && !right.anchor_left);
        assert_eq!(right.margin_right, 6);
        assert_eq!(right.margin_top, 282);
    }
}
