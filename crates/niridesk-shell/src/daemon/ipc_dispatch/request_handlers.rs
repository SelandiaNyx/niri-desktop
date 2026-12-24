//! `DaemonRequest` RPC handler table running deterministically on the GTK4 main thread.
//!
//! ## What This Module Owns
//! - [`MainLoopIpcCall`]: correlated request + `oneshot` reply channel from Tokio IPC tasks.
//! - `handle_ipc_request`: dispatches every [`DaemonRequest`] variant (`Ping`, surface toggles,
//!   clipboard/notification clearing, `Perf*`, `ReloadTheme`, `SetDockEdge`, `SetLocale`,
//!   `Wallpaper*`, `ScreenRecordToggle`, `OcrCapture`, `SetClockTimezone`, `DesktopMode`,
//!   `Cast*`, `Workspace*`, `ToggleOverview`, `SubscribeEvents`, `GetStateSnapshot`,
//!   `LockSession`, `MonkeyProbe`), recording dispatch latency into `model.last_dispatch_latency_us`.
//!
//! ## Safety & Invariants
//! - `SetClockTimezone` validates IANA timezone identifiers via `niridesk_sys::is_valid_iana_timezone`
//!   and persists to `language.json` only when `!model.ephemeral`.
//! - Never holds a `RefCell` borrow across `handle_ui_event`, `set_surface_visibility`, or
//!   `schedule_deferred_theme_housekeeping`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use niridesk_ipc::{
    DaemonEvent, DaemonRequest, DaemonResponse, ErrorCode, PROTOCOL_VERSION, ShellSurface,
    SurfaceAction, is_valid_studio_card_id,
};
use niridesk_sys::LanguageConfigFile;
use tokio::sync::oneshot;

use super::desktop_modes::handle_desktop_mode_with_dispatch;
use super::monkey_probe::execute_monkey_probe;
use crate::daemon::ShellCoordinator;
use crate::daemon::theme_engine::{ThemeUpdateParams, schedule_deferred_theme_housekeeping};
use crate::daemon::ui_events::handle_ui_event;
use crate::state::{PowerActionKind, UiEvent};

/// Correlated IPC call bridged from Tokio onto the GTK4 main thread.
pub(in crate::daemon) struct MainLoopIpcCall {
    pub request: DaemonRequest,
    pub reply_tx: oneshot::Sender<DaemonResponse>,
}

fn toggle_surface_ipc(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    surface: ShellSurface,
    ns: &'static str,
    spawn_studio_process: bool,
) -> DaemonResponse {
    let visible = ShellCoordinator::set_surface_visibility(
        rc_coord,
        &surface,
        SurfaceAction::Toggle,
        spawn_studio_process,
    );
    DaemonResponse::SurfaceState {
        surface: ns.to_string(),
        visible,
    }
}

fn dispatch_perf_ipc(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    ev: UiEvent,
) -> DaemonResponse {
    handle_ui_event(rc_coord, ev);
    let guard = rc_coord.borrow();
    DaemonResponse::PerfState {
        mode: guard.model.snapshot.perf_mode,
        auto_enabled: guard.model.snapshot.perf_auto,
    }
}

/// Handle every `DaemonRequest` RPC variant deterministically on the GTK4 main loop.
pub(in crate::daemon) fn handle_ipc_request(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    req: DaemonRequest,
) -> DaemonResponse {
    let started = Instant::now();

    let resp = match req {
        DaemonRequest::Ping => {
            let guard = rc_coord.borrow();
            DaemonResponse::Pong {
                pid: guard.model.snapshot.daemon_pid,
                protocol_version: PROTOCOL_VERSION,
                timestamp_ns: u64::try_from(guard.model.started_at.elapsed().as_nanos())
                    .unwrap_or(0),
            }
        }
        DaemonRequest::Surface { surface, action } => {
            let ns = surface.namespace().to_string();
            let visible =
                ShellCoordinator::set_surface_visibility(rc_coord, &surface, action, true);
            DaemonResponse::SurfaceState {
                surface: ns,
                visible,
            }
        }
        DaemonRequest::Launcher => {
            toggle_surface_ipc(rc_coord, ShellSurface::Launcher, "niridesk-omniray", false)
        }
        DaemonRequest::Clipboard => {
            toggle_surface_ipc(rc_coord, ShellSurface::Clipboard, "niridesk-omniray", false)
        }
        DaemonRequest::ClipboardClear => {
            handle_ui_event(rc_coord, UiEvent::ClearClipboardHistory);
            DaemonResponse::Ack {
                message: "clipboard cleared".to_string(),
            }
        }
        DaemonRequest::QuickDeck => {
            toggle_surface_ipc(rc_coord, ShellSurface::QuickDeck, "niridesk-deck", false)
        }
        DaemonRequest::AiDrawer => {
            toggle_surface_ipc(rc_coord, ShellSurface::AiDrawer, "niridesk-ai", false)
        }
        DaemonRequest::Studio(tab) => {
            toggle_surface_ipc(rc_coord, ShellSurface::Studio(tab), "niridesk-studio", true)
        }
        DaemonRequest::OpenStudioCard { tab, card_id } => {
            if !is_valid_studio_card_id(&card_id) {
                DaemonResponse::Error {
                    code: ErrorCode::InvalidArgument,
                    message: format!(
                        "invalid Studio card_id '{card_id}' (expected ^[a-z0-9_-]{{1,64}}$)"
                    ),
                }
            } else {
                let visible = ShellCoordinator::open_studio_card(rc_coord, tab, card_id, true);
                DaemonResponse::SurfaceState {
                    surface: "niridesk-studio".to_string(),
                    visible,
                }
            }
        }
        DaemonRequest::Notifications => toggle_surface_ipc(
            rc_coord,
            ShellSurface::Notifications,
            "niridesk-notifications",
            false,
        ),
        DaemonRequest::NotificationsClear => {
            handle_ui_event(rc_coord, UiEvent::ClearAllNotifications);
            DaemonResponse::Ack {
                message: "notifications cleared".to_string(),
            }
        }
        DaemonRequest::DoNotDisturbToggle => {
            handle_ui_event(rc_coord, UiEvent::ToggleDnd);
            let dnd = rc_coord.borrow().model.snapshot.dnd_enabled;
            DaemonResponse::Ack {
                message: format!("dnd={dnd}"),
            }
        }
        DaemonRequest::PowerMenu => {
            toggle_surface_ipc(rc_coord, ShellSurface::PowerMenu, "niridesk-power", false)
        }
        DaemonRequest::Osd(payload) => {
            let _ = ShellCoordinator::set_surface_visibility(
                rc_coord,
                &ShellSurface::Osd(payload),
                SurfaceAction::Open,
                false,
            );
            DaemonResponse::SurfaceState {
                surface: "niridesk-osd".to_string(),
                visible: true,
            }
        }
        DaemonRequest::BarToggle => {
            handle_ui_event(rc_coord, UiEvent::BarToggle);
            let visible = rc_coord.borrow().model.snapshot.rail_visible;
            DaemonResponse::BarState { visible }
        }
        DaemonRequest::SetDockEdge { edge } => {
            handle_ui_event(rc_coord, UiEvent::SetDockEdge(edge));
            DaemonResponse::Ack {
                message: format!("rail_edge={}", edge.as_slug()),
            }
        }
        DaemonRequest::SetRailStyle {
            style,
            show_telemetry,
        } => {
            handle_ui_event(
                rc_coord,
                UiEvent::SetRailStyle {
                    style,
                    show_telemetry,
                },
            );
            let show = rc_coord.borrow().model.snapshot.rail_show_telemetry;
            DaemonResponse::Ack {
                message: format!("rail_style={} telemetry={show}", style.as_slug()),
            }
        }
        DaemonRequest::SetLocale { locale } => {
            handle_ui_event(rc_coord, UiEvent::SetLocale(locale));
            DaemonResponse::Ack {
                message: format!("locale={}", locale.as_code()),
            }
        }
        DaemonRequest::ScreenRecordToggle => {
            handle_ui_event(rc_coord, UiEvent::ToggleScreenRecord);
            DaemonResponse::Ack {
                message: "screen_record_toggled".to_string(),
            }
        }
        DaemonRequest::OcrCapture => {
            handle_ui_event(rc_coord, UiEvent::TriggerOcrCapture);
            DaemonResponse::Ack {
                message: "ocr_dispatched".to_string(),
            }
        }
        DaemonRequest::WallpaperCycle => {
            handle_ui_event(rc_coord, UiEvent::CycleWallpaper);
            DaemonResponse::Ack {
                message: "wallpaper cycled".to_string(),
            }
        }
        DaemonRequest::WallpaperSet { path } => {
            handle_ui_event(rc_coord, UiEvent::SetWallpaper(path));
            DaemonResponse::Ack {
                message: "wallpaper updated".to_string(),
            }
        }
        DaemonRequest::WallpaperReloadDisplay => {
            handle_ui_event(rc_coord, UiEvent::WallpaperReloadDisplay);
            DaemonResponse::Ack {
                message: "wallpaper display updated".to_string(),
            }
        }
        DaemonRequest::PerfCycle => dispatch_perf_ipc(rc_coord, UiEvent::CyclePerfMode),
        DaemonRequest::PerfSet { mode, auto_enabled } => dispatch_perf_ipc(
            rc_coord,
            UiEvent::SetPerfModeAndAuto { mode, auto_enabled },
        ),
        DaemonRequest::PerfToggleAuto => dispatch_perf_ipc(rc_coord, UiEvent::TogglePerfAuto),
        DaemonRequest::PerfSetAuto { enabled } => {
            dispatch_perf_ipc(rc_coord, UiEvent::SetPerfAuto(enabled))
        }
        DaemonRequest::IdleToggle => {
            handle_ui_event(rc_coord, UiEvent::ToggleIdleInhibit);
            let inhibited = rc_coord.borrow().model.snapshot.idle_inhibited;
            DaemonResponse::IdleState { inhibited }
        }
        DaemonRequest::ReloadTheme {
            preset,
            dark,
            eye_care,
            corner_profile,
            rail_edge,
            locale,
            opacity_override,
            font_scale,
            reduced_motion,
            clear_opacity_override,
            dynamic_palette,
            wallpaper_seed,
            dynamic_variant,
            optical_frost_ring,
            hue_nudge_deg,
            chroma_scale,
        } => {
            let res = rc_coord
                .borrow_mut()
                .apply_theme_and_settings_live(ThemeUpdateParams {
                    preset,
                    dark,
                    eye_care,
                    corner_profile,
                    rail_edge,
                    locale,
                    opacity_override,
                    font_scale,
                    reduced_motion,
                    clear_opacity_override,
                    dynamic_palette,
                    wallpaper_seed,
                    dynamic_variant,
                    optical_frost_ring,
                    hue_nudge_deg,
                    chroma_scale,
                    ..ThemeUpdateParams::default()
                });
            schedule_deferred_theme_housekeeping(rc_coord);
            match res {
                Ok(()) => {
                    let guard = rc_coord.borrow();
                    DaemonResponse::Ack {
                        message: format!(
                            "theme={} dark={} edge={} locale={}",
                            guard.model.snapshot.active_theme_preset,
                            guard.model.snapshot.dark_mode,
                            guard.model.snapshot.rail_edge.as_slug(),
                            guard.model.snapshot.locale.as_code(),
                        ),
                    }
                }
                Err(message) => DaemonResponse::Error {
                    code: ErrorCode::InvalidArgument,
                    message,
                },
            }
        }
        DaemonRequest::VolumeStep { delta } => {
            handle_ui_event(rc_coord, UiEvent::StepVolume(delta));
            let pct = rc_coord.borrow().model.snapshot.audio_volume_percent;
            DaemonResponse::Ack {
                message: format!("volume={pct}%"),
            }
        }
        DaemonRequest::VolumeSet { percent } => {
            handle_ui_event(rc_coord, UiEvent::SetVolumePercent(percent));
            let pct = rc_coord.borrow().model.snapshot.audio_volume_percent;
            DaemonResponse::Ack {
                message: format!("volume={pct}%"),
            }
        }
        DaemonRequest::VolumeMuteToggle => {
            handle_ui_event(rc_coord, UiEvent::ToggleMute);
            let muted = rc_coord.borrow().model.snapshot.audio_muted;
            DaemonResponse::Ack {
                message: format!("muted={muted}"),
            }
        }
        DaemonRequest::MicMuteToggle => {
            handle_ui_event(rc_coord, UiEvent::ToggleMicMute);
            let muted = rc_coord.borrow().model.snapshot.mic_muted;
            DaemonResponse::Ack {
                message: format!("mic_muted={muted}"),
            }
        }
        DaemonRequest::SetAudioOveramp { enabled } => {
            handle_ui_event(rc_coord, UiEvent::SetOveramp(enabled));
            DaemonResponse::Ack {
                message: format!("audio_overamp={enabled}"),
            }
        }
        DaemonRequest::BrightnessStep { delta } => {
            handle_ui_event(rc_coord, UiEvent::StepBrightness(delta));
            let pct = rc_coord.borrow().model.snapshot.brightness_percent;
            DaemonResponse::Ack {
                message: format!("brightness={pct}%"),
            }
        }
        DaemonRequest::BrightnessSet { percent } => {
            handle_ui_event(rc_coord, UiEvent::SetBrightnessPercent(percent));
            let pct = rc_coord.borrow().model.snapshot.brightness_percent;
            DaemonResponse::Ack {
                message: format!("brightness={pct}%"),
            }
        }
        DaemonRequest::SetNightLight { enabled, kelvin } => {
            handle_ui_event(rc_coord, UiEvent::SetNightLight { enabled, kelvin });
            let (en, k) = {
                let g = rc_coord.borrow();
                (g.model.night_light_enabled, g.model.night_light_kelvin)
            };
            DaemonResponse::Ack {
                message: format!("night_light={en} kelvin={k}"),
            }
        }
        DaemonRequest::ReloadNotificationRules => {
            rc_coord.borrow_mut().model.reload_notification_rules();
            DaemonResponse::Ack {
                message: "notification rules reloaded".to_string(),
            }
        }
        DaemonRequest::ReloadPowerTimers => {
            let guard = rc_coord.borrow();
            if !guard.model.ephemeral {
                guard
                    .backend
                    .send(crate::state::BackendCommand::ReloadPowerTimers);
            }
            DaemonResponse::Ack {
                message: "power timers reloaded".to_string(),
            }
        }
        DaemonRequest::ReloadPerformancePolicy => {
            let guard = rc_coord.borrow();
            if !guard.model.ephemeral {
                guard
                    .backend
                    .send(crate::state::BackendCommand::ReloadPerformancePolicy);
            }
            DaemonResponse::Ack {
                message: "performance policy reloaded".to_string(),
            }
        }
        DaemonRequest::ReloadRailLayout => {
            handle_ui_event(rc_coord, UiEvent::ReloadRailLayout);
            DaemonResponse::Ack {
                message: "rail layout reloaded".to_string(),
            }
        }
        DaemonRequest::RecordColorSwatch { r, g, b } => {
            let guard = rc_coord.borrow();
            if !guard.model.ephemeral {
                let json_path = niridesk_sys::default_color_swatches_json_path();
                let _ = niridesk_sys::record_picked_color_swatch(
                    &guard.model.store,
                    Some(&json_path),
                    r,
                    g,
                    b,
                    255,
                );
            }
            DaemonResponse::Ack {
                message: format!("color_swatch=#{r:02X}{g:02X}{b:02X}"),
            }
        }
        DaemonRequest::MediaControl { command } => {
            handle_ui_event(rc_coord, UiEvent::MediaControl(command));
            DaemonResponse::Ack {
                message: format!("media={command:?}"),
            }
        }
        DaemonRequest::LockSession => {
            for s in [
                ShellSurface::Launcher,
                ShellSurface::QuickDeck,
                ShellSurface::AiDrawer,
                ShellSurface::Notifications,
                ShellSurface::PowerMenu,
            ] {
                let _ = ShellCoordinator::set_surface_visibility(
                    rc_coord,
                    &s,
                    SurfaceAction::Close,
                    false,
                );
            }
            handle_ui_event(rc_coord, UiEvent::ExecutePowerAction(PowerActionKind::Lock));
            DaemonResponse::Ack {
                message: "session lock dispatched".to_string(),
            }
        }
        DaemonRequest::SubscribeEvents => DaemonResponse::Subscribed,
        DaemonRequest::GetStateSnapshot => {
            let mut guard = rc_coord.borrow_mut();
            if guard.model.brightness_available {
                guard.model.snapshot.brightness_percent = guard.backend.brightness.get_percent();
            }
            guard.sync_snapshot_surfaces();
            DaemonResponse::StateSnapshot(Box::new(guard.model.snapshot.clone()))
        }
        DaemonRequest::MonkeyProbe(action) => execute_monkey_probe(rc_coord, action, started),
        DaemonRequest::SetClockTimezone {
            sync_with_system,
            timezone,
        } => {
            let mut guard = rc_coord.borrow_mut();
            let clean_tz = if sync_with_system {
                None
            } else {
                let raw = timezone.as_deref().unwrap_or("").trim();
                if raw.is_empty() || !niridesk_sys::is_valid_iana_timezone(raw) {
                    return DaemonResponse::Error {
                        code: ErrorCode::InvalidArgument,
                        message: format!("invalid IANA timezone: {raw}"),
                    };
                }
                Some(raw.to_string())
            };

            crate::state::set_clock_timezone_override(clean_tz.clone());
            guard.model.snapshot.clock_sync_system_tz = sync_with_system;
            guard.model.snapshot.clock_timezone = clean_tz.clone();

            if !guard.model.ephemeral {
                let lang_path = LanguageConfigFile::default_path();
                let mut lang_cfg = LanguageConfigFile::load_from(&lang_path);
                lang_cfg.clock_sync_system_tz = sync_with_system;
                if let Some(ref tz) = clean_tz {
                    lang_cfg.clock_timezone = tz.clone();
                }
                let _ = lang_cfg.save_to(&lang_path);
            }

            guard.rail.refresh_clock();
            guard.sync_stage_rail_if_changed();
            if guard.is_notif_drawer_open() {
                guard.notif_drawer.sync_from_model(&guard.model);
            } else {
                guard.notif_drawer_dirty = true;
            }
            let _ = guard
                .event_tx
                .send(DaemonEvent::StateUpdated(Box::new(guard.model.snapshot.clone())));

            DaemonResponse::Ack {
                message: format!(
                    "clock_sync_system_tz={} clock_timezone={}",
                    sync_with_system,
                    clean_tz.as_deref().unwrap_or("system")
                ),
            }
        }
        DaemonRequest::LauncherWindows => {
            let visible = ShellCoordinator::set_surface_visibility(
                rc_coord,
                &ShellSurface::Launcher,
                SurfaceAction::Open,
                false,
            );
            if visible {
                let guard = rc_coord.borrow();
                guard.omniray.open_windows_mode(&guard.model);
            }
            DaemonResponse::SurfaceState {
                surface: "niridesk-omniray".to_string(),
                visible,
            }
        }
        DaemonRequest::LauncherCommands => {
            let visible = ShellCoordinator::set_surface_visibility(
                rc_coord,
                &ShellSurface::Launcher,
                SurfaceAction::Open,
                false,
            );
            if visible {
                let guard = rc_coord.borrow();
                guard.omniray.open_command_palette_mode(&guard.model);
            }
            DaemonResponse::SurfaceState {
                surface: "niridesk-omniray".to_string(),
                visible,
            }
        }
        DaemonRequest::ThemeToggle => {
            let next_dark = !rc_coord.borrow().model.snapshot.dark_mode;
            let res = rc_coord.borrow_mut().apply_theme_live(None, Some(next_dark));
            schedule_deferred_theme_housekeeping(rc_coord);
            match res {
                Ok(()) => DaemonResponse::Ack {
                    message: format!("dark={next_dark}"),
                },
                Err(message) => DaemonResponse::Error {
                    code: ErrorCode::InvalidArgument,
                    message,
                },
            }
        }
        DaemonRequest::NightLightToggle => {
            let next_enabled = !rc_coord.borrow().model.night_light_enabled;
            handle_ui_event(
                rc_coord,
                UiEvent::SetNightLight {
                    enabled: next_enabled,
                    kelvin: None,
                },
            );
            let (en, k) = {
                let g = rc_coord.borrow();
                (g.model.night_light_enabled, g.model.night_light_kelvin)
            };
            DaemonResponse::Ack {
                message: format!("night_light={en} kelvin={k}"),
            }
        }
        DaemonRequest::DesktopMode { action } => {
            let ephemeral = rc_coord.borrow().model.ephemeral;
            let snap_path = niridesk_sys::desktop_modes::default_desktop_mode_snapshot_path();
            handle_desktop_mode_with_dispatch(
                rc_coord,
                &action,
                &snap_path,
                !ephemeral,
                handle_ipc_request,
            )
        }
        DaemonRequest::CastSetWindow { id } => {
            handle_ui_event(rc_coord, UiEvent::CastSetWindow(id));
            DaemonResponse::Ack {
                message: format!(
                    "cast_window={}",
                    id.map_or("focused".to_string(), |v| v.to_string())
                ),
            }
        }
        DaemonRequest::CastSetMonitor { output } => {
            let label = output.clone().unwrap_or_else(|| "focused".to_string());
            handle_ui_event(rc_coord, UiEvent::CastSetMonitor(output));
            DaemonResponse::Ack {
                message: format!("cast_monitor={label}"),
            }
        }
        DaemonRequest::CastClearTarget => {
            handle_ui_event(rc_coord, UiEvent::CastClearTarget);
            DaemonResponse::Ack {
                message: "cast_target=cleared".to_string(),
            }
        }
        DaemonRequest::CastStop { session_id } => {
            handle_ui_event(rc_coord, UiEvent::CastStop(session_id));
            DaemonResponse::Ack {
                message: format!("cast_stopped_session={session_id}"),
            }
        }
        DaemonRequest::CastStopAll => {
            let count = rc_coord.borrow().model.niri.stoppable_session_ids().len();
            handle_ui_event(rc_coord, UiEvent::CastStopAll);
            DaemonResponse::Ack {
                message: format!("cast_stopped_all={count}"),
            }
        }
        DaemonRequest::WorkspaceRename { name, workspace } => {
            let trimmed = name.trim().to_string();
            if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
                DaemonResponse::Error {
                    code: ErrorCode::InvalidArgument,
                    message: "workspace name must be non-empty and contain no control characters"
                        .to_string(),
                }
            } else {
                handle_ui_event(
                    rc_coord,
                    UiEvent::WorkspaceRename {
                        name: trimmed.clone(),
                        workspace,
                    },
                );
                DaemonResponse::Ack {
                    message: format!("workspace_renamed={trimmed}"),
                }
            }
        }
        DaemonRequest::WorkspaceClearName { workspace } => {
            handle_ui_event(rc_coord, UiEvent::WorkspaceClearName { workspace });
            DaemonResponse::Ack {
                message: "workspace_name_cleared".to_string(),
            }
        }
        DaemonRequest::ToggleOverview => {
            handle_ui_event(rc_coord, UiEvent::ToggleOverview);
            let open = !rc_coord.borrow().model.niri.overview_open;
            DaemonResponse::Ack {
                message: format!("overview_open={open}"),
            }
        }
    };

    elapsed_us_and_record(rc_coord, started);
    resp
}

fn elapsed_us_and_record(rc_coord: &Rc<RefCell<ShellCoordinator>>, started: Instant) {
    let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(0);
    rc_coord.borrow_mut().model.last_dispatch_latency_us = elapsed_us;
}
