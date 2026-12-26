//! Public state/hit-map/frame types, `GreeterBackdropCache`, and single-language copy formatters
//! for `niridesk-greeter::renderer`.

use std::path::Path;

use cairo::ImageSurface;
use gdk_pixbuf::Pixbuf;
use niridesk_backdrop::{BackdropCache, BackdropGradientSpec};
use niridesk_lock::renderer::{RenderError, load_wallpaper_pixbuf};
use niridesk_design::{ResolvedTheme, tr};
use niridesk_ipc::UiLocale;
use niridesk_lock::state_loader::ClockSnapshot;

use crate::ipc::AuthMessageType;
use crate::power::PowerAction;
use crate::power_badge::BatteryStatus;
use crate::session::SessionKind;

/// Active keyboard input focus inside the greeter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GreeterFocus {
    /// Typing into the password / PAM response capsule.
    Password,
    /// Inline editing or cycling the username selector pill.
    Username,
}

/// Pointer hover target for cursor-shape and frosted-glass highlight feedback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoveredTarget {
    UserPill,
    SessionPill,
    InputCapsule,
    SubmitButton,
    RebootPill,
    PowerOffPill,
}

/// Physical-pixel hit-test rectangle produced directly by [`paint_greeter_frame`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct HitRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl HitRect {
    pub fn contains(self, px: f64, py: f64) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.w.is_finite()
            && self.h.is_finite()
            && px.is_finite()
            && py.is_finite()
            && self.w > 0.0
            && self.h > 0.0
            && px >= self.x
            && px <= self.x + self.w
            && py >= self.y
            && py <= self.y + self.h
    }
}

/// Exact physical-pixel interactive regions for pointer hover and click dispatch.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GreeterHitMap {
    pub user_pill: HitRect,
    pub session_pill: HitRect,
    pub input_capsule: HitRect,
    pub submit_button: HitRect,
    pub reboot_pill: HitRect,
    pub poweroff_pill: HitRect,
}

impl GreeterHitMap {
    pub fn hit_test(&self, px: f64, py: f64) -> Option<HoveredTarget> {
        if self.submit_button.contains(px, py) {
            Some(HoveredTarget::SubmitButton)
        } else if self.user_pill.contains(px, py) {
            Some(HoveredTarget::UserPill)
        } else if self.session_pill.contains(px, py) {
            Some(HoveredTarget::SessionPill)
        } else if self.input_capsule.contains(px, py) {
            Some(HoveredTarget::InputCapsule)
        } else if self.reboot_pill.contains(px, py) {
            Some(HoveredTarget::RebootPill)
        } else if self.poweroff_pill.contains(px, py) {
            Some(HoveredTarget::PowerOffPill)
        } else {
            None
        }
    }
}

/// PAM / `greetd` visual banner displayed above the input capsule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PamBanner<'a> {
    pub kind: AuthMessageType,
    pub message: &'a str,
}

/// Interactive visual state of the greeter authentication capsule.
#[derive(Debug, Clone, PartialEq)]
pub enum GreeterAuthVisualState<'a> {
    /// Waiting for password input (`breath_phase` in `0.0..1.0` modulates ring luminescence).
    Idle { breath_phase: f64 },
    /// User has typed `char_count` masked secret characters.
    TypingSecret { char_count: usize },
    /// PAM requested a visible response (e.g., OTP/2FA code) showing typed `text`.
    TypingVisible {
        prompt: &'a str,
        text: &'a str,
    },
    /// Async `greetd` / PAM verification in flight.
    Verifying {
        char_count: usize,
        spinner_phase: f64,
    },
    /// Authentication succeeded and `start_session` is launching the desktop compositor.
    StartingSession { spinner_phase: f64 },
    /// Authentication failed (`shake_offset_px` applies damped horizontal shake).
    Error {
        failed_attempts: u32,
        shake_offset_px: f64,
        detail: Option<&'a str>,
    },
}

/// Complete immutable snapshot of parameters needed to paint one greeter frame.
#[derive(Debug, Clone)]
pub struct GreeterFrameParams<'a> {
    pub theme: &'a ResolvedTheme,
    pub username: &'a str,
    pub multiple_users: bool,
    pub session_name: &'a str,
    pub session_kind: SessionKind,
    pub multiple_sessions: bool,
    pub clock: &'a ClockSnapshot,
    pub focus: GreeterFocus,
    pub auth_state: GreeterAuthVisualState<'a>,
    pub pam_banner: Option<PamBanner<'a>>,
    pub pending_power_confirm: Option<PowerAction>,
    pub hovered: Option<HoveredTarget>,
    pub caps_lock_active: bool,
    pub layout_short_name: Option<&'a str>,
    pub battery: Option<BatteryStatus>,
    pub scale_factor: f64,
    pub locale: UiLocale,
}

/// Pre-rendered full-bleed diffused, vignetted, and triangular-dithered 4K backdrop cached per
/// physical output resolution so interactive keypresses render in `<2ms`.
pub struct GreeterBackdropCache {
    inner: BackdropCache,
}

impl GreeterBackdropCache {
    pub const fn dimensions(&self) -> (i32, i32) {
        self.inner.dimensions()
    }

    pub fn surface(&self) -> &ImageSurface {
        self.inner.surface()
    }

    /// Build the cached physical-pixel backdrop for `(phys_width, phys_height)`.
    pub fn build(
        phys_width: i32,
        phys_height: i32,
        scale_factor: f64,
        theme: &ResolvedTheme,
        wallpaper_path: Option<&Path>,
    ) -> Result<Self, RenderError> {
        let decoded = wallpaper_path.and_then(|p| load_wallpaper_pixbuf(p).ok());
        Self::build_with_pixbuf(phys_width, phys_height, scale_factor, theme, decoded.as_ref())
    }

    /// Build the cached physical-pixel backdrop using a pre-decoded shared `Pixbuf`.
    pub fn build_with_pixbuf(
        phys_width: i32,
        phys_height: i32,
        scale_factor: f64,
        theme: &ResolvedTheme,
        source_pixbuf: Option<&Pixbuf>,
    ) -> Result<Self, RenderError> {
        let inner = BackdropCache::build_with_pixbuf_and_spec(
            phys_width,
            phys_height,
            scale_factor,
            theme,
            source_pixbuf,
            BackdropGradientSpec::GREETER,
        )?;
        Ok(Self { inner })
    }
}

pub(super) fn status_badge_label(
    locale: UiLocale,
    focus: GreeterFocus,
    auth_state: &GreeterAuthVisualState<'_>,
) -> &'static str {
    match auth_state {
        GreeterAuthVisualState::Verifying { .. } => tr(locale, "正在核验身份", "Verifying Credentials"),
        GreeterAuthVisualState::StartingSession { .. } => {
            tr(locale, "正在启动桌面", "Starting Session")
        }
        GreeterAuthVisualState::Error { .. } => tr(locale, "凭据验证未通过", "Authentication Failed"),
        GreeterAuthVisualState::TypingVisible { .. } => {
            tr(locale, "身份核验提示", "Authentication Prompt")
        }
        GreeterAuthVisualState::TypingSecret { .. } => {
            tr(locale, "按 Enter 登录", "Press Enter to Sign In")
        }
        GreeterAuthVisualState::Idle { .. } => match focus {
            GreeterFocus::Username => tr(locale, "切换登录账户", "Switch Account"),
            GreeterFocus::Password => tr(locale, "等待身份验证", "Ready to Sign In"),
        },
    }
}

pub(super) fn capslock_badge_label(locale: UiLocale) -> &'static str {
    tr(locale, "⇪  大写锁定已开启", "⇪  Caps Lock On")
}

pub(super) fn capsule_idle_placeholder(locale: UiLocale, focus: GreeterFocus) -> &'static str {
    match focus {
        GreeterFocus::Username => tr(locale, "按 Enter 确认用户名", "Press Enter to confirm user"),
        GreeterFocus::Password => tr(locale, "输入密码登录", "Enter password to sign in"),
    }
}

pub(super) fn capsule_verifying_label(locale: UiLocale) -> &'static str {
    tr(locale, "正在验证身份…", "Verifying identity…")
}

pub(super) fn capsule_starting_label(locale: UiLocale) -> &'static str {
    tr(locale, "正在启动桌面…", "Launching desktop…")
}

pub(super) fn capsule_error_label(locale: UiLocale) -> &'static str {
    tr(locale, "密码错误，请重新输入", "Incorrect password, try again")
}

/// Maximum characters rendered for an untrusted PAM error detail banner.
const MAX_ERROR_DETAIL_CHARS: usize = 200;

pub(super) fn error_feedback_message(locale: UiLocale, failed_attempts: u32, detail: Option<&str>) -> String {
    if let Some(raw) = detail {
        let clean = super::chrome_widgets::sanitize_display_text(raw, MAX_ERROR_DETAIL_CHARS);
        if !clean.is_empty() {
            let lower = clean.to_ascii_lowercase();
            let is_generic = lower == "authentication failure"
                || lower == "authentication error"
                || lower == "auth_error";
            if !is_generic {
                return clean;
            }
        }
    }
    let attempts = failed_attempts.max(1);
    match locale {
        UiLocale::ZhCn => format!("密码验证未通过，请重试（第 {attempts} 次）"),
        UiLocale::EnUs => format!("Authentication failed, please try again (attempt {attempts})"),
    }
}

pub(super) fn power_confirm_banner_label(locale: UiLocale, action: PowerAction) -> &'static str {
    match action {
        PowerAction::Reboot => tr(
            locale,
            "按 Enter 或再次点击确认重启   ·   Esc 取消",
            "Press Enter or click again to reboot   ·   Esc Cancel",
        ),
        PowerAction::PowerOff => tr(
            locale,
            "按 Enter 或再次点击确认关机   ·   Esc 取消",
            "Press Enter or click again to power off   ·   Esc Cancel",
        ),
    }
}

pub(super) fn footer_hint_label(locale: UiLocale) -> &'static str {
    tr(
        locale,
        "Tab 切换用户   ·   F2 切换桌面   ·   Esc 清空   ·   Enter 登录",
        "Tab User   ·   F2 Session   ·   Esc Clear   ·   Enter Sign In",
    )
}

pub(super) fn reboot_button_label(locale: UiLocale) -> &'static str {
    tr(locale, "重启", "Reboot")
}

pub(super) fn poweroff_button_label(locale: UiLocale) -> &'static str {
    tr(locale, "关机", "Power Off")
}

pub(super) fn top_right_theme_caption(locale: UiLocale, theme: &ResolvedTheme) -> String {
    format!("{}  ·  {}", theme.label(locale), theme.mode.label(locale))
}

/// Enumerate every user-visible UI string rendered by `niridesk-greeter` for automated
/// strict single-language & zero-meta-copy validation.
pub fn collect_greeter_copy(
    locale: UiLocale,
    theme: &ResolvedTheme,
    clock: &ClockSnapshot,
    username: &str,
    session_name: &str,
    failed_attempts: u32,
) -> Vec<String> {
    vec![
        "NiriDesk".to_string(),
        top_right_theme_caption(locale, theme),
        clock.date_subtitle.clone(),
        if username.trim().is_empty() {
            tr(locale, "输入用户名", "Enter Username").to_string()
        } else {
            format!("@{username}")
        },
        session_name.to_string(),
        status_badge_label(
            locale,
            GreeterFocus::Password,
            &GreeterAuthVisualState::Idle { breath_phase: 0.0 },
        )
        .to_string(),
        status_badge_label(
            locale,
            GreeterFocus::Username,
            &GreeterAuthVisualState::Idle { breath_phase: 0.0 },
        )
        .to_string(),
        status_badge_label(
            locale,
            GreeterFocus::Password,
            &GreeterAuthVisualState::TypingSecret { char_count: 4 },
        )
        .to_string(),
        status_badge_label(
            locale,
            GreeterFocus::Password,
            &GreeterAuthVisualState::TypingVisible {
                prompt: "",
                text: "",
            },
        )
        .to_string(),
        status_badge_label(
            locale,
            GreeterFocus::Password,
            &GreeterAuthVisualState::Verifying {
                char_count: 4,
                spinner_phase: 0.2,
            },
        )
        .to_string(),
        status_badge_label(
            locale,
            GreeterFocus::Password,
            &GreeterAuthVisualState::StartingSession { spinner_phase: 0.2 },
        )
        .to_string(),
        status_badge_label(
            locale,
            GreeterFocus::Password,
            &GreeterAuthVisualState::Error {
                failed_attempts,
                shake_offset_px: 0.0,
                detail: None,
            },
        )
        .to_string(),
        capslock_badge_label(locale).to_string(),
        capsule_idle_placeholder(locale, GreeterFocus::Password).to_string(),
        capsule_idle_placeholder(locale, GreeterFocus::Username).to_string(),
        capsule_verifying_label(locale).to_string(),
        capsule_starting_label(locale).to_string(),
        capsule_error_label(locale).to_string(),
        error_feedback_message(locale, failed_attempts, None),
        power_confirm_banner_label(locale, PowerAction::Reboot).to_string(),
        power_confirm_banner_label(locale, PowerAction::PowerOff).to_string(),
        footer_hint_label(locale).to_string(),
        reboot_button_label(locale).to_string(),
        poweroff_button_label(locale).to_string(),
        BatteryStatus::from_percent(42, true).percent_label(),
        BatteryStatus::from_percent(42, true)
            .status_label(locale)
            .to_string(),
        BatteryStatus::from_percent(100, false)
            .status_label(locale)
            .to_string(),
        BatteryStatus::from_percent(15, false)
            .status_label(locale)
            .to_string(),
        BatteryStatus::from_percent(68, false)
            .status_label(locale)
            .to_string(),
    ]
}

