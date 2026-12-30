//! `lsblk` & `smartctl` JSON parsers and strictly read-only bounded `smartctl` subprocess probing.
//!
//! - **Owns**: `LsblkDiskMeta`, `SmartCtlParsed`, `parse_lsblk_disks_json`, `parse_smartctl_json`,
//!   and a single validated SMART invocation for `selected::DriveQuery`.
//! - **Does NOT own**: Sysfs block enumeration (`sysfs_probe.rs`) or privilege elevation (this
//!   module NEVER invokes `sudo` or `pkexec`).
//! - **Safety & degradation boundaries**:
//!   - Validates `/dev/<name>` before spawning `smartctl` and separates options with `--`.
//!   - Runs `smartctl` with `env_clear()`, sanitized `PATH`/`LC_ALL=C`/`NO_COLOR=1`, timeout,
//!     `kill_on_drop(true)`, and `256 KiB` stdout/stderr pipe caps.
//!   - Bounds JSON input size and array iterations, sanitizes all message/metadata strings,
//!     filters non-finite/out-of-range temperatures, and uses saturating math on counters/wear.

use std::collections::HashMap;
use std::path::Path;

use serde_json::Value;

use crate::cmd_env::{SessionEnvScope, sanitized_system_command};
use crate::polkit::run_command_output_bounded_async;
use crate::timers_smart::{SUBPROCESS_PROBE_TIMEOUT, block_identity::BlockIdentity};

use super::sanitize::{
    MAX_DETAIL_CHARS, MAX_MODEL_CHARS, MAX_SERIAL_CHARS, MAX_TRANSPORT_CHARS,
    is_physical_block_device_name, is_valid_block_dev_path, sanitize_single_line,
};

use super::SmartHealthStatus;

const MAX_LSBLK_JSON_BYTES: usize = 2 * 1024 * 1024;
const MAX_LSBLK_ENTRIES: usize = 256;
const MAX_SMARTCTL_OUTPUT_BYTES: usize = 256 * 1024;
const MAX_SMARTCTL_MESSAGES: usize = 32;
const MAX_ATA_ATTRS: usize = 256;

/// Fallback disk metadata parsed from `lsblk -d -J -b -o NAME,PATH,MODEL,SERIAL,SIZE,ROTA,TRAN,TYPE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LsblkDiskMeta {
    pub name: String,
    pub model: Option<String>,
    pub serial: Option<String>,
    pub size_bytes: Option<u64>,
    pub rotational: Option<bool>,
    pub transport: Option<String>,
}

/// Parse `lsblk -d -J -b` output for fallback enrichment of physical disk metadata.
pub fn parse_lsblk_disks_json(raw: &str) -> HashMap<String, LsblkDiskMeta> {
    if raw.len() > MAX_LSBLK_JSON_BYTES {
        return HashMap::new();
    }
    let Ok(root) = serde_json::from_str::<Value>(raw) else {
        return HashMap::new();
    };
    let Some(devs) = root.get("blockdevices").and_then(Value::as_array) else {
        return HashMap::new();
    };

    let mut map = HashMap::new();
    for item in devs {
        if map.len() >= MAX_LSBLK_ENTRIES {
            break;
        }
        let Some(name) = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|n| is_physical_block_device_name(n))
        else {
            continue;
        };
        let dev_type = item.get("type").and_then(Value::as_str).unwrap_or("disk");
        if dev_type != "disk" {
            continue;
        }
        let model = item
            .get("model")
            .and_then(Value::as_str)
            .and_then(|s| sanitize_single_line(s, MAX_MODEL_CHARS));
        let serial = item
            .get("serial")
            .and_then(Value::as_str)
            .and_then(|s| sanitize_single_line(s, MAX_SERIAL_CHARS));
        let size_bytes = item.get("size").and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
        });
        let rotational = item.get("rota").and_then(Value::as_bool);
        let transport = item
            .get("tran")
            .and_then(Value::as_str)
            .and_then(|s| sanitize_single_line(s, MAX_TRANSPORT_CHARS));

        map.insert(
            name.to_string(),
            LsblkDiskMeta {
                name: name.to_string(),
                model,
                serial,
                size_bytes,
                rotational,
                transport,
            },
        );
    }
    map
}

/// Parsed SMART attributes and status from `smartctl -j -H -A`.
#[derive(Debug, Clone, PartialEq)]
pub struct SmartCtlParsed {
    pub status: SmartHealthStatus,
    pub temp_c: Option<f32>,
    pub nvme_wear_percent_used: Option<u8>,
    pub nvme_available_spare_percent: Option<u8>,
    pub power_on_hours: Option<u64>,
    pub media_errors: Option<u64>,
    pub detail: Option<String>,
}

fn empty_smartctl_parsed(status: SmartHealthStatus, detail: Option<String>) -> SmartCtlParsed {
    SmartCtlParsed {
        status,
        temp_c: None,
        nvme_wear_percent_used: None,
        nvme_available_spare_percent: None,
        power_on_hours: None,
        media_errors: None,
        detail,
    }
}

/// Parse `smartctl -j -H -A <dev>` JSON output, gracefully handling unprivileged permission errors
/// (`"Permission denied"` / `"exit_status": 2`) and unsupported virtual disks without failing.
pub fn parse_smartctl_json(raw: &str) -> SmartCtlParsed {
    if raw.len() > MAX_SMARTCTL_OUTPUT_BYTES {
        return empty_smartctl_parsed(SmartHealthStatus::Unsupported, None);
    }
    let Ok(root) = serde_json::from_str::<Value>(raw) else {
        return empty_smartctl_parsed(SmartHealthStatus::Unsupported, None);
    };

    let messages: Vec<String> = root
        .pointer("/smartctl/messages")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|m| m.get("string").and_then(Value::as_str))
                .filter_map(|s| sanitize_single_line(s, MAX_DETAIL_CHARS))
                .take(MAX_SMARTCTL_MESSAGES)
                .collect()
        })
        .unwrap_or_default();

    let detail = if messages.is_empty() {
        None
    } else {
        sanitize_single_line(&messages.join("; "), MAX_DETAIL_CHARS)
    };
    let lower_msg = detail
        .as_deref()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if lower_msg.contains("permission denied")
        || lower_msg.contains("operation not permitted")
        || lower_msg.contains("eacces")
    {
        return empty_smartctl_parsed(SmartHealthStatus::PermissionRequired, detail);
    }

    let passed = root
        .pointer("/smart_status/passed")
        .and_then(Value::as_bool);
    let temp_c = root
        .pointer("/temperature/current")
        .and_then(Value::as_f64)
        .filter(|t| t.is_finite() && (-40.0..=200.0).contains(t))
        .map(|t| t as f32);

    let nvme_log = root.get("nvme_smart_health_information_log");
    // NVMe spec defines `percentage_used` as 0..=255 (may exceed 100 past rated endurance).
    let nvme_wear_percent_used = nvme_log
        .and_then(|l| l.get("percentage_used"))
        .and_then(Value::as_u64)
        .map(|v| v.min(u64::from(u8::MAX)) as u8);
    let nvme_available_spare_percent = nvme_log
        .and_then(|l| l.get("available_spare"))
        .and_then(Value::as_u64)
        .map(|v| v.min(100) as u8);
    let nvme_poh = nvme_log
        .and_then(|l| l.get("power_on_hours"))
        .and_then(Value::as_u64);
    let media_errors = nvme_log
        .and_then(|l| l.get("media_errors"))
        .and_then(Value::as_u64);
    let critical_warning = nvme_log
        .and_then(|l| l.get("critical_warning"))
        .and_then(Value::as_u64)
        .unwrap_or(0);

    let mut ata_poh = None;
    let mut ata_pending_or_realloc = 0_u64;
    if let Some(table) = root
        .pointer("/ata_smart_attributes/table")
        .and_then(Value::as_array)
    {
        for attr in table.iter().take(MAX_ATA_ATTRS) {
            let id = attr.get("id").and_then(Value::as_u64).unwrap_or(0);
            let raw_val = attr
                .pointer("/raw/value")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            match id {
                9 => ata_poh = Some(raw_val),
                5 | 197 | 198 => {
                    ata_pending_or_realloc = ata_pending_or_realloc.saturating_add(raw_val);
                }
                _ => {}
            }
        }
    }

    let power_on_hours = nvme_poh
        .or(ata_poh)
        .or_else(|| root.pointer("/power_on_time/hours").and_then(Value::as_u64));

    let status = match passed {
        Some(false) => SmartHealthStatus::Failed,
        Some(true) => {
            if critical_warning > 0
                || media_errors.unwrap_or(0) > 0
                || ata_pending_or_realloc > 0
                || nvme_wear_percent_used.is_some_and(|w| w >= 90)
            {
                SmartHealthStatus::Warning
            } else {
                SmartHealthStatus::Healthy
            }
        }
        None => SmartHealthStatus::Unsupported,
    };

    let status = apply_exit(
        status,
        root.pointer("/smartctl/exit_status")
            .and_then(Value::as_i64),
    );
    SmartCtlParsed {
        status,
        temp_c,
        nvme_wear_percent_used,
        nvme_available_spare_percent,
        power_on_hours,
        media_errors,
        detail,
    }
}

/// The smartctl exit status is a bit mask. A positive health field is
/// insufficient when the command also reports a partial read, a failing
/// disk or prior device errors. Treat unknown exits as incomplete.
fn apply_exit(status: SmartHealthStatus, code: Option<i64>) -> SmartHealthStatus {
    use SmartHealthStatus::*;
    let Some(code) = code else {
        return status;
    };
    if !(0..=255).contains(&code) {
        return Incomplete;
    }
    if code & 8 != 0 || status == Failed {
        Failed
    } else if status == PermissionRequired {
        PermissionRequired
    } else if code & 0xf0 != 0 || status == Warning {
        Warning
    } else if code & 7 != 0 {
        Incomplete
    } else {
        status
    }
}

fn classify(stdout: &[u8], stderr: &[u8], exit: Option<i32>) -> SmartCtlParsed {
    let mut result = std::str::from_utf8(stdout)
        .ok()
        .map(parse_smartctl_json)
        .unwrap_or_else(|| empty_smartctl_parsed(SmartHealthStatus::Incomplete, None));
    let lower = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    if lower.contains("permission denied") || lower.contains("operation not permitted") {
        result.status = SmartHealthStatus::PermissionRequired;
    }
    result.status = apply_exit(result.status, Some(i64::from(exit.unwrap_or(-1))));
    // Diagnostics may include private device identifiers. Return only
    // values and classifications that the UI can present in its locale.
    result.detail = None;
    result
}

pub(super) async fn probe_single_smartctl_readonly(
    dev_path: &str,
    identity: Option<&BlockIdentity>,
) -> SmartCtlParsed {
    use SmartHealthStatus::*;
    let Some(identity) = identity.filter(|pin| pin.matches_disk_path(dev_path)) else {
        return empty_smartctl_parsed(Unsupported, None);
    };
    if !is_valid_block_dev_path(dev_path) || dev_path.starts_with("/dev/mmcblk") {
        return empty_smartctl_parsed(Unsupported, None);
    }
    // Ignore PATH shims and binaries with extra file capabilities. The
    // caller only approved a local read, never automatic elevation.
    let Ok(mut cmd) = sanitized_system_command("smartctl", SessionEnvScope::Minimal) else {
        return empty_smartctl_parsed(ToolUnavailable, None);
    };
    if !crate::polkit::trusted_executable(Path::new(cmd.as_std().get_program())) {
        return empty_smartctl_parsed(ToolUnavailable, None);
    }
    cmd.args(["-j", "-H", "-A", "--", dev_path]);
    if !identity.current() {
        return empty_smartctl_parsed(Incomplete, None);
    }
    let Ok(out) = run_command_output_bounded_async(
        cmd,
        SUBPROCESS_PROBE_TIMEOUT,
        MAX_SMARTCTL_OUTPUT_BYTES,
        "smartctl -j -H -A",
    )
    .await
    else {
        return empty_smartctl_parsed(Incomplete, None);
    };
    classify(&out.stdout, &out.stderr, out.status.code())
}

#[cfg(test)]
mod result_tests {
    use super::*;
    #[test]
    fn a_partial_or_failing_exit_never_gets_a_green_badge_or_raw_diagnostics() {
        use SmartHealthStatus::*;
        let healthy = br#"{"smart_status":{"passed":true}}"#;
        for (code, expected) in [
            (Some(0), Healthy),
            (Some(4), Incomplete),
            (Some(8), Failed),
            (Some(16), Warning),
            (Some(128), Warning),
            (None, Incomplete),
        ] {
            assert_eq!(classify(healthy, b"", code).status, expected);
        }
        let err = classify(b"", b"Permission denied --serial=private", Some(2));
        assert_eq!(err.status, PermissionRequired);
        assert!(err.detail.is_none());
        let parsed =
            parse_smartctl_json(r#"{"smartctl":{"exit_status":8},"smart_status":{"passed":true}}"#);
        assert_eq!(parsed.status, Failed);
    }
}
