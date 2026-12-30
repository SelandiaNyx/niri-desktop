//! Parse DRM fdinfo usage counters and compare consecutive samples.
//! A sample is device- and client-specific. The bounded /proc walk and
//! runtime-power checks live in scan. No command lines or process labels.

use std::collections::HashMap;

use crate::hardware::types::{
    DRM_ENGINE_SLOTS, DrmClientCounters, DrmFdinfoSnapshot, GpuEngineUtilization,
};

mod scan;
pub(in crate::hardware) use scan::scan_drm_fdinfo_by_pdev;

#[cfg(test)]
mod tests;

fn engine_index(name: &str) -> Option<usize> {
    // i915 exports class names, xe uses engine identifiers, and amdgpu
    // reports graphics, copy and codec engines under their own names.
    match name {
        "gfx" | "render" | "rcs" => Some(0),
        "dec" | "dec-unified" | "video" | "vcs" => Some(1),
        "enc" | "enc-ll" | "video-enhance" | "vecs" => Some(2),
        "dma" | "copy" | "bcs" => Some(3),
        "compute" | "ccs" => Some(4),
        // amdgpu can advertise these simultaneously with enc and dec.
        // Independent slots prevent mixing counters from different engines.
        "enc_1" => Some(5),
        "jpeg" => Some(6),
        "vpe" => Some(7),
        "other" => Some(8),
        _ => None,
    }
}

fn read_client(content: &str, expected: &str) -> Option<(u64, DrmClientCounters)> {
    let mut seen_device = false;
    let mut client = None;
    let mut data = DrmClientCounters::default();
    for line in content.lines() {
        let Some((key, v)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let val = v.trim();
        if key == "drm-pdev" {
            if seen_device || val != expected {
                return None;
            }
            seen_device = true;
            continue;
        }
        if key == "drm-client-id" {
            if client.replace(val.parse().ok()?).is_some() {
                return None;
            }
            continue;
        }

        let (name, slots) = if let Some(name) = key.strip_prefix("drm-cycles-") {
            (name, &mut data.cycles)
        } else if let Some(name) = key.strip_prefix("drm-total-cycles-") {
            (name, &mut data.totals)
        } else if let Some(name) = key.strip_prefix("drm-engine-capacity-") {
            (name, &mut data.capacity)
        } else if let Some(name) = key.strip_prefix("drm-engine-") {
            (name, &mut data.engine_ns)
        } else {
            continue;
        };
        let Some(i) = engine_index(name) else {
            continue;
        };
        let mut tokens = val.split_ascii_whitespace();
        let count = tokens.next()?.parse::<u64>().ok()?;
        if key.starts_with("drm-engine-capacity-") {
            if count == 0 {
                return None;
            }
        } else if key.starts_with("drm-engine-") && tokens.next() != Some("ns") {
            return None;
        }
        if tokens.next().is_some() || slots[i].replace(count).is_some() {
            return None;
        }
    }
    if !seen_device {
        return None;
    }
    Some((client?, data))
}

pub(in crate::hardware) fn parse_single_drm_fdinfo(
    content: &str,
    expected: &str,
    out: &mut HashMap<String, DrmFdinfoSnapshot>,
) -> bool {
    let Some((client, data)) = read_client(content, expected) else {
        return false;
    };
    if data.cycles.iter().any(Option::is_some) || data.engine_ns.iter().any(Option::is_some) {
        // Several descriptors may refer to one open DRM client, including
        // copies inherited by children. Keep a single coherent observation.
        out.entry(expected.to_owned())
            .or_default()
            .clients
            .entry(client)
            .or_insert(data);
    }
    true
}

fn delta(prev: Option<u64>, cur: Option<u64>) -> Option<u64> {
    cur?.checked_sub(prev?)
}

fn engine_fraction(
    prev: &DrmClientCounters,
    cur: &DrmClientCounters,
    i: usize,
    elapsed_ns: Option<u128>,
) -> Option<f64> {
    // DRM reports the aggregate of a class. The documented default
    // capacity is one. A changed capacity invalidates the previous sample.
    let capacity = cur.capacity[i].unwrap_or(1);
    if capacity != prev.capacity[i].unwrap_or(1) || capacity == 0 {
        return None;
    }
    let fraction = if let Some(total) = delta(prev.totals[i], cur.totals[i])
        && total != 0
        && let Some(active) = delta(prev.cycles[i], cur.cycles[i])
    {
        active as f64 / total as f64
    } else {
        delta(prev.engine_ns[i], cur.engine_ns[i])? as f64 / elapsed_ns? as f64
    };
    Some(fraction / capacity as f64)
}

pub(in crate::hardware) fn compute_fdinfo_engine_utilization(
    prev: &DrmFdinfoSnapshot,
    cur: &DrmFdinfoSnapshot,
) -> Option<GpuEngineUtilization> {
    let elapsed = cur
        .sample_at
        .zip(prev.sample_at)
        .map(|(end, start)| end.saturating_duration_since(start).as_nanos())
        .filter(|&ns| ns > 0);
    let mut totals = [0.0_f64; DRM_ENGINE_SLOTS];
    let mut observed = false;
    let mut incomplete = cur.clients.len() != prev.clients.len();
    for (id, after) in &cur.clients {
        let Some(before) = prev.clients.get(id) else {
            incomplete = true;
            continue;
        };
        for (i, value) in totals.iter_mut().enumerate() {
            if let Some(fraction) = engine_fraction(before, after, i, elapsed) {
                *value += fraction;
                observed = true;
            } else if before.cycles[i].is_some()
                || before.engine_ns[i].is_some()
                || after.cycles[i].is_some()
                || after.engine_ns[i].is_some()
            {
                incomplete = true;
            }
        }
    }
    // A disappearing client must not erase positive evidence from another
    // one. But a first sample, reset or partial set cannot establish idle.
    if !observed || (incomplete && totals.iter().all(|&v| v == 0.0)) {
        return None;
    }
    let pcts = totals.map(|v| (v * 100.0).clamp(0.0, 100.0) as f32);
    Some(GpuEngineUtilization {
        render_3d_percent: pcts[0],
        // As for the overall busy metric, display the busiest parallel
        // engine. Simultaneous work on two engines does not add wall time.
        video_decode_percent: pcts[1].max(pcts[6]),
        video_enhance_percent: pcts[2].max(pcts[5]).max(pcts[7]),
        copy_percent: pcts[3],
        compute_percent: pcts[4],
        other_percent: pcts[8],
    })
}
