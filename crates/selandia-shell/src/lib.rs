//! Native GTK4 4.24 + Layer-Shell 1.3 spatial desktop daemon foundation
//! (`Nyx Rail`, `Quick Control Deck`, `Omni-Ray`, `Notification Center`, `Micro-OSD`, `Power Overlay`, `Wallpaper`).

use std::path::PathBuf;

use gtk4_layer_shell::{Edge, KeyboardMode, Layer};
use selandia_design::{ColorMode, EyeCareMode, ResolvedTheme, default_preset};
use selandia_ipc::{DockEdge, default_socket_path};

/// Verified toolkit & system dependency re-exports for `selandia-shell` Wave 2 modules.
pub mod deps {
    pub use {
        cairo, gdk4, gio, glib, gtk4, gtk4_layer_shell, libadwaita, pango, selandia_sys,
        selandia_wayland, tokio, tracing, zbus,
    };
}

pub const APP_ID: &str = "org.selandia.Shell";

/// Layer-shell surface blueprint mapping each spatial surface to its Wayland layer, edges, and keyboard policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayerSurfaceSpec {
    pub namespace: &'static str,
    pub layer: Layer,
    pub keyboard_mode: KeyboardMode,
    pub exclusive_zone: i32,
    pub anchors: [bool; 4], // [Left, Right, Top, Bottom]
}

impl LayerSurfaceSpec {
    /// Docked architectural Nyx Rail reserving its exact edge width (`exclusive_zone`).
    pub const fn nyx_rail(edge: DockEdge, width_px: u16) -> Self {
        let anchors = match edge {
            DockEdge::Left => [true, false, true, true],
            DockEdge::Right => [false, true, true, true],
            DockEdge::Top => [true, true, true, false],
            DockEdge::Bottom => [true, true, false, true],
        };
        Self {
            namespace: "selandia-rail",
            layer: Layer::Top,
            keyboard_mode: KeyboardMode::None,
            exclusive_zone: width_px as i32,
            anchors,
        }
    }

    /// Non-focus-stealing Micro-OSD (`KeyboardMode::None`, `Layer::Overlay`).
    pub const fn micro_osd() -> Self {
        Self {
            namespace: "selandia-osd",
            layer: Layer::Overlay,
            keyboard_mode: KeyboardMode::None,
            exclusive_zone: 0,
            anchors: [false, false, false, true],
        }
    }

    /// Keyboard-driven Omni-Ray launcher & clipboard (`KeyboardMode::Exclusive`, `Layer::Overlay`).
    pub const fn omniray() -> Self {
        Self {
            namespace: "selandia-omniray",
            layer: Layer::Overlay,
            keyboard_mode: KeyboardMode::Exclusive,
            exclusive_zone: 0,
            anchors: [false, false, true, false],
        }
    }

    pub const fn edge_list() -> [Edge; 4] {
        [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom]
    }
}

/// Startup configuration for `selandia-shell`.
#[derive(Debug, Clone)]
pub struct ShellConfig {
    pub ipc_socket: PathBuf,
    pub rail_edge: DockEdge,
    pub theme: ResolvedTheme,
}

impl Default for ShellConfig {
    fn default() -> Self {
        Self {
            ipc_socket: default_socket_path(),
            rail_edge: DockEdge::Left,
            theme: default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false),
        }
    }
}

/// Query linked GTK4 and gtk4-layer-shell library versions (`(gtk_major, gtk_minor, gtk_micro, layer_major, layer_minor, layer_micro)`).
pub fn linked_toolkit_versions() -> (u32, u32, u32, u32, u32, u32) {
    (
        gtk4::major_version(),
        gtk4::minor_version(),
        gtk4::micro_version(),
        gtk4_layer_shell::major_version(),
        gtk4_layer_shell::minor_version(),
        gtk4_layer_shell::micro_version(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_gtk4_24_and_layer_shell_1_3_linkage_and_specs() {
        let (gmaj, gmin, _gmic, lmaj, lmin, _lmic) = linked_toolkit_versions();
        assert_eq!(gmaj, 4);
        assert!(gmin >= 24, "expected GTK >= 4.24, found 4.{gmin}");
        assert_eq!(lmaj, 1);
        assert!(lmin >= 3, "expected gtk4-layer-shell >= 1.3, found 1.{lmin}");

        let cfg = ShellConfig::default();
        let rail = LayerSurfaceSpec::nyx_rail(cfg.rail_edge, cfg.theme.geometry.rail_width_px);
        assert_eq!(rail.exclusive_zone, i32::from(cfg.theme.geometry.rail_width_px));
        assert_eq!(rail.keyboard_mode, KeyboardMode::None);

        let osd = LayerSurfaceSpec::micro_osd();
        assert_eq!(osd.keyboard_mode, KeyboardMode::None);
        assert_eq!(osd.layer, Layer::Overlay);
    }
}
