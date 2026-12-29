//! Read-only `systemd-analyze` boot duration profiling.
//!
//! - **Does NOT own**: systemd unit lifecycle mutations (`units.rs`).

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::cmd_env::{SessionEnvScope, sanitized_tokio_command};
use crate::polkit::run_command_output_bounded_async;
use crate::process_ctrl::sanitize_display_text;

/// Cap stdout/stderr captured from `systemd-analyze` probes to 2 MiB.
const MAX_PROBE_OUTPUT_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootBlameEntry {
    pub duration_ms: u64,
    pub duration_label: String,
    pub unit: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootTimeSummary {
    pub available: bool,
    pub summary_line: String,
    pub total_ms: Option<u64>,
    pub firmware_ms: Option<u64>,
    pub loader_ms: Option<u64>,
    pub kernel_ms: Option<u64>,
    pub initrd_ms: Option<u64>,
    pub userspace_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootPerformanceReport {
    pub available: bool,
    pub summary_line: String,
    pub total_ms: Option<u64>,
    pub firmware_ms: Option<u64>,
    pub loader_ms: Option<u64>,
    pub kernel_ms: Option<u64>,
    pub initrd_ms: Option<u64>,
    pub userspace_ms: Option<u64>,
    pub blame_entries: Vec<BootBlameEntry>,
}

/// Parse a systemd timespan string (e.g. `"10min 43.108s"`, `"15.925s"`, `"518ms"`, `"820us"`)
/// into total milliseconds.
pub fn parse_systemd_duration_ms(raw: &str) -> Option<u64> {
    let mut total_ms = 0.0_f64;
    let mut parsed_any = false;

    for tok in raw.split_whitespace() {
        let num_end = tok
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(tok.len());
        if num_end == 0 || num_end == tok.len() {
            return None;
        }
        let Ok(val) = tok[..num_end].parse::<f64>() else {
            return None;
        };
        if !val.is_finite() || val < 0.0 {
            return None;
        }
        let unit = &tok[num_end..];
        let mult = match unit {
            "us" | "µs" => 0.001,
            "ms" => 1.0,
            "s" => 1_000.0,
            "min" | "m" => 60_000.0,
            "h" => 3_600_000.0,
            "d" => 86_400_000.0,
            "w" => 604_800_000.0,
            _ => return None,
        };
        total_ms += val * mult;
        parsed_any = true;
    }

    let rounded = total_ms.round();
    if parsed_any && rounded.is_finite() && rounded >= 0.0 && rounded < (u64::MAX as f64) {
        Some(rounded as u64)
    } else {
        None
    }
}

/// Parse `LC_ALL=C systemd-analyze time` output into phase timings and total boot duration.
pub fn parse_systemd_analyze_time(raw: &str) -> BootTimeSummary {
    let trimmed_lines: Vec<&str> = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();

    let Some(startup_line) = trimmed_lines
        .iter()
        .copied()
        .find(|line| line.starts_with("Startup finished in "))
    else {
        return BootTimeSummary {
            available: false,
            summary_line: sanitize_display_text(trimmed_lines.first().copied().unwrap_or("")),
            ..BootTimeSummary::default()
        };
    };

    let body = startup_line
        .strip_prefix("Startup finished in ")
        .unwrap_or(startup_line);

    let (lhs, total_ms) = if let Some((left, right)) = body.split_once('=') {
        (left.trim(), parse_systemd_duration_ms(right.trim()))
    } else {
        (body.trim(), None)
    };

    let mut summary = BootTimeSummary {
        available: total_ms.is_some(),
        summary_line: sanitize_display_text(startup_line),
        total_ms,
        ..BootTimeSummary::default()
    };

    for segment in lhs.split('+') {
        let seg = segment.trim();
        let Some(open_idx) = seg.find('(') else {
            continue;
        };
        let Some(close_idx) = seg[open_idx + 1..].find(')') else {
            continue;
        };
        let dur_str = seg[..open_idx].trim();
        let phase = seg[open_idx + 1..open_idx + 1 + close_idx]
            .trim()
            .to_ascii_lowercase();
        let Some(ms) = parse_systemd_duration_ms(dur_str) else {
            continue;
        };
        match phase.as_str() {
            "firmware" => summary.firmware_ms = Some(ms),
            "loader" => summary.loader_ms = Some(ms),
            "kernel" => summary.kernel_ms = Some(ms),
            "initrd" => summary.initrd_ms = Some(ms),
            "userspace" => summary.userspace_ms = Some(ms),
            _ => {}
        }
        summary.available = true;
    }

    summary
}

/// Parse `LC_ALL=C systemd-analyze blame` lines up to `limit` entries.
pub fn parse_systemd_analyze_blame(raw: &str, limit: usize) -> Vec<BootBlameEntry> {
    if limit == 0 {
        return Vec::new();
    }
    let mut entries = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((dur_raw, unit_raw)) = trimmed.rsplit_once(char::is_whitespace) else {
            continue;
        };
        let unit = sanitize_display_text(unit_raw);
        if unit.is_empty() || !unit.contains('.') || unit.chars().any(char::is_whitespace) {
            continue;
        }
        let Some(duration_ms) = parse_systemd_duration_ms(dur_raw) else {
            continue;
        };
        let duration_label =
            sanitize_display_text(&dur_raw.split_whitespace().collect::<Vec<_>>().join(" "));
        entries.push(BootBlameEntry {
            duration_ms,
            duration_label,
            unit,
        });
        if entries.len() >= limit {
            break;
        }
    }
    entries
}

/// Probe boot duration breakdown and slowest units via `systemd-analyze` (`4s` timeout).
/// Degrades gracefully inside containers/VMs or when `systemd-analyze` is unavailable.
pub async fn probe_boot_performance(limit: usize) -> BootPerformanceReport {
    let Ok(mut time_cmd) = sanitized_tokio_command("systemd-analyze", SessionEnvScope::Minimal)
    else {
        return BootPerformanceReport::default();
    };
    time_cmd.arg("time");
    let time_fut = run_command_output_bounded_async(
        time_cmd,
        Duration::from_secs(4),
        MAX_PROBE_OUTPUT_BYTES,
        "systemd-analyze time",
    );

    let Ok(mut blame_cmd) = sanitized_tokio_command("systemd-analyze", SessionEnvScope::Minimal)
    else {
        return BootPerformanceReport::default();
    };
    blame_cmd.arg("blame");
    let blame_fut = run_command_output_bounded_async(
        blame_cmd,
        Duration::from_secs(4),
        MAX_PROBE_OUTPUT_BYTES,
        "systemd-analyze blame",
    );

    let (time_res, blame_res) = tokio::join!(time_fut, blame_fut);

    let time_summary = match time_res {
        Ok(out) if out.status.success() => {
            parse_systemd_analyze_time(&String::from_utf8_lossy(&out.stdout))
        }
        _ => BootTimeSummary::default(),
    };

    let blame_entries = match blame_res {
        Ok(out) if out.status.success() => {
            parse_systemd_analyze_blame(&String::from_utf8_lossy(&out.stdout), limit)
        }
        _ => Vec::new(),
    };

    let available = time_summary.available || !blame_entries.is_empty();
    BootPerformanceReport {
        available,
        summary_line: time_summary.summary_line,
        total_ms: time_summary.total_ms,
        firmware_ms: time_summary.firmware_ms,
        loader_ms: time_summary.loader_ms,
        kernel_ms: time_summary.kernel_ms,
        initrd_ms: time_summary.initrd_ms,
        userspace_ms: time_summary.userspace_ms,
        blame_entries,
    }
}
