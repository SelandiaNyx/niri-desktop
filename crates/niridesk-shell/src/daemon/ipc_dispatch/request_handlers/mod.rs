//! `DaemonRequest` RPC handler table running deterministically on the GTK4 main thread.
//!
//! - **Owns**:
//!   - `MainLoopIpcCall`: correlated request + `oneshot` reply channel from Tokio IPC tasks.
//!   - `handle_ipc_request`: exhaustive router over every [`DaemonRequest`] variant (zero
//!     wildcard `_` arms), recording microsecond dispatch latency into
//!     `model.last_dispatch_latency_us`.
//!   - Shared pure IPC input validators (`validate_workspace_name`, `validate_cast_output_name`,
//!     `validate_wallpaper_ipc_path`) and `sanitize_error_snippet`.
//! - **Submodules**:
//!   - `surfaces_and_shell.rs`: Surface toggles, Studio card jumps, rail/locale/DND/OSD/lock/snapshot.
//!   - `media_perf_theme.rs`: Wallpaper, theme, audio/brightness/night-light, perf, desktop modes.
//!   - `clock_cast_workspace.rs`: Timezone, workspace rename/clear, overview.
//!   - `casts.rs`: Explicit target parsing and verified deferred sharing replies.
//!   - `tests.rs`: Unit tests for IPC validators and error-snippet sanitization.
//! - **Safety & invariants**:
//!   - Never holds a `RefCell` borrow across `handle_ui_event`, `set_surface_visibility`, or
//!     `schedule_deferred_theme_housekeeping`.
//!   - Rejects empty, oversized, relative, backslash, control-character, Unicode Bidi formatting,
//!     and parent-directory (`..`) path inputs at the IPC boundary and sanitizes echoed error snippets.

mod casts;
mod clock_cast_workspace;
mod media_perf_theme;
mod surfaces_and_shell;
mod wallpaper;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::path::{Component, Path};
use std::rc::Rc;
use std::time::Instant;

use niridesk_ipc::{DaemonRequest, DaemonResponse, ShellSurface};
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use tokio::sync::oneshot;

use super::monkey_probe::execute_monkey_probe;
use crate::daemon::ShellCoordinator;
use crate::daemon::theme_engine::ThemeUpdateParams;
use crate::daemon::theme_engine::preferences::{LanguageTask, NightTask, Reply};
use crate::daemon::ui_events::{brightness::Action as BrightnessAction, handle_ui_event};
use crate::state::UiEvent;

/// Maximum Unicode scalar count for IPC labels (workspace names, cast output names, error echoes).
pub(super) const MAX_IPC_LABEL_CHARS: usize = 64;
/// Maximum byte length accepted for `WallpaperSet { path }`.
pub(super) const MAX_WALLPAPER_PATH_BYTES: usize = 4096;

/// Correlated IPC call bridged from Tokio onto the GTK4 main thread.
pub(in crate::daemon) struct MainLoopIpcCall {
    pub request: DaemonRequest,
    pub reply_tx: oneshot::Sender<DaemonResponse>,
}

/// Disk, hardware and sharing operations can defer their reply. Taking the correlation
/// sender lets other RPCs continue immediately, with no nested main loop.
/// In particular, all rail placements retain synchronous snapshot semantics.
pub(in crate::daemon) fn handle_ipc_call(
    rc: &Rc<RefCell<ShellCoordinator>>,
    request: DaemonRequest,
    reply: &mut Option<oneshot::Sender<DaemonResponse>>,
) -> Option<DaemonResponse> {
    if super::desktop_modes::defer(rc, &request, reply) || casts::deferred(rc, &request, reply)
        || wallpaper::defer(rc, &request, reply) {
        return None;
    }
    if request == DaemonRequest::reload_theme_simple(None, None) && !rc.borrow().model.ephemeral {
        let _ = rc.borrow_mut().queue_desktop_reload(Reply(reply.take()));
        return None;
    }
    if let DaemonRequest::SetLocale { locale } = request
        && !rc.borrow().model.ephemeral
    {
        rc.borrow_mut().queue_language(LanguageTask::Locale(locale), Reply(reply.take()));
        return None;
    }
    if let Some(operation) = crate::state::PerformanceOp::from_ipc(&request)
        && !rc.borrow().model.ephemeral
        && let Some(tx) = reply.take()
    {
        crate::daemon::ui_events::performance::queue(&rc.borrow(), operation, Some(tx), true);
        return None;
    }
    if let DaemonRequest::BrightnessTarget { key, select } = request
        && let Some(tx) = reply.take()
    {
        media_perf_theme::review_brightness(rc, key, select, tx);
        return None;
    }
    if let DaemonRequest::ReloadDayNightSchedule { revision, resume } = request {
        crate::daemon::theme_engine::review_schedule(rc, revision, resume, Reply(reply.take()));
        return None;
    }
    if let Some(task) = NightTask::from_request(&request) {
        rc.borrow_mut().queue_night(task, Reply(reply.take()));
        return None;
    }
    if let DaemonRequest::ReloadAppearance { revision } = request {
        rc.borrow_mut().queue_appearance(revision, Reply(reply.take()));
        return None;
    }
    if request == DaemonRequest::ReloadLanguage {
        rc.borrow_mut().queue_language(LanguageTask::Reload, Reply(reply.take()));
        return None;
    }
    if let DaemonRequest::SetClockTimezone { sync_with_system, timezone } = request {
        clock_cast_workspace::queue_timezone(rc, sync_with_system, timezone, Reply(reply.take()));
        return None;
    }
    if matches!(request, DaemonRequest::ReloadNotificationRules)
        && let Some(tx) = reply.take()
    {
        let guard = rc.borrow();
        if guard.model.store.rules.wait_for_refresh(tx) {
            let _ = guard.model.request_rules(true);
        }
        return None;
    }
    Some(handle_ipc_request(rc, request))
}

pub(super) fn validate_workspace_name(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("workspace name must be non-empty");
    }
    if trimmed.chars().count() > MAX_IPC_LABEL_CHARS {
        return Err("workspace name exceeds 64 characters");
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
    {
        return Err("workspace name must contain no control or bidi formatting characters");
    }
    Ok(trimmed.to_string())
}

pub(super) fn validate_cast_output_name(
    output: Option<String>,
) -> Result<Option<String>, &'static str> {
    let Some(raw) = output else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("cast output name must be non-empty");
    }
    if trimmed.chars().count() > MAX_IPC_LABEL_CHARS {
        return Err("cast output name exceeds 64 characters");
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
    {
        return Err("cast output name must contain no control or bidi formatting characters");
    }
    Ok(Some(trimmed.to_string()))
}

pub(super) fn validate_wallpaper_ipc_path(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("wallpaper path must be non-empty");
    }
    if trimmed.len() > MAX_WALLPAPER_PATH_BYTES {
        return Err("wallpaper path exceeds 4096 bytes");
    }
    if trimmed
        .chars()
        .any(|c| c == '\0' || c.is_control() || is_bidi_or_invisible_format(c))
    {
        return Err("wallpaper path must contain no control, NUL, or bidi formatting characters");
    }
    if Path::new(trimmed)
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err("wallpaper path must not contain parent directory (..) segments");
    }
    if trimmed.contains('\\') {
        return Err("wallpaper path must not contain backslashes");
    }
    if !Path::new(trimmed).is_absolute() {
        return Err("wallpaper path must be absolute");
    }
    Ok(trimmed.to_string())
}

/// Collapse all ASCII/Unicode whitespace to single ASCII spaces before stripping controls and
/// Unicode Bidi characters, trim edges, and cap length with `'…'` appended when truncated.
pub(super) fn sanitize_error_snippet(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;
    for ch in raw.chars() {
        // Check whitespace BEFORE is_control() so CR/LF/TAB/VT/FF/NEL and U+2028/U+2029 separate
        // tokens instead of fusing words or leaking line/paragraph separators into error echoes.
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() || is_bidi_or_invisible_format(ch) {
            continue;
        }
        let need = usize::from(pending_space) + 1;
        if count.saturating_add(need) > max_chars {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        out.push(ch);
        count += 1;
    }
    if truncated {
        out.push('…');
    }
    out
}

/// Handle every `DaemonRequest` RPC variant deterministically on the GTK4 main loop.
pub(in crate::daemon) fn handle_ipc_request(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    req: DaemonRequest,
) -> DaemonResponse {
    let started = Instant::now();

    let resp = match req {
        DaemonRequest::Ping => surfaces_and_shell::handle_ping(rc_coord),
        DaemonRequest::Surface { surface, action } => {
            surfaces_and_shell::handle_surface(rc_coord, surface, action)
        }
        DaemonRequest::Launcher => surfaces_and_shell::toggle_surface_ipc(
            rc_coord,
            ShellSurface::Launcher,
            "niridesk-omniray",
            false,
        ),
        DaemonRequest::Clipboard => surfaces_and_shell::toggle_surface_ipc(
            rc_coord,
            ShellSurface::Clipboard,
            "niridesk-omniray",
            false,
        ),
        DaemonRequest::ClipboardClear => {
            handle_ui_event(rc_coord, UiEvent::ClearClipboardHistory);
            DaemonResponse::Ack {
                message: "clipboard cleared".to_string(),
            }
        }
        DaemonRequest::QuickDeck => surfaces_and_shell::toggle_surface_ipc(
            rc_coord,
            ShellSurface::QuickDeck,
            "niridesk-deck",
            false,
        ),
        DaemonRequest::AiDrawer => surfaces_and_shell::toggle_surface_ipc(
            rc_coord,
            ShellSurface::AiDrawer,
            "niridesk-ai",
            false,
        ),
        DaemonRequest::Studio(tab) => surfaces_and_shell::toggle_surface_ipc(
            rc_coord,
            ShellSurface::Studio(tab),
            "niridesk-studio",
            true,
        ),
        DaemonRequest::OpenStudioCard { tab, card_id } => {
            surfaces_and_shell::handle_open_studio_card(rc_coord, tab, card_id)
        }
        DaemonRequest::Notifications => surfaces_and_shell::toggle_surface_ipc(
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
        DaemonRequest::DoNotDisturbToggle => surfaces_and_shell::handle_dnd_toggle(rc_coord),
        DaemonRequest::PowerMenu => surfaces_and_shell::toggle_surface_ipc(
            rc_coord,
            ShellSurface::PowerMenu,
            "niridesk-power",
            false,
        ),
        DaemonRequest::Osd(payload) => surfaces_and_shell::handle_osd(rc_coord, payload),
        DaemonRequest::BarToggle => surfaces_and_shell::handle_bar_toggle(rc_coord),
        DaemonRequest::SetDockEdge { edge } => {
            surfaces_and_shell::handle_set_dock_edge(rc_coord, edge)
        }
        DaemonRequest::SetRailStyle {
            style,
            show_telemetry,
        } => surfaces_and_shell::handle_set_rail_style(rc_coord, style, show_telemetry),
        DaemonRequest::SetLocale { locale } => {
            surfaces_and_shell::handle_set_locale(rc_coord, locale)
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
            if !rc_coord.borrow().model.ephemeral { return wallpaper::unconfirmed(); }
            handle_ui_event(rc_coord, UiEvent::CycleWallpaper);
            DaemonResponse::Ack {
                message: "wallpaper cycled".to_string(),
            }
        }
        DaemonRequest::WallpaperSet { path } => {
            media_perf_theme::handle_wallpaper_set(rc_coord, path)
        }
        DaemonRequest::WallpaperReloadDisplay => {
            if !rc_coord.borrow().model.ephemeral { return wallpaper::unconfirmed(); }
            handle_ui_event(rc_coord, UiEvent::WallpaperReloadDisplay);
            DaemonResponse::Ack {
                message: "wallpaper display updated".to_string(),
            }
        }
        DaemonRequest::Performance(_) => crate::state::PerformanceRequest::error("performance_unavailable"),
        DaemonRequest::PerfCycle => {
            media_perf_theme::dispatch_perf_ipc(rc_coord, UiEvent::CyclePerfMode)
        }
        DaemonRequest::PerfSet { mode, auto_enabled } => media_perf_theme::dispatch_perf_ipc(
            rc_coord,
            UiEvent::SetPerfModeAndAuto { mode, auto_enabled },
        ),
        DaemonRequest::PerfToggleAuto => {
            media_perf_theme::dispatch_perf_ipc(rc_coord, UiEvent::TogglePerfAuto)
        }
        DaemonRequest::PerfSetAuto { enabled } => {
            media_perf_theme::dispatch_perf_ipc(rc_coord, UiEvent::SetPerfAuto(enabled))
        }
        DaemonRequest::IdleToggle => media_perf_theme::handle_idle_toggle(rc_coord),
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
        } => media_perf_theme::handle_reload_theme(
            rc_coord,
            ThemeUpdateParams {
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
            },
        ),
        DaemonRequest::VolumeStep { delta } => {
            media_perf_theme::handle_volume_step(rc_coord, delta)
        }
        DaemonRequest::VolumeSet { percent } => {
            media_perf_theme::handle_volume_set(rc_coord, percent)
        }
        DaemonRequest::VolumeMuteToggle => media_perf_theme::handle_volume_mute_toggle(rc_coord),
        DaemonRequest::MicMuteToggle => media_perf_theme::handle_mic_mute_toggle(rc_coord),
        DaemonRequest::SetAudioOveramp { enabled } => {
            media_perf_theme::handle_audio_overamp(rc_coord, enabled)
        }
        DaemonRequest::BrightnessTarget { .. } => media_perf_theme::brightness_unavailable(),
        DaemonRequest::BrightnessStep { delta } => {
            media_perf_theme::handle_brightness(rc_coord, BrightnessAction::Step(delta))
        }
        DaemonRequest::BrightnessSet { percent } => {
            media_perf_theme::handle_brightness(rc_coord, BrightnessAction::Set(percent))
        }
        DaemonRequest::SetNightLight { enabled, kelvin } => {
            media_perf_theme::handle_set_night_light(rc_coord, enabled, kelvin)
        }
        DaemonRequest::ReloadNotificationRules => {
            if rc_coord.borrow().model.request_rules(true) {
                DaemonResponse::Ack {
                    message: "notification rules reloaded".to_string(),
                }
            } else {
                DaemonResponse::Error {
                    code: niridesk_ipc::ErrorCode::SubsystemUnavailable,
                    message: "notification rules worker unavailable".to_string(),
                }
            }
        }
        DaemonRequest::ReloadPowerTimers => media_perf_theme::handle_reload_power_timers(rc_coord),
        DaemonRequest::ReloadPerformancePolicy => {
            media_perf_theme::handle_reload_performance_policy(rc_coord)
        }
        DaemonRequest::ReloadRailLayout => {
            handle_ui_event(rc_coord, UiEvent::ReloadRailLayout);
            DaemonResponse::Ack {
                message: "rail layout reloaded".to_string(),
            }
        }
        DaemonRequest::RecordColorSwatch { r, g, b } => {
            media_perf_theme::handle_record_color_swatch(rc_coord, r, g, b)
        }
        DaemonRequest::MediaControl { command } => {
            handle_ui_event(rc_coord, UiEvent::MediaControl(command));
            DaemonResponse::Ack {
                message: format!("media={command:?}"),
            }
        }
        DaemonRequest::LockSession => surfaces_and_shell::handle_lock_session(rc_coord),
        DaemonRequest::SubscribeEvents => DaemonResponse::Subscribed,
        DaemonRequest::GetStateSnapshot => surfaces_and_shell::handle_get_state_snapshot(rc_coord),
        DaemonRequest::MonkeyProbe(action) => execute_monkey_probe(rc_coord, action, started),
        DaemonRequest::SetClockTimezone {
            sync_with_system,
            timezone,
        } => clock_cast_workspace::handle_set_clock_timezone(rc_coord, sync_with_system, timezone),
        DaemonRequest::LauncherWindows => surfaces_and_shell::handle_launcher_windows(rc_coord),
        DaemonRequest::LauncherCommands => surfaces_and_shell::handle_launcher_commands(rc_coord),
        DaemonRequest::ThemeToggle => media_perf_theme::handle_theme_toggle(rc_coord),
        DaemonRequest::NightLightToggle => media_perf_theme::handle_night_light_toggle(rc_coord),
        DaemonRequest::DesktopMode { action } => {
            super::desktop_modes::open_legacy(rc_coord, &action)
        }
        cast @ (DaemonRequest::CastSetWindow { .. }
        | DaemonRequest::CastSetMonitor { .. }
        | DaemonRequest::CastClearTarget
        | DaemonRequest::CastStop { .. }
        | DaemonRequest::CastStopAll) => casts::synchronous(rc_coord, &cast),
        DaemonRequest::WorkspaceRename { name, workspace } => {
            clock_cast_workspace::handle_workspace_rename(rc_coord, name, workspace)
        }
        DaemonRequest::WorkspaceClearName { workspace } => {
            handle_ui_event(rc_coord, UiEvent::WorkspaceClearName { workspace });
            DaemonResponse::Ack {
                message: "workspace_name_cleared".to_string(),
            }
        }
        DaemonRequest::ToggleOverview => clock_cast_workspace::handle_toggle_overview(rc_coord),
        // Reload is supported only on the asynchronous, correlated route.
        DaemonRequest::Scene(_)
        | DaemonRequest::ReloadAppearance { .. }
        | DaemonRequest::ReloadDayNightSchedule { .. }
        | DaemonRequest::ReloadNightLight => DaemonResponse::Error {
            code: niridesk_ipc::ErrorCode::SubsystemUnavailable,
            message: "reload_requires_reply".into(),
        },
        DaemonRequest::ReloadLanguage => {
            rc_coord.borrow_mut().queue_language(LanguageTask::Reload, Reply::default());
            DaemonResponse::Ack { message: "language reload queued".into() }
        }
    };

    elapsed_us_and_record(rc_coord, started);
    resp
}

fn elapsed_us_and_record(rc_coord: &Rc<RefCell<ShellCoordinator>>, started: Instant) {
    let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(0);
    rc_coord.borrow_mut().model.last_dispatch_latency_us = elapsed_us;
}
