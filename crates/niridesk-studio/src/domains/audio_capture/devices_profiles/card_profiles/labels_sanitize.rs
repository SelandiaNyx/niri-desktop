//! Pure label formatting, display sanitization, and monotonic generation helpers for
//! Domain 4 Card 2 (`"audio-card-profiles"`).
//!
//! - **Owns**: [`sanitize_display_text`], [`format_card_count_badge`],
//!   [`localize_card_profile_label`], subtitle/dropdown/toast formatters, [`topology_signature`],
//!   and monotonic sequence helpers ([`advance_generation`], [`is_current_generation`]).
//! - **Does NOT own**: GTK widgets, async PipeWire/Pulse invocations, or raw backend card/profile
//!   identifiers (raw `card_info.name` and `profile.name` are always passed unmodified to
//!   `niridesk_sys::set_card_profile`).
//! - **Safety & boundaries**: Pure, side-effect-free, zero `unsafe`, zero panicking paths.
//!   Display sanitization collapses `\r`, `\n`, `\t`, and non-control whitespace **before**
//!   filtering `is_control()`, strips Unicode Bidi overrides/isolates/marks and C0/C1 controls,
//!   and trims trailing spaces before appending `'…'`.

use std::cell::Cell;

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AudioCardInfo, AudioCardProfileInfo, AudioCardsProbe, AudioSnapshot, BluetoothCodecKind,
};

use crate::domains::BadgeKind;

/// Maximum displayed chars (including trailing `'…'`) for hardware card descriptions.
pub(super) const CARD_DESC_MAX_CHARS: usize = 128;
/// Maximum displayed chars (including trailing `'…'`) for Bluetooth MAC/address captions.
pub(super) const BT_ADDR_MAX_CHARS: usize = 64;
/// Maximum displayed chars (including trailing `'…'`) for unlocalized profile names/descriptions.
pub(super) const PROFILE_LABEL_MAX_CHARS: usize = 128;
/// Maximum displayed chars (including trailing `'…'`) for IPC/backend error payloads in toasts.
pub(super) const TOAST_ERROR_MAX_CHARS: usize = 200;

/// Returns `true` for Unicode Bidi overrides, isolates, marks, and invisible format controls that
/// bypass `char::is_control()` and can spoof visual order inside GTK labels, dropdown popups,
/// tooltips, or toast notifications.
const fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Sanitize untrusted external text (Pulse/PipeWire descriptions, profile names, BT addresses,
/// error payloads) strictly at the UI display boundary.
///
/// - Collapses `\r`, `\n`, `\t`, and non-control whitespace runs into a single ASCII space
///   **before** checking `is_control()`, trimming leading and trailing spaces.
/// - Strips Unicode Bidi overrides/isolates/marks and remaining C0/C1 control characters.
/// - Truncates to `max_chars` Unicode scalar values ending with `'…'`, trimming any trailing
///   space immediately before `'…'`.
pub(super) fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut cleaned = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut prev_space = true;
    let mut truncated = false;

    for c in raw.chars() {
        if matches!(c, '\r' | '\n' | '\t') || (!c.is_control() && c.is_whitespace()) {
            prev_space = true;
            continue;
        }
        if is_bidi_format_char(c) || c.is_control() {
            continue;
        }
        let need_space = prev_space && !cleaned.is_empty();
        let need = usize::from(need_space) + 1;
        if out_len.saturating_add(need) > max_chars {
            truncated = true;
            break;
        }
        if need_space {
            cleaned.push(' ');
            out_len += 1;
        }
        cleaned.push(c);
        out_len += 1;
        prev_space = false;
    }

    if !truncated {
        return cleaned;
    }

    while out_len >= max_chars && cleaned.pop().is_some() {
        out_len -= 1;
    }
    while cleaned.ends_with(' ') {
        cleaned.pop();
    }
    cleaned.push('…');
    cleaned
}

/// Advance a monotonic `u64` refresh/action generation counter and return the newly issued token.
///
/// Uses `wrapping_add(1)` so the counter never stalls even across hypothetical wraparound; callers
/// compare equality with [`is_current_generation`] rather than `<`.
pub(super) fn advance_generation(seq: &Cell<u64>) -> u64 {
    let next = seq.get().wrapping_add(1);
    seq.set(next);
    next
}

/// Returns `true` only when `issued` matches the latest generation stored in `seq`.
pub(super) fn is_current_generation(seq: &Cell<u64>, issued: u64) -> bool {
    seq.get() == issued
}

/// Build a comparable sink/source name signature to detect audio topology changes (e.g. BT plug).
pub(super) fn topology_signature(snap: &AudioSnapshot) -> Vec<String> {
    let mut sig: Vec<String> = snap.sinks.iter().map(|s| s.name.clone()).collect();
    sig.extend(
        snap.sources
            .iter()
            .filter(|s| !s.is_monitor)
            .map(|s| s.name.clone()),
    );
    sig
}

pub(in crate::domains::audio_capture) fn format_card_count_badge(
    probe: &AudioCardsProbe,
    loc: UiLocale,
) -> (BadgeKind, String) {
    if !probe.pactl_available {
        (
            BadgeKind::Warn,
            tr(loc, "音频控制工具缺失", "pactl Unavailable").to_string(),
        )
    } else if !probe.pipewire_online {
        (
            BadgeKind::Warn,
            tr(loc, "PipeWire 离线", "PipeWire Offline").to_string(),
        )
    } else {
        let bt_count = probe.cards.iter().filter(|c| c.is_bluetooth()).count();
        let txt = match (loc, bt_count) {
            (UiLocale::ZhCn, 0) => format!("{} 张声卡", probe.cards.len()),
            (UiLocale::ZhCn, b) => format!("{} 张声卡 · {b} 蓝牙", probe.cards.len()),
            (UiLocale::EnUs, 0) => format!("{} Cards", probe.cards.len()),
            (UiLocale::EnUs, b) => format!("{} Cards · {b} BT", probe.cards.len()),
        };
        (BadgeKind::Accent, txt)
    }
}

/// Format an `AudioCardProfileInfo` strictly in the active single language.
/// Returns `(localized_label, needs_user_content_class)` so exotic vendor profile names still
/// pass strict `validate_single_language_copy` without leaking untranslated English words.
pub(in crate::domains::audio_capture) fn localize_card_profile_label(
    profile: &AudioCardProfileInfo,
    loc: UiLocale,
) -> (String, bool) {
    let name_low = profile.name.trim().to_ascii_lowercase();
    if name_low == "off" {
        return (tr(loc, "已关闭", "Off").to_string(), false);
    }
    if name_low == "pro-audio" {
        return (
            tr(loc, "专业音频模式", "Pro Audio").to_string(),
            false,
        );
    }
    if let Some(codec) = profile.bluetooth_codec {
        let label = match (codec, loc) {
            (BluetoothCodecKind::Ldac, UiLocale::ZhCn) => "高解析音频 (A2DP · LDAC)",
            (BluetoothCodecKind::Ldac, UiLocale::EnUs) => "High Fidelity (A2DP · LDAC)",
            (BluetoothCodecKind::AptxHd, UiLocale::ZhCn) => "高清音频 (A2DP · aptX-HD)",
            (BluetoothCodecKind::AptxHd, UiLocale::EnUs) => "High Fidelity (A2DP · aptX-HD)",
            (BluetoothCodecKind::Aptx, UiLocale::ZhCn) => "低延迟音频 (A2DP · aptX)",
            (BluetoothCodecKind::Aptx, UiLocale::EnUs) => "High Fidelity (A2DP · aptX)",
            (BluetoothCodecKind::Aac, UiLocale::ZhCn) => "高品质音频 (A2DP · AAC)",
            (BluetoothCodecKind::Aac, UiLocale::EnUs) => "High Fidelity (A2DP · AAC)",
            (BluetoothCodecKind::SbcXq, UiLocale::ZhCn) => "增强带宽 (A2DP · SBC-XQ)",
            (BluetoothCodecKind::SbcXq, UiLocale::EnUs) => "High Fidelity (A2DP · SBC-XQ)",
            (BluetoothCodecKind::Sbc, UiLocale::ZhCn) => "标准兼容 (A2DP · SBC)",
            (BluetoothCodecKind::Sbc, UiLocale::EnUs) => "Standard Playback (A2DP · SBC)",
            (BluetoothCodecKind::HeadsetUnit, UiLocale::ZhCn) => "语音通话模式 (HFP/HSP)",
            (BluetoothCodecKind::HeadsetUnit, UiLocale::EnUs) => "Handsfree Headset (HFP/HSP)",
            (BluetoothCodecKind::Other, UiLocale::ZhCn) => "蓝牙立体声 (A2DP)",
            (BluetoothCodecKind::Other, UiLocale::EnUs) => "Bluetooth Stereo (A2DP)",
        };
        return (label.to_string(), false);
    }

    if name_low.contains("hdmi") {
        let has_in = name_low.contains("+input:");
        let txt = if name_low.contains("surround71") || name_low.contains("surround-71") {
            if has_in {
                tr(loc, "HDMI/DP 7.1 环绕输出 + 麦克风", "HDMI/DP Surround 7.1 + Input")
            } else {
                tr(loc, "HDMI/DP 7.1 环绕声输出", "HDMI/DP Surround 7.1")
            }
        } else if name_low.contains("surround") {
            if has_in {
                tr(loc, "HDMI/DP 5.1 环绕输出 + 麦克风", "HDMI/DP Surround 5.1 + Input")
            } else {
                tr(loc, "HDMI/DP 5.1 环绕声输出", "HDMI/DP Surround 5.1")
            }
        } else if has_in {
            tr(loc, "HDMI/DP 数字立体声 + 麦克风", "HDMI/DP Digital Stereo + Input")
        } else {
            tr(loc, "HDMI/DP 数字立体声输出", "HDMI/DP Digital Stereo")
        };
        let suffix = name_low
            .split("extra")
            .nth(1)
            .and_then(|s| s.split('+').next())
            .and_then(|n| n.parse::<u32>().ok())
            .map(|n| n + 1);
        return match suffix {
            Some(port_num) => (format!("{txt} #{port_num}"), false),
            None => (txt.to_string(), false),
        };
    }

    if name_low.contains("iec958") || name_low.contains("spdif") {
        let txt = if name_low.contains("ac3") {
            tr(loc, "数字光纤 5.1 环绕输出", "Digital Optical 5.1 (IEC958)")
        } else if name_low.contains("+input:") {
            tr(loc, "数字光纤立体声双工", "Digital Optical Duplex (IEC958)")
        } else {
            tr(loc, "数字光纤立体声输出", "Digital Optical Output (IEC958)")
        };
        return (txt.to_string(), false);
    }

    if name_low == "output:analog-stereo+input:analog-stereo" {
        return (
            tr(loc, "模拟立体声双工 (输出 + 麦克风)", "Analog Stereo Duplex").to_string(),
            false,
        );
    }
    if name_low == "output:analog-stereo" {
        return (
            tr(loc, "模拟立体声输出", "Analog Stereo Output").to_string(),
            false,
        );
    }
    if name_low == "input:analog-stereo" {
        return (
            tr(loc, "模拟立体声麦克风输入", "Analog Stereo Input").to_string(),
            false,
        );
    }
    if name_low.contains("analog-surround") {
        let ch = if name_low.contains("51") {
            "5.1"
        } else if name_low.contains("41") {
            "4.1"
        } else if name_low.contains("40") {
            "4.0"
        } else if name_low.contains("21") {
            "2.1"
        } else {
            "5.1"
        };
        let txt = match (loc, name_low.contains("+input:")) {
            (UiLocale::ZhCn, true) => format!("模拟 {ch} 环绕输出 + 麦克风"),
            (UiLocale::ZhCn, false) => format!("模拟 {ch} 环绕声输出"),
            (UiLocale::EnUs, true) => format!("Analog Surround {ch} + Input"),
            (UiLocale::EnUs, false) => format!("Analog Surround {ch}"),
        };
        return (txt, false);
    }

    let safe_desc = sanitize_display_text(&profile.description, PROFILE_LABEL_MAX_CHARS);
    if !safe_desc.is_empty() {
        return (safe_desc, true);
    }
    let safe_name = sanitize_display_text(&profile.name, PROFILE_LABEL_MAX_CHARS);
    (safe_name, true)
}

/// Sanitize a card title for display without altering `card_info.name` used by backend calls.
pub(super) fn sanitize_card_title(card_info: &AudioCardInfo) -> String {
    let safe_desc = sanitize_display_text(&card_info.description, CARD_DESC_MAX_CHARS);
    if !safe_desc.is_empty() {
        safe_desc
    } else {
        sanitize_display_text(&card_info.name, CARD_DESC_MAX_CHARS)
    }
}

/// Build the card subtitle and whether it contains user/vendor content needing `.nd-user-content`.
pub(super) fn format_card_subtitle(card_info: &AudioCardInfo, loc: UiLocale) -> (String, bool) {
    let mut sub_parts: Vec<String> = vec![card_info.bus.label(loc.is_zh()).to_string()];
    let mut sub_is_user = false;
    if let Some(active_prof) = card_info.active_profile_info() {
        let (prof_txt, is_user) = localize_card_profile_label(active_prof, loc);
        if !prof_txt.is_empty() {
            sub_parts.push(prof_txt);
            sub_is_user |= is_user;
        }
    }
    if let Some(ref bt_addr) = card_info.bluetooth_address {
        let safe_addr = sanitize_display_text(bt_addr, BT_ADDR_MAX_CHARS);
        if !safe_addr.is_empty() {
            sub_parts.push(safe_addr);
            sub_is_user = true;
        }
    }
    (sub_parts.join(" · "), sub_is_user)
}

/// Format a single profile dropdown label strictly for display while keeping raw `profile.name`
/// separate for `set_card_profile`.
pub(super) fn format_profile_dropdown_label(
    profile: &AudioCardProfileInfo,
    loc: UiLocale,
) -> (String, bool) {
    let (lbl_txt, is_user) = localize_card_profile_label(profile, loc);
    let safe_txt = if is_user && loc.is_zh() {
        let safe_name = sanitize_display_text(&profile.name, PROFILE_LABEL_MAX_CHARS);
        if safe_name.is_empty() {
            lbl_txt
        } else {
            format!("{} ({safe_name})", tr(loc, "声卡模式", "Profile"))
        }
    } else {
        lbl_txt
    };
    (safe_txt, is_user)
}

/// Format a sanitized toast message for codec or profile switch errors.
pub(super) fn format_switch_error_toast(
    prefix_zh: &str,
    prefix_en: &str,
    err: &str,
    loc: UiLocale,
) -> String {
    let safe = sanitize_display_text(err, TOAST_ERROR_MAX_CHARS);
    match (loc, safe.is_empty()) {
        (UiLocale::ZhCn, true) => format!("{prefix_zh}未知错误"),
        (UiLocale::ZhCn, false) => format!("{prefix_zh}{safe}"),
        (UiLocale::EnUs, true) => format!("{prefix_en}unknown error"),
        (UiLocale::EnUs, false) => format!("{prefix_en}{safe}"),
    }
}
