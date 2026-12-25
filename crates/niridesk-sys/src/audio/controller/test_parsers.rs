//! Legacy `pactl` text/JSON parser helpers retained exclusively for `#[cfg(test)]` regression tests.
//!
//! - **What this file owns**: `parse_pactl_percent`, `parse_average_volume_percent`, and
//!   `parse_sinks_json` (no runtime `pactl` subprocesses remain after Wave C-3).
//! - **Explicitly does NOT own**: Any production audio path; compiled only under `cfg(test)`.
//! - **Degradation invariants**: Malformed percentages, missing keys, and `u64` overflow inputs
//!   saturate or return `None` / `0` without panicking.

use serde_json::Value;

use crate::audio::SinkInfo;

pub(in crate::audio) fn parse_pactl_percent(text: &str) -> Option<u16> {
    for tok in text.split_whitespace() {
        if let Some(num) = tok.strip_suffix('%')
            && let Ok(val) = num.parse::<u16>()
        {
            return Some(val);
        }
    }
    None
}

pub(in crate::audio) fn parse_average_volume_percent(vol_obj: Option<&Value>) -> u16 {
    let Some(map) = vol_obj.and_then(Value::as_object) else {
        return 0;
    };
    let mut sum = 0_u64;
    let mut count = 0_u64;
    for ch in map.values() {
        if let Some(pct_str) = ch.get("value_percent").and_then(Value::as_str)
            && let Ok(pct) = pct_str.trim().trim_end_matches('%').parse::<u64>()
        {
            sum = sum.saturating_add(pct);
            count += 1;
        }
    }
    sum.saturating_add(count / 2)
        .checked_div(count)
        .map_or(0, |avg| avg.min(u64::from(u16::MAX)) as u16)
}

pub(in crate::audio) fn parse_sinks_json(val: &Value, default_sink: Option<&str>) -> Vec<SinkInfo> {
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let index = item.get("index").and_then(Value::as_u64).unwrap_or(0) as u32;
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if name.is_empty() {
            continue;
        }
        let description = item
            .get("description")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&name)
            .to_string();
        let muted = item.get("mute").and_then(Value::as_bool).unwrap_or(false);
        let volume_percent = parse_average_volume_percent(item.get("volume"));
        let state = item
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("IDLE")
            .to_string();
        let active_port = item
            .get("active_port")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let icon_name = item
            .get("properties")
            .and_then(|p| p.get("device.icon_name"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let is_default = default_sink.is_some_and(|d| d == name);
        out.push(SinkInfo {
            index,
            name,
            description,
            volume_percent,
            muted,
            is_default,
            icon_name,
            active_port,
            state,
        });
    }
    out
}
