//! Monitor binding, 4-edge Layer-Shell anchoring, weak-ref focus grabs, and revealer transitions.
//!
//! What this file owns:
//! - Primary monitor selection and hotplug-safe `sync_window_monitor`.
//! - Layer-Shell initialization (`init_layer_window`) and 4-edge flyout/Dynamic Island anchoring.
//! - Weak-reference-guarded focus grabs ([`install_reliable_focus_grab`],
//!   [`trigger_reliable_focus_grab`]) and generation-guarded revealer transitions
//!   ([`animate_revealer_open`], [`animate_revealer_close`]) that NEVER pin child widgets via
//!   `Window -> signal -> Widget -> Window` strong reference cycles.
//!
//! What this file does NOT own: frame-clock unmap guards (`frame_clock.rs`) or widget tree/icon
//! helpers (`tree_and_icons.rs`).

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use niridesk_design::CornerProfile;
use niridesk_ipc::{DockEdge, RailStyle};

/// Compute the docked rail's effective exclusive zone (`0` when hidden), matching
/// `rail/layout_reflow.rs` (`FloatingIslands` -> `island_margin_px`; `UnifiedSpine` -> `8` for
/// `SoftTactile`, else `0`).
pub(crate) fn compute_rail_exclusive_zone_px(
    rail_visible: bool,
    style: RailStyle,
    corner_profile: CornerProfile,
    rail_width_px: i32,
    island_margin_px: i32,
) -> i32 {
    if !rail_visible {
        return 0;
    }
    let inset = match style {
        RailStyle::FloatingIslands => island_margin_px,
        RailStyle::UnifiedSpine => {
            if corner_profile == CornerProfile::SoftTactile {
                8
            } else {
                0
            }
        }
    };
    rail_width_px.max(0).saturating_add(inset.max(0))
}

/// Select the preferred primary monitor index from `(valid, is_primary_or_first)` flags.
pub(crate) fn select_preferred_monitor_index(monitors: &[(bool, bool)]) -> Option<u32> {
    monitors
        .iter()
        .position(|&(valid, preferred)| valid && preferred)
        .or_else(|| monitors.iter().position(|&(valid, _)| valid))
        .and_then(|idx| u32::try_from(idx).ok())
}

/// Resolve the active primary valid `gdk4::Monitor` on `display`, returning `None` if headless
/// or during a transient hotplug gap where no valid monitors remain.
pub fn resolve_primary_gdk_monitor(display: &gdk4::Display) -> Option<gdk4::Monitor> {
    let model = display.monitors();
    let count = model.n_items();
    let mut flags = Vec::with_capacity(count as usize);
    let mut objs = Vec::with_capacity(count as usize);
    for idx in 0..count {
        if let Some(obj) = model.item(idx)
            && let Ok(mon) = obj.downcast::<gdk4::Monitor>()
        {
            flags.push((mon.is_valid(), idx == 0));
            objs.push(mon);
        }
    }
    let idx = select_preferred_monitor_index(&flags)? as usize;
    objs.into_iter().nth(idx)
}

/// Safely rebind a Layer-Shell surface window onto `target` when `zwlr_layer_shell_v1` is active
/// and the monitor binding actually changed, guarding against invalid monitors during hotplug.
pub fn sync_window_monitor(window: &impl IsA<gtk4::Window>, target: Option<&gdk4::Monitor>) {
    if !crate::wayland_bridge::layer_shell_supported() {
        return;
    }
    let Some(mon) = target.filter(|m| m.is_valid()) else {
        return;
    };
    let win = window.as_ref();
    if !win.is_layer_window() {
        return;
    }
    let current = win.monitor();
    if current.as_ref() != Some(mon) {
        win.set_monitor(Some(mon));
    }
}

/// Flyout drawer alignment role relative to the docked `Spatial Rail`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlyoutKind {
    QuickDeck,
    NotificationDrawer,
    AiDrawer,
}

/// Initialize a `gtk4::ApplicationWindow` or `gtk4::Window` as a Wayland Layer-Shell surface
/// when `zwlr_layer_shell_v1` is supported by the active display (gracefully falling back to
/// an undecorated window in offscreen/headless unit tests).
pub fn init_layer_window(
    window: &impl IsA<gtk4::Window>,
    namespace: &str,
    layer: Layer,
    keyboard_mode: KeyboardMode,
) -> bool {
    let win = window.as_ref();
    win.set_decorated(false);
    win.set_hide_on_close(true);
    win.add_css_class("nd-layer-transparent");

    if crate::wayland_bridge::layer_shell_supported() {
        win.init_layer_shell();
        super::frame_clock::complete_event_only_frames(win);
        win.set_namespace(Some(namespace));
        win.set_layer(layer);
        win.set_keyboard_mode(keyboard_mode);
        true
    } else {
        false
    }
}

/// Resolve primary monitor logical height in pixels for proportional overlay positioning
/// (`Omni-Ray`, `Micro-OSD`), safely falling back to `1080` in headless/offscreen environments.
pub fn resolve_monitor_height_px() -> i32 {
    gdk4::Display::default()
        .and_then(|d| resolve_primary_gdk_monitor(&d))
        .map(|m| m.geometry().height())
        .filter(|&h| h > 0)
        .unwrap_or(1080)
}

/// Anchor a flyout drawer (`Quick Deck`, `Notification Drawer`, or `AI Drawer`) beside the docked `Spatial Rail`
/// with Spatial Glass margins harmonized to `island_margin_px` / `island_gap_px` across all 4 `DockEdge`s.
pub fn anchor_flyout_for_kind_with_metrics(
    window: &impl IsA<gtk4::Window>,
    rail_edge: DockEdge,
    kind: FlyoutKind,
    island_margin_px: i32,
    island_gap_px: i32,
) {
    if !crate::wayland_bridge::layer_shell_supported() {
        return;
    }
    let win = window.as_ref();
    win.set_exclusive_zone(0);

    for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
        win.set_anchor(edge, false);
        win.set_margin(edge, 0);
    }

    let edge_gap = island_gap_px.clamp(6, 18);
    let outer_margin = island_margin_px.clamp(6, 18).max(edge_gap);
    let stretch_vertical = matches!(kind, FlyoutKind::NotificationDrawer | FlyoutKind::AiDrawer);

    match rail_edge {
        DockEdge::Left => {
            win.set_anchor(Edge::Left, true);
            win.set_anchor(Edge::Bottom, true);
            win.set_margin(Edge::Left, edge_gap);
            win.set_margin(Edge::Bottom, outer_margin);
            if stretch_vertical {
                win.set_anchor(Edge::Top, true);
                win.set_margin(Edge::Top, outer_margin);
            }
        }
        DockEdge::Right => {
            win.set_anchor(Edge::Right, true);
            win.set_anchor(Edge::Bottom, true);
            win.set_margin(Edge::Right, edge_gap);
            win.set_margin(Edge::Bottom, outer_margin);
            if stretch_vertical {
                win.set_anchor(Edge::Top, true);
                win.set_margin(Edge::Top, outer_margin);
            }
        }
        DockEdge::Top => {
            win.set_anchor(Edge::Top, true);
            win.set_margin(Edge::Top, edge_gap);
            match kind {
                FlyoutKind::AiDrawer => {
                    win.set_anchor(Edge::Left, true);
                    win.set_anchor(Edge::Bottom, true);
                    win.set_margin(Edge::Left, outer_margin);
                    win.set_margin(Edge::Bottom, outer_margin);
                }
                FlyoutKind::NotificationDrawer => {
                    win.set_anchor(Edge::Right, true);
                    win.set_anchor(Edge::Bottom, true);
                    win.set_margin(Edge::Right, outer_margin);
                    win.set_margin(Edge::Bottom, outer_margin);
                }
                FlyoutKind::QuickDeck => {
                    win.set_anchor(Edge::Right, true);
                    win.set_margin(Edge::Right, outer_margin);
                }
            }
        }
        DockEdge::Bottom => {
            win.set_anchor(Edge::Bottom, true);
            win.set_margin(Edge::Bottom, edge_gap);
            match kind {
                FlyoutKind::AiDrawer => {
                    win.set_anchor(Edge::Left, true);
                    win.set_anchor(Edge::Top, true);
                    win.set_margin(Edge::Left, outer_margin);
                    win.set_margin(Edge::Top, outer_margin);
                }
                FlyoutKind::NotificationDrawer => {
                    win.set_anchor(Edge::Right, true);
                    win.set_anchor(Edge::Top, true);
                    win.set_margin(Edge::Right, outer_margin);
                    win.set_margin(Edge::Top, outer_margin);
                }
                FlyoutKind::QuickDeck => {
                    win.set_anchor(Edge::Right, true);
                    win.set_margin(Edge::Right, outer_margin);
                }
            }
        }
    }
}

/// Anchor the expandable `Dynamic Island` centered directly beside the active `DockEdge` rail
/// with `exclusive_zone = 0` so expanding never shifts tiled Niri windows and a `6px` bridge gap
/// lets the pointer glide smoothly from the collapsed center pill into the expanded card.
pub fn anchor_dynamic_island(window: &impl IsA<gtk4::Window>, rail_edge: DockEdge) {
    if !crate::wayland_bridge::layer_shell_supported() {
        return;
    }
    let win = window.as_ref();
    win.set_exclusive_zone(0);
    for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
        win.set_anchor(edge, false);
        win.set_margin(edge, 0);
    }
    let bridge_gap = 6;
    match rail_edge {
        DockEdge::Top => {
            win.set_anchor(Edge::Top, true);
            win.set_margin(Edge::Top, bridge_gap);
        }
        DockEdge::Bottom => {
            win.set_anchor(Edge::Bottom, true);
            win.set_margin(Edge::Bottom, bridge_gap);
        }
        DockEdge::Left => {
            win.set_anchor(Edge::Left, true);
            win.set_margin(Edge::Left, bridge_gap);
        }
        DockEdge::Right => {
            win.set_anchor(Edge::Right, true);
            win.set_margin(Edge::Right, bridge_gap);
        }
    }
}

/// Anchor a flyout drawer beside the docked `Spatial Rail` using default `10px`/`12px` Spatial Glass spacing.
pub fn anchor_flyout_for_kind(
    window: &impl IsA<gtk4::Window>,
    rail_edge: DockEdge,
    kind: FlyoutKind,
) {
    anchor_flyout_for_kind_with_metrics(window, rail_edge, kind, 12, 10);
}

/// Backwards-compatible wrapper around [`anchor_flyout_for_kind`].
pub fn anchor_flyout_beside_rail(
    window: &impl IsA<gtk4::Window>,
    rail_edge: DockEdge,
    stretch_vertical: bool,
) {
    let kind = if stretch_vertical {
        FlyoutKind::NotificationDrawer
    } else {
        FlyoutKind::QuickDeck
    };
    anchor_flyout_for_kind(window, rail_edge, kind);
}

/// A normal Entry::grab_focus also selects the whole buffer. Wayland focus can
/// arrive after the first keystroke, so re-grabbing must preserve the user's
/// partial query, caret and selection. Re-selecting during a blink tick can also
/// leave GtkText blinking an active selection. Other controls keep native focus.
fn focus_layer_target(target: &gtk4::Widget) {
    // GtkEntry directly calls gtk_root_set_focus(). A freshly created or
    // detached entry has no root yet. Let map/activation retry after parenting.
    if target.root().is_none() {
        return;
    }
    if let Some(entry) = target.downcast_ref::<gtk4::Entry>() {
        let _ = entry.grab_focus_without_selecting();
    } else {
        let _ = target.grab_focus();
    }
}

/// Wire `connect_map` and `connect_is_active_notify` on an interactive Layer-Shell window so its
/// primary focus widget receives focus the exact moment Niri grants `wl_keyboard.enter`.
///
/// Captures `target` as a `glib::WeakRef` so the window signal closure never forms a strong
/// `Window -> signal -> child Widget -> Window` reference cycle.
pub fn install_reliable_focus_grab<W>(
    window: &gtk4::ApplicationWindow,
    target: &W,
    pending_flag: &Rc<Cell<bool>>,
) where
    W: IsA<gtk4::Widget> + Clone + 'static,
{
    {
        let target_map = target.as_ref().downgrade();
        let flag_map = Rc::clone(pending_flag);
        window.connect_map(move |_| {
            if flag_map.get()
                && let Some(t) = target_map.upgrade()
            {
                focus_layer_target(&t);
            }
        });
    }
    {
        let target_act = target.as_ref().downgrade();
        let flag_act = Rc::clone(pending_flag);
        window.connect_is_active_notify(move |win| {
            if win.is_active()
                && win.is_visible()
                && (flag_act.replace(false) || GtkWindowExt::focus(win).is_none())
                && let Some(t) = target_act.upgrade()
            {
                focus_layer_target(&t);
            }
        });
    }
}

/// Grab widget focus both immediately AND on `glib::idle_add_local_once`, arming `pending_flag`
/// for `connect_map` / `connect_is_active_notify`, with a bounded `45ms` safety re-present when
/// an `Exclusive` layer surface hasn't yet received `wl_keyboard.enter` from the compositor.
///
/// Captures `target` weakly so queued idle/timeout callbacks never keep destroyed widgets alive.
pub fn trigger_reliable_focus_grab<W>(target: &W, pending_flag: &Rc<Cell<bool>>)
where
    W: IsA<gtk4::Widget> + Clone + 'static,
{
    let already_pending = pending_flag.replace(true);
    focus_layer_target(target.as_ref());
    let target_idle = target.as_ref().downgrade();
    glib::idle_add_local_once(move || {
        if let Some(t) = target_idle.upgrade()
            && t.is_mapped()
        {
            focus_layer_target(&t);
        }
    });
    if !already_pending {
        let target_retry = target.as_ref().downgrade();
        let flag_retry = Rc::clone(pending_flag);
        glib::timeout_add_local_once(Duration::from_millis(45), move || {
            if !flag_retry.get() {
                return;
            }
            let Some(t) = target_retry.upgrade() else {
                return;
            };
            if let Some(root) = t.root()
                && let Ok(win) = root.downcast::<gtk4::Window>()
                && win.is_visible()
                && !win.is_active()
            {
                // Never call `win.present()` on a layer-shell surface: GTK4 requests an
                // `xdg_activation_v1` token synchronously (`wl_display_dispatch_queue()`),
                // risking an indefinite hang while `KeyboardMode::Exclusive` already grants focus.
                if !crate::wayland_bridge::layer_shell_supported() {
                    win.present();
                }
                focus_layer_target(&t);
            }
        });
    }
}

/// Reveal a flyout/overlay `GtkRevealer` with a generation-guarded idle frame so a rapid
/// `animate_close` interrupts any stale pending open reveal. Captures `revealer` weakly.
pub fn animate_revealer_open(
    revealer: &gtk4::Revealer,
    duration_ms: u32,
    reduced_motion: bool,
    anim_gen: &Rc<Cell<u64>>,
) {
    let token = anim_gen.get().wrapping_add(1);
    anim_gen.set(token);
    if reduced_motion {
        revealer.set_transition_duration(0);
        revealer.set_reveal_child(true);
    } else {
        revealer.set_transition_duration(0);
        revealer.set_reveal_child(false);
        let rev_weak = revealer.downgrade();
        let gen_ref = Rc::clone(anim_gen);
        glib::idle_add_local_once(move || {
            if gen_ref.get() == token
                && let Some(rev) = rev_weak.upgrade()
            {
                rev.set_transition_duration(duration_ms);
                rev.set_reveal_child(true);
            }
        });
    }
}

/// Hide a flyout/overlay `GtkRevealer`, invalidating any pending `animate_revealer_open` idle callback.
pub fn animate_revealer_close(
    revealer: &gtk4::Revealer,
    duration_ms: u32,
    reduced_motion: bool,
    anim_gen: &Rc<Cell<u64>>,
) {
    anim_gen.set(anim_gen.get().wrapping_add(1));
    revealer.set_transition_duration(if reduced_motion { 0 } else { duration_ms });
    revealer.set_reveal_child(false);
}
