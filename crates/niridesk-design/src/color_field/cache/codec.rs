//! Minimal schema-fixed JSON encoder/decoder for cached [`ColorFieldFrame`] entries.
//!
//! ## What This Module Owns
//! - [`encode_cache_json`]: deterministic, clamped JSON serialization tagged with
//!   [`COLOR_CACHE_SCHEMA_VERSION`].
//! - [`decode_cache_json`]: strict fixed-key parser rejecting empty seed lists, invalid hex
//!   colors, missing `mean_luma`, or mismatched `edge_luma_p95` (4) / `luma_hist` (16) lengths.
//!
//! ## What This Module Does NOT Own
//! - Filesystem I/O, symlink checks, or atomic persistence (owned by `storage`).
//! - SHA-256 content hashing (owned by `sha256`).
//!
//! ## Fault-Isolation Boundaries
//! - Avoids pulling in `serde_json` so `niridesk-design` keeps a minimal dependency footprint.
//! - Any malformed, truncated, or schema-mismatched payload returns `None` so callers fall back
//!   to live color-field extraction without failing.

use super::COLOR_CACHE_SCHEMA_VERSION;
use super::super::quantize::ColorFieldFrame;
use crate::contrast::Rgb;

pub(super) fn encode_cache_json(frame: &ColorFieldFrame) -> String {
    let seeds: Vec<String> = frame
        .seeds
        .iter()
        .map(|s| format!("\"{}\"", s.to_hex()))
        .collect();
    let edges: Vec<String> = frame
        .edge_luma_p95
        .iter()
        .map(|v| format!("{:.5}", v.clamp(0.0, 1.0)))
        .collect();
    let hist: Vec<String> = frame
        .luma_hist
        .iter()
        .map(|v| format!("{:.5}", v.clamp(0.0, 1.0)))
        .collect();
    format!(
        "{{\"version\":\"{COLOR_CACHE_SCHEMA_VERSION}\",\"seeds\":[{}],\"edge_luma_p95\":[{}],\"mean_luma\":{:.5},\"luma_hist\":[{}]}}\n",
        seeds.join(","),
        edges.join(","),
        frame.mean_luma.clamp(0.0, 1.0),
        hist.join(","),
    )
}

pub(super) fn decode_cache_json(text: &str) -> Option<ColorFieldFrame> {
    let extract_array = |key: &str| -> Option<&str> {
        let needle = format!("\"{key}\":[");
        let start = text.find(&needle)? + needle.len();
        let end = text[start..].find(']')?;
        Some(&text[start..start + end])
    };
    let seeds_raw = extract_array("seeds")?;
    let mut seeds = Vec::new();
    for tok in seeds_raw.split(',') {
        let cleaned = tok.trim().trim_matches('"');
        if cleaned.is_empty() {
            continue;
        }
        seeds.push(Rgb::from_hex(cleaned).ok()?);
    }
    if seeds.is_empty() {
        return None;
    }

    let mut edge_luma_p95 = [0.0_f32; 4];
    let edge_parts: Vec<f32> = extract_array("edge_luma_p95")?
        .split(',')
        .filter_map(|t| t.trim().parse::<f32>().ok())
        .collect();
    if edge_parts.len() != 4 {
        return None;
    }
    edge_luma_p95.copy_from_slice(&edge_parts);

    let mean_needle = "\"mean_luma\":";
    let m_start = text.find(mean_needle)? + mean_needle.len();
    let m_end = text[m_start..]
        .find([',', '}'])
        .map(|off| m_start + off)?;
    let mean_luma = text[m_start..m_end].trim().parse::<f32>().ok()?;

    let mut luma_hist = [0.0_f32; 16];
    let hist_parts: Vec<f32> = extract_array("luma_hist")?
        .split(',')
        .filter_map(|t| t.trim().parse::<f32>().ok())
        .collect();
    if hist_parts.len() != 16 {
        return None;
    }
    luma_hist.copy_from_slice(&hist_parts);

    Some(ColorFieldFrame {
        seeds,
        edge_luma_p95,
        mean_luma,
        luma_hist,
    })
}
