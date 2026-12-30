//! Explicit read requests only. A Snapper CLI call can start snapperd; page
//! construction and passive hardware detection never call this backend.
//! Keep JSON records tied to the exact config name and SUBVOLUME. "status"
//! prints absolute LOC_SYSTEM paths, including non-root configurations.

use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use super::is_safe_snapper_config_name;
use crate::cmd_env::{SessionEnvScope, sanitized_system_command};
use crate::json_document::Object;
use crate::passkey::{has_control_or_bidi, sanitize_label_text};
use crate::polkit::{PkexecError, run_command_output_bounded_async, trusted_executable};
use serde::Deserialize;

use super::{
    ChangeSource, SnapperConfig, SnapperFileChange, SnapperInventory, SnapperSnapshotRow,
    SnapshotIssue, btrfs, restore,
};
use SnapshotIssue::*;

const REPORT_LIMIT: usize = 2 * 1024 * 1024;

async fn run(args: &[&str]) -> Result<String, SnapshotIssue> {
    let mut cmd =
        sanitized_system_command("snapper", SessionEnvScope::Minimal).map_err(|_| Missing)?;
    if !trusted_executable(Path::new(cmd.as_std().get_program())) {
        return Err(Unavailable);
    }
    cmd.args(args);
    let timeout = if args.last() == Some(&"list-configs") {
        crate::deep_kernel::SUBPROCESS_PROBE_TIMEOUT
    } else {
        Duration::from_secs(15)
    };
    let result = run_command_output_bounded_async(cmd, timeout, REPORT_LIMIT, "snapper")
        .await
        .map_err(|e| match e {
            PkexecError::TimedOut { .. } => TimedOut,
            _ => Unavailable,
        })?;
    if !result.status.success() {
        return Err(Unavailable);
    }
    if result.stdout.len() >= REPORT_LIMIT {
        return Err(InvalidReport);
    }
    String::from_utf8(result.stdout).map_err(|_| InvalidReport)
}

fn canonical(path: &str, root: bool) -> bool {
    if path == "/" {
        return root;
    }
    path.len() <= 4096
        && path.starts_with('/')
        && !has_control_or_bidi(path)
        && path[1..]
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && part.len() <= 255)
}

#[derive(Deserialize)]
struct Configs {
    configs: Vec<Config>,
}
#[derive(Deserialize)]
struct Config {
    config: String,
    subvolume: String,
}
#[derive(Deserialize)]
struct UserData {
    #[serde(rename = "nirideskid")]
    request: Option<String>,
}
#[derive(Deserialize)]
struct Row {
    number: u32,
    subvolume: String,
    #[serde(rename = "type")]
    kind: String,
    date: String,
    #[serde(default)]
    description: String,
    #[serde(rename = "read-only")]
    read_only: Option<bool>,
    userdata: Option<UserData>,
}

pub(super) fn configs(raw: &str) -> Result<Vec<SnapperConfig>, SnapshotIssue> {
    let rows = serde_json::from_str::<Configs>(raw)
        .map_err(|_| InvalidReport)?
        .configs;
    if rows.len() > 128 {
        return Err(InvalidReport);
    }
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for row in rows {
        if !is_safe_snapper_config_name(&row.config)
            || !canonical(&row.subvolume, true)
            || !seen.insert(row.config.clone())
        {
            return Err(InvalidReport);
        }
        result.push(SnapperConfig {
            name: row.config,
            subvolume: row.subvolume,
        });
    }
    result.sort_by(|a, b| (a.subvolume != "/", &a.name).cmp(&(b.subvolume != "/", &b.name)));
    Ok(result)
}

pub(super) fn snapshots(
    raw: &str,
    config: &SnapperConfig,
) -> Result<Vec<SnapperSnapshotRow>, SnapshotIssue> {
    // The CLI JSON is a map keyed by config name, not a table. Duplicate
    // decoded keys, duplicate numbers and another volume all invalidate it.
    let map = Object::parse(raw, 1).map_err(|_| InvalidReport)?;
    let array = map.get(&config.name).ok_or(InvalidReport)?;
    let rows: Vec<Row> = serde_json::from_str(array).map_err(|_| InvalidReport)?;
    if rows.len() > 8192 {
        return Err(InvalidReport);
    }
    let mut seen = HashSet::new();
    let mut snapshots = Vec::new();
    for row in rows {
        if row.subvolume != config.subvolume || !seen.insert(row.number) {
            return Err(InvalidReport);
        }
        if row.number == 0 {
            continue;
        }
        if !matches!(row.kind.as_str(), "single" | "pre" | "post") || row.date.is_empty() {
            return Err(InvalidReport);
        }
        let raw_identity =
            serde_json::to_string(&(&row.kind, &row.date, &row.description, row.read_only))
                .map_err(|_| InvalidReport)?;
        snapshots.push(SnapperSnapshotRow {
            config: config.clone(),
            id: row.number,
            kind: row.kind,
            date: sanitize_label_text(&row.date, 96),
            description: if niridesk_config::privacy::has_private_fields(&row.description) {
                String::new()
            } else {
                sanitize_label_text(&row.description, 256)
            },
            request: row
                .userdata
                .and_then(|data| data.request)
                .filter(|s| niridesk_config::proof::is_token(s)),
            description_key: niridesk_config::proof::content(
                "snapper-description",
                Some(&row.description),
            ),
            writable: row.read_only == Some(false),
            identity: niridesk_config::proof::content("snapper-snapshot", Some(&raw_identity)),
        });
    }
    snapshots.sort_by_key(|row| std::cmp::Reverse(row.id));
    Ok(snapshots)
}

pub(super) fn changes(
    raw: &str,
    config: &SnapperConfig,
) -> Result<Vec<SnapperFileChange>, SnapshotIssue> {
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    // Never sanitize or trim before parsing. A truncated, non-UTF-8 or
    // multiline filename must not silently identify another target.
    if !raw.is_empty() && !raw.ends_with('\n') {
        return Err(InvalidReport);
    }
    for line in raw.split_terminator('\n') {
        let (flags, path) = line.split_once(' ').ok_or(InvalidReport)?;
        if !matches!(
            flags.as_bytes(),
            [
                b'+' | b'-' | b'c' | b't' | b'.',
                b'p' | b'.',
                b'u' | b'.',
                b'g' | b'.',
                b'x' | b'.',
                b'a' | b'.'
            ]
        ) || flags == "......"
            || !canonical(path, false)
            || !Path::new(path).starts_with(&config.subvolume)
            || path == config.subvolume
            || !seen.insert(path)
            || seen.len() > 32768
        {
            return Err(InvalidReport);
        }
        result.push(SnapperFileChange {
            source: ChangeSource::Listed(flags.to_owned()),
            path: path.to_owned(),
        });
    }
    // Keep all supported candidates reachable even on very large diffs.
    result.sort_by_key(|item| !item.managed_content());
    Ok(result)
}

async fn list(config: &SnapperConfig) -> Result<Vec<SnapperSnapshotRow>, SnapshotIssue> {
    let raw = run(&[
        "--jsonout",
        "-c",
        &config.name,
        "list",
        "--disable-used-space",
    ])
    .await
    .map_err(|error| match error {
        // Listing configuration names and reading snapshots have different
        // access checks. Avoid matching localized CLI or D-Bus error strings.
        Unavailable => ListUnavailable,
        other => other,
    })?;
    snapshots(&raw, config)
}

/// The upgrade review authorizes only one configuration for the live root.
/// Keep the package workflow's smaller input limit. Never fall back to the
/// first snapshot configuration, which may belong to another subvolume.
pub(crate) fn upgrade_configs(
    raw: &str,
    approved: Option<&SnapperConfig>,
) -> Result<(SnapperConfig, Vec<SnapperConfig>), SnapshotIssue> {
    if raw.len() >= 64 * 1024 {
        return Err(InvalidReport);
    }
    let configs = configs(raw)?;
    let mut roots = configs.iter().filter(|c| c.subvolume() == "/");
    let first = roots.next().ok_or(Unavailable)?;
    if roots.next().is_some() || !first.can_create() {
        return Err(Unavailable);
    }
    if approved.is_some_and(|cfg| cfg != first) {
        return Err(Changed);
    }
    Ok((first.clone(), configs))
}

pub(crate) async fn discover_upgrade_root() -> Result<SnapperConfig, SnapshotIssue> {
    let (root, _) = upgrade_configs(&run(&["--jsonout", "list-configs"]).await?, None)?;
    // Snapper can return "/" from list-configs while denying this user
    // access to list. Check the same bounded, unprivileged JSON report as
    // the receipt path before offering any authorization. No extra columns
    // or newer CLI flags are required, and these rows are never reused.
    list(&root).await?;
    Ok(root)
}

/// Refresh before and after authorization. If the reviewed config name was
/// reused for /home, do not even list that volume's potentially private rows.
pub(super) async fn upgrade_inventory(
    approved: &SnapperConfig,
) -> Result<SnapperInventory, SnapshotIssue> {
    let (root, configs) =
        upgrade_configs(&run(&["--jsonout", "list-configs"]).await?, Some(approved))?;
    Ok(SnapperInventory {
        snapshots: list(&root).await?,
        configs,
        selected: Some(root),
        issue: None,
    })
}

/// Call on an explicit request. A failing list must not be displayed as
/// zero snapshots; other configured subvolumes remain selectable.
pub async fn probe_snapper_inventory(
    requested: Option<&SnapperConfig>,
) -> Result<SnapperInventory, SnapshotIssue> {
    let configs = configs(&run(&["--jsonout", "list-configs"]).await?)?;
    let selected = match requested {
        None => configs.first().cloned(),
        Some(cfg) if configs.contains(cfg) => Some(cfg.clone()),
        Some(_) => return Err(Changed),
    };
    let mut inv = SnapperInventory {
        configs,
        selected,
        ..Default::default()
    };
    if let Some(config) = &inv.selected {
        match list(config).await {
            Ok(rows) => inv.snapshots = rows,
            Err(e) => inv.issue = Some(e),
        }
    }
    Ok(inv)
}

pub async fn query_snapper_diff(
    snapshot: &SnapperSnapshotRow,
) -> Result<Vec<SnapperFileChange>, SnapshotIssue> {
    let config = &snapshot.config;
    let inv = probe_snapper_inventory(Some(config)).await?;
    if let Some(error) = inv.issue {
        return Err(error);
    }
    if snapshot.id == 0 || !inv.snapshots.contains(snapshot) {
        return Err(Changed);
    }
    let range = format!("{}..0", snapshot.id);
    let raw = run(&["-c", &config.name, "status", &range]).await?;
    changes(&raw, config)
}

/// Re-read the official list for either source, both before preview and before
/// saving. A direct match can never supersede an addition or metadata change.
pub(super) async fn verify(
    snapshot: &SnapperSnapshotRow,
    file: &SnapperFileChange,
) -> Result<btrfs::Evidence, SnapshotIssue> {
    if snapshot.writable || !file.managed_content() {
        return Err(Protected);
    }
    let item = restore::target(file.path()).ok_or(Protected)?;
    let listed = query_snapper_diff(snapshot).await?;
    let present = listed.iter().find(|entry| entry.path == file.path);
    match (&file.source, present) {
        (ChangeSource::Listed(_), Some(now)) if now == file => {}
        (ChangeSource::Direct(_), None) => {}
        _ => return Err(Changed),
    }
    let evidence = btrfs::inspect(snapshot, item)?;
    if let ChangeSource::Direct(expected) = &file.source
        && **expected != evidence.receipt(snapshot, item)
    {
        return Err(Changed);
    }
    Ok(evidence)
}
