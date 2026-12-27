//! Pure localized formatters and layout constants for Domain 4 `mixer_guard/`.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::AudioGuardStatus;

use crate::domains::BadgeKind;

/// Fixed width of a per-app stream slider so long app titles ellipsize instead of squeezing it.
pub(super) const STREAM_SLIDER_WIDTH: i32 = 160;

/// Closed-state character budget of the per-stream output route DropDown.
pub(super) const ROUTE_DROPDOWN_MAX_CHARS: i32 = 18;

pub(super) fn format_stream_count(count: usize, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!("{count} 个活动音频流"),
        UiLocale::EnUs if count == 1 => "1 Active Stream".to_string(),
        UiLocale::EnUs => format!("{count} Active Streams"),
    }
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

/// One-line live caption under the quantum row: current frames, sample rate and buffer latency.
pub(super) fn format_quantum_caption(quantum: u32, rate_hz: u32, locale: UiLocale) -> String {
    let ms = f64::from(quantum) * 1000.0 / f64::from(rate_hz.max(1));
    match locale {
        UiLocale::ZhCn => format!("当前 {quantum} 帧 · {rate_hz} Hz · 延迟 {ms:.1}ms"),
        UiLocale::EnUs => format!("Now {quantum} frames · {rate_hz} Hz · {ms:.1}ms latency"),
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
    let ms = f64::from(q) * 1000.0 / f64::from(rate_hz.max(1));
    match (q, locale) {
        (256, UiLocale::ZhCn) => format!("256 ({ms:.1}ms 超低延迟)"),
        (256, UiLocale::EnUs) => format!("256 ({ms:.1}ms Ultra-Low)"),
        (512, UiLocale::ZhCn) => format!("512 ({ms:.1}ms 均衡)"),
        (512, UiLocale::EnUs) => format!("512 ({ms:.1}ms Balanced)"),
        (1024, UiLocale::ZhCn) => format!("1024 ({ms:.1}ms 节能)"),
        (1024, UiLocale::EnUs) => format!("1024 ({ms:.1}ms Power-Save)"),
        (_, UiLocale::ZhCn) => format!("{q} ({ms:.1}ms 自定义)"),
        (_, UiLocale::EnUs) => format!("{q} ({ms:.1}ms Custom)"),
    }
}

pub(super) fn format_audio_guard_badge(
    st: &AudioGuardStatus,
    loc: UiLocale,
) -> (BadgeKind, &'static str) {
    if st.has_underbuffered_high_rate_usb() {
        (BadgeKind::Warn, tr(loc, "建议开启", "Recommended"))
    } else if st.is_enabled() {
        (BadgeKind::Ok, tr(loc, "已保护", "Protected"))
    } else {
        (BadgeKind::Neutral, tr(loc, "默认缓冲", "Default"))
    }
}

pub(super) fn format_audio_guard_hw_summary(st: &AudioGuardStatus, loc: UiLocale) -> Option<String> {
    if st.high_rate_usb_sinks.is_empty() {
        return None;
    }
    let parts: Vec<String> = st
        .high_rate_usb_sinks
        .iter()
        .map(|s| {
            let khz = f64::from(s.hardware_rate_hz) / 1000.0;
            let raw_ms = s.current_headroom_ms();
            let ms = if raw_ms.is_finite() {
                raw_ms.max(0.0)
            } else {
                0.0
            };
            match loc {
                UiLocale::ZhCn => format!(
                    "{} ({:.0} kHz · 余量 {:.1} ms · 断流 {})",
                    s.display_name, khz, ms, s.xrun_errors
                ),
                UiLocale::EnUs => format!(
                    "{} ({:.0} kHz · headroom {:.1} ms · ERR {})",
                    s.display_name, khz, ms, s.xrun_errors
                ),
            }
        })
        .collect();
    Some(parts.join(" · "))
}
