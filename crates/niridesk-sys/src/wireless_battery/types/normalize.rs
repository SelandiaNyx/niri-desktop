//! Normalization, uevent parsing, and device-kind classification helpers for `wireless_battery`.
//!
//! Normalizes Bluetooth/HID MAC addresses and model names for cross-source deduplication,
//! composes vendor+model labels without duplication, extracts `vvvv:pppp` from `uevent` payloads,
//! and infers [`WirelessDeviceKind`] from product text or BlueZ Freedesktop icon hints.
//! Does NOT perform filesystem, D-Bus, or `hidraw` I/O.
//! Safety invariant: pure deterministic string/byte parsing; never slices UTF-8 at arbitrary offsets.

use super::models::WirelessDeviceKind;

/// Parse a 17-byte ASCII MAC window requiring one uniform separator (`:`, `-`, or `_`) and 12
/// ASCII hex digits. Used by both [`normalize_mac_key`] and [`extract_embedded_mac`] so standalone
/// and embedded matching apply identical rules (mixed separators are rejected uniformly).
fn parse_uniform_sep_mac_bytes(win: &[u8]) -> Option<String> {
    if win.len() != 17 {
        return None;
    }
    let sep = win[2];
    if !matches!(sep, b':' | b'-' | b'_') {
        return None;
    }
    let mut out = String::with_capacity(12);
    for idx in 0..6 {
        let off = idx * 3;
        let hi = win[off];
        let lo = win[off + 1];
        if !hi.is_ascii_hexdigit()
            || !lo.is_ascii_hexdigit()
            || (idx < 5 && win[off + 2] != sep)
        {
            return None;
        }
        out.push(char::from(hi.to_ascii_uppercase()));
        out.push(char::from(lo.to_ascii_uppercase()));
    }
    Some(out)
}

/// Normalize a Bluetooth or HID MAC address into uppercase 12-hex digits (e.g. `"AABBCCDDEEFF"`)
/// for cross-source deduplication. Accepts only bare 12-hex strings or 17-char addresses using a
/// single uniform separator (`:`, `-`, or `_`); mixed separators and non-MAC serials return `None`.
pub fn normalize_mac_key(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() == 12 && bytes.iter().all(u8::is_ascii_hexdigit) {
        Some(trimmed.to_ascii_uppercase())
    } else {
        parse_uniform_sep_mac_bytes(bytes)
    }
}

/// Format a 12-hex MAC key cleanly as colon-separated uppercase (`AA:BB:CC:DD:EE:FF`).
fn format_mac_colon_upper(hex12: &str) -> String {
    let mut out = String::with_capacity(17);
    for (idx, chunk) in hex12.as_bytes().chunks(2).enumerate() {
        if idx > 0 {
            out.push(':');
        }
        if let Ok(s) = std::str::from_utf8(chunk) {
            out.push_str(s);
        }
    }
    out
}

/// Extract the first valid 12-hex MAC address embedded inside strings such as
/// `/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF`, `hid-aa:bb:cc:dd:ee:ff-battery`, or `ps-controller-battery-11:22:33:44:55:66`.
/// Mixed separators are rejected uniformly, matching [`normalize_mac_key`].
pub fn extract_embedded_mac(text: &str) -> Option<String> {
    if let Some(direct) = normalize_mac_key(text) {
        return Some(format_mac_colon_upper(&direct));
    }
    let bytes = text.as_bytes();
    // Scan raw ASCII byte windows (never slice `&str` at arbitrary offsets — prevents UTF-8 panics).
    if bytes.len() >= 17 {
        for start in 0..=bytes.len() - 17 {
            if let Some(hex12) = parse_uniform_sep_mac_bytes(&bytes[start..start + 17]) {
                return Some(format_mac_colon_upper(&hex12));
            }
        }
    }
    None
}

/// Normalize a device model/product name for cross-source deduplication (lowercase ASCII/Unicode
/// alphanumerics joined by single spaces, stripping punctuation/separators).
pub fn normalize_device_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut prev_space = true;
    for ch in name.chars() {
        if ch.is_alphanumeric() {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_string()
}

pub(in crate::wireless_battery) fn is_generic_device_name(norm: &str) -> bool {
    norm.len() < 4
        || matches!(
            norm,
            "mouse"
                | "keyboard"
                | "headset"
                | "headphones"
                | "gamepad"
                | "controller"
                | "wireless device"
                | "bluetooth device"
                | "battery"
                | "device"
        )
}

/// Character cap for sanitized battery/peripheral display names.
pub(in crate::wireless_battery) const MAX_BATTERY_NAME_CHARS: usize = 128;
/// Character cap for sanitized device/object paths stored on battery records.
pub(in crate::wireless_battery) const MAX_BATTERY_PATH_CHARS: usize = 512;

/// Re-export of the canonical 17-char Unicode Bidi control/isolate and invisible format predicate.
pub(in crate::wireless_battery) use crate::text_sanitize::is_bidi_or_invisible_format as is_bidi_format_char;

/// Strip canonical 17-char Bidi/format chars, collapse whitespace BEFORE `is_control()`, strip
/// remaining control chars, trim, and cap length to `max_chars`.
pub(in crate::wireless_battery) fn sanitize_battery_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut prev_ws = true;
    let mut count = 0_usize;

    for ch in raw.chars() {
        if is_bidi_format_char(ch) {
            continue;
        }
        // Check whitespace BEFORE `is_control()` so `\t`/`\n`/`\r` collapse to spaces.
        if ch.is_whitespace() {
            if !prev_ws && count < max_chars {
                out.push(' ');
                count += 1;
                prev_ws = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
        prev_ws = false;
    }

    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Combine optional vendor and model names without repeating the vendor prefix (for example,
/// `vendor = "8BitDo"` + `model = "8BitDo Retro 108 Keyboard"` -> `"8BitDo Retro 108 Keyboard"`),
/// sanitizing Bidi/control characters on every input branch.
pub(in crate::wireless_battery) fn compose_vendor_model_name(
    vendor: &str,
    model: &str,
    fallback_primary: &str,
    fallback_secondary: &str,
) -> String {
    let v = sanitize_battery_text(vendor, MAX_BATTERY_NAME_CHARS);
    let m = sanitize_battery_text(model, MAX_BATTERY_NAME_CHARS);
    match (v.is_empty(), m.is_empty()) {
        (false, false) => {
            let v_low = v.to_ascii_lowercase();
            let m_low = m.to_ascii_lowercase();
            if m_low.starts_with(&v_low) || m_low.contains(&v_low) {
                m
            } else {
                sanitize_battery_text(&format!("{v} {m}"), MAX_BATTERY_NAME_CHARS)
            }
        }
        (true, false) => m,
        (false, true) => v,
        (true, true) => {
            let p = sanitize_battery_text(fallback_primary, MAX_BATTERY_NAME_CHARS);
            if !p.is_empty() {
                p
            } else {
                let s = sanitize_battery_text(fallback_secondary, MAX_BATTERY_NAME_CHARS);
                if s.is_empty() {
                    "Wireless Device".to_string()
                } else {
                    s
                }
            }
        }
    }
}

/// Infer a [`WirelessDeviceKind`] from product/driver/sysfs text across mice, keyboards, headsets,
/// gamepads, styluses/tablets, speakers, phones, and wearables.
pub fn infer_device_kind_from_text(text: &str) -> WirelessDeviceKind {
    let lower = text.to_ascii_lowercase();
    if lower.contains("keyboard")
        || lower.contains("keychron")
        || lower.contains("retro 108")
        || lower.contains("blackwidow")
        || lower.contains("huntsman")
        || lower.contains("deathstalker")
        || lower.contains("hhkb")
        || lower.contains("mx keys")
        || lower.contains("numpad")
    {
        WirelessDeviceKind::Keyboard
    } else if lower.contains("mouse")
        || lower.contains("deathadder")
        || lower.contains("viper")
        || lower.contains("basilisk")
        || lower.contains("orochi")
        || lower.contains("naga")
        || lower.contains("hyperpolling")
        || lower.contains("mx master")
        || lower.contains("mx anywhere")
        || lower.contains("superlight")
        || lower.contains("aerox")
        || lower.contains("touchpad")
    {
        WirelessDeviceKind::Mouse
    } else if lower.contains("headset")
        || lower.contains("headphone")
        || lower.contains("earbud")
        || lower.contains("airpods")
        || lower.contains("s21")
        || lower.contains("arctis")
        || lower.contains("blackshark")
        || lower.contains("barracuda")
        || lower.contains("kraken")
        || lower.contains("wh-1000")
        || lower.contains("wf-1000")
        || lower.contains("cloud")
        || lower.contains("xiberia")
    {
        WirelessDeviceKind::Headset
    } else if lower.contains("gamepad")
        || lower.contains("controller")
        || lower.contains("joystick")
        || lower.contains("ps-controller")
        || lower.contains("dualsense")
        || lower.contains("dualshock")
        || lower.contains("xbox")
        || lower.contains("nintendo_switch")
        || lower.contains("joy-con")
        || lower.contains("8bitdo")
    {
        WirelessDeviceKind::Gamepad
    } else if lower.contains("wacom")
        || lower.contains("stylus")
        || lower.contains("tablet")
        || lower.contains("pencil")
    {
        WirelessDeviceKind::Tablet
    } else if lower.contains("speaker") || lower.contains("soundbar") || lower.contains("soundlink")
    {
        WirelessDeviceKind::Speaker
    } else if lower.contains("watch") || lower.contains("wearable") || lower.contains("fitness") {
        WirelessDeviceKind::Wearable
    } else if lower.contains("phone") || lower.contains("iphone") || lower.contains("pixel") {
        WirelessDeviceKind::Phone
    } else {
        WirelessDeviceKind::Other
    }
}

/// Infer [`WirelessDeviceKind`] for a BlueZ device using both its Freedesktop `Icon` name and model name.
pub fn infer_bluez_device_kind(icon: &str, name: &str) -> WirelessDeviceKind {
    let icon_low = icon.trim().to_ascii_lowercase();
    if icon_low.contains("mouse") {
        WirelessDeviceKind::Mouse
    } else if icon_low.contains("keyboard") {
        WirelessDeviceKind::Keyboard
    } else if icon_low.contains("headset") || icon_low.contains("headphone") {
        WirelessDeviceKind::Headset
    } else if icon_low.contains("gaming") || icon_low.contains("joystick") {
        WirelessDeviceKind::Gamepad
    } else if icon_low.contains("tablet") {
        WirelessDeviceKind::Tablet
    } else if icon_low.contains("speaker") || icon_low.contains("audio-card") {
        WirelessDeviceKind::Speaker
    } else if icon_low.contains("phone") {
        WirelessDeviceKind::Phone
    } else {
        infer_device_kind_from_text(name)
    }
}

fn parse_hex_u16_strict(raw: &str) -> Option<u16> {
    if raw.is_empty() || raw.len() > 8 || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let val = u32::from_str_radix(raw, 16).ok()?;
    u16::try_from(val).ok()
}

/// Extract normalized `vvvv:pppp` from the first valid `HID_ID=BBBB:VVVVVVVV:PPPPPPPP` or
/// `PRODUCT=bus/vid/pid/ver` line, skipping malformed earlier lines instead of aborting early.
pub(in crate::wireless_battery) fn extract_vid_pid_from_uevent(uevent_text: &str) -> Option<String> {
    for line in uevent_text.lines() {
        let line = line.trim();
        let parsed = if let Some(val) = line.strip_prefix("HID_ID=") {
            let mut parts = val.split(':');
            parts.next().and_then(|_| {
                Some((
                    parse_hex_u16_strict(parts.next()?)?,
                    parse_hex_u16_strict(parts.next()?)?,
                ))
            })
        } else if let Some(val) = line.strip_prefix("PRODUCT=") {
            let mut parts = val.split('/');
            parts.next().and_then(|_| {
                Some((
                    parse_hex_u16_strict(parts.next()?)?,
                    parse_hex_u16_strict(parts.next()?)?,
                ))
            })
        } else {
            None
        };
        if let Some((vid, pid)) = parsed {
            return Some(format!("{vid:04x}:{pid:04x}"));
        }
    }
    None
}
