//! Home Card 2 (`"home-quick"`) builder: header wireless battery chip, 2×4 quick-control tiles
//! (Color Mode, Night Light, Performance, Wi-Fi, Bluetooth, Anti-Crackle, DND, Health & Backup),
//! and delegation of the bottom live subsystem telemetry strip to `cockpit_strip`.
//!
//! - **Owns**: `QuickControlsHandles`, `WeakQuickTileWidgets`, `build_quick_controls_card`,
//!   and submodule routing across `display_sanitize`, `toggle_tiles`, `status_tiles`, and
//!   `wireless_chip`.
//! - **Does NOT own**: Pure classifiers (`models_and_classify.rs`), tile widget constructors
//!   (`tile_widgets.rs`), or bottom telemetry strip probes (`cockpit_strip.rs`).
//! - **Fault-isolation & safety boundaries**: Captures `glib::WeakRef` handles (`WeakQuickTileWidgets`
//!   and weak button refs) across all GTK signals, theme callbacks, and async completions to prevent
//!   strong widget reference cycles; sanitizes untrusted display strings (SSIDs, device names, and
//!   error payloads) before placing them in labels or toasts; uses a verified Shell
//!   revision to change the performance profile; disables mutating tiles in `read_only_mode` or when
//!   the shell daemon is offline.

mod display_sanitize;
mod status_tiles;
mod toggle_tiles;
mod wireless_chip;

#[cfg(test)]
mod tests;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::super::auto_fixes::{HealthTileSyncFn, WirelessChipSyncFn};
use super::cockpit_strip::attach_cockpit_telemetry_strip;
use super::models_and_classify::QuickTile;
use super::tile_widgets::{QuickTileWidgets, build_quick_tile};
use crate::domains::{DomainCoordinator, build_section_card};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Weak handles for a quick tile's button and status badge.
///
/// Prevents strong GTK closure reference cycles (`btn -> clicked closure -> btn`) and avoids
/// keeping destroyed widgets alive while async IPC or disk callbacks are in flight.
#[derive(Clone)]
pub(super) struct WeakQuickTileWidgets {
    btn: glib::WeakRef<gtk4::Button>,
    badge: glib::WeakRef<gtk4::Label>,
}

impl WeakQuickTileWidgets {
    /// Downgrade strong tile widget handles to weak references.
    pub(super) fn downgrade(tile: &QuickTileWidgets) -> Self {
        Self {
            btn: tile.btn.downgrade(),
            badge: tile.badge.downgrade(),
        }
    }

    /// Upgrade weak references if both widgets are still alive.
    pub(super) fn upgrade(&self) -> Option<QuickTileWidgets> {
        let btn = self.btn.upgrade()?;
        let badge = self.badge.upgrade()?;
        Some(QuickTileWidgets { btn, badge })
    }
}

/// Output handles from Card 2 (`"home-quick"`) allowing decoupled integration with `auto_fixes`.
pub(in crate::domains::home_dashboard) struct QuickControlsHandles {
    pub card: gtk4::Box,
    pub refresh_scene: std::rc::Rc<dyn Fn(niridesk_ipc::SceneParts)>,
    pub sync_health_tile: HealthTileSyncFn,
    pub sync_wireless_chip: WirelessChipSyncFn,
}

/// Build Card 2 (`"home-quick"`): 2×4 Quick Controls, Wireless Chip & 4-Tile Live Subsystem Strip.
pub(in crate::domains::home_dashboard) fn build_quick_controls_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> QuickControlsHandles {
    let (qc_card, qc_actions, qc_body) = build_section_card(
        tr(loc, "常用快捷控制", "Quick Controls"),
        Some(tr(
            loc,
            "最常用的开关一键直达，状态实时显示；带箭头的磁贴会打开对应的详细设置。",
            "Your most-used switches with live status; tiles with an arrow open the matching detail page.",
        )),
    );

    let (wireless_chip_btn, sync_wireless_chip) = wireless_chip::build_wireless_chip(coord, loc);
    qc_actions.append(&wireless_chip_btn);

    let qc_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(10)
        .column_homogeneous(true)
        .hexpand(true)
        .build();
    qc_grid.add_css_class("nd-quick-grid");

    let tiles: Vec<(QuickTile, QuickTileWidgets)> = QuickTile::ALL
        .iter()
        .map(|k| (*k, build_quick_tile(*k, loc)))
        .collect();
    for (idx, (_, w)) in tiles.iter().enumerate() {
        qc_grid.attach(&w.btn, (idx % 4) as i32, (idx / 4) as i32, 1, 1);
    }
    let tile_of = |kind: QuickTile| -> QuickTileWidgets {
        tiles
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, w)| w.clone())
            .unwrap_or_else(|| build_quick_tile(kind, loc))
    };

    toggle_tiles::wire_color_mode_tile(&tile_of(QuickTile::ColorMode), runtime, coord, loc);
    let night = toggle_tiles::wire_night_light_tile(
        &tile_of(QuickTile::NightLight),
        runtime,
        initial,
        coord,
        loc,
    );
    let power = toggle_tiles::wire_performance_tile(
        &tile_of(QuickTile::Performance),
        runtime,
        initial,
        coord,
        loc,
    );

    status_tiles::wire_wifi_tile(&tile_of(QuickTile::Wifi), initial, coord, loc);
    status_tiles::wire_bluetooth_tile(&tile_of(QuickTile::Bluetooth), initial, coord, loc);
    status_tiles::wire_audio_guard_tile(&tile_of(QuickTile::AudioGuard), runtime, coord, loc);
    let quiet = status_tiles::wire_dnd_tile(
        &tile_of(QuickTile::DoNotDisturb),
        runtime,
        initial,
        coord,
        loc,
    );
    let sync_health_tile =
        status_tiles::wire_health_backup_tile(tile_of(QuickTile::HealthBackup), coord, loc);

    qc_body.append(&qc_grid);
    attach_cockpit_telemetry_strip(runtime, coord, &qc_body, loc);

    QuickControlsHandles {
        card: qc_card,
        refresh_scene: std::rc::Rc::new(move |fields| {
            use niridesk_ipc::ScenePart;
            if fields.contains(ScenePart::Night) {
                night()
            }
            if fields.contains(ScenePart::Performance) {
                power()
            }
            if fields.contains(ScenePart::Quiet) {
                quiet()
            }
        }),
        sync_health_tile,
        sync_wireless_chip,
    }
}
