//! Pure formatting and fallback helpers for Card `"appearance-timezone"`.
//!
//! - **Owns**: Initial timezone default resolution (`resolve_timezone_defaults`), NTP badge
//!   state mapping (`ntp_badge_spec`), `PolkitOutcome`, and dual-locale Polkit confirmation /
//!   status message builders.
//! - **Does NOT own**: GTK widget creation (`layout.rs`), async/signal wiring (`wiring.rs`), or
//!   dual-clock preview formatting (`super::super::timezone_controls`).
//! - **Fault-isolation & safety boundaries**: Pure, side-effect-free logic with no GTK runtime or
//!   display-server dependency; keeps `zh_CN` and `en_US` strings strictly single-language.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::BadgeKind;
use crate::domains::sanitize::{is_bidi_or_invisible_format, sanitize_single_line};

/// RFC-1123 hostname maximum length used to bound confirmation dialog display text.
const HOSTNAME_DISPLAY_MAX_CHARS: usize = 63;

/// Outcome bucket for privileged Polkit identity/NTP mutations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PolkitOutcome {
    Applied,
    Unauthorized,
    Failed,
}

/// Normalized badge tone and label text for NTP synchronization state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct NtpBadgeSpec {
    pub(super) kind: BadgeKind,
    pub(super) text: &'static str,
}

/// Status-label error flag paired with its localized user-facing message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct StatusFeedback {
    pub(super) is_error: bool,
    pub(super) message: &'static str,
}

/// Resolved startup values for OS timezone, sync toggle, bar clock timezone, and zone list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ResolvedTimezones {
    pub(super) system_tz: String,
    pub(super) sync_system_tz: bool,
    pub(super) clock_tz: String,
    pub(super) available_zones: Vec<String>,
}

/// Trim a timezone value and reject empty strings or any control / canonical Bidi character.
fn normalize_timezone(raw: &str) -> Option<String> {
    let trimmed = raw.trim_matches(' ');
    if trimmed.is_empty() || trimmed.len() > 64 || trimmed.starts_with('/') || trimmed.ends_with('/') || trimmed.contains("//") || !trimmed.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"/+-_".contains(&byte))
        || trimmed
            .chars()
            .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
    {
        return None;
    }
    Some(trimmed.to_string())
}

/// Never turn an unknown system time zone into a claimed UTC selection.
pub(super) fn resolve_timezone_defaults(
    raw_sys_tz: &str,
    sync_system_tz: bool,
    raw_clock_tz: &str,
    available: &[String],
) -> ResolvedTimezones {
    let system_tz = normalize_timezone(raw_sys_tz).unwrap_or_default();
    let clock_tz = normalize_timezone(raw_clock_tz).unwrap_or_else(|| system_tz.clone());
    let available_zones = available.iter().filter_map(|name| normalize_timezone(name)).collect();
    ResolvedTimezones {
        system_tz,
        sync_system_tz,
        clock_tz,
        available_zones,
    }
}

/// Map probed `(ntp_enabled, ntp_synchronized)` flags to badge semantics and label copy.
pub(super) fn ntp_badge_spec(
    enabled: Option<bool>,
    synced: Option<bool>,
    loc: UiLocale,
) -> NtpBadgeSpec {
    match (enabled, synced) {
        (Some(true), Some(true)) => NtpBadgeSpec {
            kind: BadgeKind::Ok,
            text: tr(loc, "已同步", "Synchronized"),
        },
        (Some(true), _) => NtpBadgeSpec {
            kind: BadgeKind::Accent,
            text: tr(loc, "运行中", "Running"),
        },
        (Some(false), _) => NtpBadgeSpec {
            kind: BadgeKind::Neutral,
            text: tr(loc, "已停止", "Stopped"),
        },
        (None, _) => NtpBadgeSpec {
            kind: BadgeKind::Warn,
            text: tr(loc, "未读取", "Not read"),
        },
    }
}

/// Build status-line and toast feedback after toggling OS network time synchronization.
pub(super) fn ntp_toggle_feedback(
    outcome: PolkitOutcome,
    effective: bool,
    loc: UiLocale,
) -> StatusFeedback {
    match outcome {
        PolkitOutcome::Applied => StatusFeedback {
            is_error: false,
            message: if effective {
                tr(
                    loc,
                    "校时服务已启动，开机设置未变。",
                    "Time service started. Boot settings are unchanged.",
                )
            } else {
                tr(
                    loc,
                    "校时服务已停止，开机设置未变。",
                    "Time service stopped. Boot settings are unchanged.",
                )
            },
        },
        PolkitOutcome::Unauthorized => StatusFeedback {
            is_error: false,
            message: tr(
                loc,
                "未获得更改网络校时的授权。",
                "Authorization was not granted for network time sync.",
            ),
        },
        PolkitOutcome::Failed => StatusFeedback {
            is_error: true,
            message: tr(
                loc,
                "无法核对校时服务。请稍后再读。",
                "Could not check the time service. Try again later.",
            ),
        },
    }
}

/// Build the localized confirmation body for changing the system hostname.
pub(super) fn hostname_confirm_body(clean: &str, loc: UiLocale) -> String {
    let safe = sanitize_single_line(clean, HOSTNAME_DISPLAY_MAX_CHARS);
    match loc {
        UiLocale::ZhCn => {
            format!("即将通过系统鉴权将本机主机名更改为 “{safe}”。是否继续？")
        }
        UiLocale::EnUs => {
            format!("Change system hostname to \"{safe}\" via Polkit authentication?")
        }
    }
}

/// Build status-line and toast feedback after applying a new system hostname.
pub(super) fn hostname_apply_feedback(outcome: PolkitOutcome, loc: UiLocale) -> StatusFeedback {
    match outcome {
        PolkitOutcome::Applied => StatusFeedback {
            is_error: false,
            message: tr(
                loc,
                "系统主机名已更新生效。",
                "System hostname updated.",
            ),
        },
        PolkitOutcome::Unauthorized => StatusFeedback {
            is_error: false,
            message: tr(
                loc,
                "未获得更改系统主机名的授权。",
                "Authorization was not granted for the hostname change.",
            ),
        },
        PolkitOutcome::Failed => StatusFeedback {
            is_error: true,
            message: tr(
                loc,
                "无法核对主机名。请稍后再读。",
                "Could not check the hostname. Try again later.",
            ),
        },
    }
}
