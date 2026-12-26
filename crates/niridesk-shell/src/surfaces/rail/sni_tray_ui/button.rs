//! SNI tray button construction, pointer coordinate projection, and rebuild signature hashing.
//!
//! ## What This Module Owns
//! - Deterministic signature hashing (`compute_tray_signature`) so unchanged tray snapshots skip
//!   redundant GTK widget rebuilds.
//! - Building `.nd-tray-btn` buttons with `WeakRef` signal captures (zero `btn -> closure -> btn`
//!   reference cycles) for left/middle/right clicks and scroll wheel forwarding.
//!
//! ## What This Module Does NOT Own
//! - Icon lookup/pixmap decoding (`super::icon_resolve`), `dbusmenu` row rendering (`super::dbusmenu`),
//!   or standalone `Layer::Overlay` menu anchoring (`super::standalone_menu`).

use std::collections::HashSet;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_sys::{DesktopAppEntry, SniItemSnapshot, SniItemStatus, SniScrollOrientation};
use tokio::sync::mpsc::UnboundedSender;

use super::super::layout_reflow::RailCellDims;
use super::super::set_accessible_tooltip;
use super::super::tooltip_pill::{format_gtk4_fallback_tooltip, resolve_tray_item_identity};
use super::icon_resolve::build_sni_tray_widget;
use crate::state::UiEvent;

/// Compute a deterministic hash covering every visible SNI tray field, locale, app catalog
/// generation, and rail width so unchanged frames skip full button teardown/rebuild.
pub(super) fn compute_tray_signature(
    tray_items: &[SniItemSnapshot],
    desktop_apps_gen: u64,
    loc: UiLocale,
    rail_w: i32,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    loc.as_code().hash(&mut hasher);
    desktop_apps_gen.hash(&mut hasher);
    rail_w.hash(&mut hasher);
    tray_items.len().hash(&mut hasher);
    for item in tray_items {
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
    hasher.finish()
}

/// Build one `.nd-tray-btn` button wired with weak-referenced click/scroll controllers.
pub(super) fn build_tray_button(
    ui_tx: &UnboundedSender<UiEvent>,
    item: &SniItemSnapshot,
    desktop_apps: &[DesktopAppEntry],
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

    // Left-click: Activate (or fetch menu when `ItemIsMenu` is true).
    // Uses `WeakRef` so the button never forms a strong signal-handler reference cycle.
    {
        let tx = ui_tx.clone();
        let rid = reg_id.clone();
        let mp = menu_path.clone();
        let btn_weak = btn.downgrade();
        btn.connect_clicked(move |_| {
            let Some(btn_ref) = btn_weak.upgrade() else {
                return;
            };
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

    // Middle-click: SecondaryActivate.
    {
        let tx = ui_tx.clone();
        let rid = reg_id.clone();
        let btn_weak = btn.downgrade();
        let mid = gtk4::GestureClick::new();
        mid.set_button(2);
        mid.connect_released(move |_, _, lx, ly| {
            let Some(btn_ref) = btn_weak.upgrade() else {
                return;
            };
            let (x, y) = tray_anchor_coords(&btn_ref, Some((lx, ly)));
            let _ = tx.send(UiEvent::TraySecondaryActivate {
                registered_id: rid.clone(),
                x,
                y,
            });
        });
        btn.add_controller(mid);
    }

    // Right-click: DBusMenu fetch -> GTK4 Popover, or fallback `ContextMenu`.
    {
        let tx = ui_tx.clone();
        let rid = reg_id.clone();
        let mp = menu_path;
        let btn_weak = btn.downgrade();
        let right = gtk4::GestureClick::new();
        right.set_button(3);
        right.connect_released(move |_, _, lx, ly| {
            let Some(btn_ref) = btn_weak.upgrade() else {
                return;
            };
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

    // Scroll wheel -> `SniItemClient::scroll`.
    {
        let tx = ui_tx.clone();
        let rid = reg_id;
        let scroll = gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::BOTH_AXES);
        scroll.connect_scroll(move |_, dx, dy| {
            if dy.is_finite() && dy.abs() >= 0.05 {
                let delta = if dy > 0.0 { 1 } else { -1 };
                let _ = tx.send(UiEvent::TrayScroll {
                    registered_id: rid.clone(),
                    delta,
                    orientation: SniScrollOrientation::Vertical,
                });
                return glib::Propagation::Stop;
            }
            if dx.is_finite() && dx.abs() >= 0.05 {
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

fn tray_anchor_coords(btn: &gtk4::Button, local_xy: Option<(f64, f64)>) -> (i32, i32) {
    let safe_round = |v: f64| if v.is_finite() { v.round() as i32 } else { 0 };
    if let Some(native) = btn.native() {
        let (tx, ty) = native.surface_transform();
        let root_widget: &gtk4::Widget = native.upcast_ref();
        if let Some((lx, ly)) = local_xy
            && lx.is_finite()
            && ly.is_finite()
        {
            let pt = gtk4::graphene::Point::new(lx as f32, ly as f32);
            if let Some(mapped) = btn.compute_point(root_widget, &pt) {
                return (
                    safe_round(f64::from(mapped.x()) + tx),
                    safe_round(f64::from(mapped.y()) + ty),
                );
            }
        }
        if let Some(bounds) = btn.compute_bounds(root_widget) {
            return (
                safe_round(f64::from(bounds.x() + bounds.width() * 0.5) + tx),
                safe_round(f64::from(bounds.y() + bounds.height() * 0.5) + ty),
            );
        }
    }
    local_xy
        .map(|(lx, ly)| (safe_round(lx), safe_round(ly)))
        .unwrap_or((0, 0))
}
