//! Auth visual state, frame parameters, PAM error sanitizer, localized copy formatters, and
//! pulse/shake animation curves for `niridesk-lock::renderer`.

use std::f64::consts::{PI, TAU};

use niridesk_design::tokens::is_bidi_format_char;
use niridesk_design::{ResolvedTheme, tr};
use niridesk_ipc::UiLocale;

use crate::media_status::{BatterySnapshot, MediaControlAction, NowPlayingSnapshot};
use crate::state_loader::ClockSnapshot;

/// Interactive state of the lower-third tactile password ring.
#[derive(Debug, Clone, PartialEq)]
pub enum AuthVisualState {
    /// Waiting for input (`breath_phase` in `0.0..1.0` modulates subtle ring luminescence).
    Idle { breath_phase: f64 },
    /// User has typed `char_count` masked Unicode characters.
    Typing { char_count: usize },
    /// Async PAM check in flight (`spinner_phase` in `0.0..1.0` rotates emerald arc).
    Verifying {
        char_count: usize,
        spinner_phase: f64,
    },
    /// PAM rejected the password (`shake_offset_px` applies damped horizontal shake).
    Error {
        failed_attempts: u32,
        shake_offset_px: f64,
    },
}

/// Optional live hardware battery & privacy-safe MPRIS media chrome for a lockscreen frame.
#[derive(Debug, Default, Clone, Copy)]
pub struct LockFrameExtras<'a> {
    pub battery: Option<&'a BatterySnapshot>,
    pub media: Option<&'a NowPlayingSnapshot>,
    pub hovered_media_btn: Option<MediaControlAction>,
}

/// Complete immutable snapshot of parameters needed to paint a lockscreen frame.
#[derive(Debug, Clone)]
pub struct LockFrameParams<'a> {
    pub theme: &'a ResolvedTheme,
    pub username: &'a str,
    pub clock: &'a ClockSnapshot,
    pub auth_state: AuthVisualState,
    pub caps_lock_active: bool,
    pub layout_short_name: Option<&'a str>,
    pub scale_factor: f64,
    pub locale: UiLocale,
}

pub(super) fn status_badge_label(locale: UiLocale, auth_state: &AuthVisualState) -> &'static str {
    match auth_state {
        AuthVisualState::Verifying { .. } => tr(locale, "正在核验身份", "Verifying Credentials"),
        AuthVisualState::Error { .. } => tr(locale, "凭据验证未通过", "Authentication Failed"),
        AuthVisualState::Typing { .. } => tr(locale, "按 Enter 解锁", "Press Enter to Unlock"),
        AuthVisualState::Idle { .. } => tr(locale, "已安全锁定", "Session Locked"),
    }
}

pub(super) fn capslock_badge_label(locale: UiLocale) -> &'static str {
    tr(locale, "⇪  大写锁定已开启", "⇪  Caps Lock On")
}

pub(super) fn capsule_idle_placeholder(locale: UiLocale) -> &'static str {
    tr(locale, "输入密码解锁", "Enter password to unlock")
}

pub(super) fn capsule_verifying_label(locale: UiLocale) -> &'static str {
    tr(locale, "正在验证身份…", "Verifying identity…")
}

pub(super) fn capsule_error_label(locale: UiLocale) -> &'static str {
    tr(locale, "密码错误，请重新输入", "Incorrect password, try again")
}

pub(super) fn error_feedback_message(locale: UiLocale, failed_attempts: u32) -> String {
    let attempts = failed_attempts.max(1);
    match locale {
        UiLocale::ZhCn => format!("密码验证未通过，请重试（第 {attempts} 次）"),
        UiLocale::EnUs => format!("Authentication failed, please try again (attempt {attempts})"),
    }
}

/// Map a raw `LockAuthError` / PAM status string into a clean, single-language, non-sensitive
/// user-facing message explaining actionable failure causes (lockout, expiry, missing user,
/// worker spawn failure) without ever echoing unexpected raw text that could leak sensitive state.
pub fn sanitize_pam_error_message(locale: UiLocale, raw: &str) -> Option<String> {
    let clean: String = raw
        .chars()
        .filter(|&c| !c.is_control() && !is_bidi_format_char(c))
        .take(240)
        .collect::<String>()
        .to_ascii_lowercase();
    if clean.trim().is_empty() {
        return None;
    }

    if clean.contains("faillock")
        || clean.contains("account locked")
        || clean.contains("locked out")
        || clean.contains("too many failed")
        || clean.contains("temporarily locked")
    {
        return Some(
            tr(
                locale,
                "账户已被临时锁定，请稍后再试或切换终端检查",
                "Account temporarily locked; wait and retry or check from a TTY",
            )
            .to_string(),
        );
    }
    if clean.contains("expired") || clean.contains("must change") || clean.contains("new_authtok") {
        return Some(
            tr(
                locale,
                "密码或账户已过期，请切换终端更新凭据",
                "Password or account expired; update credentials from a TTY",
            )
            .to_string(),
        );
    }
    if clean.contains("maxtries") || clean.contains("maximum number of tries") {
        return Some(
            tr(
                locale,
                "已达到最大验证次数，请稍后再试",
                "Maximum verification attempts reached; try again later",
            )
            .to_string(),
        );
    }
    if clean.contains("unable to resolve current posix username")
        || clean.contains("missingusername")
    {
        return Some(
            tr(
                locale,
                "无法解析当前系统用户名，无法启动认证",
                "Unable to resolve current Unix username for authentication",
            )
            .to_string(),
        );
    }
    if clean.contains("failed to spawn") || clean.contains("thread") {
        return Some(
            tr(
                locale,
                "无法创建认证线程，请检查系统资源后重试",
                "Could not start authentication worker; check system resources and retry",
            )
            .to_string(),
        );
    }
    if clean.contains("pam service") || clean.contains("module is unknown") {
        return Some(
            tr(
                locale,
                "系统认证服务配置异常，请检查认证模块",
                "Authentication service error; verify system PAM configuration",
            )
            .to_string(),
        );
    }
    None
}

pub(super) fn footer_hint_label(locale: UiLocale, username: &str) -> String {
    match locale {
        UiLocale::ZhCn => format!("@{username}   ·   Esc 清空   ·   Enter 解锁"),
        UiLocale::EnUs => format!("@{username}   ·   Esc Clear   ·   Enter Unlock"),
    }
}

pub(super) fn top_right_theme_caption(locale: UiLocale, theme: &ResolvedTheme) -> String {
    format!("{}  ·  {}", theme.label(locale), theme.mode.label(locale))
}

/// Enumerate every user-visible UI string rendered by `niridesk-lock` for automated
/// single-language & zero-meta-copy verification.
pub fn collect_lockscreen_copy(
    locale: UiLocale,
    theme: &ResolvedTheme,
    clock: &ClockSnapshot,
    username: &str,
    failed_attempts: u32,
) -> Vec<String> {
    vec![
        "NiriDesk".to_string(),
        top_right_theme_caption(locale, theme),
        clock.date_subtitle.clone(),
        status_badge_label(locale, &AuthVisualState::Idle { breath_phase: 0.0 }).to_string(),
        status_badge_label(locale, &AuthVisualState::Typing { char_count: 4 }).to_string(),
        status_badge_label(
            locale,
            &AuthVisualState::Verifying {
                char_count: 4,
                spinner_phase: 0.2,
            },
        )
        .to_string(),
        status_badge_label(
            locale,
            &AuthVisualState::Error {
                failed_attempts,
                shake_offset_px: 0.0,
            },
        )
        .to_string(),
        capslock_badge_label(locale).to_string(),
        capsule_idle_placeholder(locale).to_string(),
        capsule_verifying_label(locale).to_string(),
        capsule_error_label(locale).to_string(),
        error_feedback_message(locale, failed_attempts),
        footer_hint_label(locale, username),
        tr(locale, "未知曲目", "Untitled Track").to_string(),
        tr(locale, "正在播放", "Playing").to_string(),
        tr(locale, "已暂停", "Paused").to_string(),
        tr(locale, "正在充电", "Charging").to_string(),
        tr(locale, "电池供电", "On Battery").to_string(),
        tr(locale, "已充满", "Fully Charged").to_string(),
    ]
}

/// Smooth normalized `[0.0, 1.0]` pulse factor for PAM verifying halo & ring animation.
pub fn verifying_pulse_factor(phase: f64, reduced_motion: bool) -> f64 {
    if reduced_motion || !phase.is_finite() {
        return 0.5;
    }
    0.5 - 0.5 * (phase.rem_euclid(1.0) * TAU).cos()
}

/// Damped sinusoidal horizontal shake offset (in logical px) after a failed PAM attempt.
pub fn error_shake_offset_px(
    elapsed_secs: f64,
    shake_duration_secs: f64,
    reduced_motion: bool,
) -> f64 {
    if reduced_motion
        || !elapsed_secs.is_finite()
        || elapsed_secs < 0.0
        || !shake_duration_secs.is_finite()
        || shake_duration_secs <= 0.0
        || elapsed_secs >= shake_duration_secs
    {
        return 0.0;
    }
    let u = elapsed_secs / shake_duration_secs;
    16.0 * (-4.2 * u).exp() * (u * 4.0 * PI).sin()
}

