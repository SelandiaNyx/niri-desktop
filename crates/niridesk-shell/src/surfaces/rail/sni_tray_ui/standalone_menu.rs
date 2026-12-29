//! Standalone `Layer::Overlay` `com.canonical.dbusmenu` popup window for Stage-owned rails.
//!
//! ## What This Module Owns
//! - Creating, measuring, anchoring, and safely tearing down the transient `niridesk-tray-menu`
//!   Layer-Shell window when `niridesk-stage --role full` owns the optical rail (so GTK4 rail
//!   islands remain unrealized).
//! - Guarded `WeakRef` + one-shot `retired` dismissal, `Esc` capture, and focus-loss auto-close.
//!
//! ## What This Module Does NOT Own
//! - Pure placement math (`super::placement`), menu row building (`super::dbusmenu`), or the
//!   owning `TraySection::drop` guard (`super`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use niridesk_design::tr;
use niridesk_ipc::{DockEdge, UiLocale};
use niridesk_sys::TrayMenuNode;
use tokio::sync::mpsc::UnboundedSender;

use super::dbusmenu::{DbusMenuRenderCtx, append_dbusmenu_children};
use super::placement::compute_standalone_tray_menu_placement;
use crate::state::UiEvent;
use crate::surfaces::{
    init_layer_window, resolve_primary_gdk_monitor, retire_and_destroy_transient_window,
    sync_window_monitor,
};

/// Open a lightweight transient Layer-Shell popup window for `com.canonical.dbusmenu`.
// Flat menu state, anchor geometry, and dbusmenu tree params (8 args) avoid a single-use struct.
#[allow(clippy::too_many_arguments)]
pub(super) fn present_standalone_menu(
    standalone_menu: &Rc<RefCell<Option<gtk4::Window>>>,
    ui_tx: &UnboundedSender<UiEvent>,
    registered_id: &str,
    menu_path: &str,
    root: &TrayMenuNode,
    locale: UiLocale,
    edge: DockEdge,
    anchor_xy: Option<(i32, i32)>,
) {
    if let Some(prev) = standalone_menu.borrow_mut().take() {
        retire_and_destroy_transient_window(prev);
    }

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

    // WeakRef + one-shot `retired` guard ensure menu rows, Esc, and focus-loss handlers never
    // leak the transient window or destroy it twice.
    let slot_for_close = Rc::clone(standalone_menu);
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
        retire_and_destroy_transient_window(w_close);
    });

    let ctx = DbusMenuRenderCtx {
        registered_id,
        menu_path,
        on_close: Rc::clone(&close_fn),
        tx: ui_tx,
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

    if crate::wayland_bridge::layer_shell_supported() {
        sync_window_monitor(&win, mon.as_ref());
        win.set_exclusive_zone(0);
        let placement =
            compute_standalone_tray_menu_placement(edge, mon_w, mon_h, menu_w, menu_h, anchor_xy);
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
    *standalone_menu.borrow_mut() = Some(win.clone());
    win.set_visible(true);
    // Layer-shell `KeyboardMode::Exclusive` + `wl_surface.commit` grants focus directly;
    // calling `win.present()` on a layer-shell surface triggers GTK4's synchronous
    // `xdg_activation_v1` `wl_display_dispatch_queue()` roundtrip (`serial=0`), which can
    // deadlock waiting on `xdg_activation_token_v1.done` (GTK 4.24 + Niri 26.04).
    if !crate::wayland_bridge::layer_shell_supported() {
        win.present();
    }
    win.queue_draw();
}
