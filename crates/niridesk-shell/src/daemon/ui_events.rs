//! GTK4 main-loop `UiEvent` router dispatching surface toggles, hardware/compositor controls,
//! SNI system tray forwarding, Polkit/Power actions, and incoming backend state updates.
//!
//! ## What This Module Owns
//! - `handle_ui_event`: exhaustive GTK4 main-thread dispatcher for [`UiEvent`].
//! - Surface navigation (`OpenOmni`, `SetOmniMode`, `OpenQuickDeck`, `BarToggle`, `SetDockEdge`,
//!   `SetLocale`), Niri workspace/window forwarding, PipeWire audio/brightness/Night Light,
//!   Wi-Fi/BlueZ/wireless battery refresh, `PerfMode`/DND/IdleInhibit, SNI tray forwarding,
//!   Polkit/Power lifecycle, and backend snapshot application (`NiriUpdated`..`MonitorsChanged`).
//! - Delegates wallpaper/capture/clipboard/notification/AI pipelines into [`super::domain_pipelines`].
//!
//! ## What This Module Does NOT Own
//! - Layer-Shell unmap state machines (`surfaces_lifecycle`) or CSS cache internals (`theme_engine`).
//! - Unix socket `DaemonRequest` / `MonkeyAction` RPC dispatch (`ipc_dispatch`).
//! - Tokio background polling (`backend.rs`, `notifications_dbus.rs`).
//!
//! ## Concurrency & Safety Invariants
//! - Every `RefCell` borrow of `rc_coord` MUST be dropped before calling
//!   `set_surface_visibility`, `schedule_keyboard_mode_flush`, `schedule_deferred_unmap`,
//!   `sync_deck_telemetry_timer`, `schedule_coalesced_ui_flush`, or `schedule_deferred_theme_housekeeping`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::WidgetExt;
use gtk4_layer_shell::KeyboardMode;
use niridesk_ipc::{DaemonEvent, OsdPayload, PerfMode, ShellSurface, SurfaceAction, UiLocale};

use super::domain_pipelines::{
    handle_ai_ui_event, handle_app_or_clipboard_event, handle_media_or_capture_event,
    handle_notification_ui_event, handle_wallpaper_ui_event,
};
use super::stage_rail_bridge::{handle_stage_rail_action, schedule_or_cancel_eco_idle_trim};
use super::surfaces_lifecycle::schedule_coalesced_ui_flush;
use super::theme_engine::{ThemeUpdateParams, schedule_deferred_theme_housekeeping};
use super::{STUDIO_APP_ID, ShellCoordinator};
use crate::state::{
    BackendCommand, OmniMode, QuickDeckSection, UiEvent, next_archetype_preset_id,
};
use crate::surfaces::dynamic_island::{
    IslandOpenTrigger, IslandPillClickOutcome, resolve_rail_pill_click,
};

fn open_or_switch_omniray(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    mode: OmniMode,
    was_open: bool,
) -> Vec<(&'static str, u64, gtk4::ApplicationWindow)> {
    let mut guard = rc_coord.borrow_mut();
    let unmaps = guard.close_sibling_overlays("niridesk-omniray");
    let win = guard.omniray.window.clone();
    guard.open_interactive.insert("niridesk-omniray".to_string());
    guard.omniray.set_mode_and_reset_query(mode, !was_open);
    guard.omniray.refresh_results(&guard.model);
    guard.omniray_locale_dirty = false;
    guard.present_layer_surface("niridesk-omniray", &win, KeyboardMode::Exclusive);
    guard.omniray.grab_initial_focus();
    guard.sync_snapshot_surfaces();
    guard.sync_compositor_blur_all();
    if !was_open {
        let _ = guard.event_tx.send(DaemonEvent::SurfaceVisibilityChanged {
            surface: "niridesk-omniray".to_string(),
            visible: true,
        });
    }
    unmaps
}

fn finish_omniray_sibling_unmaps(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    sibling_unmaps: Vec<(&'static str, u64, gtk4::ApplicationWindow)>,
) {
    ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
    for (sib_key, sib_seq, sib_win) in sibling_unmaps {
        ShellCoordinator::schedule_deferred_unmap(rc_coord, sib_key, sib_seq, sib_win);
    }
    schedule_or_cancel_eco_idle_trim(rc_coord);
}

fn apply_perf_state_change(
    guard: &mut ShellCoordinator,
    next_mode: Option<PerfMode>,
    next_auto: Option<bool>,
) {
    if let Some(m) = next_mode {
        guard.model.snapshot.perf_mode = m;
    }
    if let Some(a) = next_auto {
        guard.model.snapshot.perf_auto = a;
    }
    let mode = guard.model.snapshot.perf_mode;
    let auto_enabled = guard.model.snapshot.perf_auto;
    let osd_p = guard.model.format_osds_for_perf();
    guard.rail.sync_from_model(&guard.model);
    guard.sync_stage_rail_if_changed();
    if guard.is_quick_deck_open() {
        guard.quick_deck.sync_from_model(&guard.model);
    } else {
        guard.quick_deck_dirty = true;
    }
    if !super::ipc_dispatch::is_sub_osd_suppressed() {
        guard.osd.show_payload(&osd_p);
    }
    let _ = guard
        .event_tx
        .send(DaemonEvent::PerfModeChanged { mode, auto_enabled });
    guard
        .backend
        .send(BackendCommand::ApplyPerfMode { mode, auto_enabled });
}

fn persist_night_light_json<T: serde::Serialize>(nl: &T) {
    let path = niridesk_sys::state_root_dir().join("night-light.json");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut json) = serde_json::to_string_pretty(nl) {
        json.push('\n');
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

fn retire_polkit_locked(guard: &mut ShellCoordinator) -> (u64, gtk4::ApplicationWindow) {
    let _ = guard.polkit.clear_prompt_state();
    guard.open_interactive.remove("niridesk-polkit");
    let win = guard.polkit.window.clone();
    let seq = guard.prepare_retire_layer_surface("niridesk-polkit", &win);
    guard.sync_snapshot_surfaces();
    guard.sync_compositor_blur_all();
    (seq, win)
}

/// Handle a single `UiEvent` on the GTK4 main loop.
pub(super) fn handle_ui_event(rc_coord: &Rc<RefCell<ShellCoordinator>>, ev: UiEvent) {
    match ev {
        UiEvent::Surface { surface, action } => {
            let _ = ShellCoordinator::set_surface_visibility(rc_coord, &surface, action, true);
        }
        UiEvent::OpenOmni(mode) => {
            let is_open = rc_coord.borrow().is_omniray_open();
            let same_mode = rc_coord.borrow().omniray.current_mode() == mode;
            if is_open && same_mode {
                let _ = ShellCoordinator::set_surface_visibility(
                    rc_coord,
                    &ShellSurface::Launcher,
                    SurfaceAction::Close,
                    false,
                );
            } else {
                let sibling_unmaps = open_or_switch_omniray(rc_coord, mode, is_open);
                finish_omniray_sibling_unmaps(rc_coord, sibling_unmaps);
            }
        }
        UiEvent::SetOmniMode(mode) => {
            let (should_flush, sibling_unmaps) = {
                let (was_open, same_mode) = {
                    let guard = rc_coord.borrow();
                    (
                        guard.is_omniray_open(),
                        guard.omniray.current_mode() == mode,
                    )
                };
                if was_open && same_mode {
                    rc_coord.borrow().omniray.grab_initial_focus();
                    (false, Vec::new())
                } else {
                    (true, open_or_switch_omniray(rc_coord, mode, was_open))
                }
            };
            if should_flush {
                finish_omniray_sibling_unmaps(rc_coord, sibling_unmaps);
            }
        }
        UiEvent::OpenQuickDeck(section) => {
            let (already_open, same_section) = {
                let guard = rc_coord.borrow();
                (
                    guard.is_quick_deck_open(),
                    guard.quick_deck.expanded_section() == section,
                )
            };
            if already_open && (section == QuickDeckSection::None || same_section) {
                let _ = ShellCoordinator::set_surface_visibility(
                    rc_coord,
                    &ShellSurface::QuickDeck,
                    SurfaceAction::Close,
                    false,
                );
            } else if already_open {
                let mut guard = rc_coord.borrow_mut();
                match section {
                    QuickDeckSection::Wifi => {
                        guard.model.wifi_scanning = true;
                        guard.quick_deck.sync_from_model(&guard.model);
                        guard.backend.send(BackendCommand::RequestWifiScan);
                    }
                    QuickDeckSection::Bluetooth => {
                        guard.backend.send(BackendCommand::RefreshBluetooth);
                    }
                    QuickDeckSection::Audio | QuickDeckSection::None => {}
                }
                guard.maybe_refresh_wireless_batteries(Duration::from_millis(500));
                guard.quick_deck.expand_section(section);
                guard.quick_deck.grab_initial_focus();
            } else {
                let (sibling_unmaps, need_deck_timer) = {
                    let mut guard = rc_coord.borrow_mut();
                    let unmaps = guard.close_sibling_overlays("niridesk-deck");
                    let win = guard.quick_deck.window.clone();
                    let reduced = guard.model.theme.reduced_motion;
                    guard.open_interactive.insert("niridesk-deck".to_string());
                    if guard.quick_deck_anchor_dirty {
                        guard.quick_deck.update_anchor(&guard.model);
                        guard.quick_deck_anchor_dirty = false;
                    }
                    if guard.model.brightness_available {
                        guard.model.snapshot.brightness_percent =
                            guard.backend.brightness.get_percent();
                    }
                    guard.quick_deck.collapse_expanders();
                    match section {
                        QuickDeckSection::Wifi => {
                            guard.model.wifi_scanning = true;
                            guard.backend.send(BackendCommand::RequestWifiScan);
                        }
                        QuickDeckSection::Bluetooth => {
                            guard.backend.send(BackendCommand::RefreshBluetooth);
                        }
                        QuickDeckSection::Audio | QuickDeckSection::None => {}
                    }
                    guard.quick_deck.sync_from_model(&guard.model);
                    guard.quick_deck_dirty = false;
                    if !guard.model.ephemeral
                        && guard
                            .last_deck_hw_sample
                            .is_none_or(|t| t.elapsed() >= Duration::from_millis(500))
                    {
                        guard.last_deck_hw_sample = Some(Instant::now());
                        guard.backend.send(BackendCommand::SampleHardwareOnce);
                        guard.backend.send(BackendCommand::RefreshMpris);
                    }
                    guard.maybe_refresh_wireless_batteries(Duration::from_millis(500));
                    guard.present_layer_surface("niridesk-deck", &win, KeyboardMode::Exclusive);
                    guard.quick_deck.animate_open(reduced);
                    if section != QuickDeckSection::None {
                        guard.quick_deck.expand_section(section);
                    }
                    guard.quick_deck.grab_initial_focus();
                    guard.sync_snapshot_surfaces();
                    guard.sync_compositor_blur_all();
                    let _ = guard.event_tx.send(DaemonEvent::SurfaceVisibilityChanged {
                        surface: "niridesk-deck".to_string(),
                        visible: true,
                    });
                    let need_timer = !guard.model.ephemeral
                        && (guard.is_quick_deck_open()
                            || (guard.is_rail_open() && guard.model.snapshot.rail_show_telemetry));
                    (unmaps, need_timer)
                };
                finish_omniray_sibling_unmaps(rc_coord, sibling_unmaps);
                ShellCoordinator::sync_deck_telemetry_timer(rc_coord, need_deck_timer);
            }
        }
        UiEvent::SyncCompositorBlur => {
            rc_coord.borrow_mut().sync_compositor_blur_all();
        }
        UiEvent::BarToggle => {
            let (need_deck_timer, pending_unmaps) = {
                let mut guard = rc_coord.borrow_mut();
                let next = !guard.model.snapshot.rail_visible;
                if !next {
                    // Always dismiss open SNI/app popovers & hover tooltips before hiding islands so
                    // `KeyboardMode::OnDemand` cannot leak onto a hidden layer surface.
                    guard.rail.retire_active_popover();
                    guard.rail_tooltip.hide_immediately();
                }
                guard.model.snapshot.rail_visible = next;
                guard.rail.set_rail_visible_flag(next);
                let mut pending_unmaps: Vec<(&'static str, u64, gtk4::ApplicationWindow)> =
                    Vec::new();
                if guard.stage_rail_active {
                    guard.sync_stage_rail_if_changed();
                    let _ = guard.event_tx.send(DaemonEvent::SurfaceVisibilityChanged {
                        surface: "niridesk-rail".to_string(),
                        visible: next,
                    });
                } else {
                    let keyed: Vec<(&'static str, gtk4::ApplicationWindow, bool)> = guard
                        .rail
                        .keyed_windows()
                        .into_iter()
                        .map(|(k, w)| (k, w.clone(), guard.rail.island_should_be_visible(k)))
                        .collect();
                    for (key, win, should_show) in keyed {
                        if next && should_show {
                            guard.present_layer_surface(key, &win, KeyboardMode::None);
                            let _ = guard.event_tx.send(DaemonEvent::SurfaceVisibilityChanged {
                                surface: key.to_string(),
                                visible: true,
                            });
                        } else if win.is_visible() {
                            let seq = guard.prepare_retire_layer_surface(key, &win);
                            pending_unmaps.push((key, seq, win));
                            let _ = guard.event_tx.send(DaemonEvent::SurfaceVisibilityChanged {
                                surface: key.to_string(),
                                visible: false,
                            });
                        } else if !next {
                            let _ = guard.event_tx.send(DaemonEvent::SurfaceVisibilityChanged {
                                surface: key.to_string(),
                                visible: false,
                            });
                        }
                    }
                }
                if next {
                    if !guard.stage_rail_active {
                        guard.rail.sync_dynamic_offsets();
                    }
                    if !guard.model.ephemeral && guard.model.snapshot.rail_show_telemetry {
                        guard.backend.send(BackendCommand::SampleHardwareOnce);
                    }
                }
                guard.sync_compositor_blur_all();
                let need_timer = !guard.model.ephemeral
                    && (guard.is_quick_deck_open()
                        || (guard.is_rail_open() && guard.model.snapshot.rail_show_telemetry));
                (need_timer, pending_unmaps)
            };
            ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
            for (key, seq, win) in pending_unmaps {
                ShellCoordinator::schedule_deferred_unmap(rc_coord, key, seq, win);
            }
            ShellCoordinator::sync_deck_telemetry_timer(rc_coord, need_deck_timer);
        }
        UiEvent::SetDockEdge(edge) => {
            let _ = rc_coord
                .borrow_mut()
                .apply_theme_and_settings_live(ThemeUpdateParams {
                    rail_edge: Some(edge),
                    ..ThemeUpdateParams::default()
                });
            schedule_deferred_theme_housekeeping(rc_coord);
        }
        UiEvent::SetRailStyle {
            style,
            show_telemetry,
        } => {
            let _ = rc_coord
                .borrow_mut()
                .apply_theme_and_settings_live(ThemeUpdateParams {
                    rail_style: Some(style),
                    rail_show_telemetry: show_telemetry,
                    ..ThemeUpdateParams::default()
                });
            schedule_deferred_theme_housekeeping(rc_coord);
        }
        UiEvent::SetLocale(locale) => {
            let _ = rc_coord
                .borrow_mut()
                .apply_theme_and_settings_live(ThemeUpdateParams {
                    locale: Some(locale),
                    ..ThemeUpdateParams::default()
                });
            schedule_deferred_theme_housekeeping(rc_coord);
        }
        UiEvent::OpenStudioCard { tab, card_id } => {
            if !niridesk_ipc::is_valid_studio_card_id(&card_id) {
                return;
            }
            // Retire any still-open interactive overlays smoothly (preserving frame-clock-safe
            // close animations & deferred unmap) before focusing Studio.
            let open_overlays = [
                (rc_coord.borrow().is_omniray_open(), ShellSurface::Launcher),
                (
                    rc_coord.borrow().is_quick_deck_open(),
                    ShellSurface::QuickDeck,
                ),
                (
                    rc_coord.borrow().is_dynamic_island_open(),
                    ShellSurface::DynamicIsland,
                ),
                (
                    rc_coord.borrow().is_notif_drawer_open(),
                    ShellSurface::Notifications,
                ),
                (
                    rc_coord.borrow().is_ai_drawer_open(),
                    ShellSurface::AiDrawer,
                ),
            ];
            for (is_open, surf) in open_overlays {
                if is_open {
                    let _ = ShellCoordinator::set_surface_visibility(
                        rc_coord,
                        &surf,
                        SurfaceAction::Close,
                        false,
                    );
                }
            }
            let _ = ShellCoordinator::open_studio_card(rc_coord, tab, card_id, true);
        }
        UiEvent::FocusWorkspaceId(id) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.active_workspace_id = Some(id);
            guard.backend.send(BackendCommand::FocusWorkspaceId(id));
        }
        UiEvent::FocusWorkspaceIndex(idx) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.active_workspace_id = Some(u64::from(idx));
            guard.rail.sync_from_model(&guard.model);
            guard.sync_stage_rail_if_changed();
            guard.backend.send(BackendCommand::FocusWorkspaceIndex(idx));
        }
        UiEvent::StepWorkspace(dir) => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::StepWorkspace(dir));
        }
        UiEvent::FocusWindow(win_id) => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::FocusWindow(win_id));
        }
        UiEvent::CloseWindow(win_id) => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::CloseWindow(win_id));
        }
        UiEvent::ToggleOverview => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::ToggleOverview);
        }
        UiEvent::OpenCastMenu => {
            let guard = rc_coord.borrow();
            guard.rail.toggle_cast_menu(&guard.model);
        }
        UiEvent::NiriCastsSynced(casts) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.niri.casts.clear();
            for cast in casts {
                guard.model.niri.casts.insert(cast.stream_id, cast);
            }
            sync_niri_cast_snapshot(&mut guard.model);
            guard.rail.sync_from_model(&guard.model);
            guard.rail.sync_cast_menu_if_open(&guard.model);
            guard.stage_rail_dirty = true;
            drop(guard);
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::CastSetWindow(id_opt) => {
            let (resolved_id, loc) = {
                let guard = rc_coord.borrow();
                (
                    id_opt.or(guard.model.last_focused_window_id),
                    guard.model.locale(),
                )
            };
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::CastSetWindow(resolved_id));
            let label = match (loc, resolved_id) {
                (UiLocale::ZhCn, Some(id)) => format!("已切换投屏至窗口 #{id}"),
                (UiLocale::ZhCn, None) => "已切换投屏至当前焦点窗口".to_string(),
                (UiLocale::EnUs, Some(id)) => format!("Cast switched to window #{id}"),
                (UiLocale::EnUs, None) => "Cast switched to focused window".to_string(),
            };
            rc_coord.borrow().osd.show_payload(&OsdPayload::Custom {
                icon: "video-display-symbolic".to_string(),
                label,
                progress: None,
            });
        }
        UiEvent::CastSetMonitor(output) => {
            let loc = rc_coord.borrow().model.locale();
            let label = match (&output, loc) {
                (Some(out), UiLocale::ZhCn) => format!("已切换投屏至显示器 {out}"),
                (None, UiLocale::ZhCn) => "已切换投屏至当前显示器".to_string(),
                (Some(out), UiLocale::EnUs) => format!("Cast switched to monitor {out}"),
                (None, UiLocale::EnUs) => "Cast switched to focused monitor".to_string(),
            };
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::CastSetMonitor(output));
            rc_coord.borrow().osd.show_payload(&OsdPayload::Custom {
                icon: "video-display-symbolic".to_string(),
                label,
                progress: None,
            });
        }
        UiEvent::CastClearTarget => {
            let loc = rc_coord.borrow().model.locale();
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::CastClearTarget);
            rc_coord.borrow().osd.show_payload(&OsdPayload::Custom {
                icon: "video-display-symbolic".to_string(),
                label: niridesk_design::tr(loc, "已清空动态投屏画面", "Cleared dynamic cast target")
                    .to_string(),
                progress: None,
            });
        }
        UiEvent::CastStop(session_id) => {
            let loc = rc_coord.borrow().model.locale();
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::CastStop(session_id));
            rc_coord.borrow().osd.show_payload(&OsdPayload::Custom {
                icon: "media-playback-stop-symbolic".to_string(),
                label: niridesk_design::tr(loc, "已停止投屏会话", "Stopped screencast session").to_string(),
                progress: None,
            });
        }
        UiEvent::CastStopAll => {
            let (ids, loc) = {
                let guard = rc_coord.borrow();
                (guard.model.niri.stoppable_session_ids(), guard.model.locale())
            };
            let count = ids.len();
            if !ids.is_empty() {
                rc_coord
                    .borrow()
                    .backend
                    .send(BackendCommand::CastStopAll(ids));
            }
            let label = match loc {
                UiLocale::ZhCn => {
                    if count == 0 {
                        "当前没有可停止的投屏会话".to_string()
                    } else {
                        format!("已停止 {count} 个投屏会话")
                    }
                }
                UiLocale::EnUs => {
                    if count == 0 {
                        "No stoppable cast sessions".to_string()
                    } else {
                        format!("Stopped {count} cast session(s)")
                    }
                }
            };
            rc_coord.borrow().osd.show_payload(&OsdPayload::Custom {
                icon: "media-playback-stop-symbolic".to_string(),
                label,
                progress: None,
            });
        }
        UiEvent::WorkspaceRename { name, workspace } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::WorkspaceRename { name, workspace });
        }
        UiEvent::WorkspaceClearName { workspace } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::WorkspaceClearName { workspace });
        }
        UiEvent::SetVolumePercent(pct) => {
            let mut guard = rc_coord.borrow_mut();
            let max_v = if guard.model.audio.overamp_enabled {
                150
            } else {
                100
            };
            let clamped = pct.min(max_v);
            guard.model.snapshot.audio_volume_percent = clamped;
            guard.rail.sync_from_model(&guard.model);
            guard.sync_stage_rail_if_changed();
            guard.quick_deck.sync_sliders_only(&guard.model);
            guard.backend.send(BackendCommand::SetVolumePercent(clamped));
        }
        UiEvent::StepVolume(delta) => {
            let mut guard = rc_coord.borrow_mut();
            let max_v = if guard.model.audio.overamp_enabled {
                150
            } else {
                100
            };
            let next = (i32::from(guard.model.snapshot.audio_volume_percent) + i32::from(delta))
                .clamp(0, max_v) as u16;
            guard.model.snapshot.audio_volume_percent = next;
            let muted = guard.model.snapshot.audio_muted;
            guard.rail.sync_from_model(&guard.model);
            guard.sync_stage_rail_if_changed();
            guard.quick_deck.sync_sliders_only(&guard.model);
            guard.osd.show_payload(&OsdPayload::Volume {
                percent: next,
                muted,
                device_label: None,
            });
            guard.backend.send(BackendCommand::StepVolume(delta));
        }
        UiEvent::ToggleMute => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.audio_muted = !guard.model.snapshot.audio_muted;
            let pct = guard.model.snapshot.audio_volume_percent;
            let muted = guard.model.snapshot.audio_muted;
            guard.rail.sync_from_model(&guard.model);
            guard.sync_stage_rail_if_changed();
            guard.quick_deck.sync_sliders_only(&guard.model);
            guard.osd.show_payload(&OsdPayload::Volume {
                percent: pct,
                muted,
                device_label: None,
            });
            guard.backend.send(BackendCommand::ToggleMute);
        }
        UiEvent::ToggleMicMute => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.mic_muted = !guard.model.snapshot.mic_muted;
            let muted = guard.model.snapshot.mic_muted;
            guard.sync_stage_rail_if_changed();
            guard.osd.show_payload(&OsdPayload::MicMute { muted });
            guard.backend.send(BackendCommand::ToggleMicMute);
        }
        UiEvent::SetOveramp(enabled) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.audio.overamp_enabled = enabled;
            guard.model.user_state.appearance.audio_overamp = enabled;
            if !enabled && guard.model.snapshot.audio_volume_percent > 100 {
                guard.model.snapshot.audio_volume_percent = 100;
            }
            if !guard.model.ephemeral {
                let app_path = niridesk_sys::AppearanceConfigFile::default_path();
                let mut app_cfg = niridesk_sys::AppearanceConfigFile::load_from(&app_path);
                app_cfg.audio_overamp = enabled;
                let _ = app_cfg.save_to(&app_path);
            }
            guard.quick_deck.sync_sliders_only(&guard.model);
            guard.backend.send(BackendCommand::SetOveramp(enabled));
        }
        UiEvent::SelectSink(name) => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::SelectSink(name));
        }
        UiEvent::SetSinkInputVolume {
            stream_index,
            percent,
        } => {
            let mut guard = rc_coord.borrow_mut();
            let max_v = if guard.model.audio.overamp_enabled {
                150
            } else {
                100
            };
            let clamped = percent.min(max_v);
            if let Some(s) = guard
                .model
                .audio
                .sink_inputs
                .iter_mut()
                .find(|s| s.index == stream_index)
            {
                s.volume_percent = clamped;
            }
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_sliders_only(&guard.model);
            }
            guard.backend.send(BackendCommand::SetSinkInputVolume {
                stream_index,
                percent: clamped,
            });
        }
        UiEvent::SetSinkInputMute {
            stream_index,
            muted,
        } => {
            let mut guard = rc_coord.borrow_mut();
            if let Some(s) = guard
                .model
                .audio
                .sink_inputs
                .iter_mut()
                .find(|s| s.index == stream_index)
            {
                s.muted = muted;
            }
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_sliders_only(&guard.model);
            }
            guard.backend.send(BackendCommand::SetSinkInputMute {
                stream_index,
                muted,
            });
        }
        UiEvent::MoveSinkInput {
            stream_index,
            sink_name,
        } => {
            rc_coord.borrow().backend.send(BackendCommand::MoveSinkInput {
                stream_index,
                sink_name,
            });
        }
        UiEvent::RefreshMprisPlayers => {
            let guard = rc_coord.borrow();
            if !guard.model.ephemeral {
                guard.backend.send(BackendCommand::RefreshMprisPlayers);
            }
        }
        UiEvent::SelectMprisPlayer(bus_name) => {
            let guard = rc_coord.borrow();
            if !guard.model.ephemeral {
                guard
                    .backend
                    .send(BackendCommand::SelectMprisPlayer(bus_name));
            }
        }
        UiEvent::MprisSeek {
            bus_name,
            position_us,
        } => {
            let guard = rc_coord.borrow();
            if !guard.model.ephemeral {
                guard.backend.send(BackendCommand::MprisSeek {
                    bus_name,
                    position_us,
                });
            }
        }
        UiEvent::MprisSeekRelative {
            bus_name,
            offset_us,
        } => {
            let guard = rc_coord.borrow();
            if !guard.model.ephemeral {
                guard.backend.send(BackendCommand::MprisSeekRelative {
                    bus_name,
                    offset_us,
                });
            }
        }
        UiEvent::MprisPlayerControl { bus_name, command } => {
            let guard = rc_coord.borrow();
            if !guard.model.ephemeral {
                guard
                    .backend
                    .send(BackendCommand::MprisPlayerControl { bus_name, command });
            }
        }
        UiEvent::DynamicIslandRailClick => {
            let outcome = {
                let guard = rc_coord.borrow();
                let elapsed_ms = guard
                    .island_opened_at
                    .map_or(u64::MAX, |t| t.elapsed().as_millis() as u64);
                resolve_rail_pill_click(
                    guard.is_dynamic_island_open(),
                    guard.island_open_trigger,
                    elapsed_ms,
                )
            };
            match outcome {
                IslandPillClickOutcome::OpenPinned => {
                    {
                        let mut guard = rc_coord.borrow_mut();
                        guard.cancel_island_hover_timers();
                        guard.island_open_trigger = Some(IslandOpenTrigger::PinnedClick);
                    }
                    let _ = ShellCoordinator::set_surface_visibility(
                        rc_coord,
                        &ShellSurface::DynamicIsland,
                        SurfaceAction::Open,
                        false,
                    );
                }
                IslandPillClickOutcome::PromoteHoverToPinned => {
                    {
                        let mut guard = rc_coord.borrow_mut();
                        guard.cancel_island_hover_timers();
                        guard.island_open_trigger = Some(IslandOpenTrigger::PinnedClick);
                        let win = guard.dynamic_island.window.clone();
                        guard.present_layer_surface(
                            "niridesk-island",
                            &win,
                            KeyboardMode::Exclusive,
                        );
                        guard.dynamic_island.grab_initial_focus();
                    }
                    ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
                }
                IslandPillClickOutcome::Close => {
                    let _ = ShellCoordinator::set_surface_visibility(
                        rc_coord,
                        &ShellSurface::DynamicIsland,
                        SurfaceAction::Close,
                        false,
                    );
                }
            }
        }
        UiEvent::DynamicIslandRailHover(entered) => {
            let mut guard = rc_coord.borrow_mut();
            guard.island_rail_hovered = entered;
            if entered {
                if let Some(src) = guard.island_hover_close_timer.take() {
                    src.remove();
                }
                let can_hover_open = !guard.is_dynamic_island_open()
                    && guard.open_interactive.is_empty()
                    && guard.model.mpris.is_some()
                    && guard.island_hover_open_timer.is_none();
                if can_hover_open {
                    let weak = Rc::downgrade(rc_coord);
                    let src = glib::timeout_add_local_once(Duration::from_millis(180), move || {
                        let Some(strong) = weak.upgrade() else {
                            return;
                        };
                        let should_open = {
                            let mut g = strong.borrow_mut();
                            g.island_hover_open_timer = None;
                            let ok = g.island_rail_hovered
                                && !g.is_dynamic_island_open()
                                && g.open_interactive.is_empty()
                                && g.model.mpris.is_some();
                            if ok {
                                g.island_open_trigger = Some(IslandOpenTrigger::Hover);
                            }
                            ok
                        };
                        if should_open {
                            let _ = ShellCoordinator::set_surface_visibility(
                                &strong,
                                &ShellSurface::DynamicIsland,
                                SurfaceAction::Open,
                                false,
                            );
                        }
                    });
                    guard.island_hover_open_timer = Some(src);
                }
            } else {
                if let Some(src) = guard.island_hover_open_timer.take() {
                    src.remove();
                }
                let should_schedule_close = guard.is_dynamic_island_open()
                    && guard.island_open_trigger == Some(IslandOpenTrigger::Hover)
                    && !guard.dynamic_island.is_pointer_inside()
                    && !guard.dynamic_island.is_scrubbing()
                    && guard.island_hover_close_timer.is_none();
                if should_schedule_close {
                    let weak = Rc::downgrade(rc_coord);
                    let src = glib::timeout_add_local_once(Duration::from_millis(320), move || {
                        let Some(strong) = weak.upgrade() else {
                            return;
                        };
                        let still_close = {
                            let mut g = strong.borrow_mut();
                            g.island_hover_close_timer = None;
                            g.is_dynamic_island_open()
                                && g.island_open_trigger == Some(IslandOpenTrigger::Hover)
                                && !g.island_rail_hovered
                                && !g.dynamic_island.is_pointer_inside()
                                && !g.dynamic_island.is_scrubbing()
                        };
                        if still_close {
                            let _ = ShellCoordinator::set_surface_visibility(
                                &strong,
                                &ShellSurface::DynamicIsland,
                                SurfaceAction::Close,
                                false,
                            );
                        }
                    });
                    guard.island_hover_close_timer = Some(src);
                }
            }
        }
        UiEvent::DynamicIslandSurfaceHover(entered) => {
            let mut guard = rc_coord.borrow_mut();
            if entered {
                if let Some(src) = guard.island_hover_close_timer.take() {
                    src.remove();
                }
            } else {
                let should_schedule_close = guard.is_dynamic_island_open()
                    && guard.island_open_trigger == Some(IslandOpenTrigger::Hover)
                    && !guard.island_rail_hovered
                    && !guard.dynamic_island.is_pointer_inside()
                    && !guard.dynamic_island.is_scrubbing()
                    && guard.island_hover_close_timer.is_none();
                if should_schedule_close {
                    let weak = Rc::downgrade(rc_coord);
                    let src = glib::timeout_add_local_once(Duration::from_millis(280), move || {
                        let Some(strong) = weak.upgrade() else {
                            return;
                        };
                        let still_close = {
                            let mut g = strong.borrow_mut();
                            g.island_hover_close_timer = None;
                            g.is_dynamic_island_open()
                                && g.island_open_trigger == Some(IslandOpenTrigger::Hover)
                                && !g.island_rail_hovered
                                && !g.dynamic_island.is_pointer_inside()
                                && !g.dynamic_island.is_scrubbing()
                        };
                        if still_close {
                            let _ = ShellCoordinator::set_surface_visibility(
                                &strong,
                                &ShellSurface::DynamicIsland,
                                SurfaceAction::Close,
                                false,
                            );
                        }
                    });
                    guard.island_hover_close_timer = Some(src);
                }
            }
        }
        UiEvent::DynamicIslandPromotePin => {
            let promoted = {
                let mut guard = rc_coord.borrow_mut();
                guard.cancel_island_hover_timers();
                if guard.is_dynamic_island_open()
                    && guard.island_open_trigger == Some(IslandOpenTrigger::Hover)
                {
                    guard.island_open_trigger = Some(IslandOpenTrigger::PinnedClick);
                    let win = guard.dynamic_island.window.clone();
                    guard.present_layer_surface("niridesk-island", &win, KeyboardMode::Exclusive);
                    true
                } else {
                    false
                }
            };
            if promoted {
                ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
            }
        }
        UiEvent::SetBrightnessPercent(pct) => {
            let mut guard = rc_coord.borrow_mut();
            let clamped = guard.backend.brightness.set_percent(pct);
            guard.model.snapshot.brightness_percent = clamped;
            guard.sync_stage_rail_if_changed();
            guard.quick_deck.sync_sliders_only(&guard.model);
        }
        UiEvent::StepBrightness(delta) => {
            let mut guard = rc_coord.borrow_mut();
            let next = guard.backend.brightness.step(delta);
            guard.model.snapshot.brightness_percent = next;
            guard.sync_stage_rail_if_changed();
            let out_name = guard.backend.brightness.output_name().map(str::to_string);
            guard.quick_deck.sync_sliders_only(&guard.model);
            guard.osd.show_payload(&OsdPayload::Brightness {
                percent: next,
                output_name: out_name,
            });
        }
        UiEvent::BrightnessUpdated(pct) => {
            let mut guard = rc_coord.borrow_mut();
            let clamped = pct.min(100);
            guard.model.snapshot.brightness_percent = clamped;
            guard.sync_stage_rail_if_changed();
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_sliders_only(&guard.model);
            }
        }
        UiEvent::ToggleNightLight => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.night_light_enabled = !guard.model.night_light_enabled;
            let en = guard.model.night_light_enabled;
            let kelvin = guard.model.night_light_kelvin;
            let loc = guard.model.locale();
            guard.model.user_state.night_light.enabled = en;
            guard.model.user_state.night_light.kelvin = kelvin.clamp(2500, 6500) as u16;
            if !guard.model.ephemeral {
                persist_night_light_json(&guard.model.user_state.night_light);
            }
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_from_model(&guard.model);
            } else {
                guard.quick_deck_dirty = true;
            }
            guard
                .backend
                .send(BackendCommand::SetNightLight { enabled: en, kelvin });
            let label = match (en, loc) {
                (true, UiLocale::ZhCn) => format!("{kelvin}K 护眼夜览已开启"),
                (false, UiLocale::ZhCn) => "护眼夜览已关闭".to_string(),
                (true, UiLocale::EnUs) => format!("{kelvin}K Night Light Enabled"),
                (false, UiLocale::EnUs) => "Night Light Disabled".to_string(),
            };
            guard.osd.show_payload(&OsdPayload::Custom {
                icon: "weather-clear-night-symbolic".to_string(),
                label,
                progress: None,
            });
        }
        UiEvent::SetNightLight { enabled, kelvin } => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.night_light_enabled = enabled;
            if let Some(k) = kelvin {
                guard.model.night_light_kelvin = k.clamp(2500, 6500);
            }
            let eff_kelvin = guard.model.night_light_kelvin;
            guard.model.user_state.night_light.enabled = enabled;
            guard.model.user_state.night_light.kelvin = eff_kelvin as u16;
            if !guard.model.ephemeral {
                persist_night_light_json(&guard.model.user_state.night_light);
            }
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_from_model(&guard.model);
            } else {
                guard.quick_deck_dirty = true;
            }
            guard.backend.send(BackendCommand::SetNightLight {
                enabled,
                kelvin: eff_kelvin,
            });
        }
        UiEvent::ShowOsd(payload) => {
            rc_coord.borrow_mut().osd.show_payload(&payload);
        }
        UiEvent::WifiConnectNeedsAuth(ssid) => {
            let guard = rc_coord.borrow();
            let loc = guard.model.locale();
            let label = match loc {
                UiLocale::ZhCn => format!("连接 {ssid} 需要密码，请在 Studio 网络页输入"),
                UiLocale::EnUs => format!("{ssid} requires a password — open Studio Network"),
            };
            guard.osd.show_payload(&OsdPayload::Custom {
                icon: "network-wireless-encrypted-symbolic".to_string(),
                label,
                progress: None,
            });
        }
        UiEvent::ToggleWifiRadio => {
            let mut guard = rc_coord.borrow_mut();
            let cur = guard
                .model
                .network_status
                .as_ref()
                .is_none_or(|s| s.wifi_enabled);
            let next = !cur;
            if let Some(ref mut st) = guard.model.network_status {
                st.wifi_enabled = next;
            }
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_from_model(&guard.model);
            } else {
                guard.quick_deck_dirty = true;
            }
            guard.backend.send(BackendCommand::SetWifiEnabled(next));
        }
        UiEvent::RefreshWifiScan => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.wifi_scanning = true;
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_from_model(&guard.model);
            } else {
                guard.quick_deck_dirty = true;
            }
            guard.backend.send(BackendCommand::RequestWifiScan);
        }
        UiEvent::ConnectWifiSsid(ssid) => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::ConnectWifi { ssid });
        }
        UiEvent::DisconnectWifi => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::DisconnectWifi);
        }
        UiEvent::ToggleBluetoothPower => {
            let mut guard = rc_coord.borrow_mut();
            let cur = guard
                .model
                .bluetooth
                .adapter
                .as_ref()
                .is_some_and(|a| a.powered);
            let next = !cur;
            if let Some(ref mut ad) = guard.model.bluetooth.adapter {
                ad.powered = next;
            }
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_from_model(&guard.model);
            } else {
                guard.quick_deck_dirty = true;
            }
            guard
                .backend
                .send(BackendCommand::SetBluetoothPowered(next));
        }
        UiEvent::RefreshBluetooth => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::RefreshBluetooth);
        }
        UiEvent::ToggleBluetoothDevice {
            object_path,
            connect,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::SetBluetoothDeviceConnected {
                    object_path,
                    connect,
                });
        }
        UiEvent::RefreshWirelessBatteries => {
            rc_coord
                .borrow_mut()
                .maybe_refresh_wireless_batteries(Duration::from_millis(150));
        }
        UiEvent::CyclePerfMode => {
            let mut guard = rc_coord.borrow_mut();
            let next = guard.model.snapshot.perf_mode.next();
            apply_perf_state_change(&mut guard, Some(next), None);
        }
        UiEvent::SetPerfMode(mode) => {
            let mut guard = rc_coord.borrow_mut();
            apply_perf_state_change(&mut guard, Some(mode), None);
        }
        UiEvent::SetPerfModeAndAuto { mode, auto_enabled } => {
            let mut guard = rc_coord.borrow_mut();
            apply_perf_state_change(&mut guard, Some(mode), auto_enabled);
        }
        UiEvent::TogglePerfAuto => {
            let mut guard = rc_coord.borrow_mut();
            let next_auto = !guard.model.snapshot.perf_auto;
            apply_perf_state_change(&mut guard, None, Some(next_auto));
        }
        UiEvent::SetPerfAuto(enabled) => {
            let mut guard = rc_coord.borrow_mut();
            apply_perf_state_change(&mut guard, None, Some(enabled));
        }
        UiEvent::ApplyDesktopMode(action) => {
            // `handle_ui_event` holds no `RefCell` borrow on `rc_coord` here, so forwarding
            // directly into `handle_ipc_request` reuses the single source of truth for Desktop
            // Mode transitions, undo snapshot handling, and OSD feedback without double-borrow risk.
            let _ = super::ipc_dispatch::handle_ipc_request(
                rc_coord,
                niridesk_ipc::DaemonRequest::DesktopMode { action },
            );
        }
        UiEvent::ToggleDnd => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.dnd_enabled = !guard.model.snapshot.dnd_enabled;
            let dnd = guard.model.snapshot.dnd_enabled;
            if dnd {
                guard.toast.clear_all();
            }
            guard.rail.sync_notification_badge_only(&guard.model);
            guard.sync_stage_rail_if_changed();
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_from_model(&guard.model);
            } else {
                guard.quick_deck_dirty = true;
            }
            if guard.is_surface_key_open("niridesk-notifications") {
                guard.notif_drawer.sync_header_only(&guard.model);
            } else {
                guard.notif_drawer_dirty = true;
            }
            if !super::ipc_dispatch::is_sub_osd_suppressed() {
                guard.osd.show_payload(&OsdPayload::DoNotDisturb { enabled: dnd });
            }
        }
        UiEvent::ToggleIdleInhibit => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.idle_inhibited = !guard.model.snapshot.idle_inhibited;
            let inh = guard.model.snapshot.idle_inhibited;
            guard.rail.sync_from_model(&guard.model);
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_from_model(&guard.model);
            } else {
                guard.quick_deck_dirty = true;
            }
            if !super::ipc_dispatch::is_sub_osd_suppressed() {
                guard.osd.show_payload(&OsdPayload::IdleInhibit { active: inh });
            }
            let _ = guard
                .event_tx
                .send(DaemonEvent::IdleInhibitChanged { inhibited: inh });
            guard.backend.send(BackendCommand::SetIdleInhibited(inh));
            guard.sync_stage_rail_if_changed();
        }
        UiEvent::CycleArchetypeTheme => {
            {
                let mut guard = rc_coord.borrow_mut();
                let next_id = next_archetype_preset_id(guard.model.theme.corner_profile);
                let _ = guard.apply_theme_live(Some(next_id), None);
            }
            schedule_deferred_theme_housekeeping(rc_coord);
        }
        UiEvent::ToggleDarkLight => {
            {
                let mut guard = rc_coord.borrow_mut();
                let next_dark = !guard.model.snapshot.dark_mode;
                let _ = guard.apply_theme_live(None, Some(next_dark));
            }
            schedule_deferred_theme_housekeeping(rc_coord);
        }
        UiEvent::ReloadTheme { preset, dark } => {
            {
                let mut guard = rc_coord.borrow_mut();
                let _ = guard.apply_theme_live(preset.as_deref(), dark);
            }
            schedule_deferred_theme_housekeeping(rc_coord);
        }

        // Wallpaper subsystem pipeline
        ev @ (UiEvent::CycleWallpaper
        | UiEvent::SetWallpaper(_)
        | UiEvent::WallpaperReloadDisplay
        | UiEvent::WallpaperDisplayUpdated(_)
        | UiEvent::WallpaperBackdropUpdated { .. }
        | UiEvent::WallpaperColorFieldReady { .. }) => {
            handle_wallpaper_ui_event(rc_coord, ev);
        }

        // Media, hardware screen recording & OCR / ColorPick capture pipeline
        ev @ (UiEvent::MediaControl(_)
        | UiEvent::ToggleScreenRecord
        | UiEvent::TriggerOcrCapture
        | UiEvent::TriggerColorPick
        | UiEvent::ScreenRecordingChanged { .. }
        | UiEvent::OcrCaptureFinished(_)
        | UiEvent::ColorPickFinished(_)) => {
            handle_media_or_capture_event(rc_coord, ev);
        }

        // Desktop application launcher & SQLite clipboard pipeline
        ev @ (UiEvent::LaunchDesktopApp { .. }
        | UiEvent::ActivateClipboardRow { .. }
        | UiEvent::LoadClipboardPreview(_)
        | UiEvent::TogglePinClipboard { .. }
        | UiEvent::DeleteClipboardRow(_)
        | UiEvent::ClearClipboardHistory
        | UiEvent::CopyTextAndClose { .. }
        | UiEvent::CopyPlainText { .. }) => {
            handle_app_or_clipboard_event(rc_coord, ev);
        }

        // Notifications & D-Bus ingestion pipeline
        ev @ (UiEvent::DismissNotification { .. }
        | UiEvent::InvokeNotificationAction { .. }
        | UiEvent::MarkNotificationRead(_)
        | UiEvent::MarkAllNotificationsRead
        | UiEvent::ClearAllNotifications
        | UiEvent::DbusNotificationArrived { .. }
        | UiEvent::DbusNotificationCloseRequested(_)) => {
            handle_notification_ui_event(rc_coord, ev);
        }

        // SQLite Calendar Reminders CRUD
        UiEvent::AddCalendarReminder {
            date_ymd,
            time_hhmm,
            title,
        } => {
            let guard = rc_coord.borrow_mut();
            let now_ms = crate::state::now_epoch_ms();
            if guard
                .model
                .store
                .add_calendar_reminder(&date_ymd, time_hhmm.as_deref(), &title, now_ms)
                .is_ok()
            {
                guard.notif_drawer.sync_calendar_only(&guard.model);
            }
        }
        UiEvent::ToggleCalendarReminder(id) => {
            let guard = rc_coord.borrow_mut();
            if guard.model.store.toggle_calendar_reminder_done(id).is_ok() {
                guard.notif_drawer.sync_calendar_only(&guard.model);
            }
        }
        UiEvent::DeleteCalendarReminder(id) => {
            let guard = rc_coord.borrow_mut();
            if guard.model.store.delete_calendar_reminder(id).is_ok() {
                guard.notif_drawer.sync_calendar_only(&guard.model);
            }
        }
        UiEvent::RefreshCalendarReminders => {
            let guard = rc_coord.borrow();
            guard.notif_drawer.sync_calendar_only(&guard.model);
        }

        // Zero-focus click-through hover tooltip pill for `niridesk-stage --role full`
        UiEvent::StageRailHoverChanged {
            target,
            anchor_x,
            anchor_y,
        } => {
            let guard = rc_coord.borrow();
            let suppress = !guard.open_interactive.is_empty();
            guard.rail_tooltip.handle_hover(
                &guard.model,
                target.as_deref(),
                anchor_x,
                anchor_y,
                suppress,
            );
        }

        // Native SNI System Tray & DBusMenu forwarding
        UiEvent::TrayActivate {
            registered_id,
            x,
            y,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::TrayActivate {
                    registered_id,
                    x,
                    y,
                });
        }
        UiEvent::TraySecondaryActivate {
            registered_id,
            x,
            y,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::TraySecondaryActivate {
                    registered_id,
                    x,
                    y,
                });
        }
        UiEvent::TrayContextMenu {
            registered_id,
            x,
            y,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::TrayContextMenu {
                    registered_id,
                    x,
                    y,
                });
        }
        UiEvent::TrayScroll {
            registered_id,
            delta,
            orientation,
        } => {
            rc_coord.borrow().backend.send(BackendCommand::TrayScroll {
                registered_id,
                delta,
                orientation,
            });
        }
        UiEvent::TrayFetchMenu {
            registered_id,
            menu_path,
            x,
            y,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::TrayFetchMenu {
                    registered_id,
                    menu_path,
                    x,
                    y,
                });
        }
        UiEvent::TrayMenuClick {
            registered_id,
            menu_path,
            item_id,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::TrayMenuClick {
                    registered_id,
                    menu_path,
                    item_id,
                });
        }
        UiEvent::TrayItemsUpdated(items) => {
            {
                let mut guard = rc_coord.borrow_mut();
                guard.model.snapshot.tray_item_count =
                    u32::try_from(items.len()).unwrap_or(u32::MAX);
                guard.model.tray_items = items;
                guard.rail_tray_dirty = true;
                guard.stage_rail_dirty = true;
            }
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::TrayMenuFetched {
            registered_id,
            menu_path,
            root,
        } => {
            let sibling_unmaps = {
                let mut guard = rc_coord.borrow_mut();
                guard.rail_tooltip.hide_immediately();
                let unmaps = if !guard.open_interactive.is_empty() {
                    let u = guard.close_sibling_overlays("niridesk-tray-menu");
                    guard.sync_snapshot_surfaces();
                    guard.sync_compositor_blur_all();
                    u
                } else {
                    Vec::new()
                };
                guard.rail.present_tray_menu(
                    &registered_id,
                    &menu_path,
                    &root,
                    guard.model.locale(),
                    guard.last_stage_tray_anchor,
                );
                unmaps
            };
            for (key, seq, win) in sibling_unmaps {
                ShellCoordinator::schedule_deferred_unmap(rc_coord, key, seq, win);
            }
        }

        // Native AI Assistant Drawer pipeline
        ev @ (UiEvent::AiNewConversation
        | UiEvent::AiSelectConversation(_)
        | UiEvent::AiDeleteConversation(_)
        | UiEvent::AiCancelStream
        | UiEvent::AiSaveWorkspaceConfig(_)
        | UiEvent::AiSubmitPrompt { .. }
        | UiEvent::AiStreamStarted { .. }
        | UiEvent::AiStreamChunk { .. }
        | UiEvent::AiStartStream { .. }) => {
            handle_ai_ui_event(rc_coord, ev);
        }

        UiEvent::StudioProcessExited { pid: _ } => {
            let mut guard = rc_coord.borrow_mut();
            let still_on_niri = guard.model.niri.connected
                && guard
                    .model
                    .niri
                    .windows
                    .values()
                    .any(|w| {
                        w.app_id
                            .as_deref()
                            .is_some_and(|id| id.eq_ignore_ascii_case(STUDIO_APP_ID))
                    });
            if !still_on_niri {
                let was_open = guard.open_interactive.remove("niridesk-studio");
                guard.studio_logical_open = false;
                guard.studio_seen_on_niri = false;
                guard.sync_snapshot_surfaces();
                if was_open {
                    let _ = guard.event_tx.send(DaemonEvent::SurfaceVisibilityChanged {
                        surface: "niridesk-studio".to_string(),
                        visible: false,
                    });
                }
            }
        }
        UiEvent::ExecutePowerAction(kind) => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::ExecutePower(kind));
        }
        UiEvent::SubmitPolkitAuth {
            username,
            cookie,
            password,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::AuthenticatePolkit {
                    username,
                    cookie,
                    password,
                });
        }
        UiEvent::CancelPolkitPrompt { cookie } => {
            let (seq, win) = {
                let mut guard = rc_coord.borrow_mut();
                let active_cookie = guard.polkit.active_cookie();
                let cancel_cookie = if !cookie.is_empty() {
                    cookie
                } else {
                    active_cookie.unwrap_or_default()
                };
                if !cancel_cookie.is_empty() {
                    guard
                        .backend
                        .send(BackendCommand::CancelPolkit { cookie: cancel_cookie });
                }
                retire_polkit_locked(&mut guard)
            };
            ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
            ShellCoordinator::schedule_deferred_unmap(rc_coord, "niridesk-polkit", seq, win);
        }
        UiEvent::NiriUpdated(niri_live) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.active_workspace_id = niri_live.focused_workspace().map(|w| w.id);
            guard.model.snapshot.running_window_count =
                u32::try_from(niri_live.windows.len()).unwrap_or(u32::MAX);
            if let Some(win) = niri_live.focused_window() {
                guard.model.snapshot.focused_app_id = win.app_id.clone();
                guard.model.snapshot.focused_title = win.title.clone();
                let is_shell_overlay = win
                    .app_id
                    .as_deref()
                    .is_some_and(|id| id.to_ascii_lowercase().starts_with("niridesk-"));
                if !is_shell_overlay {
                    guard.model.last_focused_window_id = Some(win.id);
                }
            } else {
                guard.model.snapshot.focused_app_id = None;
                guard.model.snapshot.focused_title = None;
            }

            if !guard.model.ephemeral {
                let has_studio = niri_live
                    .windows
                    .values()
                    .any(|w| {
                        w.app_id
                            .as_deref()
                            .is_some_and(|id| id.eq_ignore_ascii_case(STUDIO_APP_ID))
                    });
                if has_studio {
                    guard.studio_seen_on_niri = true;
                    guard.studio_logical_open = true;
                    guard.open_interactive.insert("niridesk-studio".to_string());
                } else if guard.studio_seen_on_niri {
                    guard.studio_seen_on_niri = false;
                    guard.studio_logical_open = false;
                    guard.open_interactive.remove("niridesk-studio");
                }
            }

            guard.model.niri = niri_live;
            sync_niri_cast_snapshot(&mut guard.model);
            guard.model.omni_data_gen = guard.model.omni_data_gen.wrapping_add(1);
            guard.sync_snapshot_surfaces();
            guard.rail.sync_from_model(&guard.model);
            guard.rail.sync_cast_menu_if_open(&guard.model);
            guard.stage_rail_dirty = true;
            if guard.is_omniray_open() && guard.omniray.current_mode() == OmniMode::Windows {
                guard.omniray.refresh_results(&guard.model);
            }
            drop(guard);
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::AudioUpdated(audio_snap) => {
            {
                let mut guard = rc_coord.borrow_mut();
                if let Some(sink) = audio_snap.active_sink() {
                    guard.model.snapshot.audio_volume_percent = sink.volume_percent;
                    guard.model.snapshot.audio_muted = sink.muted;
                }
                if let Some(src) = audio_snap.active_source() {
                    guard.model.snapshot.mic_muted = src.muted;
                }
                guard.model.audio = audio_snap;
                guard.rail.sync_from_model(&guard.model);
                guard.stage_rail_dirty = true;
                if guard.is_quick_deck_open() {
                    guard.quick_deck.sync_from_model(&guard.model);
                } else {
                    guard.quick_deck_dirty = true;
                }
            }
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::NetworkUpdated {
            status,
            access_points,
        } => {
            {
                let mut guard = rc_coord.borrow_mut();
                guard.model.network_status = status;
                guard.model.wifi_aps = access_points;
                guard.model.wifi_scanning = false;
                guard.rail.sync_from_model(&guard.model);
                guard.stage_rail_dirty = true;
                if guard.is_quick_deck_open() {
                    guard.quick_deck.sync_from_model(&guard.model);
                } else {
                    guard.quick_deck_dirty = true;
                }
            }
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::BluetoothUpdated(bt_snap) => {
            {
                let mut guard = rc_coord.borrow_mut();
                guard.model.bluetooth = bt_snap;
                guard.rail.sync_from_model(&guard.model);
                guard.stage_rail_dirty = true;
                if guard.is_quick_deck_open() {
                    guard.quick_deck.sync_from_model(&guard.model);
                } else {
                    guard.quick_deck_dirty = true;
                }
                if !guard.model.ephemeral {
                    guard.last_wireless_refresh = Some(Instant::now());
                    guard.backend.send(BackendCommand::RefreshWirelessBatteries);
                }
            }
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::WirelessBatteriesUpdated(wb_snap) => {
            {
                let mut guard = rc_coord.borrow_mut();
                guard.model.wireless_batteries = wb_snap;
                guard.rail.sync_from_model(&guard.model);
                guard.stage_rail_dirty = true;
                if guard.is_quick_deck_open() {
                    guard.quick_deck.sync_from_model(&guard.model);
                } else {
                    guard.quick_deck_dirty = true;
                }
            }
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::MprisUpdated(track_opt) => {
            let need_prog_timer = {
                let mut guard = rc_coord.borrow_mut();
                guard.model.mpris_synced_at = track_opt.as_ref().map(|_| Instant::now());
                guard.model.mpris = track_opt;
                guard.rail.sync_from_model(&guard.model);
                guard.stage_rail_dirty = true;
                if guard.is_quick_deck_open() {
                    guard.quick_deck.sync_from_model(&guard.model);
                } else {
                    guard.quick_deck_dirty = true;
                }
                if guard.is_dynamic_island_open() {
                    guard.dynamic_island.sync_from_model(&guard.model);
                } else {
                    guard.dynamic_island_dirty = true;
                }
                !guard.model.ephemeral
                    && guard.is_rail_open()
                    && guard.model.mpris.as_ref().is_some_and(|t| {
                        t.status == niridesk_sys::MprisPlaybackStatus::Playing
                            && t.length_us.is_some_and(|l| l > 0)
                    })
            };
            ShellCoordinator::sync_island_rail_progress_timer(rc_coord, need_prog_timer);
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::MprisPlayersUpdated(tracks) => {
            let guard = rc_coord.borrow();
            guard
                .quick_deck
                .update_mpris_players(tracks.clone(), &guard.model);
            guard
                .dynamic_island
                .update_mpris_players(tracks, &guard.model);
        }
        UiEvent::HardwareSampled(tele) => {
            {
                let mut guard = rc_coord.borrow_mut();
                guard.model.telemetry = Some(tele);
                guard.rail.sync_telemetry(&guard.model);
                guard.stage_rail_dirty = true;
                if guard.is_quick_deck_open() {
                    guard.quick_deck.sync_from_model(&guard.model);
                } else {
                    guard.quick_deck_dirty = true;
                }
            }
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::WaylandClipboardCaptured { mime_type, bytes } => {
            rc_coord
                .borrow_mut()
                .ingest_clipboard_bytes(mime_type, bytes);
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::PolkitPromptRequested(prompt) => {
            {
                let mut guard = rc_coord.borrow_mut();
                if let Some(prev_cookie) = guard.polkit.active_cookie()
                    && prev_cookie != prompt.cookie
                {
                    guard
                        .backend
                        .send(BackendCommand::CancelPolkit { cookie: prev_cookie });
                }
                let win = guard.polkit.window.clone();
                if guard.polkit_locale_dirty {
                    let loc = guard.model.locale();
                    guard.polkit.set_locale(loc);
                    guard.polkit_locale_dirty = false;
                }
                guard.polkit.populate_prompt(prompt);
                guard.open_interactive.insert("niridesk-polkit".to_string());
                guard.present_layer_surface("niridesk-polkit", &win, KeyboardMode::Exclusive);
                guard.polkit.grab_initial_focus();
                guard.sync_snapshot_surfaces();
                guard.sync_compositor_blur_all();
            }
            ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
        }
        UiEvent::PolkitPromptCancelled(cookie) => {
            let pending = {
                let mut guard = rc_coord.borrow_mut();
                if guard.polkit.matches_cookie(&cookie) {
                    Some(retire_polkit_locked(&mut guard))
                } else {
                    None
                }
            };
            if let Some((seq, win)) = pending {
                ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
                ShellCoordinator::schedule_deferred_unmap(rc_coord, "niridesk-polkit", seq, win);
            }
        }
        UiEvent::PolkitAuthFinished {
            cookie,
            authorized,
            error_message,
        } => {
            let pending = {
                let mut guard = rc_coord.borrow_mut();
                let should_close =
                    guard
                        .polkit
                        .handle_auth_finished(&cookie, authorized, error_message.as_deref());
                if should_close {
                    Some(retire_polkit_locked(&mut guard))
                } else {
                    None
                }
            };
            if let Some((seq, win)) = pending {
                ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
                ShellCoordinator::schedule_deferred_unmap(rc_coord, "niridesk-polkit", seq, win);
            }
        }
        UiEvent::PasskeyPromptRequested(req) => {
            super::passkey_events::handle_passkey_prompt_requested(rc_coord, req);
        }
        UiEvent::PasskeyPromptCancelled(request_id) => {
            super::passkey_events::handle_passkey_prompt_cancelled(rc_coord, request_id);
        }
        UiEvent::SubmitPasskeyAuth { request_id, secret } => {
            super::passkey_events::handle_submit_passkey_auth(rc_coord, request_id, secret);
        }
        UiEvent::CancelPasskeyPrompt { request_id } => {
            super::passkey_events::handle_cancel_passkey_prompt(rc_coord, request_id);
        }
        UiEvent::PasskeyAuthFinished {
            request_id,
            authorized,
            error_message,
        } => {
            super::passkey_events::handle_passkey_auth_finished(
                rc_coord,
                request_id,
                authorized,
                error_message,
            );
        }
        UiEvent::PerfOutcomeApplied {
            mode,
            recommended_dnd,
        } => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.perf_mode = mode;
            if let Some(dnd) = recommended_dnd {
                guard.model.snapshot.dnd_enabled = dnd;
                if dnd {
                    guard.toast.clear_all();
                }
                if guard.is_surface_key_open("niridesk-notifications") {
                    guard.notif_drawer.sync_header_only(&guard.model);
                } else {
                    guard.notif_drawer_dirty = true;
                }
            }
            guard.rail.sync_from_model(&guard.model);
            guard.sync_stage_rail_if_changed();
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_from_model(&guard.model);
            } else {
                guard.quick_deck_dirty = true;
            }
        }
        UiEvent::DesktopAppsUpdated(apps) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.desktop_apps = apps;
            guard.model.desktop_apps_gen = guard.model.desktop_apps_gen.wrapping_add(1);
            guard.model.omni_data_gen = guard.model.omni_data_gen.wrapping_add(1);
            guard
                .omniray
                .sync_desktop_apps_icons(&guard.model.desktop_apps);
            if guard.is_omniray_open()
                && matches!(guard.omniray.current_mode(), OmniMode::Apps | OmniMode::Windows)
            {
                guard.omniray.refresh_results(&guard.model);
            }
            guard.rail.sync_from_model(&guard.model);
        }
        UiEvent::MonitorsChanged => {
            rc_coord.borrow_mut().handle_monitors_changed();
        }
        UiEvent::StageRailStateChanged { active } => {
            rc_coord.borrow_mut().handle_stage_rail_lifecycle(active);
        }
        UiEvent::StageRailAction(action) => {
            handle_stage_rail_action(rc_coord, action);
        }
        UiEvent::StageNeedTrayIcon {
            item_id,
            icon_hash,
            target_px,
        } => {
            rc_coord
                .borrow_mut()
                .handle_stage_need_tray_icon(&item_id, icon_hash, target_px);
        }
        UiEvent::SetStageUiResidencePolicy(policy) => {
            {
                let mut guard = rc_coord.borrow_mut();
                guard.residence_policy = policy;
                guard.model.user_state.appearance.stage_ui_residence =
                    policy.as_str().to_string();
                if !guard.model.ephemeral {
                    let app_path = niridesk_sys::AppearanceConfigFile::default_path();
                    let mut app_cfg = niridesk_sys::AppearanceConfigFile::load_from(&app_path);
                    app_cfg.stage_ui_residence = policy.as_str().to_string();
                    let _ = app_cfg.save_to(&app_path);
                }
            }
            schedule_or_cancel_eco_idle_trim(rc_coord);
        }
        UiEvent::ReloadNotificationRules => {
            rc_coord.borrow_mut().model.reload_notification_rules();
        }
        UiEvent::ReloadRailLayout => {
            let mut guard = rc_coord.borrow_mut();
            if !guard.model.ephemeral {
                guard.model.rail_layout = niridesk_sys::RailLayoutConfig::load_from(
                    &niridesk_sys::default_rail_layout_path(),
                );
            }
            let cfg_boxed = Box::new(guard.model.rail_layout.clone());
            guard
                .backend
                .send(BackendCommand::ReloadRailLayout(cfg_boxed));
            guard.rail.sync_from_model(&guard.model);
            guard.sync_stage_rail_if_changed();
        }
        UiEvent::RailCapsulesEvaluated(caps) => {
            let mut guard = rc_coord.borrow_mut();
            if guard.model.evaluated_rail_capsules != caps {
                guard.model.evaluated_rail_capsules = caps;
                guard.rail.sync_custom_capsules(&guard.model);
                guard.sync_stage_rail_if_changed();
            }
        }
        UiEvent::NiriConfigReloadFailed(err) => {
            let guard = rc_coord.borrow();
            if !super::ipc_dispatch::is_sub_osd_suppressed() {
                let loc = guard.model.locale();
                let prefix = niridesk_design::tr(
                    loc,
                    "Niri 配置重载失败：",
                    "Niri config reload failed: ",
                );
                guard.osd.show_payload(&OsdPayload::Custom {
                    icon: "dialog-warning-symbolic".to_string(),
                    label: format!("{prefix}{err}"),
                    progress: None,
                });
            }
        }
    }
}

/// Mirror active Niri 26.04 screencast and Overview states onto `ShellStateSnapshot`.
fn sync_niri_cast_snapshot(model: &mut crate::state::ShellModel) {
    let count = model.niri.casts.len();
    let is_dyn = model.niri.has_dynamic_cast();
    model.snapshot.active_cast_count = u32::try_from(count).unwrap_or(u32::MAX);
    model.snapshot.active_cast_dynamic = is_dyn;
    model.snapshot.overview_open = model.niri.overview_open;
    model.snapshot.active_cast_summary = if count == 0 {
        None
    } else if is_dyn {
        Some(match model.locale() {
            UiLocale::ZhCn => format!("动态投屏 {count} 路"),
            UiLocale::EnUs => format!("{count} dynamic cast(s)"),
        })
    } else {
        Some(match model.locale() {
            UiLocale::ZhCn => format!("投屏 {count} 路"),
            UiLocale::EnUs => format!("{count} cast(s)"),
        })
    };
}

#[cfg(test)]
mod tests {
    use gio::prelude::*;
    use niridesk_ipc::DaemonEvent;
    use niridesk_sys::{BrightnessBackend, BrightnessController, StateStore, UserDesktopState};
    use tokio::sync::{broadcast, mpsc};

    use super::*;
    use crate::backend::BackendHandle;
    use crate::state::ShellModel;

    #[test]
    fn apply_desktop_mode_ui_event_routes_through_ipc_without_refcell_panic() {
        crate::run_on_gtk_test_thread(|| {
            if !crate::init_gtk_test_display() {
                return;
            }
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let _enter = rt.enter();

            let app = gtk4::Application::builder()
                .application_id("org.niridesk.Shell.OmniRayApplyDesktopModeTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(None::<&gio::Cancellable>).unwrap();

            let store = StateStore::open_in_memory().unwrap();
            let mut model = ShellModel::new(true, store, UserDesktopState::default());
            model.snapshot.dnd_enabled = false;
            model.snapshot.idle_inhibited = false;
            model.snapshot.rail_visible = true;
            model.snapshot.rail_show_telemetry = true;
            model.night_light_enabled = false;

            let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel::<BackendCommand>();
            let (notif_sig_tx, _notif_sig_rx) = mpsc::unbounded_channel();
            let backend = BackendHandle {
                cmd_tx,
                notif_sig_tx,
                brightness: BrightnessController::spawn_with_backend(
                    BrightnessBackend::Unavailable,
                    Duration::ZERO,
                ),
            };
            let (ui_tx, _ui_rx) = mpsc::unbounded_channel::<UiEvent>();
            let (event_tx, _) = broadcast::channel::<DaemonEvent>(16);

            let coord = ShellCoordinator::build(&app, model, backend, ui_tx, event_tx);
            coord.borrow().wallpaper.window.set_visible(false);

            handle_ui_event(&coord, UiEvent::ApplyDesktopMode("focus".to_string()));
            {
                let g = coord.borrow();
                assert!(g.model.snapshot.dnd_enabled);
                assert!(g.model.night_light_enabled);
                assert_eq!(g.model.snapshot.perf_mode, PerfMode::Balanced);
                assert!(!g.model.snapshot.rail_show_telemetry);
            }

            handle_ui_event(&coord, UiEvent::ApplyDesktopMode("gaming".to_string()));
            {
                let g = coord.borrow();
                assert!(g.model.snapshot.dnd_enabled);
                assert!(!g.model.night_light_enabled);
                assert!(g.model.snapshot.idle_inhibited);
                assert_eq!(g.model.snapshot.perf_mode, PerfMode::Gaming);
                assert!(!g.model.snapshot.rail_visible);
            }

            handle_ui_event(
                &coord,
                UiEvent::ApplyDesktopMode("presentation".to_string()),
            );
            {
                let g = coord.borrow();
                assert!(g.model.snapshot.dnd_enabled);
                assert!(!g.model.night_light_enabled);
                assert!(g.model.snapshot.idle_inhibited);
                assert!(g.model.snapshot.rail_visible);
                assert!(!g.model.snapshot.rail_show_telemetry);
            }

            handle_ui_event(&coord, UiEvent::ApplyDesktopMode("eco".to_string()));
            {
                let g = coord.borrow();
                assert!(g.model.night_light_enabled);
                assert!(!g.model.snapshot.idle_inhibited);
                assert_eq!(g.model.snapshot.perf_mode, PerfMode::Eco);
            }

            // Ephemeral undo is a safe disk-free no-op that must never panic or double-borrow.
            handle_ui_event(&coord, UiEvent::ApplyDesktopMode("undo".to_string()));
            // Invalid action slug must degrade cleanly as IPC InvalidArgument without panicking.
            handle_ui_event(&coord, UiEvent::ApplyDesktopMode("not-a-mode".to_string()));
        });
    }
}
