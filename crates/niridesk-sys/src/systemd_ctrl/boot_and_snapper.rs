//! Read-only `systemd-analyze` boot duration profiling and Snapper snapshot overview.
//!
//! - **Does NOT own**: systemd unit lifecycle mutations (`units.rs`).

use std::collections::HashSet;
use std::fs;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cmd_env::{SessionEnvScope, sanitized_tokio_command};
use crate::polkit::run_command_output_bounded_async;
use crate::process_ctrl::sanitize_display_text;

/// Cap stdout/stderr captured from `systemd-analyze` and `snapper` probes to 2 MiB.
const MAX_PROBE_OUTPUT_BYTES: usize = 2 * 1024 * 1024;
const MAX_SNAPPER_CONFIGS: usize = 64;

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
        let duration_label = sanitize_display_text(
            &dur_raw.split_whitespace().collect::<Vec<_>>().join(" "),
        );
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapperSnapshotEntry {
    pub config: String,
    pub id: u32,
    pub snap_type: String,
    pub date: String,
    pub description: String,
}

pub(crate) fn is_safe_snapper_config_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && !name.starts_with('.')
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Parse `snapper --jsonout list-configs` output into validated config names.
pub fn parse_snapper_configs_json(raw: &str) -> Vec<String> {
    let Ok(root) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let Some(arr) = root.get("configs").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut configs = Vec::new();
    for item in arr.iter().take(MAX_SNAPPER_CONFIGS) {
        if let Some(cfg) = item
            .get("config")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| is_safe_snapper_config_name(s))
        {
            configs.push(cfg.to_string());
        }
    }
    configs
}

/// Parse `snapper --jsonout list` output into snapshot entries (excluding live `id == 0`),
/// sorted newest first and truncated to `limit`.
pub fn parse_snapper_json(raw: &str, limit: usize) -> Vec<SnapperSnapshotEntry> {
    if limit == 0 {
        return Vec::new();
    }
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };

    let mut entries = Vec::new();
    for (config, arr_val) in map {
        if !is_safe_snapper_config_name(&config) {
            continue;
        }
        let Some(arr) = arr_val.as_array() else {
            continue;
        };
        for item in arr {
            let Some(raw_id) = item.get("number").and_then(Value::as_u64) else {
                continue;
            };
            let Ok(id) = u32::try_from(raw_id) else {
                continue;
            };
            if id == 0 {
                continue;
            }
            let snap_type = sanitize_display_text(
                item.get("type").and_then(Value::as_str).unwrap_or("single"),
            );
            let date = sanitize_display_text(
                item.get("date").and_then(Value::as_str).unwrap_or(""),
            );
            let description = sanitize_display_text(
                item.get("description").and_then(Value::as_str).unwrap_or(""),
            );

            entries.push(SnapperSnapshotEntry {
                config: config.clone(),
                id,
                snap_type,
                date,
                description,
            });
        }
    }

    entries.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| b.id.cmp(&a.id)));
    entries.truncate(limit);
    entries
}

/// Read-only, unprivileged Snapper snapshot probe (`3s` timeout).
/// Returns an empty list cleanly on ext4/non-Btrfs setups, missing `snapper`, or when
/// snapshot listing requires elevated privileges.
pub async fn probe_snapper_snapshots(limit: usize) -> Vec<SnapperSnapshotEntry> {
    if limit == 0 {
        return Vec::new();
    }

    let Ok(mut list_configs_cmd) = sanitized_tokio_command("snapper", SessionEnvScope::Minimal)
    else {
        return Vec::new();
    };
    list_configs_cmd.args(["--jsonout", "list-configs"]);

    let mut configs = Vec::new();
    if let Ok(out) = run_command_output_bounded_async(
        list_configs_cmd,
        Duration::from_secs(2),
        MAX_PROBE_OUTPUT_BYTES,
        "snapper list-configs",
    )
    .await
        && out.status.success()
    {
        configs = parse_snapper_configs_json(&String::from_utf8_lossy(&out.stdout));
    }

    if configs.is_empty()
        && let Ok(dir) = fs::read_dir("/etc/snapper/configs")
    {
        for entry in dir.flatten() {
            if let Some(name) = entry.file_name().to_str()
                && is_safe_snapper_config_name(name)
            {
                configs.push(name.to_string());
            }
        }
    }

    // Deduplicate and prioritize `root` first for quick visibility.
    let mut seen = HashSet::new();
    configs.retain(|c| seen.insert(c.clone()));
    configs.sort_by(|a, b| (a != "root").cmp(&(b != "root")).then_with(|| a.cmp(b)));

    let mut all_entries = Vec::new();
    if configs.is_empty() {
        if let Ok(mut list_cmd) = sanitized_tokio_command("snapper", SessionEnvScope::Minimal) {
            list_cmd.args(["--jsonout", "list"]);
            if let Ok(out) = run_command_output_bounded_async(
                list_cmd,
                Duration::from_secs(3),
                MAX_PROBE_OUTPUT_BYTES,
                "snapper list",
            )
            .await
                && out.status.success()
            {
                all_entries.extend(parse_snapper_json(&String::from_utf8_lossy(&out.stdout), limit));
            }
        }
    } else {
        for cfg in configs.into_iter().take(4) {
            let Ok(mut list_cfg_cmd) = sanitized_tokio_command("snapper", SessionEnvScope::Minimal)
            else {
                break;
            };
            list_cfg_cmd.args(["--jsonout", "-c", &cfg, "list"]);
            if let Ok(out) = run_command_output_bounded_async(
                list_cfg_cmd,
                Duration::from_secs(3),
                MAX_PROBE_OUTPUT_BYTES,
                "snapper -c list",
            )
            .await
                && out.status.success()
            {
                all_entries.extend(parse_snapper_json(
                    &String::from_utf8_lossy(&out.stdout),
                    limit,
                ));
            }
        }
    }

    all_entries.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| b.id.cmp(&a.id)));
    all_entries.truncate(limit);
    all_entries
}
