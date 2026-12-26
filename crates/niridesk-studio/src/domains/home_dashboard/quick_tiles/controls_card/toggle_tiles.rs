//! Home Card 2 stateful toggle tiles (row 1): Color Mode, Night Light, and Performance Mode.
//!
//! - **Owns**: `wire_color_mode_tile`, `wire_night_light_tile`, and `wire_performance_tile`.
//! - **Does NOT own**: Tile widget creation (`tile_widgets.rs`), row 2 / navigation tiles
//!   (`status_tiles.rs`), or theme broadcasting internals (`StudioRuntime`).
//! - **Fault-isolation & safety boundaries**: Captures [`WeakQuickTileWidgets`] inside every
//!   `connect_clicked`, `on_theme_changed`, and `spawn_scoped` closure to eliminate strong GTK
//!   reference cycles; runs disk read-modify-write inside `tokio::task::spawn_blocking`;
//!   serializes `performance.json` updates via `perf_write_lock`; rolls back optimistic UI state
//!   and shows a sanitized toast on error; disables mutating tiles in `read_only_mode`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::{ColorMode, tr};
use niridesk_ipc::{DaemonRequest, IpcClient, PerfMode, UiLocale};
use niridesk_sys::state_root_dir;

use super::WeakQuickTileWidgets;
use super::display_sanitize::{format_night_light_save_error, format_perf_switch_error};
use super::super::tile_widgets::{QuickTileWidgets, disable_tile_read_only, set_tile_state};
use crate::domains::{BadgeKind, DomainCoordinator};
use crate::i18n_helpers::perf_mode_copy;
use crate::runtime::{StudioInitialData, StudioRuntime, write_json_atomic};

/// Tile 1: Dark / Light (pure local theme state + broadcast; safe even in read-only previews).
pub(super) fn wire_color_mode_tile(
    tile: &QuickTileWidgets,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    let render = |t: &QuickTileWidgets, mode: ColorMode, l: UiLocale| {
        let dark = mode.is_dark();
        set_tile_state(
            t,
            dark,
            if dark {
                BadgeKind::Accent
            } else {
                BadgeKind::Neutral
            },
            if dark {
                tr(l, "深色", "Dark")
            } else {
                tr(l, "浅色", "Light")
            },
            false,
        );
    };
    render(tile, runtime.theme_state.borrow().mode, loc);
    let rt = runtime.clone();
    let coord_c = coord.clone();
    tile.btn.connect_clicked(move |_| {
        let snap = {
            let mut cfg = rt.theme_state.borrow_mut();
            cfg.mode = match cfg.mode {
                ColorMode::Dark => ColorMode::Light,
                ColorMode::Light => ColorMode::Dark,
            };
            cfg.recompute();
            cfg.clone()
        };
        coord_c.notify_theme_changed(&snap);
        rt.persist_and_broadcast_theme(&snap);
    });
    let weak_tile = WeakQuickTileWidgets::downgrade(tile);
    coord.on_theme_changed(move |cfg| {
        if let Some(t) = weak_tile.upgrade() {
            render(&t, cfg.mode, cfg.locale);
        }
    });
}

/// Tile 2: Night Light (same `night-light.json` source of truth as the Display page).
pub(super) fn wire_night_light_tile(
    tile: &QuickTileWidgets,
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    let nl_state = Rc::new(RefCell::new(initial.user_state.night_light));
    let render = move |t: &QuickTileWidgets, enabled: bool, kelvin: u16| {
        let txt = if enabled {
            format!("{}K", kelvin.clamp(2500, 6500))
        } else {
            tr(loc, "已关闭", "Off").to_string()
        };
        set_tile_state(
            t,
            enabled,
            if enabled {
                BadgeKind::Accent
            } else {
                BadgeKind::Neutral
            },
            &txt,
            false,
        );
    };
    {
        let s = *nl_state.borrow();
        render(tile, s.enabled, s.kelvin);
    }
    if runtime.read_only_mode {
        disable_tile_read_only(tile, loc);
        return;
    }

    let rt = runtime.clone();
    let tile_w = WeakQuickTileWidgets::downgrade(tile);
    let coord_c = coord.clone();
    let nl_c = Rc::clone(&nl_state);
    tile.btn.connect_clicked(move |_| {
        let prev = *nl_c.borrow();
        let snap = {
            let mut s = nl_c.borrow_mut();
            s.enabled = !s.enabled;
            *s
        };
        if let Some(t) = tile_w.upgrade() {
            render(&t, snap.enabled, snap.kelvin);
        }
        let sock = rt.socket_path.clone();
        let coord_done = coord_c.clone();
        let tile_done_w = tile_w.clone();
        let nl_done = Rc::clone(&nl_c);
        coord_c.spawn_scoped(
            &rt,
            async move {
                let save_res = tokio::task::spawn_blocking(move || {
                    write_json_atomic(&state_root_dir().join("night-light.json"), &snap)
                })
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r.map_err(|e| e.to_string()));
                save_res?;
                if let Err(err) = tokio::time::timeout(
                    Duration::from_millis(500),
                    IpcClient::send_oneshot(
                        &sock,
                        DaemonRequest::SetNightLight {
                            enabled: snap.enabled,
                            kelvin: Some(u32::from(snap.kelvin.clamp(2500, 6500))),
                        },
                    ),
                )
                .await
                .map_err(|_| "timeout".to_string())
                .and_then(|r| r.map_err(|e| e.to_string()))
                {
                    tracing::debug!(%err, "SetNightLight IPC failed after save");
                }
                Ok::<_, String>(snap.enabled)
            },
            move |res| match res {
                Ok(enabled) => coord_done.toast(if enabled {
                    tr(loc, "护眼夜灯已开启。", "Night Light turned on.")
                } else {
                    tr(loc, "护眼夜灯已关闭。", "Night Light turned off.")
                }),
                Err(err) => {
                    *nl_done.borrow_mut() = prev;
                    if let Some(tile_done) = tile_done_w.upgrade() {
                        render(&tile_done, prev.enabled, prev.kelvin);
                    }
                    let msg = format_night_light_save_error(&err, loc);
                    coord_done.toast(&msg);
                }
            },
        );
    });
}

/// Tile 3: Gaming <-> Balanced (mirrors the Performance page persistence + IPC fallback).
pub(super) fn wire_performance_tile(
    tile: &QuickTileWidgets,
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    let start_mode = if initial.daemon_online {
        initial.shell_snapshot.perf_mode
    } else {
        PerfMode::from_slug(&initial.user_state.performance.mode).unwrap_or(PerfMode::Balanced)
    };
    let mode_cell = Rc::new(Cell::new(start_mode));
    let render = move |t: &QuickTileWidgets, m: PerfMode| {
        let (title, _, _) = perf_mode_copy(m, loc);
        set_tile_state(
            t,
            m == PerfMode::Gaming,
            if m == PerfMode::Gaming {
                BadgeKind::Accent
            } else {
                BadgeKind::Neutral
            },
            title,
            false,
        );
    };
    render(tile, start_mode);
    if runtime.read_only_mode {
        disable_tile_read_only(tile, loc);
        return;
    }

    let rt = runtime.clone();
    let tile_w = WeakQuickTileWidgets::downgrade(tile);
    let coord_c = coord.clone();
    let mode_done_cell = Rc::clone(&mode_cell);
    tile.btn.connect_clicked(move |_| {
        let prev = mode_done_cell.get();
        let target = if prev == PerfMode::Gaming {
            PerfMode::Balanced
        } else {
            PerfMode::Gaming
        };
        mode_done_cell.set(target);
        if let Some(t) = tile_w.upgrade() {
            render(&t, target);
        }
        let lock = Arc::clone(&rt.perf_write_lock);
        let sock = rt.socket_path.clone();
        let orch = Arc::clone(&rt.perf_orchestrator);
        let coord_done = coord_c.clone();
        let tile_done_w = tile_w.clone();
        let mode_rb = Rc::clone(&mode_done_cell);
        coord_c.spawn_scoped(
            &rt,
            async move {
                let _guard = lock.lock().await;
                // Read-modify-write from disk so Domain 2 wallpaper gaming toggles are never clobbered.
                let save_res = tokio::task::spawn_blocking(move || {
                    let perf_path = state_root_dir().join("performance.json");
                    let mut disk_cfg = niridesk_sys::load_user_desktop_state().performance;
                    disk_cfg.mode = target.as_slug().to_string();
                    if target != PerfMode::Gaming {
                        disk_cfg.work_mode = target.as_slug().to_string();
                    }
                    write_json_atomic(&perf_path, &disk_cfg)
                })
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r.map_err(|e| e.to_string()));
                save_res?;
                let ipc_ok = tokio::time::timeout(
                    Duration::from_millis(500),
                    IpcClient::send_oneshot(
                        &sock,
                        DaemonRequest::PerfSet {
                            mode: target,
                            auto_enabled: None,
                        },
                    ),
                )
                .await
                .is_ok_and(|r| r.is_ok());
                if !ipc_ok {
                    // `PerfOrchestrator::apply_mode` returns an infallible `PerfTransitionOutcome`
                    // (PPD/PipeWire/VRR errors degrade internally without returning `Err`), so
                    // inspect `outcome.mode` and surface `daemon_fallback` instead of claiming a
                    // clean daemon switch.
                    let outcome = orch.lock().await.apply_mode(target, false).await;
                    tracing::debug!(
                        requested = target.as_slug(),
                        applied = outcome.mode.as_slug(),
                        ppd_profile = %outcome.ppd_profile,
                        force_quantum = ?outcome.pipewire_force_quantum,
                        vrr_outputs = outcome.vrr_touched_outputs.len(),
                        "PerfSet IPC unavailable; local PerfOrchestrator fallback finished"
                    );
                    if outcome.mode != target {
                        return Err(format!(
                            "fallback settled on {} instead of {}",
                            outcome.mode.as_slug(),
                            target.as_slug()
                        ));
                    }
                }
                Ok::<_, String>((target, !ipc_ok))
            },
            move |res| match res {
                Ok((_, true)) => {
                    coord_done.toast(tr(
                        loc,
                        "已保存配置，但守护进程未响应（已尝试本地回退应用）。",
                        "Saved locally, but daemon did not respond (applied local fallback).",
                    ));
                }
                Ok((applied, false)) => {
                    let (title, _, _) = perf_mode_copy(applied, loc);
                    let msg = match loc {
                        UiLocale::ZhCn => format!("已切换为{title}模式。"),
                        UiLocale::EnUs => format!("Switched to {title} mode."),
                    };
                    coord_done.toast(&msg);
                }
                Err(err) => {
                    mode_rb.set(prev);
                    if let Some(tile_done) = tile_done_w.upgrade() {
                        render(&tile_done, prev);
                    }
                    let msg = format_perf_switch_error(&err, loc);
                    coord_done.toast(&msg);
                }
            },
        );
    });
}
