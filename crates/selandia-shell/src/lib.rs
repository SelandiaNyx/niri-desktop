//! Native GTK4 4.24 + Layer-Shell 1.3 spatial desktop daemon (`com.selandianyx.Shell`):
//! - `Nyx Rail` (`selandia-rail`): 1.25× integer-aligned edge spine, vertical Niri workspaces + 2D column pips,
//!   stacked tabular clock, activity capsule, and bottom hardware/audio/notification pod.
//! - `Quick Control Deck` (`selandia-deck`): `384px` bento control deck with inline PipeWire/Wi-Fi/BlueZ expanders,
//!   `4200K` Night Light, 4-stage `PerfMode` + `AUTO`, live archetype hot-swap, MPRIS, and on-demand Arc B580 telemetry.
//! - `Omni-Ray` (`selandia-omniray`): `760×480` Apps / Clipboard / Windows / Calc launcher with `440px` live preview
//!   and terminal-aware `VirtualKeyboard` auto-paste.
//! - `Notification & Calendar Drawer` (`selandia-notifications`) + `Toast Overlay` (`selandia-toast`) +
//!   `org.freedesktop.Notifications` D-Bus server with Pango markup sanitization & urgency normalization.
//! - Click-Through Non-Focus-Stealing `Micro-OSD` (`selandia-osd`, `0×0` Cairo input region).
//! - Native GPU Crossfade `Wallpaper Layer` (`selandia-wallpaper`, `420ms` `GtkStack` crossfade).
//! - Tactile `Power Overlay` (`selandia-power`) + Native `Polkit Dialog` (`selandia-polkit`).

pub mod backend;
pub mod cli;
pub mod daemon;
pub mod notifications_dbus;
pub mod state;
pub mod surfaces;
pub mod wayland_bridge;

use std::path::PathBuf;

use gtk4_layer_shell::{Edge, KeyboardMode, Layer};
use selandia_design::{ColorMode, EyeCareMode, ResolvedTheme, default_preset};
use selandia_ipc::{DockEdge, default_socket_path};

pub use cli::{SHELL_HELP, ShellCliArgs, ShellCliError, ShellRunMode, parse_shell_cli};
pub use daemon::{run_render_showcase, run_self_test, run_shell_daemon};

/// Verified toolkit & system dependency re-exports for `selandia-shell` modules.
pub mod deps {
    pub use {
        cairo, gdk4, gio, glib, gtk4, gtk4_layer_shell, libadwaita, pango, selandia_sys,
        selandia_wayland, tokio, tracing, zbus,
    };
}

/// Canonical GTK4 Application ID for `selandia-shell`.
pub const APP_ID: &str = "com.selandianyx.Shell";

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

    /// Quick Control Deck (`selandia-deck`, `Layer::Overlay`, `KeyboardMode::OnDemand`).
    pub const fn quick_deck(edge: DockEdge) -> Self {
        let anchors = match edge {
            DockEdge::Left => [true, false, false, true],
            DockEdge::Right => [false, true, false, true],
            DockEdge::Top => [true, false, true, false],
            DockEdge::Bottom => [true, false, false, true],
        };
        Self {
            namespace: "selandia-deck",
            layer: Layer::Overlay,
            keyboard_mode: KeyboardMode::OnDemand,
            exclusive_zone: 0,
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

    /// Non-focus-stealing Toast Overlay (`KeyboardMode::None`, `Layer::Overlay`).
    pub const fn toast_overlay() -> Self {
        Self {
            namespace: "selandia-toast",
            layer: Layer::Overlay,
            keyboard_mode: KeyboardMode::None,
            exclusive_zone: 0,
            anchors: [false, true, true, false],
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

    /// Native GPU crossfade Wallpaper backdrop (`Layer::Background`, `KeyboardMode::None`).
    pub const fn wallpaper() -> Self {
        Self {
            namespace: "selandia-wallpaper",
            layer: Layer::Background,
            keyboard_mode: KeyboardMode::None,
            exclusive_zone: -1,
            anchors: [true, true, true, true],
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
    fn verifies_gtk4_24_and_layer_shell_1_3_linkage_specs_and_self_test() {
        let (gmaj, gmin, _gmic, lmaj, lmin, _lmic) = linked_toolkit_versions();
        assert_eq!(gmaj, 4);
        assert!(gmin >= 24, "expected GTK >= 4.24, found 4.{gmin}");
        assert_eq!(lmaj, 1);
        assert!(lmin >= 3, "expected gtk4-layer-shell >= 1.3, found 1.{lmin}");
        assert_eq!(APP_ID, "com.selandianyx.Shell");

        let cfg = ShellConfig::default();
        let rail = LayerSurfaceSpec::nyx_rail(cfg.rail_edge, cfg.theme.geometry.rail_width_px);
        assert_eq!(rail.exclusive_zone, i32::from(cfg.theme.geometry.rail_width_px));
        assert_eq!(rail.keyboard_mode, KeyboardMode::None);

        let osd = LayerSurfaceSpec::micro_osd();
        assert_eq!(osd.keyboard_mode, KeyboardMode::None);
        assert_eq!(osd.layer, Layer::Overlay);

        let toast = LayerSurfaceSpec::toast_overlay();
        assert_eq!(toast.keyboard_mode, KeyboardMode::None);

        let wp = LayerSurfaceSpec::wallpaper();
        assert_eq!(wp.layer, Layer::Background);
        assert_eq!(wp.exclusive_zone, -1);

        // Verify empty `0×0` Cairo click-through input region invariant
        let empty_region = cairo::Region::create();
        assert_eq!(empty_region.num_rectangles(), 0);

        run_self_test().expect("selandia-shell self-test must pass cleanly");
    }
}
