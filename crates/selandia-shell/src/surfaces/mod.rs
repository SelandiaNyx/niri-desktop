//! Spatial GTK4 4.24 + `gtk4-layer-shell` 1.3 surfaces for `selandia-shell`:
//! - [`rail`]: Docked `Nyx Rail` (`selandia-rail`, 1.25× grid, vertical workspace & column strip, stacked clock, activity capsule)
//! - [`quick_deck`]: Edge-anchored `Quick Control Deck` (`selandia-deck`, sliders, 2×3 bento, inline expanders, MPRIS, Arc B580 telemetry)
//! - [`omniray`]: Floating `Omni-Ray` (`selandia-omniray`, `760×480` Apps / Clipboard / Windows / Calc + 440px live preview & auto-paste)
//! - [`notifications`]: `Notification & Calendar Drawer` (`selandia-notifications`, interactive month calendar + DND + grouped history)
//! - [`toast`]: Screencast-blocked hover-pausable `Toast Overlay` (`selandia-toast`, `KeyboardMode::None`)
//! - [`osd`]: Click-through non-focus-stealing `Micro-OSD` (`selandia-osd`, `KeyboardMode::None` + `0×0` Cairo input region)
//! - [`wallpaper`]: Native GPU crossfade `Wallpaper Layer` (`selandia-wallpaper`, `420ms` `GtkStack` crossfade)
//! - [`power`]: Tactile 5-card `Power Overlay` (`selandia-power`, `L`/`S`/`E`/`R`/`P`/`Esc`)
//! - [`polkit`]: Native `Polkit Authentication Dialog` (`selandia-polkit`)

pub mod notifications;
pub mod omniray;
pub mod osd;
pub mod polkit;
pub mod power;
pub mod quick_deck;
pub mod rail;
pub mod toast;
pub mod wallpaper;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use selandia_ipc::DockEdge;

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
    win.add_css_class("nyx-layer-transparent");

    if gtk4_layer_shell::is_supported() {
        win.init_layer_shell();
        win.set_namespace(Some(namespace));
        win.set_layer(layer);
        win.set_keyboard_mode(keyboard_mode);
        true
    } else {
        false
    }
}

/// Anchor a flyout drawer (`Quick Deck` or `Notification Drawer`) beside the docked `Nyx Rail`
/// with `8px` edge gap, respecting `DockEdge` (`Left` / `Right` / `Top` / `Bottom`).
pub fn anchor_flyout_beside_rail(
    window: &impl IsA<gtk4::Window>,
    rail_edge: DockEdge,
    stretch_vertical: bool,
) {
    if !gtk4_layer_shell::is_supported() {
        return;
    }
    let win = window.as_ref();
    win.set_exclusive_zone(0);

    for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
        win.set_anchor(edge, false);
        win.set_margin(edge, 0);
    }

    match rail_edge {
        DockEdge::Left => {
            win.set_anchor(Edge::Left, true);
            win.set_anchor(Edge::Bottom, true);
            win.set_margin(Edge::Left, 8);
            win.set_margin(Edge::Bottom, 12);
            if stretch_vertical {
                win.set_anchor(Edge::Top, true);
                win.set_margin(Edge::Top, 12);
            }
        }
        DockEdge::Right => {
            win.set_anchor(Edge::Right, true);
            win.set_anchor(Edge::Bottom, true);
            win.set_margin(Edge::Right, 8);
            win.set_margin(Edge::Bottom, 12);
            if stretch_vertical {
                win.set_anchor(Edge::Top, true);
                win.set_margin(Edge::Top, 12);
            }
        }
        DockEdge::Top => {
            win.set_anchor(Edge::Top, true);
            win.set_anchor(Edge::Left, true);
            win.set_margin(Edge::Top, 8);
            win.set_margin(Edge::Left, 12);
        }
        DockEdge::Bottom => {
            win.set_anchor(Edge::Bottom, true);
            win.set_anchor(Edge::Left, true);
            win.set_margin(Edge::Bottom, 8);
            win.set_margin(Edge::Left, 12);
        }
    }
}

/// Recursively count live `gtk4::Widget` nodes inside `root` for `MonkeyAction::InspectTree`.
pub fn count_real_widgets(root: &impl IsA<gtk4::Widget>) -> u32 {
    fn walk(w: &gtk4::Widget) -> u32 {
        let mut total = 1u32;
        let mut child_opt = w.first_child();
        while let Some(child) = child_opt {
            total = total.saturating_add(walk(&child));
            child_opt = child.next_sibling();
        }
        total
    }
    walk(root.as_ref())
}

/// Remove all children from a `gtk4::Box` cleanly.
pub fn clear_box_children(container: &gtk4::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

/// Remove all children from a `gtk4::ListBox` cleanly.
pub fn clear_listbox_rows(listbox: &gtk4::ListBox) {
    while let Some(child) = listbox.first_child() {
        listbox.remove(&child);
    }
}
