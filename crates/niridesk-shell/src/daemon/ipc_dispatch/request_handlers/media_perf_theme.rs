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

pub(super) fn handle_volume_step(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    delta: i16,
) -> DaemonResponse {
    handle_ui_event(rc_coord, UiEvent::StepVolume(delta));
    let pct = rc_coord.borrow().model.snapshot.audio_volume_percent;
    DaemonResponse::Ack {
        message: format!("volume={pct}%"),
    }
}

pub(super) fn handle_volume_set(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    percent: u16,
) -> DaemonResponse {
    handle_ui_event(rc_coord, UiEvent::SetVolumePercent(percent));
    let pct = rc_coord.borrow().model.snapshot.audio_volume_percent;
    DaemonResponse::Ack {
        message: format!("volume={pct}%"),
    }
}

pub(super) fn handle_volume_mute_toggle(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
) -> DaemonResponse {
    handle_ui_event(rc_coord, UiEvent::ToggleMute);
    let muted = rc_coord.borrow().model.snapshot.audio_muted;
    DaemonResponse::Ack {
        message: format!("muted={muted}"),
    }
}

pub(super) fn handle_mic_mute_toggle(rc_coord: &Rc<RefCell<ShellCoordinator>>) -> DaemonResponse {
    handle_ui_event(rc_coord, UiEvent::ToggleMicMute);
    let muted = rc_coord.borrow().model.snapshot.mic_muted;
    DaemonResponse::Ack {
        message: format!("mic_muted={muted}"),
    }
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

pub(super) fn handle_brightness_step(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    delta: i16,
) -> DaemonResponse {
    handle_ui_event(rc_coord, UiEvent::StepBrightness(delta));
    let pct = rc_coord.borrow().model.snapshot.brightness_percent;
    DaemonResponse::Ack {
        message: format!("brightness={pct}%"),
    }
}

pub(super) fn handle_brightness_set(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    percent: u8,
) -> DaemonResponse {
    handle_ui_event(rc_coord, UiEvent::SetBrightnessPercent(percent));
    let pct = rc_coord.borrow().model.snapshot.brightness_percent;
    DaemonResponse::Ack {
        message: format!("brightness={pct}%"),
    }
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
    if !guard.model.ephemeral {
        guard.backend.send(BackendCommand::ReloadPowerTimers);
    }
    DaemonResponse::Ack {
        message: "power timers reloaded".to_string(),
    }
}

pub(super) fn handle_reload_performance_policy(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
) -> DaemonResponse {
    let guard = rc_coord.borrow();
    if !guard.model.ephemeral {
        guard
            .backend
            .send(BackendCommand::ReloadPerformancePolicy);
    }
    DaemonResponse::Ack {
        message: "performance policy reloaded".to_string(),
    }
}

pub(super) fn handle_record_color_swatch(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    r: u8,
    g: u8,
    b: u8,
) -> DaemonResponse {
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
