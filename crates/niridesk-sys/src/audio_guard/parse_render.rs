//! `pw-dump` / `pw-top` parsers, Bidi/invisible-format/control sanitization, and SPA-JSON config renderers.

use std::collections::HashMap;

use serde_json::Value;

use super::{UsbAudioSinkGuardInfo, compute_usb_headroom_for_rate};

/// Return `true` for control chars, Unicode Bidi control/isolate marks, and invisible zero-width
/// format chars (`U+061C`, `U+200B..=U+200F`, `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`).
fn is_bidi_or_control(ch: char) -> bool {
    ch.is_control() || crate::text_sanitize::is_bidi_or_invisible_format(ch)
}

fn sanitize_display_name(raw: &str) -> String {
    crate::text_sanitize::sanitize_single_line(raw, usize::MAX)
}

fn parse_rate_value(val: &Value) -> Option<u32> {
    if let Some(n) = val.as_u64() {
        return u32::try_from(n).ok().filter(|&r| r > 0);
    }
    if let Some(obj) = val.as_object() {
        // For multi-rate USB devices (`{ "min": 44100, "max": 192000 }`), only treat as forced
        // high-rate when `min` itself is `>= 96000` (otherwise PipeWire runs at `48000`).
        if let Some(min_r) = obj.get("min").and_then(Value::as_u64) {
            return u32::try_from(min_r).ok().filter(|&r| r > 0);
        }
        if let Some(def_r) = obj.get("default").and_then(Value::as_u64) {
            return u32::try_from(def_r).ok().filter(|&r| r > 0);
        }
    }
    None
}

fn parse_fraction_denominator(raw: &str) -> Option<u32> {
    raw.split_once('/')
        .and_then(|(_, denom)| denom.trim().parse::<u32>().ok())
        .filter(|&r| r > 0)
}

fn detect_node_hardware_rate(info: &Value, props: &serde_json::Map<String, Value>) -> Option<u32> {
    // 1. Active negotiated Format parameter takes highest precedence.
    if let Some(formats) = info
        .get("params")
        .and_then(|p| p.get("Format"))
        .and_then(Value::as_array)
    {
        for fmt in formats {
            if let Some(rate) = fmt.get("rate").and_then(parse_rate_value) {
                return Some(rate);
            }
        }
    }

    // 2. EnumFormat minimum supported hardware rate (captures 192 kHz-only USB headsets even when idle).
    if let Some(enum_fmts) = info
        .get("params")
        .and_then(|p| p.get("EnumFormat"))
        .and_then(Value::as_array)
    {
        let mut min_rate: Option<u32> = None;
        for fmt in enum_fmts {
            if let Some(rate) = fmt.get("rate").and_then(parse_rate_value) {
                min_rate = Some(min_rate.map_or(rate, |prev| prev.min(rate)));
            }
        }
        if min_rate.is_some() {
            return min_rate;
        }
    }

    // 3. Fallback to `node.max-latency` fraction denominator (e.g. `"16384/192000"`).
    props
        .get("node.max-latency")
        .and_then(Value::as_str)
        .and_then(parse_fraction_denominator)
}

fn json_u32(props: &serde_json::Map<String, Value>, key: &str) -> Option<u32> {
    match props.get(key)? {
        Value::Number(n) => n.as_u64().and_then(|v| u32::try_from(v).ok()),
        Value::String(s) => s.trim().parse::<u32>().ok(),
        _ => None,
    }
}

/// Parse `pw-dump` JSON output and discover all high-sample-rate (`>= 96 kHz`) USB ALSA playback sinks.
pub fn parse_pw_dump_high_rate_usb_sinks(pw_dump_json: &str) -> Vec<UsbAudioSinkGuardInfo> {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(pw_dump_json) else {
        return Vec::new();
    };

    inventory(&items, false)
}

/// A persistent rule is applied to a node across logins and rate changes.
/// A negotiated format alone, or the denominator in node.max-latency, is
/// not evidence that a headset cannot later switch back to 48 kHz.
fn fixed_rate(info: &Value, rate: u32) -> bool {
    let Some(items) = info.pointer("/params/EnumFormat").and_then(Value::as_array) else {
        return false;
    };
    let matches = |v: &Value| v.as_u64() == Some(rate.into());
    !items.is_empty()
        && items.iter().all(|format| {
            let Some(advertised) = format.get("rate") else {
                return false;
            };
            if matches(advertised) {
                return true;
            }
            let Some(bounds) = advertised.as_object() else {
                return false;
            };
            bounds
                .keys()
                .all(|k| matches!(k.as_str(), "min" | "max" | "default"))
                && bounds.get("min").is_some_and(matches)
                && bounds.get("max").is_some_and(matches)
                && bounds.get("default").is_none_or(matches)
        })
}

/// Reject ambiguous names even if only one twin is a high-rate sink: a
/// name-based WirePlumber rule would also select the other node.
#[cfg(test)]
pub(super) fn verified_sinks(input: &str) -> Option<Vec<UsbAudioSinkGuardInfo>> {
    let Value::Array(items) = serde_json::from_str(input).ok()? else {
        return None;
    };
    checked_nodes(&items)
}

pub(super) fn checked_nodes(items: &[Value]) -> Option<Vec<UsbAudioSinkGuardInfo>> {
    if items.len() > 16_384 {
        return None;
    }
    let mut names = std::collections::BTreeSet::new();
    for item in items {
        if let Some(name) = item
            .pointer("/info/props/node.name")
            .and_then(Value::as_str)
            && name.starts_with("alsa_output.")
            && !names.insert(name)
        {
            return None;
        }
    }
    let sinks = inventory(items, true);
    (sinks.len() <= 64).then_some(sinks)
}

fn inventory(items: &[Value], persistent: bool) -> Vec<UsbAudioSinkGuardInfo> {
    let mut out = Vec::new();
    for item in items {
        if item.get("type").and_then(Value::as_str) != Some("PipeWire:Interface:Node") {
            continue;
        }
        let Some(info) = item.get("info") else {
            continue;
        };
        let Some(props) = info.get("props").and_then(Value::as_object) else {
            continue;
        };
        if props.get("media.class").and_then(Value::as_str) != Some("Audio/Sink") {
            continue;
        }
        if props.get("device.api").and_then(Value::as_str) != Some("alsa") {
            continue;
        }
        let is_usb = props.get("device.bus").and_then(Value::as_str) == Some("usb")
            || props
                .get("node.name")
                .and_then(Value::as_str)
                .is_some_and(|n| n.starts_with("alsa_output.usb-"));
        if !is_usb {
            continue;
        }
        let Some(node_name) = props
            .get("node.name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(hw_rate) = detect_node_hardware_rate(info, props) else {
            continue;
        };
        let Some((rec_headroom, rec_period)) = compute_usb_headroom_for_rate(hw_rate) else {
            continue;
        };
        if persistent
            && (!super::ownership::literal_node(node_name)
                || props.get("node.name").and_then(Value::as_str) != Some(node_name)
                || props
                    .get("device.bus")
                    .is_some_and(|v| v.as_str() != Some("usb"))
                || !fixed_rate(info, hw_rate)
                || json_u32(props, "api.alsa.headroom").is_none()
                || json_u32(props, "api.alsa.period-size")
                    .is_none_or(|period| period == 0 || period > rec_period))
        {
            continue;
        }
        let raw_display = props
            .get("node.nick")
            .or_else(|| props.get("alsa.card_name"))
            .or_else(|| props.get("node.description"))
            .and_then(Value::as_str)
            .map(sanitize_display_name)
            .filter(|s| !s.is_empty());
        let display_name = raw_display.unwrap_or_else(|| sanitize_display_name(node_name));

        let current_headroom = json_u32(props, "api.alsa.headroom").unwrap_or(512);
        let current_period_size = json_u32(props, "api.alsa.period-size").unwrap_or(512);

        out.push(UsbAudioSinkGuardInfo {
            node_name: node_name.to_string(),
            display_name,
            hardware_rate_hz: hw_rate,
            current_headroom,
            current_period_size,
            recommended_headroom: rec_headroom,
            recommended_period_size: rec_period,
            xrun_errors: None,
        });
    }

    out.sort_by(|a, b| a.node_name.cmp(&b.node_name));
    out
}

/// Parse the latest batch snapshot from `pw-top -b -n 2` and return `node_name -> ERR` count.
pub fn parse_pw_top_xrun_errors(pw_top_batch: &str) -> HashMap<String, u64> {
    let mut map = HashMap::new();
    for line in pw_top_batch.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Each `pw-top -b` refresh starts with a header line `S   ID  QUANT ...`.
        if trimmed.starts_with("S ") && trimmed.contains("QUANT") && trimmed.contains("ERR") {
            map.clear();
            continue;
        }
        let toks: Vec<&str> = trimmed.split_whitespace().collect();
        // Format: S ID QUANT RATE WAIT BUSY W/Q B/Q ERR [FORMAT_TOKENS...] NAME
        if toks.len() < 10 {
            continue;
        }
        let Ok(err_cnt) = toks[8].parse::<u64>() else {
            continue;
        };
        if let Some(name) = toks.last().copied().filter(|n| !n.is_empty()) {
            map.insert(name.to_string(), err_cnt);
        }
    }
    map
}

fn escape_spa_json_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if is_bidi_or_control(ch) {
            continue;
        }
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            _ => out.push(ch),
        }
    }
    out
}

/// Render WirePlumber 0.5+ SPA-JSON drop-in targeting ONLY the detected high-rate (`>= 96 kHz`)
/// USB playback nodes with rate-proportional `api.alsa.headroom` and `api.alsa.period-size`.
/// Never emits `api.alsa.disable-batch = true` (unsafe on USB `SYNC` endpoints).
pub fn render_wireplumber_usb_guard_conf(sinks: &[UsbAudioSinkGuardInfo]) -> String {
    let mut out = String::from(
        "# Managed by NiriDesk Studio — Universal High-Rate USB Audio Headroom Guard\n\
         # Scales ALSA headroom proportionally for >= 96 kHz USB sinks (~10.67 ms cushion)\n\
         # while leaving standard 48 kHz USB headsets untouched at native low latency.\n\
         monitor.alsa.rules = [\n",
    );

    for (idx, sink) in sinks.iter().enumerate() {
        let escaped_name = escape_spa_json_string(&sink.node_name);
        out.push_str("  {\n");
        out.push_str("    matches = [\n");
        out.push_str("      {\n");
        out.push_str(&format!("        node.name = \"{escaped_name}\"\n"));
        out.push_str("      }\n");
        out.push_str("    ]\n");
        out.push_str("    actions = {\n");
        out.push_str("      update-props = {\n");
        out.push_str(&format!(
            "        api.alsa.period-size = {}\n",
            sink.recommended_period_size
        ));
        out.push_str(&format!(
            "        api.alsa.headroom = {}\n",
            sink.recommended_headroom
        ));
        out.push_str("      }\n");
        out.push_str("    }\n");
        if idx + 1 < sinks.len() {
            out.push_str("  },\n");
        } else {
            out.push_str("  }\n");
        }
    }

    out.push_str("]\n");
    out
}

/// Render universal `pipewire-pulse` drop-in setting a safe `512/48000` (`10.67 ms`) minimum floor
/// for all PulseAudio clients. Keep the historical template byte-for-byte
/// so installed files remain recognizable when reviewing or undoing.
pub fn render_pipewire_pulse_wine_guard_conf() -> String {
    "# Managed by NiriDesk Studio — Universal Wine/Proton/Game PipeWire-Pulse Buffer Floor\n\
     # Prevents PulseAudio clients (e.g. Wine/Wwise) from requesting fragile 128/256 quanta\n\
     # under heavy GPU/shader compilation load while keeping latency at ~10.67 ms.\n\
     pulse.properties = {\n\
       pulse.min.req     = 512/48000\n\
       pulse.min.quantum = 512/48000\n\
     }\n"
    .to_string()
}
