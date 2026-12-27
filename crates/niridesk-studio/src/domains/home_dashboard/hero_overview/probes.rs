//! Pure, unit-tested system identity & bounded procfs parsers for `"home-overview"`.

use std::fs::File;
use std::io::Read;

use niridesk_ipc::UiLocale;
use niridesk_sys::GpuDeviceInfo;

use crate::i18n_helpers::format_bytes_compact;

/// Hard cap on synchronous procfs/`/etc` reads on the GTK main thread (`64 KiB`).
const MAX_PROCFS_READ_BYTES: u64 = 64 * 1024;

/// Read a small `/etc` or `/proc` text file safely capped at [`MAX_PROCFS_READ_BYTES`].
pub(super) fn read_trimmed_bounded(path: &str) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut buf = Vec::with_capacity(1024);
    file.take(MAX_PROCFS_READ_BYTES).read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf).trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// Extract `PRETTY_NAME` (falling back to `NAME`) from `/etc/os-release` content.
pub fn parse_os_release_pretty_name(raw: &str) -> Option<String> {
    let mut name: Option<String> = None;
    for line in raw.lines() {
        let line = line.trim();
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let clean = value.trim().trim_matches('"').trim_matches('\'').trim();
        if clean.is_empty() {
            continue;
        }
        match key.trim() {
            "PRETTY_NAME" => return Some(clean.to_string()),
            "NAME" => name = Some(clean.to_string()),
            _ => {}
        }
    }
    name
}

/// Parse `(MemTotal, MemAvailable)` in bytes from `/proc/meminfo` content, falling back
/// cleanly to `MemFree` on minimal/container kernels where `MemAvailable` is absent.
pub fn parse_meminfo_total_available(raw: &str) -> Option<(u64, u64)> {
    let mut total: Option<u64> = None;
    let mut avail: Option<u64> = None;
    let mut free: Option<u64> = None;
    for line in raw.lines() {
        let mut parts = line.split_whitespace();
        let key = parts.next();
        let kib = parts.next().and_then(|v| v.parse::<u64>().ok());
        match (key, kib) {
            (Some("MemTotal:"), Some(v)) => total = Some(v.saturating_mul(1024)),
            (Some("MemAvailable:"), Some(v)) => avail = Some(v.saturating_mul(1024)),
            (Some("MemFree:"), Some(v)) => free = Some(v.saturating_mul(1024)),
            _ => {}
        }
    }
    match (total, avail.or(free)) {
        (Some(t), Some(a)) if t > 0 => Some((t, a.min(t))),
        _ => None,
    }
}

/// Parse the first `model name` from `/proc/cpuinfo` content (x86_64 layout).
pub fn parse_cpuinfo_model(raw: &str) -> Option<String> {
    raw.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        (key.trim() == "model name")
            .then(|| value.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|s| !s.is_empty())
    })
}

/// Parse whole seconds of uptime from `/proc/uptime` content.
pub fn parse_uptime_secs(raw: &str) -> Option<u64> {
    let first = raw.split_whitespace().next()?;
    if first.starts_with('-') {
        return None;
    }
    let secs = first.parse::<f64>().ok()?;
    (secs.is_finite() && secs >= 0.0).then_some(secs as u64)
}

/// Human uptime in pure single-language copy (`已运行 3 天 4 小时` / `Up 3d 4h`).
pub fn format_uptime(secs: u64, loc: UiLocale) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    match (loc, days > 0, hours > 0) {
        (UiLocale::ZhCn, true, _) => format!("已运行 {days} 天 {hours} 小时"),
        (UiLocale::ZhCn, false, true) => format!("已运行 {hours} 小时 {mins} 分钟"),
        (UiLocale::ZhCn, false, false) => format!("已运行 {mins} 分钟"),
        (UiLocale::EnUs, true, _) => format!("Up {days}d {hours}h"),
        (UiLocale::EnUs, false, true) => format!("Up {hours}h {mins}m"),
        (UiLocale::EnUs, false, false) => format!("Up {mins}m"),
    }
}

/// Pick the GPU to headline: the one driving a connected display first (what the user is
/// looking at), otherwise the first enumerated DRM card. Never assumes a vendor/PCI slot.
pub fn pick_primary_gpu(gpus: &[GpuDeviceInfo]) -> Option<&GpuDeviceInfo> {
    gpus.iter()
        .find(|g| g.has_connected_display)
        .or_else(|| gpus.first())
}

/// Format compact memory/disk utilization summary in pure single-language copy.
pub(in crate::domains::home_dashboard) fn usage_caption(
    used: u64,
    total: u64,
    loc: UiLocale,
) -> String {
    let pct = if total > 0 {
        (((used as f64 / total as f64) * 100.0).round() as u64).min(100)
    } else {
        0
    };
    match loc {
        UiLocale::ZhCn => format!(
            "已用 {pct}%，剩余 {}",
            format_bytes_compact(total.saturating_sub(used))
        ),
        UiLocale::EnUs => format!(
            "{pct}% used, {} free",
            format_bytes_compact(total.saturating_sub(used))
        ),
    }
}
