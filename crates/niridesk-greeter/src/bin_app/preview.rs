//! Offscreen PNG preview renderer (`--preview-png` / `--render-preview`) for `niridesk-greeter`.

use std::process::ExitCode;

use niridesk_greeter::{
    AuthMessageType, BatteryStatus, ClockSnapshot, DesktopSession, GreeterAuthVisualState,
    GreeterFocus, GreeterFrameParams, GreeterVisualConfig, LoginUser, PamBanner, PowerAction,
    probe_battery_status, render_greeter_preview_png,
};

use super::cli::CliOptions;

pub(super) fn run_preview_png(
    opts: &CliOptions,
    visual: &GreeterVisualConfig,
    users: &[LoginUser],
    initial_user_idx: usize,
    sessions: &[DesktopSession],
    initial_session_idx: usize,
) -> ExitCode {
    let Some(out_png) = opts.preview_png.as_deref() else {
        return ExitCode::from(2);
    };
    let width = opts.width.unwrap_or(3840);
    let height = opts.height.unwrap_or(2160);
    let scale = opts.scale.unwrap_or(1.25);
    let clock = ClockSnapshot::now_for_locale(visual.locale);
    let active_user = &users[initial_user_idx].username;
    let active_session = &sessions[initial_session_idx];

    let state_str = opts
        .demo_state
        .as_deref()
        .unwrap_or("idle")
        .trim()
        .to_ascii_lowercase();

    let (auth_state, pending_power_confirm) = match state_str.as_str() {
        "typing" => (GreeterAuthVisualState::TypingSecret { char_count: 8 }, None),
        "verifying" => (
            GreeterAuthVisualState::Verifying {
                char_count: 8,
                spinner_phase: 0.2,
            },
            None,
        ),
        "starting" => (
            GreeterAuthVisualState::StartingSession { spinner_phase: 0.4 },
            None,
        ),
        "error" => (
            GreeterAuthVisualState::Error {
                failed_attempts: 1,
                shake_offset_px: -8.0,
                detail: opts.demo_prompt.as_deref(),
            },
            None,
        ),
        "challenge" => (
            GreeterAuthVisualState::TypingVisible {
                prompt: opts.demo_prompt.as_deref().unwrap_or("Verification code:"),
                text: "424242",
            },
            None,
        ),
        "confirm-reboot" => (
            GreeterAuthVisualState::Idle { breath_phase: 0.25 },
            Some(PowerAction::Reboot),
        ),
        "confirm-poweroff" => (
            GreeterAuthVisualState::Idle { breath_phase: 0.25 },
            Some(PowerAction::PowerOff),
        ),
        _ => (GreeterAuthVisualState::Idle { breath_phase: 0.25 }, None),
    };

    let pam_banner = opts.demo_prompt.as_deref().map(|msg| PamBanner {
        kind: if state_str == "error" {
            AuthMessageType::Error
        } else {
            AuthMessageType::Info
        },
        message: msg,
    });

    let battery = opts
        .demo_battery
        .map(|pct| BatteryStatus::from_percent(pct, opts.demo_battery_charging))
        .or_else(probe_battery_status);

    let params = GreeterFrameParams {
        theme: &visual.theme,
        username: active_user,
        multiple_users: users.len() > 1,
        session_name: &active_session.name,
        session_kind: active_session.kind,
        multiple_sessions: sessions.len() > 1,
        clock: &clock,
        focus: GreeterFocus::Password,
        auth_state,
        pam_banner,
        pending_power_confirm,
        hovered: None,
        caps_lock_active: opts.caps_lock,
        layout_short_name: None,
        battery,
        scale_factor: scale,
        locale: visual.locale,
    };

    match render_greeter_preview_png(
        out_png,
        width,
        height,
        visual.wallpaper_path.as_deref(),
        &params,
    ) {
        Ok(_) => {
            let bat_summary = battery
                .map(|b| format!("{}%{}", b.percent, if b.charging { "+" } else { "" }))
                .unwrap_or_else(|| "none".to_string());
            println!(
                "Rendered {}x{} (@{:.2}x, user={}, session={}, preset={}, locale={}, battery={}) greeter preview -> {}",
                width,
                height,
                scale,
                active_user,
                active_session.name,
                visual.theme.preset_id,
                visual.locale.as_code(),
                bat_summary,
                out_png.display()
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("niridesk-greeter: failed to render preview: {err}");
            ExitCode::from(1)
        }
    }
}
