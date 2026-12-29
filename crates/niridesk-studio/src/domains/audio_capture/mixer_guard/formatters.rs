//! Pure localized formatters and layout constants for Domain 4 `mixer_guard/`.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{AudioGuardStatus, AudioSnapshot};

use crate::domains::BadgeKind;

/// Fixed width of a per-app stream slider so long app titles ellipsize instead of squeezing it.
pub(super) const STREAM_SLIDER_WIDTH: i32 = 160;

/// Closed-state character budget of the per-stream output route DropDown.
pub(super) const ROUTE_DROPDOWN_MAX_CHARS: i32 = 18;

pub(super) fn format_stream_count(snapshot: &AudioSnapshot, locale: UiLocale) -> String {
    if !snapshot.connected() {
        return "—".into();
    }
    // A paused (corked) stream can still be routed. Count the visible rows.
    playback_count(snapshot.sink_inputs.len(), locale)
}

pub(super) fn playback_count(count: usize, locale: UiLocale) -> String {
    let suffix = if count == 1 {
        tr(locale, "个播放流", "playback stream")
    } else {
        tr(locale, "个播放流", "playback streams")
    };
    format!("{count} {suffix}")
}

/// Short segmented label for a quantum choice (full latency description lives in the tooltip).
pub(super) fn format_quantum_short_label(q_opt: Option<u32>, locale: UiLocale) -> &'static str {
    match q_opt {
        None => tr(locale, "自动", "Auto"),
        Some(256) => "256",
        Some(512) => "512",
        Some(1024) => "1024",
        Some(_) => tr(locale, "自定义", "Custom"),
    }
}

/// One buffer duration is a nominal calculation, not measured end-to-end latency.
pub(super) fn format_quantum_caption(quantum: u32, rate_hz: u32, locale: UiLocale) -> String {
    if quantum == 0 || rate_hz == 0 {
        return tr(locale, "缓冲数据不可用", "Buffer data unavailable").to_owned();
    }
    let ms = f64::from(quantum) * 1000.0 / f64::from(rate_hz);
    match locale {
        UiLocale::ZhCn => format!("{quantum} 帧 · {rate_hz} Hz · 每周期约 {ms:.1}ms"),
        UiLocale::EnUs => format!("{quantum} frames · {rate_hz} Hz · {ms:.1}ms per buffer"),
    }
}

pub(super) fn format_quantum_choice_label(
    q_opt: Option<u32>,
    rate_hz: u32,
    locale: UiLocale,
) -> String {
    let Some(q) = q_opt else {
        return tr(locale, "自动适应", "Automatic").to_string();
    };
    if rate_hz == 0 || q == 0 {
        return tr(locale, "缓冲数据不可用", "Buffer data unavailable").to_owned();
    }
    let ms = f64::from(q) * 1000.0 / f64::from(rate_hz);
    match locale {
        UiLocale::ZhCn => format!("{q} 帧 · 每周期约 {ms:.1}ms"),
        UiLocale::EnUs => format!("{q} frames · {ms:.1}ms per buffer"),
    }
}

pub(super) fn format_audio_guard_badge(
    st: &AudioGuardStatus,
    loc: UiLocale,
) -> (BadgeKind, &'static str) {
    if st.has_underbuffered_high_rate_usb() {
        (BadgeKind::Warn, tr(loc, "缓冲余量不足", "Low headroom"))
    } else if !st.high_rate_usb_sinks.is_empty() {
        (
            BadgeKind::Ok,
            tr(loc, "缓冲余量充足", "Sufficient headroom"),
        )
    } else {
        (
            BadgeKind::Neutral,
            tr(loc, "未检测到设备", "No device detected"),
        )
    }
}

pub(super) fn format_audio_guard_hw_summary(
    st: &AudioGuardStatus,
    loc: UiLocale,
) -> Option<String> {
    if st.high_rate_usb_sinks.is_empty() {
        return None;
    }
    let parts: Vec<String> = st
        .high_rate_usb_sinks
        .iter()
        .map(|s| {
            let khz = f64::from(s.hardware_rate_hz) / 1000.0;
            let rate = if s.hardware_rate_hz.is_multiple_of(1000) {
                format!("{khz:.0}")
            } else {
                format!("{khz:.1}")
            };
            let raw_ms = s.current_headroom_ms();
            let ms = if raw_ms.is_finite() {
                raw_ms.max(0.0)
            } else {
                0.0
            };
            let sample = s
                .xrun_errors
                .map(|n| n.to_string())
                .unwrap_or_else(|| tr(loc, "未知", "unknown").to_owned());
            match loc {
                UiLocale::ZhCn => format!(
                    "{} ({} kHz · 余量 {:.1} ms · 断流 {})",
                    s.display_name, rate, ms, sample
                ),
                UiLocale::EnUs => format!(
                    "{} ({} kHz · headroom {:.1} ms · ERR {})",
                    s.display_name, rate, ms, sample
                ),
            }
        })
        .collect();
    Some(parts.join(" · "))
}
