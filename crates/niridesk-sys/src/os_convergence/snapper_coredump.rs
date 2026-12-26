//! Btrfs / Snapper file-level diff & single-file restore + `systemd-coredump` crash inspector.
//!
//! - **What this file owns**:
//!   - Snapper config discovery, CSV snapshot list parsing, `status` diff parsing,
//!     protected-path restore validation, and Polkit `undochange` / `cleanup` execution.
//!   - Zero-subprocess `/var/lib/systemd/coredump` scanner, `coredumpctl info` sanitizer,
//!     and Polkit coredump vacuum.
//! - **Explicitly does NOT own**: Bootloader default-kernel switching or snapshot creation
//!   (`deep_kernel/bootloader_snapper.rs`) or GTK widgets (`niridesk-studio`).
//! - **Safety invariants**: Refuses restoring over `/etc/{shadow,gshadow,passwd,sudoers,crypttab}`,
//!   backs up the live target file before `undochange`, and redacts `/home/<user>` paths from info output.

use std::fs;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::cmd_env::{SessionEnvScope, resolve_abs_bin_in_path, sanitized_std_command};
use crate::passkey::{has_control_or_bidi, is_bidi_or_format_char, sanitize_label_text};
use crate::polkit::{run_command_output_bounded_sync, run_pkexec_sync};
use crate::system_ops::SystemOpsError;

use super::{backup_existing_file, map_pkexec_err};

const SNAPPER_CONFIGS_DIR: &str = "/etc/snapper/configs";
const COREDUMP_DIR: &str = "/var/lib/systemd/coredump";
const MAX_COREDUMP_ENTRIES: usize = 200;
const PROTECTED_RESTORE_PATHS: &[&str] = &[
    "/etc/shadow",
    "/etc/shadow-",
    "/etc/gshadow",
    "/etc/gshadow-",
    "/etc/passwd",
    "/etc/passwd-",
    "/etc/sudoers",
    "/etc/crypttab",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapperSnapshotRow {
    pub id: u32,
    pub kind: String,
    pub pre_id: Option<u32>,
    pub date: String,
    pub user: String,
    pub cleanup: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapperFileChange {
    pub flags: String,
    pub path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapperInventory {
    pub snapper_installed: bool,
    pub configs: Vec<String>,
    pub snapshots: Vec<SnapperSnapshotRow>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoredumpEntry {
    pub filename: String,
    pub comm: String,
    pub uid: u32,
    pub pid: u32,
    pub timestamp_us: u64,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoredumpInventory {
    pub entries: Vec<CoredumpEntry>,
    pub total_bytes: u64,
    pub dir_accessible: bool,
}

fn sanitize_text(raw: &str) -> String {
    sanitize_label_text(raw, 1024)
}

/// Strictly validate a Snapper config name (`^[A-Za-z0-9_-]{1,32}$`).
pub fn validate_snapper_config_name(cfg: &str) -> Result<&str, SystemOpsError> {
    let s = cfg.trim();
    if s.is_empty()
        || s.len() > 32
        || s.starts_with('-')
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid snapper config name: {cfg:?}"
        )));
    }
    Ok(s)
}

/// Validate a single-file restore path, blocking traversal and critical auth/boot files.
pub fn validate_restore_target_path(path: &str) -> Result<&str, SystemOpsError> {
    let s = path.trim();
    if !s.starts_with('/') || s.len() > 1024 || has_control_or_bidi(s) || s.split('/').any(|seg| seg == "..") {
        return Err(SystemOpsError::Validation(format!("unsafe restore target path: {path:?}")));
    }
    let segs: Vec<&str> = s.split('/').filter(|seg| !seg.is_empty() && *seg != ".").collect();
    let norm = format!("/{}", segs.join("/"));
    if segs.is_empty() || PROTECTED_RESTORE_PATHS.contains(&norm.as_str()) || norm == "/etc/sudoers.d" || norm.starts_with("/etc/sudoers.d/") {
        return Err(SystemOpsError::PermissionDenied(format!("refusing to overwrite protected system file: {s}")));
    }
    Ok(s)
}

/// Zero-subprocess scan of `/etc/snapper/configs`.
pub fn probe_snapper_configs_in(etc_snapper_configs: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(etc_snapper_configs) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if !ft.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if validate_snapper_config_name(&name).is_ok() {
            out.push(name);
        }
    }
    out.sort();
    out
}

/// Parse `snapper --csvout list` rows (skipping header line).
pub fn parse_snapper_csv_list(csv: &str) -> Vec<SnapperSnapshotRow> {
    let mut out = Vec::new();
    for (idx, line) in csv.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || (idx == 0 && trimmed.starts_with("config,")) {
            continue;
        }
        let cols: Vec<&str> = trimmed.splitn(10, ',').collect();
        if cols.len() < 8 {
            continue;
        }
        // Standard columns: config,subvolume,number,default,active,type,pre-number,date,user,used-space/cleanup,description
        let Ok(id) = cols[2].trim().parse::<u32>() else {
            continue;
        };
        let kind = sanitize_text(cols[5]);
        let pre_id = cols[6].trim().parse::<u32>().ok();
        let date = sanitize_text(cols[7]);
        let user = cols.get(8).map(|s| sanitize_text(s)).unwrap_or_default();
        let rest = cols.get(9).copied().unwrap_or("");
        let (cleanup, description) = if let Some((c, d)) = rest.split_once(',') {
            (sanitize_text(c), sanitize_text(d))
        } else {
            (String::new(), sanitize_text(rest))
        };
        out.push(SnapperSnapshotRow {
            id,
            kind,
            pre_id,
            date,
            user,
            cleanup,
            description,
        });
    }
    out.sort_by_key(|a| std::cmp::Reverse(a.id));
    out
}

/// Parse `snapper status <pre>..<post>` lines (`<flags> <path>`).
pub fn parse_snapper_status_diff(stdout: &str) -> Vec<SnapperFileChange> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let clean = sanitize_text(line);
        if let Some((flags, path)) = clean.split_once(' ') {
            let p = path.trim();
            if !flags.is_empty() && p.starts_with('/') {
                out.push(SnapperFileChange {
                    flags: flags.to_string(),
                    path: p.to_string(),
                });
            }
        }
    }
    out
}

fn snapper_installed() -> bool {
    resolve_abs_bin_in_path("snapper").is_some()
}

/// Probe Snapper configs and snapshots for `config` (defaults to first config when empty).
pub fn probe_snapper_inventory(config: &str) -> SnapperInventory {
    let installed = snapper_installed();
    let configs = probe_snapper_configs_in(Path::new(SNAPPER_CONFIGS_DIR));
    if !installed || configs.is_empty() {
        return SnapperInventory {
            snapper_installed: installed,
            configs,
            snapshots: Vec::new(),
            error: None,
        };
    }
    let chosen = if config.trim().is_empty() {
        configs[0].as_str()
    } else {
        config.trim()
    };
    if validate_snapper_config_name(chosen).is_err() {
        return SnapperInventory {
            snapper_installed: true,
            configs,
            snapshots: Vec::new(),
            error: Some("invalid snapper config name".into()),
        };
    }
    let mut cmd = match sanitized_std_command("snapper", SessionEnvScope::Minimal) {
        Ok(cmd) => cmd,
        Err(e) => {
            return SnapperInventory {
                snapper_installed: true,
                configs,
                snapshots: Vec::new(),
                error: Some(e.to_string()),
            };
        }
    };
    cmd.args(["-c", chosen, "--csvout", "list"]);
    match run_command_output_bounded_sync(cmd, Duration::from_secs(5), 256 * 1024, "snapper list") {
        Ok(out) if out.status.success() => SnapperInventory {
            snapper_installed: true,
            configs,
            snapshots: parse_snapper_csv_list(&String::from_utf8_lossy(&out.stdout)),
            error: None,
        },
        Ok(out) => SnapperInventory {
            snapper_installed: true,
            configs,
            snapshots: Vec::new(),
            error: Some(sanitize_text(&String::from_utf8_lossy(&out.stderr))),
        },
        Err(e) => SnapperInventory {
            snapper_installed: true,
            configs,
            snapshots: Vec::new(),
            error: Some(e.to_string()),
        },
    }
}

/// Query file-level changes between two Snapper snapshots.
pub fn query_snapper_diff(
    config: &str,
    pre_id: u32,
    post_id: u32,
) -> Result<Vec<SnapperFileChange>, SystemOpsError> {
    let cfg = validate_snapper_config_name(config)?;
    let mut cmd = sanitized_std_command("snapper", SessionEnvScope::Minimal)?;
    cmd.args(["-c", cfg, "status", &format!("{pre_id}..{post_id}")]);
    let out = run_command_output_bounded_sync(
        cmd,
        Duration::from_secs(10),
        512 * 1024,
        "snapper status",
    )
    .map_err(map_pkexec_err)?;
    if !out.status.success() {
        return Err(SystemOpsError::CommandFailed(sanitize_text(&String::from_utf8_lossy(&out.stderr))));
    }
    Ok(parse_snapper_status_diff(&String::from_utf8_lossy(&out.stdout)))
}

/// Build validated Polkit arguments for restoring a single file from a Snapper snapshot.
pub fn build_snapper_restore_file_polkit_args(
    config: &str,
    snapshot_id: u32,
    target_path: &str,
) -> Result<Vec<String>, SystemOpsError> {
    let cfg = validate_snapper_config_name(config)?;
    let path = validate_restore_target_path(target_path)?;
    if snapshot_id == 0 {
        return Err(SystemOpsError::Validation(
            "snapshot_id must be >= 1".into(),
        ));
    }
    Ok(vec![
        "snapper".to_string(),
        "-c".to_string(),
        cfg.to_string(),
        "undochange".to_string(),
        format!("{snapshot_id}..0"),
        "--".to_string(),
        path.to_string(),
    ])
}

/// Backup the live target file and restore it from `snapshot_id` via Polkit.
pub fn restore_snapper_file_via_polkit(
    config: &str,
    snapshot_id: u32,
    target_path: &str,
) -> Result<(), SystemOpsError> {
    let args = build_snapper_restore_file_polkit_args(config, snapshot_id, target_path)?;
    backup_existing_file("snapper-file-restore", Path::new(target_path));
    let out = run_pkexec_sync(&args, Duration::from_secs(30), "snapper undochange")
        .map_err(map_pkexec_err)?;
    if !out.status.success() {
        return Err(SystemOpsError::CommandFailed(sanitize_text(&String::from_utf8_lossy(&out.stderr))));
    }
    Ok(())
}

/// Build validated Polkit arguments for running Snapper cleanup (`"number"` or `"timeline"`).
pub fn build_snapper_cleanup_polkit_args(
    config: &str,
    algo: &str,
) -> Result<Vec<String>, SystemOpsError> {
    let cfg = validate_snapper_config_name(config)?;
    let a = algo.trim();
    if a != "number" && a != "timeline" {
        return Err(SystemOpsError::Validation(format!(
            "unsupported snapper cleanup algorithm: {algo:?}"
        )));
    }
    Ok(vec![
        "snapper".to_string(),
        "-c".to_string(),
        cfg.to_string(),
        "cleanup".to_string(),
        a.to_string(),
    ])
}

/// Trigger a bounded Snapper cleanup policy run via Polkit.
pub fn run_snapper_cleanup_via_polkit(config: &str, algo: &str) -> Result<(), SystemOpsError> {
    let args = build_snapper_cleanup_polkit_args(config, algo)?;
    let out = run_pkexec_sync(&args, Duration::from_secs(30), "snapper cleanup")
        .map_err(map_pkexec_err)?;
    if !out.status.success() {
        return Err(SystemOpsError::CommandFailed(sanitize_text(&String::from_utf8_lossy(&out.stderr))));
    }
    Ok(())
}

/// Parse a `systemd-coredump` filename (`core.<comm>.<uid>.<boot_id>.<pid>.<ts_us>.<ext>`).
/// Parses the 5 right-most `.`-separated fields so `<comm>` may contain dots or colons.
pub fn parse_coredump_filename(name: &str) -> Option<(String, u32, u32, u64)> {
    let rest = name.strip_prefix("core.")?;
    let parts: Vec<&str> = rest.split('.').collect();
    if parts.len() < 6 {
        return None;
    }
    let n = parts.len();
    let ts_us = parts[n - 2].parse::<u64>().ok()?;
    let pid = parts[n - 3].parse::<u32>().ok()?;
    let _boot = parts[n - 4];
    let uid = parts[n - 5].parse::<u32>().ok()?;
    let comm = sanitize_text(&parts[..n - 5].join("."));
    if comm.is_empty() {
        return None;
    }
    Some((comm, uid, pid, ts_us))
}

/// Zero-subprocess scan of a `systemd-coredump` directory, sorted newest-first.
pub fn scan_coredump_dir_in(dir: &Path) -> CoredumpInventory {
    let Ok(rd) = fs::read_dir(dir) else {
        return CoredumpInventory {
            entries: Vec::new(),
            total_bytes: 0,
            dir_accessible: false,
        };
    };
    let mut entries = Vec::new();
    let mut total_bytes = 0_u64;
    for item in rd.flatten() {
        if !item.file_type().is_ok_and(|ft| ft.is_file()) {
            continue;
        }
        let filename = sanitize_text(&item.file_name().to_string_lossy());
        let Some((comm, uid, pid, timestamp_us)) = parse_coredump_filename(&filename) else {
            continue;
        };
        let size_bytes = item.metadata().map_or(0, |m| m.len());
        total_bytes = total_bytes.saturating_add(size_bytes);
        entries.push(CoredumpEntry {
            filename,
            comm,
            uid,
            pid,
            timestamp_us,
            size_bytes,
        });
    }
    entries.sort_by_key(|a| std::cmp::Reverse(a.timestamp_us));
    entries.truncate(MAX_COREDUMP_ENTRIES);
    CoredumpInventory {
        entries,
        total_bytes,
        dir_accessible: true,
    }
}

/// Scan the system `/var/lib/systemd/coredump` directory.
pub fn scan_coredump_dir() -> CoredumpInventory {
    scan_coredump_dir_in(Path::new(COREDUMP_DIR))
}

fn redact_home_paths(raw: &str) -> String {
    raw.lines()
        .map(|line| {
            let clean: String = line
                .chars()
                .filter(|c| !is_bidi_or_format_char(*c) && (!c.is_control() || *c == '\t'))
                .collect();
            let mut out = String::with_capacity(clean.len());
            let mut rest = clean.as_str();
            while let Some(idx) = rest.find("/home/") {
                out.push_str(&rest[..idx + 6]);
                let after = &rest[idx + 6..];
                let end = after
                    .find(|c: char| c.is_whitespace() || matches!(c, '/' | ':' | ';' | ',' | ')' | ']' | '}' | '"' | '\'' | '\\'))
                    .unwrap_or(after.len());
                if end == 0 {
                    rest = after;
                } else {
                    out.push_str("<user>");
                    rest = &after[end..];
                }
            }
            out.push_str(rest);
            out
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Query sanitized crash summary for `pid` via bounded `coredumpctl --no-pager info`.
pub fn query_sanitized_coredump_info(pid: u32) -> Result<String, SystemOpsError> {
    let mut cmd = sanitized_std_command("coredumpctl", SessionEnvScope::Minimal)?;
    cmd.args(["--no-pager", "info", &pid.to_string()]);
    let out = run_command_output_bounded_sync(
        cmd,
        Duration::from_secs(6),
        32 * 1024,
        "coredumpctl info",
    )
    .map_err(map_pkexec_err)?;
    if !out.status.success() {
        return Err(SystemOpsError::CommandFailed(sanitize_text(&String::from_utf8_lossy(&out.stderr))));
    }
    Ok(redact_home_paths(&String::from_utf8_lossy(&out.stdout)))
}

/// Safely vacuum stored coredump files via Polkit (`systemd-tmpfiles --clean`).
pub fn vacuum_coredumps_via_polkit() -> Result<(), SystemOpsError> {
    let args = vec![
        "find".to_string(),
        COREDUMP_DIR.to_string(),
        "-maxdepth".to_string(),
        "1".to_string(),
        "-type".to_string(),
        "f".to_string(),
        "-name".to_string(),
        "core.*".to_string(),
        "-delete".to_string(),
    ];
    let out = run_pkexec_sync(&args, Duration::from_secs(20), "vacuum coredumps")
        .map_err(map_pkexec_err)?;
    if !out.status.success() {
        return Err(SystemOpsError::CommandFailed(sanitize_text(&String::from_utf8_lossy(&out.stderr))));
    }
    Ok(())
}
