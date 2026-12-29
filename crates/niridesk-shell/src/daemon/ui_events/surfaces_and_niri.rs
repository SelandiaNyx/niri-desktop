//! Surface navigation, rail edge/style/locale, Niri workspace, window, cast, and Studio jump events.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::WidgetExt;
use gtk4_layer_shell::KeyboardMode;
use niridesk_ipc::{DaemonEvent, OsdPayload, ShellSurface, SurfaceAction, UiLocale};

use super::super::surfaces_lifecycle::schedule_coalesced_ui_flush;
use super::super::theme_engine::{ThemeUpdateParams, schedule_deferred_theme_housekeeping};
use super::super::ShellCoordinator;
use super::{finish_omniray_sibling_unmaps, open_or_switch_omniray, sync_niri_cast_snapshot};
use crate::state::{BackendCommand, QuickDeckSection, UiEvent};

pub(super) fn handle_surface_and_niri_event(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    ev: UiEvent,
) {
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
                    // Opening the deck may refresh a local panel. DDC remains opt-in.
                    if guard.model.brightness_live.result.as_ref().is_ok_and(|v| !v.device().is_external()) {
                        let _ = guard.backend.brightness.refresh();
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
                guard.sync_overlay_rail_clearance();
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
        UiEvent::SetLocale(locale) if !rc_coord.borrow().model.ephemeral => {
            use crate::daemon::theme_engine::preferences::{LanguageTask, Reply};
            rc_coord.borrow_mut().queue_language(LanguageTask::Locale(locale), Reply::default());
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
        UiEvent::OpenStudioWelcome => {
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
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::OpenStudioWelcome);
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
            rc_coord.borrow().present_osd(&OsdPayload::Custom {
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
            rc_coord.borrow().present_osd(&OsdPayload::Custom {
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
            rc_coord.borrow().present_osd(&OsdPayload::Custom {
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
            rc_coord.borrow().present_osd(&OsdPayload::Custom {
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
            rc_coord.borrow().present_osd(&OsdPayload::Custom {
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
        _ => {}
    }
}
