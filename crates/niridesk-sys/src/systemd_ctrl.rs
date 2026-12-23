//! Full User + System systemd unit governance, enablement discovery, unit definition
//! inspection, `systemd-analyze` boot profiler, and read-only Snapper snapshot overview.
//!
//! Designed for universal `x86_64` Arch Linux derivatives: dynamically probes host capabilities,
//! enforces strict unit identifier validation and critical-unit safety guards before Polkit
//! elevation, and degrades gracefully on containers, VMs, or non-Btrfs installations.

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::process::Command;

use crate::system_ops::{SystemOpsError, SystemdUnitAction};

/// Hard cap (`32 KiB`) on `systemctl cat` unit file output returned to the UI.
pub const MAX_UNIT_DEFINITION_BYTES: usize = 32 * 1024;

fn command_in_path(bin: &str) -> bool {
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| {
        let p = dir.join(bin);
        fs::metadata(&p).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
    })
}

/// Strictly validate a systemd unit name (`[a-zA-Z0-9._@-]`, non-empty, `<= 128` bytes,
/// and never starting with `-` so CLI flag injection is impossible).
pub fn is_valid_systemd_unit_name(unit: &str) -> bool {
    !unit.is_empty()
        && unit.len() <= 128
        && !unit.starts_with('-')
        && unit
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '@'))
}

/// Return `true` for boot-fatal or session-critical system units whose `stop` or `disable`
/// action must be blocked to protect PID1, D-Bus, udev, Polkit, login session, and core network.
pub fn is_protected_critical_system_unit(unit: &str) -> bool {
    let trimmed = unit.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed == "user@.service"
        || (trimmed.starts_with("user@") && trimmed.ends_with(".service"))
    {
        return true;
    }
    let service_stem = if let Some(stem) = trimmed.strip_suffix(".service") {
        stem
    } else if !trimmed.contains('.') {
        trimmed
    } else {
        return false;
    };

    matches!(
        service_stem,
        "dbus"
            | "dbus-broker"
            | "systemd-journald"
            | "systemd-logind"
            | "systemd-udevd"
            | "polkit"
            | "NetworkManager"
    ) || service_stem.eq_ignore_ascii_case("networkmanager")
}

/// Return `true` for core D-Bus / login session system units where even `restart` would
/// immediately terminate active Wayland/D-Bus desktop sessions.
pub fn is_restart_fatal_system_unit(unit: &str) -> bool {
    let trimmed = unit.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed == "user@.service"
        || (trimmed.starts_with("user@") && trimmed.ends_with(".service"))
    {
        return true;
    }
    let service_stem = if let Some(stem) = trimmed.strip_suffix(".service") {
        stem
    } else if !trimmed.contains('.') {
        trimmed
    } else {
        return false;
    };

    matches!(service_stem, "dbus" | "dbus-broker" | "systemd-logind")
}

/// Validate unit identifier & safety guards and return the exact `(program, args)` invocation
/// without executing any external command.
pub fn build_systemd_control_invocation(
    unit: &str,
    user_scope: bool,
    action: SystemdUnitAction,
) -> Result<(&'static str, Vec<String>), SystemOpsError> {
    if !is_valid_systemd_unit_name(unit) {
        return Err(SystemOpsError::Validation(format!(
            "invalid systemd unit identifier: {unit}"
        )));
    }

    if !user_scope {
        if matches!(action, SystemdUnitAction::Stop | SystemdUnitAction::Disable)
            && is_protected_critical_system_unit(unit)
        {
            return Err(SystemOpsError::PermissionDenied(format!(
                "refusing to {} protected critical system unit '{unit}'",
                action.as_cli_verb()
            )));
        }
        if action == SystemdUnitAction::Restart && is_restart_fatal_system_unit(unit) {
            return Err(SystemOpsError::PermissionDenied(format!(
                "refusing to restart fatal core session/bus unit '{unit}'"
            )));
        }
    }

    let verb = action.as_cli_verb().to_string();
    if user_scope {
        Ok(("systemctl", vec!["--user".to_string(), verb, unit.to_string()]))
    } else {
        Ok(("pkexec", vec!["systemctl".to_string(), verb, unit.to_string()]))
    }
}

/// Control either a user-session (`systemctl --user`) or system-wide (`pkexec systemctl`)
/// systemd unit (`start`, `stop`, `restart`, `enable`, `disable`) with strict unit validation,
/// critical-unit guards, and execution timeouts.
pub async fn control_systemd_unit(
    unit: &str,
    user_scope: bool,
    action: SystemdUnitAction,
) -> Result<(), SystemOpsError> {
    let (program, args) = build_systemd_control_invocation(unit, user_scope, action)?;

    if !command_in_path("systemctl") {
        return Err(SystemOpsError::CommandFailed(
            "systemctl is not available in PATH".into(),
        ));
    }
    if !user_scope && !command_in_path("pkexec") {
        return Err(SystemOpsError::CommandFailed(
            "pkexec is not available in PATH for privileged system unit control".into(),
        ));
    }

    let timeout = if user_scope {
        Duration::from_secs(15)
    } else {
        Duration::from_secs(60)
    };

    if !user_scope {
        let label = format!("systemctl {} {unit}", action.as_cli_verb());
        return match crate::polkit::run_pkexec_strict_async(&args, timeout, &label).await {
            Ok(_) => Ok(()),
            Err(crate::polkit::PkexecError::Dismissed) => Err(SystemOpsError::PermissionDenied(
                "Polkit authentication cancelled or dismissed".into(),
            )),
            Err(crate::polkit::PkexecError::NotFound) => Err(SystemOpsError::CommandFailed(
                "pkexec is not available in PATH for privileged system unit control".into(),
            )),
            Err(err) => Err(SystemOpsError::CommandFailed(err.to_string())),
        };
    }

    let mut cmd = Command::new(program);
    cmd.args(&args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .kill_on_drop(true);

    let out = tokio::time::timeout(timeout, cmd.output())
        .await
        .map_err(|_| {
            SystemOpsError::CommandFailed(format!(
                "timed out running {} {} {unit}",
                program,
                action.as_cli_verb()
            ))
        })??;

    if !out.status.success() {
        let code = out.status.code().unwrap_or(-1);
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("{program} exited with status {code}")
        };
        return Err(SystemOpsError::CommandFailed(detail));
    }

    Ok(())
}

/// Parse JSON output from `systemctl [--user] list-unit-files --type=service,timer --no-pager --output=json`
/// into a `unit -> enablement_state` map (`"enabled"`, `"disabled"`, `"static"`, `"masked"`, etc.).
pub fn parse_unit_files_json(raw: &str) -> HashMap<String, String> {
    let Ok(arr) = serde_json::from_str::<Vec<Value>>(raw) else {
        return HashMap::new();
    };
    let mut map = HashMap::with_capacity(arr.len());
    for item in arr {
        let Some(unit) = item
            .get("unit_file")
            .or_else(|| item.get("unit"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(state) = item
            .get("state")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        map.insert(unit.to_string(), state.to_string());
    }
    map
}

/// Look up a unit's boot enablement state, falling back to its template (`foo@.service`)
/// when querying an instantiated unit (`foo@bar.service`).
pub fn lookup_unit_enablement<'a>(
    states: &'a HashMap<String, String>,
    unit: &str,
) -> Option<&'a str> {
    if let Some(exact) = states.get(unit) {
        return Some(exact.as_str());
    }
    if let Some((prefix, _)) = unit.split_once('@')
        && let Some((_, suffix)) = unit.rsplit_once('.')
    {
        let template = format!("{prefix}@.{suffix}");
        if let Some(tmpl_state) = states.get(&template) {
            return Some(tmpl_state.as_str());
        }
    }
    None
}

/// Query systemd boot enablement states (`enabled`, `disabled`, `static`, `masked`, etc.)
/// for user or system `.service`/`.timer` units with a 5s timeout and graceful empty fallback.
pub async fn list_systemd_unit_enablement(user_scope: bool) -> HashMap<String, String> {
    if !command_in_path("systemctl") {
        return HashMap::new();
    }
    let mut cmd = Command::new("systemctl");
    if user_scope {
        cmd.arg("--user");
    }
    cmd.args([
        "list-unit-files",
        "--type=service,timer",
        "--no-pager",
        "--output=json",
    ])
    .env("LC_ALL", "C")
    .stdin(Stdio::null())
    .kill_on_drop(true);

    let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(5), cmd.output()).await else {
        return HashMap::new();
    };
    if !out.status.success() {
        return HashMap::new();
    }
    let text = String::from_utf8_lossy(&out.stdout);
    parse_unit_files_json(&text)
}

fn truncate_utf8_with_notice(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    const NOTICE: &str = "\n... [truncated at 32 KiB]";
    let budget = max_bytes.saturating_sub(NOTICE.len());
    let mut end = budget.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = String::with_capacity(end + NOTICE.len());
    out.push_str(&text[..end]);
    out.push_str(NOTICE);
    out
}

/// Read-only inspection of a unit's merged definition and drop-in overrides via
/// `systemctl [--user] cat --no-pager <unit>` (4s timeout, capped at 32 KiB).
pub async fn inspect_systemd_unit_definition(
    unit: &str,
    user_scope: bool,
) -> Result<String, SystemOpsError> {
    if !is_valid_systemd_unit_name(unit) {
        return Err(SystemOpsError::Validation(format!(
            "invalid systemd unit identifier: {unit}"
        )));
    }
    if !command_in_path("systemctl") {
        return Err(SystemOpsError::CommandFailed(
            "systemctl is not available in PATH".into(),
        ));
    }

    let mut cmd = Command::new("systemctl");
    if user_scope {
        cmd.arg("--user");
    }
    cmd.args(["cat", "--no-pager", unit])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .kill_on_drop(true);

    let out = tokio::time::timeout(Duration::from_secs(4), cmd.output())
        .await
        .map_err(|_| {
            SystemOpsError::CommandFailed(format!("timed out reading unit definition for {unit}"))
        })??;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(SystemOpsError::CommandFailed(if stderr.is_empty() {
            format!("no unit definition files found for {unit}")
        } else {
            stderr
        }));
    }

    let raw = String::from_utf8_lossy(&out.stdout);
    Ok(truncate_utf8_with_notice(raw.trim_end(), MAX_UNIT_DEFINITION_BYTES))
}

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

    if parsed_any && total_ms.is_finite() && total_ms >= 0.0 {
        Some(total_ms.round() as u64)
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
            summary_line: trimmed_lines.first().copied().unwrap_or("").to_string(),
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
        summary_line: startup_line.to_string(),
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
        let unit = unit_raw.trim();
        if unit.is_empty() || !unit.contains('.') {
            continue;
        }
        let Some(duration_ms) = parse_systemd_duration_ms(dur_raw) else {
            continue;
        };
        let duration_label = dur_raw.split_whitespace().collect::<Vec<_>>().join(" ");
        entries.push(BootBlameEntry {
            duration_ms,
            duration_label,
            unit: unit.to_string(),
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
    if !command_in_path("systemd-analyze") {
        return BootPerformanceReport::default();
    }

    let time_fut = tokio::time::timeout(
        Duration::from_secs(4),
        Command::new("systemd-analyze")
            .arg("time")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    );

    let blame_fut = tokio::time::timeout(
        Duration::from_secs(4),
        Command::new("systemd-analyze")
            .arg("blame")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    );

    let (time_res, blame_res) = tokio::join!(time_fut, blame_fut);

    let time_summary = match time_res {
        Ok(Ok(out)) if out.status.success() => {
            parse_systemd_analyze_time(&String::from_utf8_lossy(&out.stdout))
        }
        _ => BootTimeSummary::default(),
    };

    let blame_entries = match blame_res {
        Ok(Ok(out)) if out.status.success() => {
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

fn is_safe_snapper_config_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && !name.starts_with('.')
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
    for item in arr {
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
            let snap_type = item
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("single")
                .trim()
                .to_string();
            let date = item
                .get("date")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let description = item
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();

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
    if limit == 0 || !command_in_path("snapper") {
        return Vec::new();
    }

    let mut configs = Vec::new();
    if let Ok(Ok(out)) = tokio::time::timeout(
        Duration::from_secs(2),
        Command::new("snapper")
            .args(["--jsonout", "list-configs"])
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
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
        if let Ok(Ok(out)) = tokio::time::timeout(
            Duration::from_secs(3),
            Command::new("snapper")
                .args(["--jsonout", "list"])
                .env("LC_ALL", "C")
                .stdin(Stdio::null())
                .kill_on_drop(true)
                .output(),
        )
        .await
            && out.status.success()
        {
            all_entries.extend(parse_snapper_json(&String::from_utf8_lossy(&out.stdout), limit));
        }
    } else {
        for cfg in configs.into_iter().take(4) {
            if let Ok(Ok(out)) = tokio::time::timeout(
                Duration::from_secs(3),
                Command::new("snapper")
                    .args(["--jsonout", "-c", &cfg, "list"])
                    .env("LC_ALL", "C")
                    .stdin(Stdio::null())
                    .kill_on_drop(true)
                    .output(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_unit_names_and_protects_critical_system_units() {
        assert!(is_valid_systemd_unit_name("pipewire.service"));
        assert!(is_valid_systemd_unit_name("user@1000.service"));
        assert!(is_valid_systemd_unit_name("archlinux-keyring-wkd-sync.timer"));
        assert!(!is_valid_systemd_unit_name(""));
        assert!(!is_valid_systemd_unit_name("-bad.service"));
        assert!(!is_valid_systemd_unit_name("foo/bar.service"));
        assert!(!is_valid_systemd_unit_name("foo bar.service"));
        assert!(!is_valid_systemd_unit_name(&"a".repeat(129)));

        for critical in [
            "dbus.service",
            "dbus-broker.service",
            "systemd-journald.service",
            "systemd-logind.service",
            "systemd-udevd.service",
            "polkit.service",
            "NetworkManager.service",
            "user@1000.service",
        ] {
            assert!(
                is_protected_critical_system_unit(critical),
                "expected {critical} to be protected"
            );
            assert!(build_systemd_control_invocation(critical, false, SystemdUnitAction::Stop).is_err());
            assert!(
                build_systemd_control_invocation(critical, false, SystemdUnitAction::Disable)
                    .is_err()
            );
        }

        // Restart is allowed on non-session-fatal critical services like NetworkManager & polkit,
        // while blocked on core D-Bus / logind session managers.
        assert!(
            build_systemd_control_invocation(
                "NetworkManager.service",
                false,
                SystemdUnitAction::Restart
            )
            .is_ok()
        );
        assert!(
            build_systemd_control_invocation("polkit.service", false, SystemdUnitAction::Restart)
                .is_ok()
        );
        assert!(
            build_systemd_control_invocation(
                "dbus-broker.service",
                false,
                SystemdUnitAction::Restart
            )
            .is_err()
        );
        assert!(
            build_systemd_control_invocation(
                "systemd-logind.service",
                false,
                SystemdUnitAction::Restart
            )
            .is_err()
        );

        // Non-critical units allow full Polkit actions
        assert!(!is_protected_critical_system_unit("bluetooth.service"));
        assert!(!is_protected_critical_system_unit("NetworkManager-wait-online.service"));
        let (prog, args) =
            build_systemd_control_invocation("bluetooth.service", false, SystemdUnitAction::Enable)
                .unwrap();
        assert_eq!(prog, "pkexec");
        assert_eq!(args, vec!["systemctl", "enable", "bluetooth.service"]);

        let (uprog, uargs) =
            build_systemd_control_invocation("pipewire.service", true, SystemdUnitAction::Restart)
                .unwrap();
        assert_eq!(uprog, "systemctl");
        assert_eq!(uargs, vec!["--user", "restart", "pipewire.service"]);
    }

    #[test]
    fn parses_unit_files_json_with_template_fallback() {
        let raw = r#"[
            {"unit_file":"bluetooth.service","state":"enabled","preset":"disabled"},
            {"unit_file":"arch-audit.service","state":"disabled","preset":"disabled"},
            {"unit_file":"dconf.service","state":"static","preset":null},
            {"unit_file":"cups.service","state":"masked","preset":"disabled"},
            {"unit_file":"user@.service","state":"static","preset":null}
        ]"#;
        let map = parse_unit_files_json(raw);
        assert_eq!(lookup_unit_enablement(&map, "bluetooth.service"), Some("enabled"));
        assert_eq!(lookup_unit_enablement(&map, "arch-audit.service"), Some("disabled"));
        assert_eq!(lookup_unit_enablement(&map, "dconf.service"), Some("static"));
        assert_eq!(lookup_unit_enablement(&map, "cups.service"), Some("masked"));
        assert_eq!(lookup_unit_enablement(&map, "user@1000.service"), Some("static"));
        assert_eq!(lookup_unit_enablement(&map, "nonexistent.service"), None);

        assert!(parse_unit_files_json("not valid json").is_empty());
    }

    #[test]
    fn parses_systemd_analyze_time_and_blame_accurately() {
        let time_raw = "\
Startup finished in 15.925s (firmware) + 3.545s (loader) + 1.663s (kernel) + 1.598s (initrd) + 2.733s (userspace) = 25.464s
graphical.target reached after 2.481s in userspace.";
        let parsed = parse_systemd_analyze_time(time_raw);
        assert!(parsed.available);
        assert_eq!(parsed.total_ms, Some(25_464));
        assert_eq!(parsed.firmware_ms, Some(15_925));
        assert_eq!(parsed.loader_ms, Some(3_545));
        assert_eq!(parsed.kernel_ms, Some(1_663));
        assert_eq!(parsed.initrd_ms, Some(1_598));
        assert_eq!(parsed.userspace_ms, Some(2_733));

        let vm_time = "Startup finished in 890ms (kernel) + 1min 2.110s (userspace) = 1min 3.000s";
        let vm = parse_systemd_analyze_time(vm_time);
        assert!(vm.available);
        assert_eq!(vm.firmware_ms, None);
        assert_eq!(vm.kernel_ms, Some(890));
        assert_eq!(vm.userspace_ms, Some(62_110));
        assert_eq!(vm.total_ms, Some(63_000));

        let container_err = "Bootup is not yet finished.\nPlease try again later.";
        let unavail = parse_systemd_analyze_time(container_err);
        assert!(!unavail.available);
        assert_eq!(unavail.total_ms, None);

        let blame_raw = "\
10min 43.108s archlinux-keyring-wkd-sync.service
      11.401s niridesk-restic-backup.service
       518ms docker.service
       820us systemd-random-seed.service
       120ms man-db.timer
";
        let blame = parse_systemd_analyze_blame(blame_raw, 4);
        assert_eq!(blame.len(), 4);
        assert_eq!(blame[0].unit, "archlinux-keyring-wkd-sync.service");
        assert_eq!(blame[0].duration_ms, 643_108);
        assert_eq!(blame[0].duration_label, "10min 43.108s");
        assert_eq!(blame[1].duration_ms, 11_401);
        assert_eq!(blame[2].duration_ms, 518);
        assert_eq!(blame[3].duration_ms, 1);
    }

    #[test]
    fn parses_snapper_json_and_truncates_utf8_cleanly() {
        let configs_raw = r#"{"configs":[{"config":"home","subvolume":"/home"},{"config":"root","subvolume":"/"}]}"#;
        assert_eq!(
            parse_snapper_configs_json(configs_raw),
            vec!["home".to_string(), "root".to_string()]
        );

        let snaps_raw = r#"{
          "root": [
            {"number": 0, "type": "single", "date": "", "description": "current"},
            {"number": 100, "type": "single", "date": "2026-11-28 06:14:50", "description": "Baseline"},
            {"number": 610, "type": "pre", "date": "2026-12-14 09:18:48", "description": "pacman upgrade"},
            {"number": 611, "type": "post", "date": "2026-12-14 09:18:49", "description": "antigravity-cli"}
          ]
        }"#;
        let parsed = parse_snapper_json(snaps_raw, 2);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].id, 611);
        assert_eq!(parsed[0].snap_type, "post");
        assert_eq!(parsed[0].config, "root");
        assert_eq!(parsed[1].id, 610);

        assert!(parse_snapper_json("invalid", 5).is_empty());

        let long = "中".repeat(15_000);
        let truncated = truncate_utf8_with_notice(&long, MAX_UNIT_DEFINITION_BYTES);
        assert!(truncated.len() <= MAX_UNIT_DEFINITION_BYTES);
        assert!(truncated.contains("[truncated at 32 KiB]"));
    }

    #[tokio::test]
    async fn probes_live_host_systemd_enablement_boot_and_snapper_readonly() {
        let sys_enable = list_systemd_unit_enablement(false).await;
        if command_in_path("systemctl") {
            assert!(
                !sys_enable.is_empty(),
                "expected system systemd unit-files map on Arch host"
            );
            // Read-only definition lookup on a real existing unit
            if let Some(unit) = sys_enable
                .keys()
                .find(|k| is_valid_systemd_unit_name(k) && k.ends_with(".service"))
            {
                let def = inspect_systemd_unit_definition(unit, false)
                    .await
                    .expect("systemctl cat should read system unit without privilege");
                assert!(!def.is_empty());
                assert!(def.len() <= MAX_UNIT_DEFINITION_BYTES);
            }
        }

        // Validation error must reject invalid unit name before touching systemctl
        assert!(matches!(
            inspect_systemd_unit_definition("../bad.service", false).await,
            Err(SystemOpsError::Validation(_))
        ));

        let boot = probe_boot_performance(12).await;
        if boot.available {
            assert!(boot.total_ms.is_some() || !boot.blame_entries.is_empty());
            assert!(boot.blame_entries.len() <= 12);
        }

        // Read-only snapper probe never errors even if unprivileged or absent
        let snaps = probe_snapper_snapshots(6).await;
        assert!(snaps.len() <= 6);
        assert!(snaps.iter().all(|s| s.id > 0));
    }
}
