//! Minimal schema-fixed JSON encoder/decoder for cached [`ColorFieldFrame`] entries.
//!
//! ## What This Module Owns
//! - [`encode_cache_json`]: deterministic, clamped JSON serialization tagged with
//!   [`COLOR_CACHE_SCHEMA_VERSION`].
//! - [`decode_cache_json`]: strict fixed-key parser validating `"version"`, rejecting trailing
//!   commas, empty/unquoted seed entries, JSON-illegal leading `+` floats, invalid hex colors,
//!   missing `mean_luma`, or mismatched `edge_luma_p95` (4) / `luma_hist` (16) lengths.
//!
//! ## What This Module Does NOT Own
//! - Filesystem I/O, symlink checks, or atomic persistence (owned by `storage`).
//! - SHA-256 content hashing (owned by `sha256`).
//!
//! ## Fault-Isolation Boundaries
//! - Avoids pulling in `serde_json` so `niridesk-design` keeps a minimal dependency footprint.
//! - Any malformed, truncated, or schema-mismatched payload returns `None` so callers fall back
//!   to live color-field extraction without failing.

use super::super::quantize::{ColorFieldFrame, MAX_CANDIDATE_SEEDS};
use super::COLOR_CACHE_SCHEMA_VERSION;
use crate::contrast::Rgb;

const JSON_WS: [char; 4] = [' ', '\t', '\r', '\n'];

#[inline]
fn trim_json_ws(raw: &str) -> &str {
    raw.trim_matches(JSON_WS)
}

/// Clamp a float into `0.0..=1.0`, sanitizing `NaN` / `±Inf` to `0.0` (since `NaN.clamp` stays `NaN`).
#[inline]
fn clamp_unit_finite(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Parse a single JSON-legal finite unit-range (`0.0..=1.0`) float, rejecting leading `+`.
#[inline]
fn parse_json_unit_f32(raw: &str) -> Option<f32> {
    let trimmed = trim_json_ws(raw);
    if trimmed.is_empty() || trimmed.starts_with('+') {
        return None;
    }
    trimmed
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite() && (0.0..=1.0).contains(v))
}

/// Strictly parse exactly `N` finite unit-range (`0.0..=1.0`) comma-separated floats.
fn parse_unit_array<const N: usize>(raw: &str) -> Option<[f32; N]> {
    let mut out = [0.0_f32; N];
    let mut count = 0_usize;
    for tok in raw.split(',') {
        if count >= N {
            return None;
        }
        out[count] = parse_json_unit_f32(tok)?;
        count += 1;
    }
    (count == N).then_some(out)
}

pub(super) fn encode_cache_json(frame: &ColorFieldFrame) -> String {
    let seeds: Vec<String> = frame
        .seeds
        .iter()
        .take(MAX_CANDIDATE_SEEDS)
        .map(|s| format!("\"{}\"", s.to_hex()))
        .collect();
    let edges: Vec<String> = frame
        .edge_luma_p95
        .iter()
        .map(|&v| format!("{:.5}", clamp_unit_finite(v)))
        .collect();
    let hist: Vec<String> = frame
        .luma_hist
        .iter()
        .map(|&v| format!("{:.5}", clamp_unit_finite(v)))
        .collect();
    format!(
        "{{\"version\":\"{COLOR_CACHE_SCHEMA_VERSION}\",\"seeds\":[{}],\"edge_luma_p95\":[{}],\"mean_luma\":{:.5},\"luma_hist\":[{}]}}\n",
        seeds.join(","),
        edges.join(","),
        clamp_unit_finite(frame.mean_luma),
        hist.join(","),
    )
}

pub(super) fn decode_cache_json(text: &str) -> Option<ColorFieldFrame> {
    let body = trim_json_ws(text)
        .strip_prefix('{')?
        .strip_suffix('}')?;
    let version_needle = "\"version\":";
    let v_start = body.find(version_needle)? + version_needle.len();
    let v_rest = body[v_start..].trim_start_matches(JSON_WS);
    let v_inner = v_rest.strip_prefix('"')?;
    let v_end = v_inner.find('"')?;
    if &v_inner[..v_end] != COLOR_CACHE_SCHEMA_VERSION {
        return None;
    }

    let extract_array = |key: &str| -> Option<&str> {
        let needle = format!("\"{key}\":[");
        let start = body.find(&needle)? + needle.len();
        let end = body[start..].find(']')?;
        Some(&body[start..start + end])
    };
    let seeds_raw = extract_array("seeds")?;
    if trim_json_ws(seeds_raw).is_empty() {
        return None;
    }
    let mut seeds = Vec::new();
    for tok in seeds_raw.split(',') {
        let cleaned = trim_json_ws(tok).strip_prefix('"')?.strip_suffix('"')?;
        if cleaned.is_empty() || seeds.len() >= MAX_CANDIDATE_SEEDS {
            return None;
        }
        seeds.push(Rgb::from_hex(cleaned).ok()?);
    }

    let edge_luma_p95 = parse_unit_array::<4>(extract_array("edge_luma_p95")?)?;

    let mean_needle = "\"mean_luma\":";
    let m_start = body.find(mean_needle)? + mean_needle.len();
    let m_end = body[m_start..]
        .find([',', '}'])
        .map(|off| m_start + off)
        .unwrap_or(body.len());
    let mean_luma = parse_json_unit_f32(&body[m_start..m_end])?;

    let luma_hist = parse_unit_array::<16>(extract_array("luma_hist")?)?;

    Some(ColorFieldFrame {
        seeds,
        edge_luma_p95,
        mean_luma,
        luma_hist,
    })
}
