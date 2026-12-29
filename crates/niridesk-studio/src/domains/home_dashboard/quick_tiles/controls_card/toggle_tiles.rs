//! Home Card 2 stateful toggle tiles (row 1): Color Mode, Night Light, and Performance Mode.
//!
//! - **Owns**: `wire_color_mode_tile`, `wire_night_light_tile`, and `wire_performance_tile`.
//! - **Does NOT own**: Tile widget creation (`tile_widgets.rs`), row 2 / navigation tiles
//!   (`status_tiles.rs`), or theme broadcasting internals (`StudioRuntime`).
//! - **Fault-isolation & safety boundaries**: Captures [`WeakQuickTileWidgets`] inside every
//!   `connect_clicked`, `on_theme_changed`, and `spawn_scoped` closure to eliminate strong GTK
//!   reference cycles; runs disk read-modify-write inside `tokio::task::spawn_blocking`;
//!   accepts only verified profile results and reports unsupported Shell versions
//!   and shows a sanitized toast on error; disables mutating tiles in `read_only_mode`.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::{ColorMode, tr};
use niridesk_ipc::{PerfMode, UiLocale};

use super::WeakQuickTileWidgets;
use super::display_sanitize::{format_night_light_save_error, format_perf_switch_error};
use super::super::tile_widgets::{QuickTileWidgets, disable_tile_read_only, set_tile_state};
use crate::domains::{BadgeKind, DomainCoordinator};
use crate::i18n_helpers::perf_mode_copy;
use crate::runtime::{NightControl, NightStatus, StudioInitialData, StudioRuntime};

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
) -> Rc<dyn Fn()> {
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
        let s = initial.user_state.night_light;
        render(tile, s.enabled, s.kelvin);
    }
    if runtime.read_only_mode {
        disable_tile_read_only(tile, loc);
        return Rc::new(|| {});
    }

    let weak = WeakQuickTileWidgets::downgrade(tile);
    let feedback = coord.feedback();
    let control = NightControl::attach(&tile.btn, runtime, coord, loc, move |view| {
        let Some(tile) = weak.upgrade() else { return };
        tile.btn.set_sensitive(!view.status.busy());
        if let Some(s) = view.value {
            render(&tile, s.enabled, s.kelvin);
        } else {
            // After a read failure the next click retries only the read, never
            // an inferred toggle against the startup fallback.
            let text = if view.status.busy() { tr(loc,"读取中","Reading") } else { tr(loc,"重试","Retry") };
            set_tile_state(&tile, false, BadgeKind::Warn, text, false);
        }
        let message = view.status.message(loc);
        tile.btn.set_tooltip_text(Some(message));
        if !tile.btn.is_mapped() { return; }
        match view.status {
            NightStatus::Saved { .. } => feedback.toast(message),
            NightStatus::Failed { attempted:true, kind: std::io::ErrorKind::WouldBlock } =>
                feedback.toast(&format_night_light_save_error(message, loc)),
            NightStatus::Failed {attempted:true,..} => feedback.toast(message),
            _ => {}
        }
    });
    let weak = Rc::downgrade(&control);
    tile.btn.connect_clicked(move |_| control.toggle());
    Rc::new(move || {
        if let Some(control) = weak.upgrade() {
            control.refresh()
        }
    })
}

/// Tile 3 shares the same versioned operation as the performance page.
/// A stale revision, unsupported peer or temporary game request cannot
/// silently overwrite the saved preference.
pub(super) fn wire_performance_tile(
    tile: &QuickTileWidgets,
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> Rc<dyn Fn()> {
    use crate::domains::performance_gaming::performance_control as control;
    use niridesk_ipc::{PerformanceAction, PerformanceReview, StudioTab};
    let render = move |tile: &QuickTileWidgets, mode: PerfMode| {
        let (title, _, _) = perf_mode_copy(mode, loc);
        let gaming = mode == PerfMode::Gaming;
        set_tile_state(
            tile,
            gaming,
            if gaming {
                BadgeKind::Accent
            } else {
                BadgeKind::Neutral
            },
            title,
            false,
        );
    };
    render(tile, initial.user_state.performance.resolved_perf_mode());
    if runtime.read_only_mode {
        disable_tile_read_only(tile, loc);
        return Rc::new(|| {});
    }
    let view = Rc::new(Cell::new(None::<PerformanceReview>));
    let epoch = Rc::new(Cell::new(0u64));
    let run = {
        let owner = WeakQuickTileWidgets::downgrade(tile);
        let view = view.clone();
        let epoch = epoch.clone();
        let runtime = runtime.clone();
        let coord = coord.clone();
        Rc::new(move |action: PerformanceAction| {
            let Some(tile) = owner.upgrade().filter(|t| t.btn.is_mapped()) else {
                return;
            };
            tile.btn.set_sensitive(false);
            let previous = view.take();
            let token = epoch.get().wrapping_add(1);
            epoch.set(token);
            let epoch = epoch.clone();
            let weak = owner.clone();
            let view = view.clone();
            let done = coord.clone();
            let socket = runtime.socket_path.clone();
            let check = action == PerformanceAction::Inspect;
            coord.spawn_scoped(
                &runtime,
                control::execute(socket, action, previous),
                move |(result, next)| {
                    let Some(tile) = weak.upgrade().filter(|t| t.btn.is_mapped() && epoch.get() == token) else {
                        return;
                    };
                    tile.btn.set_sensitive(true);
                    view.set(next);
                    let detail = match next {
                        Some(current) => {
                            let target = control::quick_target(current);
                            if current.temporary_game {
                                set_tile_state(&tile, true, BadgeKind::Accent, tr(loc, "临时游戏", "Temporary game"), false);
                            } else if current.power.is_none() {
                                set_tile_state(&tile, false, BadgeKind::Warn, tr(loc, "未核实", "Unverified"), false);
                            } else if target.is_none() {
                                set_tile_state(&tile, false, BadgeKind::Neutral, tr(loc, "查看档位", "Review profile"), false);
                            } else {
                                render(&tile, current.saved.mode);
                            }
                            match target {
                                Some(PerfMode::Gaming) => tr(loc, "切换为游戏偏好，申请性能档并按设置减少干扰", "Switch to Gaming, request Performance and apply gaming preferences"),
                                Some(_) => tr(loc, "切换为均衡偏好", "Switch to Balanced"),
                                None => tr(loc, "查看电源档位和游戏偏好", "Review power profiles and gaming preferences"),
                            }
                        }
                        None => {
                            set_tile_state(&tile, false, BadgeKind::Warn, tr(loc, "未核实", "Unverified"), false);
                            tr(loc, "重新检查性能偏好", "Check performance preferences again")
                        }
                    };
                    tile.btn.set_tooltip_text(Some(detail));
                    match result {
                        Err(control::Issue::Unconfirmed) if !check => done.toast(control::Issue::Unconfirmed.text(loc)),
                        Err(issue) if !check => done.toast(&format_perf_switch_error(issue.text(loc), loc)),
                        Ok(_) if !check => done.toast(tr(loc, "已核实性能偏好。", "Performance preference verified.")),
                        _ => {}
                    }
                },
            );
        })
    };
    let reread = Rc::downgrade(&run);
    let inspect = run.clone();
    tile.btn
        .connect_map(move |_| inspect(PerformanceAction::Inspect));
    tile.btn
        .connect_unmap(move |_| epoch.set(epoch.get().wrapping_add(1)));
    let jump = coord.clone();
    tile.btn.connect_clicked(move |button| {
        if !button.is_sensitive() || !button.is_mapped() {
            return;
        }
        let Some(current) = view.get() else {
            run(PerformanceAction::Inspect);
            return;
        };
        if let Some(mode) = control::quick_target(current) {
            run(PerformanceAction::SetMode {
                revision: current.revision,
                mode,
            });
        } else {
            jump.navigate_to(StudioTab::PerformanceGaming, "perf-modes");
        }
    });
    Rc::new(move || {
        if let Some(run) = reread.upgrade() {
            run(PerformanceAction::Inspect)
        }
    })
}
