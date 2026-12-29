//! Wallpaper, theme, audio, brightness, night-light, performance, policy reload, color swatch,
//! and desktop mode handlers for `daemon::ipc_dispatch::request_handlers`.

use std::cell::RefCell;
use std::rc::Rc;

use niridesk_ipc::{DaemonResponse, ErrorCode};

use super::validate_wallpaper_ipc_path;
use crate::daemon::ShellCoordinator;
use crate::daemon::ipc_dispatch::desktop_modes::handle_desktop_mode_with_dispatch;
use crate::daemon::theme_engine::{ThemeUpdateParams, schedule_deferred_theme_housekeeping};
use crate::daemon::ui_events::handle_ui_event;
use crate::state::{BackendCommand, UiEvent};

pub(super) fn dispatch_perf_ipc(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    ev: UiEvent,
) -> DaemonResponse {
    if !rc_coord.borrow().model.ephemeral {
        // A synchronous sub-dispatch cannot certify a live power
        // change. Acknowledge only through handle_ipc_call.
        return crate::state::PerformanceRequest::error("performance_requires_reply");
    }
    handle_ui_event(rc_coord, ev);
    let guard = rc_coord.borrow();
    DaemonResponse::PerfState {
        mode: guard.model.snapshot.perf_mode,
        auto_enabled: guard.model.snapshot.perf_auto,
    }
}

pub(super) fn handle_wallpaper_set(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    path: String,
) -> DaemonResponse {
    let clean_path = match validate_wallpaper_ipc_path(&path) {
        Ok(p) => p,
        Err(message) => {
            return DaemonResponse::Error {
                code: ErrorCode::InvalidArgument,
                message: message.to_string(),
            };
        }
    };
    handle_ui_event(rc_coord, UiEvent::SetWallpaper(clean_path));
    DaemonResponse::Ack {
        message: "wallpaper updated".to_string(),
    }
}

pub(super) fn handle_idle_toggle(rc_coord: &Rc<RefCell<ShellCoordinator>>) -> DaemonResponse {
    handle_ui_event(rc_coord, UiEvent::ToggleIdleInhibit);
    let inhibited = rc_coord.borrow().model.snapshot.idle_inhibited;
    DaemonResponse::IdleState { inhibited }
}

pub(super) fn handle_reload_theme(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    params: ThemeUpdateParams,
) -> DaemonResponse {
    let res = rc_coord.borrow_mut().apply_theme_and_settings_live(params);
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

pub(super) fn handle_theme_toggle(rc_coord: &Rc<RefCell<ShellCoordinator>>) -> DaemonResponse {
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

fn audio_request(
    main: &Rc<RefCell<ShellCoordinator>>,
    action: niridesk_sys::audio::AudioAction,
) -> DaemonResponse {
    use crate::daemon::ui_events::audio;
    use niridesk_sys::audio::AudioAction;
    let result = audio::request(main, action.clone());
    if let Err(issue) = result {
        return DaemonResponse::Error {
            code: ErrorCode::SubsystemUnavailable,
            message: audio::error_code(issue).into(),
        };
    }
    let guard = main.borrow();
    // A live backend confirms the actual result through AudioCompleted.
    // Acknowledging the previous value here would misreport microphone privacy.
    let message = if guard.model.ephemeral {
        let snapshot = &guard.model.snapshot;
        match action {
            AudioAction::ToggleInput => format!("mic_muted={}", snapshot.mic_muted),
            AudioAction::ToggleOutput => format!("muted={}", snapshot.audio_muted),
            _ => format!("volume={}%", snapshot.audio_volume_percent),
        }
    } else {
        "audio_change_queued".to_owned()
    };
    DaemonResponse::Ack { message }
}

pub(super) fn handle_volume_step(
    main: &Rc<RefCell<ShellCoordinator>>,
    delta: i16,
) -> DaemonResponse {
    audio_request(main, niridesk_sys::audio::AudioAction::StepOutput(delta))
}
pub(super) fn handle_volume_set(
    main: &Rc<RefCell<ShellCoordinator>>,
    percent: u16,
) -> DaemonResponse {
    audio_request(
        main,
        niridesk_sys::audio::AudioAction::OutputVolume(percent),
    )
}
pub(super) fn handle_volume_mute_toggle(main: &Rc<RefCell<ShellCoordinator>>) -> DaemonResponse {
    audio_request(main, niridesk_sys::audio::AudioAction::ToggleOutput)
}
pub(super) fn handle_mic_mute_toggle(main: &Rc<RefCell<ShellCoordinator>>) -> DaemonResponse {
    audio_request(main, niridesk_sys::audio::AudioAction::ToggleInput)
}
pub(super) fn handle_audio_overamp(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    enabled: bool,
) -> DaemonResponse {
    handle_ui_event(rc_coord, UiEvent::SetOveramp(enabled));
    DaemonResponse::Ack {
        message: format!("audio_overamp={enabled}"),
    }
}

pub(super) fn brightness_unavailable() -> DaemonResponse {
    DaemonResponse::Error {
        code: ErrorCode::SubsystemUnavailable,
        message: "brightness_unavailable".into(),
    }
}

/// Resolve the Studio selection on the worker. The default client deadline
/// is five seconds. A timeout drops the pending selection before replying.
pub(super) fn review_brightness(
    main: &Rc<RefCell<ShellCoordinator>>,
    key: niridesk_sys::BrightnessKey,
    select: bool,
    mut reply: tokio::sync::oneshot::Sender<DaemonResponse>,
) {
    let guard = main.borrow();
    let Some(rt) = guard
        .backend
        .launch_runtime
        .as_ref()
        .filter(|_| !guard.model.ephemeral)
    else {
        let _ = reply.send(brightness_unavailable());
        return;
    };
    let worker = guard.backend.brightness.clone();
    rt.spawn(async move {
        let result = tokio::select! {
            _ = reply.closed() => return,
            result = tokio::time::timeout(std::time::Duration::from_secs(4), worker.review(key, select)) => result,
        };
        let response = if matches!(result, Ok(Ok(()))) {
            let message = if select { "brightness_target_selected" } else { "brightness_refreshed" };
            DaemonResponse::Ack { message: message.into() }
        } else {
            brightness_unavailable()
        };
        let _ = reply.send(response);
    });
}

pub(super) fn handle_brightness(
    main: &Rc<RefCell<ShellCoordinator>>,
    action: crate::daemon::ui_events::brightness::Action,
) -> DaemonResponse {
    use crate::daemon::ui_events::brightness;
    if matches!(action, brightness::Action::Set(0 | 101..)) {
        return DaemonResponse::Error {
            code: ErrorCode::InvalidArgument,
            message: "brightness_range".into(),
        };
    }
    let target = main.borrow().model.brightness_live.target;
    if let Err(issue) = brightness::request(main, target, action) {
        let message = match issue {
            niridesk_sys::BrightnessError::Ambiguous => "brightness_choose_target",
            niridesk_sys::BrightnessError::Changed => "brightness_target_changed",
            niridesk_sys::BrightnessError::Busy => "brightness_busy",
            _ => "brightness_unavailable",
        };
        return DaemonResponse::Error {
            code: ErrorCode::SubsystemUnavailable,
            message: message.into(),
        };
    }
    let g = main.borrow();
    let message = if g.model.ephemeral {
        format!("brightness={}%", g.model.snapshot.brightness_percent)
    } else {
        "brightness_change_queued".into()
    };
    DaemonResponse::Ack { message }
}

pub(super) fn handle_set_night_light(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    enabled: bool,
    kelvin: Option<u32>,
) -> DaemonResponse {
    handle_ui_event(rc_coord, UiEvent::SetNightLight { enabled, kelvin });
    let (en, k) = {
        let g = rc_coord.borrow();
        (g.model.night_light_enabled, g.model.night_light_kelvin)
    };
    DaemonResponse::Ack {
        message: format!("night_light={en} kelvin={k}"),
    }
}

pub(super) fn handle_night_light_toggle(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
) -> DaemonResponse {
    let next_enabled = !rc_coord.borrow().model.night_light_enabled;
    handle_set_night_light(rc_coord, next_enabled, None)
}

pub(super) fn handle_reload_power_timers(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
) -> DaemonResponse {
    let guard = rc_coord.borrow();
    // A queued request has no compositor acknowledgement. Preserve the
    // existing wire variant while making preview and backend failure explicit.
    if guard.model.ephemeral {
        return DaemonResponse::Ack { message: "power_timers_preview".into() };
    }
    if guard.backend.cmd_tx.send(BackendCommand::ReloadPowerTimers).is_err() {
        return DaemonResponse::Error {
            code: ErrorCode::SubsystemUnavailable,
            message: "power_timers_unavailable".into(),
        };
    }
    DaemonResponse::Ack { message: "power_timers_queued".into() }
}

pub(super) fn handle_reload_performance_policy(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
) -> DaemonResponse {
    if rc_coord.borrow().model.ephemeral {
        DaemonResponse::Ack { message: "performance_preview".into() }
    } else {
        crate::state::PerformanceRequest::error("performance_requires_reply")
    }
}

pub(super) fn handle_record_color_swatch(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    r: u8,
    g: u8,
    b: u8,
) -> DaemonResponse {
    let guard = rc_coord.borrow();
    if !guard.record_swatch(r, g, b) {
        return DaemonResponse::Error {
            code: ErrorCode::SubsystemUnavailable,
            message: "color swatch queue unavailable".into(),
        };
    }
    DaemonResponse::Ack {
        message: format!("color_swatch=#{r:02X}{g:02X}{b:02X}"),
    }
}

pub(super) fn handle_desktop_mode(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    action: &str,
) -> DaemonResponse {
    let ephemeral = rc_coord.borrow().model.ephemeral;
    let snap_path = niridesk_sys::desktop_modes::default_desktop_mode_snapshot_path();
    handle_desktop_mode_with_dispatch(
        rc_coord,
        action,
        &snap_path,
        !ephemeral,
        super::handle_ipc_request,
    )
}
