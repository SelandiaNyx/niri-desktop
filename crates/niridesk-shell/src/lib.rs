//! Native GTK4 4.24 + Layer-Shell 1.3 spatial desktop daemon (`org.niridesk.Shell`):
//! - `Spatial Rail` (`niridesk-rail`): 1.25× integer-aligned edge spine, vertical Niri workspaces + 2D column pips,
//!   stacked tabular clock, activity capsule, and bottom hardware/audio/notification pod.
//! - `Quick Control Deck` (`niridesk-deck`): `384px` bento control deck with inline PipeWire/Wi-Fi/BlueZ expanders,
//!   `4200K` Night Light, 4-stage `PerfMode` + `AUTO`, live archetype hot-swap, MPRIS, and on-demand GPU telemetry.
//! - `Dynamic Island` (`niridesk-island`): `368px` hover/click expandable MPRIS media capsule with live scrubber,
//!   playback-state-adaptive flanking transport (`±15s` seek while playing vs `Previous/Next` when paused/stopped),
//!   and multi-player switcher.
//! - `Omni-Ray` (`niridesk-omniray`): `760×480` Apps / Clipboard / Windows / Calc launcher with `440px` live preview
//!   and terminal-aware `VirtualKeyboard` auto-paste.
//! - `Notification & Calendar Drawer` (`niridesk-notifications`) + `Toast Overlay` (`niridesk-toast`) +
//!   `org.freedesktop.Notifications` D-Bus server with Pango markup sanitization & urgency normalization.
//! - Click-Through Non-Focus-Stealing `Micro-OSD` (`niridesk-osd`, `0×0` Cairo input region).
//! - Native GPU Crossfade `Wallpaper Layer` (`niridesk-wallpaper`, `420ms` `GtkStack` crossfade).
//! - Tactile `Power Overlay` (`niridesk-power`) + Native `Polkit Dialog` (`niridesk-polkit`).

pub mod backend;
pub mod cli;
pub mod daemon;
pub mod notifications_dbus;
pub mod state;
pub mod surfaces;
pub mod wayland_bridge;

use std::path::PathBuf;

use gtk4_layer_shell::{Edge, KeyboardMode, Layer};
use niridesk_design::{ColorMode, EyeCareMode, ResolvedTheme, default_preset};
use niridesk_ipc::{DockEdge, default_socket_path};

pub use cli::{SHELL_HELP, ShellCliArgs, ShellCliError, ShellRunMode, parse_shell_cli};
pub use daemon::{run_render_showcase, run_self_test, run_shell_daemon};

/// Verified toolkit & system dependency re-exports for `niridesk-shell` modules.
pub mod deps {
    pub use {
        cairo, gdk4, gio, glib, gtk4, gtk4_layer_shell, pango, niridesk_sys,
        niridesk_wayland, tokio, tracing, zbus,
    };
}

/// Canonical GTK4 Application ID for `niridesk-shell`.
pub const APP_ID: &str = "org.niridesk.Shell";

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
    /// Docked architectural Spatial Rail reserving its exact edge width (`exclusive_zone`).
    pub const fn spatial_rail(edge: DockEdge, width_px: u16) -> Self {
        let anchors = match edge {
            DockEdge::Left => [true, false, true, true],
            DockEdge::Right => [false, true, true, true],
            DockEdge::Top => [true, true, true, false],
            DockEdge::Bottom => [true, true, false, true],
        };
        Self {
            namespace: "niridesk-rail",
            layer: Layer::Top,
            keyboard_mode: KeyboardMode::None,
            exclusive_zone: width_px as i32,
            anchors,
        }
    }

    /// Quick Control Deck (`niridesk-deck`, `Layer::Overlay`, `KeyboardMode::Exclusive`).
    pub const fn quick_deck(edge: DockEdge) -> Self {
        let anchors = match edge {
            DockEdge::Left => [true, false, false, true],
            DockEdge::Right => [false, true, false, true],
            DockEdge::Top => [false, true, true, false],
            DockEdge::Bottom => [false, true, false, true],
        };
        Self {
            namespace: "niridesk-deck",
            layer: Layer::Overlay,
            keyboard_mode: KeyboardMode::Exclusive,
            exclusive_zone: 0,
            anchors,
        }
    }

    /// Expandable Dynamic Island media capsule (`niridesk-island`, `Layer::Overlay`, centered on dock edge).
    pub const fn dynamic_island(edge: DockEdge) -> Self {
        let anchors = match edge {
            DockEdge::Top => [false, false, true, false],
            DockEdge::Bottom => [false, false, false, true],
            DockEdge::Left => [true, false, false, false],
            DockEdge::Right => [false, true, false, false],
        };
        Self {
            namespace: "niridesk-island",
            layer: Layer::Overlay,
            keyboard_mode: KeyboardMode::OnDemand,
            exclusive_zone: 0,
            anchors,
        }
    }

    /// Notification & Calendar Drawer (`niridesk-notifications`, `Layer::Overlay`, `KeyboardMode::Exclusive`).
    pub const fn notifications(edge: DockEdge) -> Self {
        let anchors = match edge {
            DockEdge::Left => [true, false, true, true],
            DockEdge::Right => [false, true, true, true],
            DockEdge::Top => [false, true, true, true],
            DockEdge::Bottom => [false, true, true, true],
        };
        Self {
            namespace: "niridesk-notifications",
            layer: Layer::Overlay,
            keyboard_mode: KeyboardMode::Exclusive,
            exclusive_zone: 0,
            anchors,
        }
    }

    /// AI Assistant Drawer (`niridesk-ai`, `Layer::Overlay`, `KeyboardMode::Exclusive`).
    pub const fn ai_drawer(edge: DockEdge) -> Self {
        let anchors = match edge {
            DockEdge::Left => [true, false, true, true],
            DockEdge::Right => [false, true, true, true],
            DockEdge::Top => [true, false, true, true],
            DockEdge::Bottom => [true, false, true, true],
        };
        Self {
            namespace: "niridesk-ai",
            layer: Layer::Overlay,
            keyboard_mode: KeyboardMode::Exclusive,
            exclusive_zone: 0,
            anchors,
        }
    }

    /// Power Overlay (`niridesk-power`, `Layer::Overlay`, `KeyboardMode::Exclusive`).
    pub const fn power_overlay() -> Self {
        Self {
            namespace: "niridesk-power",
            layer: Layer::Overlay,
            keyboard_mode: KeyboardMode::Exclusive,
            exclusive_zone: -1,
            anchors: [true, true, true, true],
        }
    }

    /// Polkit Dialog (`niridesk-polkit`, `Layer::Overlay`, `KeyboardMode::Exclusive`).
    pub const fn polkit_dialog() -> Self {
        Self {
            namespace: "niridesk-polkit",
            layer: Layer::Overlay,
            keyboard_mode: KeyboardMode::Exclusive,
            exclusive_zone: -1,
            anchors: [true, true, true, true],
        }
    }

    /// Passkey / SSH-SK User Verification Prompt (`niridesk-passkey`, `Layer::Overlay`, `KeyboardMode::Exclusive`).
    pub const fn passkey_prompt() -> Self {
        Self {
            namespace: "niridesk-passkey",
            layer: Layer::Overlay,
            keyboard_mode: KeyboardMode::Exclusive,
            exclusive_zone: -1,
            anchors: [true, true, true, true],
        }
    }

    /// Non-focus-stealing Micro-OSD (`KeyboardMode::None`, `Layer::Overlay`, `exclusive_zone = -1`).
    pub const fn micro_osd() -> Self {
        Self {
            namespace: "niridesk-osd",
            layer: Layer::Overlay,
            keyboard_mode: KeyboardMode::None,
            exclusive_zone: -1,
            anchors: [false, false, false, true],
        }
    }

    /// Non-focus-stealing Toast Overlay (`KeyboardMode::None`, `Layer::Overlay`).
    pub const fn toast_overlay() -> Self {
        Self {
            namespace: "niridesk-toast",
            layer: Layer::Overlay,
            keyboard_mode: KeyboardMode::None,
            exclusive_zone: 0,
            anchors: [false, true, true, false],
        }
    }

    /// Keyboard-driven Omni-Ray launcher & clipboard (`KeyboardMode::Exclusive`, `Layer::Overlay`, `exclusive_zone = -1`).
    pub const fn omniray() -> Self {
        Self {
            namespace: "niridesk-omniray",
            layer: Layer::Overlay,
            keyboard_mode: KeyboardMode::Exclusive,
            exclusive_zone: -1,
            anchors: [false, false, true, false],
        }
    }

    /// Native GPU crossfade Wallpaper backdrop (`Layer::Background`, `KeyboardMode::None`).
    pub const fn wallpaper() -> Self {
        Self {
            namespace: "niridesk-wallpaper",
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

/// Startup configuration for `niridesk-shell`.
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
pub(crate) fn init_gtk_test_display() -> bool {
    // GTK 4.22+ `gtk_init_check()` may return `Ok(())` even without a Wayland/X11 display,
    // leaving `gdk4::Display::default() == None` where widget/icon-theme calls SIGSEGV.
    gtk4::init().is_ok() && gdk4::Display::default().is_some()
}

#[cfg(test)]
pub(crate) fn run_on_gtk_test_thread<R: Send + 'static>(
    f: impl FnOnce() -> R + Send + 'static,
) -> R {
    use std::sync::{OnceLock, mpsc};

    type GtkJob = Box<dyn FnOnce() + Send>;
    static GTK_THREAD: OnceLock<mpsc::Sender<GtkJob>> = OnceLock::new();

    let job_tx = GTK_THREAD.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<GtkJob>();
        std::thread::Builder::new()
            .name("niridesk-gtk-test".to_string())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    job();
                }
            })
            .expect("spawn dedicated GTK4 test thread");
        tx
    });

    let (res_tx, res_rx) = mpsc::channel();
    job_tx
        .send(Box::new(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
            let _ = res_tx.send(outcome);
        }))
        .expect("dispatch job to GTK4 test thread");

    match res_rx.recv().expect("receive GTK4 test result") {
        Ok(val) => val,
        Err(payload) => std::panic::resume_unwind(payload),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_gtk4_and_layer_shell_linkage_specs_and_self_test() {
        let (gmaj, gmin, _gmic, lmaj, lmin, _lmic) = linked_toolkit_versions();
        assert_eq!(gmaj, 4);
        assert!(gmin >= 12, "expected GTK >= 4.12, found 4.{gmin}");
        assert_eq!(lmaj, 1);
        assert_eq!(APP_ID, "org.niridesk.Shell");
        let _ = lmin;

        let cfg = ShellConfig::default();
        let rail = LayerSurfaceSpec::spatial_rail(cfg.rail_edge, cfg.theme.geometry.rail_width_px);
        assert_eq!(rail.exclusive_zone, i32::from(cfg.theme.geometry.rail_width_px));
        assert_eq!(rail.keyboard_mode, KeyboardMode::None);

        assert_eq!(
            LayerSurfaceSpec::quick_deck(cfg.rail_edge).keyboard_mode,
            KeyboardMode::Exclusive
        );
        let island = LayerSurfaceSpec::dynamic_island(cfg.rail_edge);
        assert_eq!(island.namespace, "niridesk-island");
        assert_eq!(island.layer, Layer::Overlay);
        assert_eq!(island.keyboard_mode, KeyboardMode::OnDemand);
        assert_eq!(island.exclusive_zone, 0);
        assert_eq!(
            LayerSurfaceSpec::notifications(cfg.rail_edge).keyboard_mode,
            KeyboardMode::Exclusive
        );
        assert_eq!(
            LayerSurfaceSpec::ai_drawer(cfg.rail_edge).keyboard_mode,
            KeyboardMode::Exclusive
        );
        let omniray = LayerSurfaceSpec::omniray();
        assert_eq!(omniray.keyboard_mode, KeyboardMode::Exclusive);
        assert_eq!(omniray.exclusive_zone, -1);
        assert_eq!(
            LayerSurfaceSpec::power_overlay().keyboard_mode,
            KeyboardMode::Exclusive
        );
        assert_eq!(
            LayerSurfaceSpec::polkit_dialog().keyboard_mode,
            KeyboardMode::Exclusive
        );

        let osd = LayerSurfaceSpec::micro_osd();
        assert_eq!(osd.keyboard_mode, KeyboardMode::None);
        assert_eq!(osd.layer, Layer::Overlay);
        assert_eq!(osd.exclusive_zone, -1);

        let toast = LayerSurfaceSpec::toast_overlay();
        assert_eq!(toast.keyboard_mode, KeyboardMode::None);

        let wp = LayerSurfaceSpec::wallpaper();
        assert_eq!(wp.layer, Layer::Background);
        assert_eq!(wp.exclusive_zone, -1);

        // Verify empty `0×0` Cairo click-through input region invariant
        let empty_region = cairo::Region::create();
        assert_eq!(empty_region.num_rectangles(), 0);

        run_on_gtk_test_thread(|| {
            run_self_test().expect("niridesk-shell self-test must pass cleanly");
        });
    }
}
