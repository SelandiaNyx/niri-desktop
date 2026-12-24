//! Unix socket IPC `DaemonRequest` -> `DaemonResponse` dispatcher and live GTK4 `MonkeyProbe`
//! executor running deterministically on the GTK4 main thread.
//!
//! ## What This Module Owns
//! - [`MainLoopIpcCall`]: correlated request + `oneshot` reply channel sent from Tokio IPC tasks
//!   onto the GTK4 main loop.
//! - `handle_ipc_request`: handles every [`DaemonRequest`] variant (`Ping`, surface toggles,
//!   clipboard/notification clearing, `PerfCycle`/`PerfSet`, `ReloadTheme`, `SetDockEdge`,
//!   `SetLocale`, `Wallpaper*`, `ScreenRecordToggle`, `OcrCapture`, `SetClockTimezone`,
//!   `SubscribeEvents`, `GetStateSnapshot`, `LockSession`, `MonkeyProbe`), recording microsecond
//!   dispatch latency into `model.last_dispatch_latency_us`.
//! - `execute_monkey_probe`: handles every [`MonkeyAction`] stress/introspection operation against
//!   live GTK4 windows, synthetic key/pointer input, notification flood, clipboard injection, and
//!   theme hot-swaps.
//!
//! ## What This Module Does NOT Own
//! - Unix domain socket bind/framing (`niridesk-ipc`) or Tokio signal handling (`runtime`).
//! - Internal `UiEvent` handling (`ui_events`, `domain_pipelines`) or CSS caching (`theme_engine`).
//!
//! ## Concurrency & Safety Invariants
//! - Runs strictly on the GTK4 main thread under `std::panic::catch_unwind` in `runtime.rs`.
//! - Never holds a `RefCell` borrow across `handle_ui_event`, `set_surface_visibility`, or
//!   `schedule_deferred_theme_housekeeping`.
//! - `SetClockTimezone` validates IANA timezone identifiers via `niridesk_sys::is_valid_iana_timezone`
//!   and persists to `language.json` only when `!model.ephemeral`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use gtk4::prelude::*;
use niridesk_ipc::{
    DaemonEvent, DaemonRequest, DaemonResponse, ErrorCode, MonkeyAction, PROTOCOL_VERSION,
    ShellSurface, SurfaceAction, UiLocale, is_valid_studio_card_id,
};
use niridesk_sys::LanguageConfigFile;
use tokio::sync::oneshot;

use super::ShellCoordinator;
use super::surfaces_lifecycle::schedule_coalesced_ui_flush;
use super::theme_engine::{ThemeUpdateParams, schedule_deferred_theme_housekeeping};
use super::ui_events::handle_ui_event;
use crate::notifications_dbus::IncomingDbusNotification;
use crate::state::{PowerActionKind, UiEvent};

/// Correlated IPC call bridged from Tokio onto the GTK4 main thread.
pub(super) struct MainLoopIpcCall {
    pub request: DaemonRequest,
    pub reply_tx: oneshot::Sender<DaemonResponse>,
}

fn toggle_surface_ipc(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    surface: ShellSurface,
    ns: &'static str,
    spawn_studio_process: bool,
) -> DaemonResponse {
    let visible =
        ShellCoordinator::set_surface_visibility(rc_coord, &surface, SurfaceAction::Toggle, spawn_studio_process);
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
pub(super) fn handle_ipc_request(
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

thread_local! {
    static SUPPRESS_SUB_OSD: Cell<bool> = const { Cell::new(false) };
}

/// Returns `true` while dispatching compound `DesktopMode` sub-requests so individual
/// `DND`/`IdleInhibit`/`PerfSet` handlers do not flash redundant intermediate OSD pills right
/// before `DesktopMode` presents its unified confirmation pill.
pub(super) fn is_sub_osd_suppressed() -> bool {
    SUPPRESS_SUB_OSD.with(Cell::get)
}

struct SuppressSubOsdGuard {
    prev: bool,
}

impl SuppressSubOsdGuard {
    fn enter() -> Self {
        let prev = SUPPRESS_SUB_OSD.with(|flag| {
            let old = flag.get();
            flag.set(true);
            old
        });
        Self { prev }
    }
}

impl Drop for SuppressSubOsdGuard {
    fn drop(&mut self) {
        SUPPRESS_SUB_OSD.with(|flag| flag.set(self.prev));
    }
}

/// Dispatch all planned `DesktopMode` sub-requests while counting successes and recording every
/// `DaemonResponse::Error` instead of discarding failures.
fn dispatch_desktop_mode_sub_requests<F>(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    sub_reqs: Vec<DaemonRequest>,
    mut dispatch_sub: F,
) -> (usize, Vec<String>)
where
    F: FnMut(&Rc<RefCell<ShellCoordinator>>, DaemonRequest) -> DaemonResponse,
{
    let _suppress = SuppressSubOsdGuard::enter();
    let mut applied = 0usize;
    let mut errors = Vec::new();
    for sub in sub_reqs {
        match dispatch_sub(rc_coord, sub) {
            DaemonResponse::Error { code, message } => {
                errors.push(format!("{code:?}: {message}"));
            }
            _ => {
                applied += 1;
            }
        }
    }
    (applied, errors)
}

/// Execute `DaemonRequest::DesktopMode` against an explicit snapshot path and sub-request
/// dispatcher so unit tests can verify partial-failure undo retention and night-light field
/// preservation deterministically without touching host `~/.local/state`.
pub(super) fn handle_desktop_mode_with_dispatch<F>(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    action: &str,
    snap_path: &std::path::Path,
    persist_snapshot: bool,
    dispatch_sub: F,
) -> DaemonResponse
where
    F: FnMut(&Rc<RefCell<ShellCoordinator>>, DaemonRequest) -> DaemonResponse,
{
    let norm = action.trim().to_ascii_lowercase();
    // Sync live enabled/kelvin while preserving schedule/start_hour/end_hour from `user_state`.
    let (shell_snap, nl_state) = {
        let g = rc_coord.borrow();
        let mut nl = g.model.user_state.night_light;
        nl.enabled = g.model.night_light_enabled;
        nl.kelvin = g.model.night_light_kelvin.clamp(2500, 6500) as u16;
        (g.model.snapshot.clone(), nl)
    };

    if norm == "undo" || norm == "restore" {
        let saved = if persist_snapshot {
            niridesk_sys::desktop_modes::load_desktop_mode_snapshot_from(snap_path)
        } else {
            None
        };
        if let Some(prev) = saved {
            let target = prev.to_restore_target();
            let sub_reqs = niridesk_sys::desktop_modes::plan_desktop_mode_requests(
                &shell_snap,
                Some(nl_state.enabled),
                &target,
            );
            let (applied, errors) =
                dispatch_desktop_mode_sub_requests(rc_coord, sub_reqs, dispatch_sub);
            if !errors.is_empty() {
                // Retain the undo snapshot on partial failure so the user does not lose their
                // restore point and can retry once the failing subsystem recovers.
                return DaemonResponse::Error {
                    code: ErrorCode::InternalError,
                    message: format!(
                        "mode=undo partial_failure applied={applied} failed={}: {}",
                        errors.len(),
                        errors.join("; ")
                    ),
                };
            }
            // `plan_desktop_mode_requests` omits `kelvin` when restoring `night_light_enabled =
            // false`, so restore the saved kelvin explicitly while keeping schedule metadata.
            {
                let restored_kelvin = prev.night_light_kelvin.clamp(2500, 6500);
                let mut g = rc_coord.borrow_mut();
                g.model.night_light_kelvin = u32::from(restored_kelvin);
                g.model.user_state.night_light.kelvin = restored_kelvin;
            }
            if persist_snapshot
                && let Err(err) =
                    niridesk_sys::desktop_modes::clear_desktop_mode_snapshot_at(snap_path)
            {
                return DaemonResponse::Error {
                    code: ErrorCode::InternalError,
                    message: format!(
                        "mode=undo applied={applied} snapshot_clear_failed: {err}"
                    ),
                };
            }
            let loc = rc_coord.borrow().model.locale();
            rc_coord.borrow().present_desktop_mode_osd("undo", loc);
            DaemonResponse::Ack {
                message: format!("mode=undo applied={applied}"),
            }
        } else {
            DaemonResponse::Ack {
                message: "mode=none".to_string(),
            }
        }
    } else if let Some(profile) =
        niridesk_sys::desktop_modes::DesktopModeProfile::from_slug(&norm)
    {
        if persist_snapshot {
            let existing = niridesk_sys::desktop_modes::load_desktop_mode_snapshot_from(snap_path);
            let next_snap = niridesk_sys::desktop_modes::DesktopModeSnapshot::next_for_mode(
                existing,
                profile,
                &shell_snap,
                &nl_state,
                None,
            );
            if let Err(err) =
                niridesk_sys::desktop_modes::save_desktop_mode_snapshot_to(snap_path, &next_snap)
            {
                return DaemonResponse::Error {
                    code: ErrorCode::InternalError,
                    message: format!(
                        "mode={} snapshot_save_failed: {err}",
                        profile.as_slug()
                    ),
                };
            }
        }
        // Keep `model.user_state.night_light` metadata intact while ensuring live values match.
        rc_coord.borrow_mut().model.user_state.night_light = nl_state;

        let target = profile.target_state();
        let sub_reqs = niridesk_sys::desktop_modes::plan_desktop_mode_requests(
            &shell_snap,
            Some(nl_state.enabled),
            &target,
        );
        let (applied, errors) =
            dispatch_desktop_mode_sub_requests(rc_coord, sub_reqs, dispatch_sub);
        if !errors.is_empty() {
            return DaemonResponse::Error {
                code: ErrorCode::InternalError,
                message: format!(
                    "mode={} partial_failure applied={applied} failed={}: {}",
                    profile.as_slug(),
                    errors.len(),
                    errors.join("; ")
                ),
            };
        }
        let loc = rc_coord.borrow().model.locale();
        rc_coord.borrow().present_desktop_mode_osd(profile.as_slug(), loc);
        DaemonResponse::Ack {
            message: format!("mode={} applied={applied}", profile.as_slug()),
        }
    } else {
        DaemonResponse::Error {
            code: ErrorCode::InvalidArgument,
            message: format!(
                "unknown desktop mode '{action}' (expected focus|gaming|presentation|eco|undo)"
            ),
        }
    }
}

/// Execute all `MonkeyAction` introspection & stress actions against REAL GTK4 windows,
/// `GtkCssProvider` hot-swaps, SQLite WAL stores, and `/proc/self` `ProcessHealth`.
fn execute_monkey_probe(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    action: MonkeyAction,
    started: Instant,
) -> DaemonResponse {
    match action {
        MonkeyAction::InspectTree => {
            rc_coord.borrow_mut().flush_pending_ui_refreshes();
        }
        MonkeyAction::HealthMetrics => {
            let mut deferred_unmaps: Vec<(&'static str, u64, gtk4::ApplicationWindow)> = Vec::new();
            {
                let mut guard = rc_coord.borrow_mut();
                if guard.open_interactive.is_empty() {
                    let candidates: [(&'static str, gtk4::ApplicationWindow); 8] = [
                        ("niridesk-deck", guard.quick_deck.window.clone()),
                        ("niridesk-island", guard.dynamic_island.window.clone()),
                        ("niridesk-omniray", guard.omniray.window.clone()),
                        ("niridesk-notifications", guard.notif_drawer.window.clone()),
                        ("niridesk-ai", guard.ai_drawer.window.clone()),
                        ("niridesk-power", guard.power.window.clone()),
                        ("niridesk-polkit", guard.polkit.window.clone()),
                        ("niridesk-passkey", guard.passkey.window.clone()),
                    ];
                    for (key, win) in candidates {
                        // Never force `win.set_visible(false)` mid-frame (`GDK_FRAME_PREPARING` /
                        // incomplete frame timings). If a deferred unmap is already scheduled for
                        // this closed window, preserve it; otherwise retire through the shared
                        // frame-clock-safe deferred unmap pipeline.
                        if win.is_visible() && !guard.has_pending_unmap(key) {
                            let seq = guard.prepare_retire_layer_surface(key, &win);
                            deferred_unmaps.push((key, seq, win));
                        }
                    }
                    if guard.has_pending_theme_housekeeping() {
                        if let Some(timer) = guard.css_apply_timer.take() {
                            timer.remove();
                        }
                        guard.flush_deferred_theme_housekeeping_sync();
                    }
                    super::cancel_and_flush_allocator_trim();
                    // Also reclaim inactive, already-unmapped OSD/Toast surfaces so transient
                    // `DesktopMode` or notification bursts never pin DMA-BUFs across health probes.
                    let idle_transient_wins = [
                        (!guard.osd.is_active(), guard.osd.window.clone()),
                        (!guard.toast.is_active(), guard.toast.window.clone()),
                    ];
                    let mut reclaimed_any_gl = false;
                    for (inactive, win) in idle_transient_wins {
                        if inactive && !win.is_visible() && !win.is_mapped() && win.is_realized() {
                            if let Some(ref mut mgr) = guard.blur_mgr {
                                mgr.release_window_blur(win.upcast_ref());
                            }
                            if crate::wayland_bridge::window_uses_gl_renderer(&win) {
                                reclaimed_any_gl = true;
                            }
                            WidgetExt::unrealize(&win);
                        }
                    }
                    if reclaimed_any_gl {
                        crate::wayland_bridge::schedule_gl_dmabuf_reclaim();
                    }
                }
            }
            if !deferred_unmaps.is_empty() {
                ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
                for (key, seq, win) in deferred_unmaps {
                    ShellCoordinator::schedule_deferred_unmap_with_delay(
                        rc_coord,
                        key,
                        seq,
                        win,
                        std::time::Duration::from_millis(16),
                    );
                }
            }
        }
        MonkeyAction::RapidSurfaceToggle {
            surface,
            iterations,
        } => {
            for _ in 0..iterations {
                let _ = ShellCoordinator::set_surface_visibility(
                    rc_coord,
                    &surface,
                    SurfaceAction::Toggle,
                    false,
                );
            }
        }
        MonkeyAction::SyntheticKey {
            surface,
            keyval,
            modifiers,
        } => {
            rc_coord.borrow_mut().flush_pending_ui_refreshes();
            let mut should_close = keyval == 0xff1b;
            {
                let guard = rc_coord.borrow();
                match surface {
                    ShellSurface::Launcher | ShellSurface::Clipboard if guard.is_omniray_open() => {
                        should_close =
                            guard
                                .omniray
                                .handle_synthetic_key(keyval, modifiers, &guard.model);
                    }
                    ShellSurface::Notifications if guard.is_notif_drawer_open() => {
                        should_close = guard.notif_drawer.handle_synthetic_key(keyval);
                    }
                    ShellSurface::QuickDeck if guard.is_quick_deck_open() => {
                        should_close = guard.quick_deck.handle_synthetic_key(keyval);
                    }
                    ShellSurface::DynamicIsland if guard.is_dynamic_island_open() => {
                        should_close = guard.dynamic_island.handle_synthetic_key(keyval);
                    }
                    ShellSurface::AiDrawer if guard.is_ai_drawer_open() => {
                        should_close = guard.ai_drawer.handle_synthetic_key(keyval, &guard.model);
                    }
                    ShellSurface::PowerMenu if guard.is_power_open() => {
                        should_close = guard.power.handle_synthetic_key(keyval);
                    }
                    _ => {}
                }
            }
            if should_close {
                let _ = ShellCoordinator::set_surface_visibility(
                    rc_coord,
                    &surface,
                    SurfaceAction::Close,
                    false,
                );
            }
        }
        MonkeyAction::SyntheticPointer {
            surface,
            x: _,
            y: _,
            button: _,
            scroll_dy,
        } => {
            rc_coord.borrow_mut().flush_pending_ui_refreshes();
            if let Some(dy) = scroll_dy {
                let guard = rc_coord.borrow();
                match surface {
                    ShellSurface::Launcher | ShellSurface::Clipboard => {
                        guard.omniray.handle_synthetic_scroll(dy);
                    }
                    ShellSurface::Notifications => {
                        guard.notif_drawer.handle_synthetic_scroll(dy);
                    }
                    ShellSurface::AiDrawer => {
                        guard.ai_drawer.handle_synthetic_scroll(dy);
                    }
                    _ => {}
                }
            }
        }
        MonkeyAction::NotificationFlood { count, urgency } => {
            let norm_urgency = if urgency <= 2 { urgency } else { 1 };
            {
                let mut guard = rc_coord.borrow_mut();
                let loc = guard.model.locale();
                let capped = count.min(200);
                for i in 0..capped {
                    let ext_id = guard.model.next_notif_external_id;
                    guard.model.next_notif_external_id =
                        guard.model.next_notif_external_id.wrapping_add(1).max(1);
                    let show_toast_for_last = i + 1 == capped;
                    let (summary, body) = match loc {
                        UiLocale::ZhCn => (
                            format!("压力验证通知 #{i}"),
                            "非抢占焦点通知队列验证".to_string(),
                        ),
                        UiLocale::EnUs => (
                            format!("Flood probe notification #{i}"),
                            "Non-focus-stealing notification queue verification".to_string(),
                        ),
                    };
                    guard.ingest_notification(
                        IncomingDbusNotification {
                            app_name: "NiriDesk".to_string(),
                            replaces_id: 0,
                            sync_tag: None,
                            app_icon: "dialog-information-symbolic".to_string(),
                            summary,
                            body,
                            category: "test".to_string(),
                            desktop_entry: String::new(),
                            urgency: norm_urgency,
                            actions: Vec::new(),
                            expire_timeout_ms: 2500,
                        },
                        ext_id,
                        show_toast_for_last,
                    );
                }
            }
            schedule_coalesced_ui_flush(rc_coord);
        }
        MonkeyAction::ClipboardInject { mime_type, payload } => {
            rc_coord
                .borrow_mut()
                .ingest_clipboard_bytes(mime_type, payload);
            schedule_coalesced_ui_flush(rc_coord);
        }
        MonkeyAction::ThemeCycleStep { preset_id, dark } => {
            if let Err(message) = rc_coord
                .borrow_mut()
                .apply_theme_live(Some(&preset_id), Some(dark))
            {
                return DaemonResponse::Error {
                    code: ErrorCode::InvalidArgument,
                    message,
                };
            }
            schedule_deferred_theme_housekeeping(rc_coord);
        }
    }

    let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(0);
    let report = rc_coord.borrow_mut().build_monkey_report(elapsed_us);
    DaemonResponse::MonkeyReport(report)
}
