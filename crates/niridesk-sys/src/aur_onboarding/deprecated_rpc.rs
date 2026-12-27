//! Live foreign-package deprecation audit (bounded `curl` AUR RPC v5 + official repo lookup)
//! and interactive terminal migration script builder.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;

use crate::cmd_env::{SessionEnvScope, sanitized_tokio_command};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::app_store_and_netsec::repo_upgrade::{
    RepoSearchResult, is_protected_core_package, parse_pacman_ss_output, validate_arch_package_name,
};
use crate::polkit::{DEFAULT_MAX_OUTPUT_BYTES, PkexecError, run_command_output_bounded_async};
use crate::system_ops::{SystemOpsError, command_in_path};
use super::deprecated_rank::{
    AurRpcPackageInfo, DeprecatedPackagesAuditReport, FlaggedPackageAuditItem,
    ForeignPackageHealthStatus, aur_package_web_url, classify_foreign_package,
    normalize_package_stem, parse_aur_rpc_v5_results, parse_pacman_qm_output,
    url_encode_path_segment,
};
use super::deprecated_scoring::{FlaggedPackageContext, rank_replacement_candidates_with_context};
use super::helper_detect::resolve_terminal_exec_argv;
use super::{
    AUR_CURL_MAX_TIME_SECS, AUR_INFO_BATCH_SIZE, AUR_RPC_V5_BASE, AUR_SUBPROCESS_GUARD_TIMEOUT,
    MAX_AUDIT_CONCURRENCY, MAX_REPLACEMENT_AUDIT_PKGS, OFFICIAL_AUR_URL, PACMAN_CMD_TIMEOUT,
    PACMAN_LOCAL_DB_PATH,
};

const MAX_AUR_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_PACMAN_QM_BYTES: usize = 2 * 1024 * 1024;

async fn run_aur_curl_get(url: &str) -> Result<String, SystemOpsError> {
    let parsed = crate::http_client::validate_http_url_scheme(url, true)
        .map_err(SystemOpsError::Validation)?;
    let timeout = std::time::Duration::from_secs(AUR_CURL_MAX_TIME_SECS);
    let client = crate::http_client::build_http_client(true, timeout, Some(timeout))
        .map_err(|e| SystemOpsError::CommandFailed(format!("AUR TLS client init failed: {e}")))?;

    let mut resp = tokio::time::timeout(AUR_SUBPROCESS_GUARD_TIMEOUT, client.get(parsed).send())
        .await
        .map_err(|_| SystemOpsError::CommandFailed("AUR HTTPS request timed out".into()))?
        .map_err(|e| SystemOpsError::CommandFailed(format!("AUR HTTPS request failed: {e}")))?;

    if !resp.status().is_success() {
        return Err(SystemOpsError::CommandFailed(format!("AUR RPC returned HTTP {}", resp.status().as_u16())));
    }
    if resp.content_length().is_some_and(|n| n > MAX_AUR_RESPONSE_BYTES as u64) {
        return Err(SystemOpsError::Validation("AUR RPC response exceeded 4 MiB safety limit".into()));
    }
    let deadline = tokio::time::Instant::now() + AUR_SUBPROCESS_GUARD_TIMEOUT;
    let mut buf = Vec::new();
    while let Some(chunk) = tokio::time::timeout_at(deadline, resp.chunk())
        .await
        .map_err(|_| SystemOpsError::CommandFailed("AUR response stream timed out".into()))?
        .map_err(|e| SystemOpsError::CommandFailed(format!("AUR response read failed: {e}")))?
    {
        if buf.len().saturating_add(chunk.len()) > MAX_AUR_RESPONSE_BYTES {
            return Err(SystemOpsError::Validation("AUR RPC response exceeded 4 MiB safety limit".into()));
        }
        buf.extend_from_slice(&chunk);
    }

    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn load_local_descriptions_and_names(local_db: &Path) -> (HashMap<String, String>, HashSet<String>) {
    let mut descs = HashMap::new();
    let mut names = HashSet::new();
    let Ok(entries) = fs::read_dir(local_db) else {
        return (descs, names);
    };
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|ft| ft.is_dir()) {
            continue;
        }
        let Ok(raw) =
            crate::fs_safe::read_string_bounded_strict(&entry.path().join("desc"), 256 * 1024, false)
        else {
            continue;
        };
        let mut name = String::new();
        let mut desc = String::new();
        let mut section: Option<&str> = None;
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                section = None;
                continue;
            }
            if trimmed.starts_with('%') && trimmed.ends_with('%') {
                section = Some(trimmed);
                continue;
            }
            match section {
                Some("%NAME%") if name.is_empty() => name = trimmed.to_string(),
                Some("%DESC%") if desc.is_empty() => {
                    desc = crate::http_client::sanitize_single_line(trimmed, 512);
                }
                _ => {}
            }
        }
        if !name.is_empty() {
            names.insert(name.clone());
            if !desc.is_empty() {
                descs.insert(name, desc);
            }
        }
    }
    (descs, names)
}

async fn search_official_repo_for_stem(stem: &str) -> Vec<RepoSearchResult> {
    if stem.is_empty() || stem.starts_with('-') || !command_in_path("pacman") {
        return Vec::new();
    }
    let Ok(mut cmd) = sanitized_tokio_command("pacman", SessionEnvScope::Minimal) else {
        return Vec::new();
    };
    cmd.args(["-Ss", "--color", "never", "--", stem]);
    let Ok(out) = run_command_output_bounded_async(
        cmd,
        PACMAN_CMD_TIMEOUT,
        DEFAULT_MAX_OUTPUT_BYTES,
        "pacman -Ss",
    )
    .await
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    parse_pacman_ss_output(&String::from_utf8_lossy(&out.stdout))
        .into_iter()
        .filter(|r| !r.is_aur)
        .collect()
}

fn status_severity_rank(status: &ForeignPackageHealthStatus) -> u8 {
    match status {
        ForeignPackageHealthStatus::RemovedFromAur => 0,
        ForeignPackageHealthStatus::Orphaned => 1,
        ForeignPackageHealthStatus::OutOfDate { .. } => 2,
        ForeignPackageHealthStatus::Healthy => 3,
    }
}

/// Audit all installed foreign (`pacman -Qm`) packages against AUR RPC v5 in bounded batches
/// (`<= 80` packages/request) and discover official-repo or maintained-AUR replacements for up to
/// 24 flagged packages with bounded concurrency (`<= 4`).
///
/// Degrades gracefully on offline hosts or missing `curl`/`pacman` without ever panicking or
/// mutating system state.
pub async fn audit_foreign_packages_and_replacements() -> DeprecatedPackagesAuditReport {
    if !command_in_path("pacman") {
        return DeprecatedPackagesAuditReport {
            total_foreign: 0,
            flagged: Vec::new(),
            healthy_count: 0,
            aur_reachable: false,
            warning: Some("pacman binary is unavailable in PATH".to_string()),
        };
    }

    let empty_report = |warning: String| DeprecatedPackagesAuditReport {
        total_foreign: 0,
        flagged: Vec::new(),
        healthy_count: 0,
        aur_reachable: false,
        warning: Some(warning),
    };
    let mut qm_cmd = match sanitized_tokio_command("pacman", SessionEnvScope::Minimal) {
        Ok(cmd) => cmd,
        Err(e) => return empty_report(e.to_string()),
    };
    qm_cmd.arg("-Qm");
    let qm_out = run_command_output_bounded_async(
        qm_cmd,
        PACMAN_CMD_TIMEOUT,
        MAX_PACMAN_QM_BYTES,
        "pacman -Qm",
    )
    .await;
    let mut foreign_pkgs = match qm_out {
        Ok(out) if out.status.success() => {
            parse_pacman_qm_output(&String::from_utf8_lossy(&out.stdout))
        }
        // `pacman -Qm` exits 1 with empty stdout when zero foreign packages are installed.
        Ok(out) if out.status.code() == Some(1) && out.stdout.is_empty() => Vec::new(),
        Ok(out) => {
            let err = crate::http_client::sanitize_single_line(&String::from_utf8_lossy(&out.stderr), 256);
            return empty_report(if err.is_empty() {
                "pacman -Qm exited with an error".to_string()
            } else {
                err
            });
        }
        Err(e) => {
            let msg = match e {
                PkexecError::TimedOut { .. } => "pacman -Qm timed out".to_string(),
                PkexecError::Io(io) => io.to_string(),
                other => other.to_string(),
            };
            return empty_report(msg);
        }
    };

    let total_foreign = foreign_pkgs.len();
    if total_foreign == 0 {
        return DeprecatedPackagesAuditReport {
            total_foreign: 0,
            flagged: Vec::new(),
            healthy_count: 0,
            aur_reachable: true,
            warning: None,
        };
    }

    let (local_descs, installed_names) = tokio::task::spawn_blocking(|| {
        load_local_descriptions_and_names(Path::new(PACMAN_LOCAL_DB_PATH))
    })
    .await
    .unwrap_or_default();

    for pkg in &mut foreign_pkgs {
        if let Some(desc) = local_descs.get(&pkg.name) {
            pkg.description = desc.clone();
        }
    }

    // Batch `info` lookups at <= 80 packages per HTTP GET so URL lengths stay well inside limits.
    let mut aur_map: HashMap<String, AurRpcPackageInfo> = HashMap::new();
    let mut queried_names: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut any_batch_ok = false;
    let mut last_err: Option<String> = None;

    for chunk in foreign_pkgs.chunks(AUR_INFO_BATCH_SIZE) {
        let query = chunk
            .iter()
            .map(|p| format!("arg[]={}", url_encode_path_segment(&p.name)))
            .collect::<Vec<_>>()
            .join("&");
        let url = format!("{AUR_RPC_V5_BASE}/info?{query}");
        match run_aur_curl_get(&url).await {
            Ok(body) => match parse_aur_rpc_v5_results(&body) {
                Ok(records) => {
                    any_batch_ok = true;
                    for p in chunk {
                        queried_names.insert(p.name.to_ascii_lowercase());
                    }
                    for rec in records {
                        aur_map.insert(rec.name.to_ascii_lowercase(), rec);
                    }
                }
                Err(e) => {
                    last_err = Some(e.to_string());
                }
            },
            Err(e) => {
                last_err = Some(e.to_string());
                if !any_batch_ok {
                    break;
                }
            }
        }
    }

    if !any_batch_ok {
        return DeprecatedPackagesAuditReport {
            total_foreign,
            flagged: Vec::new(),
            healthy_count: 0,
            aur_reachable: false,
            warning: last_err.or_else(|| Some("AUR RPC v5 is unreachable".to_string())),
        };
    }

    let mut healthy_count = 0_usize;
    let mut flagged = Vec::new();
    for pkg in &foreign_pkgs {
        let key = pkg.name.to_ascii_lowercase();
        // Never falsely flag packages from a batch whose RPC request failed!
        if !queried_names.contains(&key) {
            continue;
        }
        let aur_info = aur_map.get(&key);
        let status = classify_foreign_package(aur_info);
        if status == ForeignPackageHealthStatus::Healthy {
            healthy_count += 1;
            continue;
        }
        let aur_url = aur_package_web_url(&pkg.name)
            .unwrap_or_else(|_| format!("{OFFICIAL_AUR_URL}/packages/{}", url_encode_path_segment(&pkg.name)));
        flagged.push(FlaggedPackageAuditItem {
            name: pkg.name.clone(),
            installed_version: pkg.version.clone(),
            installed_desc: pkg.description.clone(),
            status,
            aur_version: aur_info.map(|r| r.version.clone()),
            aur_url,
            maintainer: aur_info.and_then(|r| r.maintainer.clone()),
            num_votes: aur_info.map_or(0, |r| r.num_votes),
            replacements: Vec::new(),
        });
    }

    flagged.sort_by(|a, b| {
        status_severity_rank(&a.status)
            .cmp(&status_severity_rank(&b.status))
            .then_with(|| a.name.cmp(&b.name))
    });

    let mut warning = if flagged.len() > MAX_REPLACEMENT_AUDIT_PKGS {
        Some(format!(
            "Replacement discovery limited to the top {MAX_REPLACEMENT_AUDIT_PKGS} of {} flagged packages",
            flagged.len()
        ))
    } else {
        None
    };
    if let Some(err) = last_err {
        warning = Some(match warning {
            Some(w) => format!("{w}; partial AUR error: {err}"),
            None => format!("Partial AUR error: {err}"),
        });
    }

    let audit_limit = flagged.len().min(MAX_REPLACEMENT_AUDIT_PKGS);
    let sem = Arc::new(Semaphore::new(MAX_AUDIT_CONCURRENCY));
    let installed_arc = Arc::new(installed_names);
    let mut set = JoinSet::new();

    for (idx, item) in flagged.iter().take(audit_limit).enumerate() {
        let permit_sem = Arc::clone(&sem);
        let installed_ref = Arc::clone(&installed_arc);
        let (pkg_name, status, inst_ver, aur_ver, votes) = (
            item.name.clone(), item.status.clone(), item.installed_version.clone(),
            item.aur_version.clone(), item.num_votes,
        );
        set.spawn(async move {
            let _permit = permit_sem.acquire_owned().await;
            let stem = normalize_package_stem(&pkg_name);
            let search_url = format!("{AUR_RPC_V5_BASE}/search/{}", url_encode_path_segment(&stem));
            let (official_hits, aur_hits) = tokio::join!(search_official_repo_for_stem(&stem), async {
                match run_aur_curl_get(&search_url).await {
                    Ok(body) => parse_aur_rpc_v5_results(&body).unwrap_or_default(),
                    Err(_) => Vec::new(),
                }
            });
            let ctx = FlaggedPackageContext {
                name: &pkg_name, stem: &stem, status: &status,
                installed_version: &inst_ver, aur_version: aur_ver.as_deref(), num_votes: votes,
            };
            let replacements = rank_replacement_candidates_with_context(&ctx, &official_hits, &aur_hits, &installed_ref);
            (idx, replacements)
        });
    }

    while let Some(joined) = set.join_next().await {
        if let Ok((idx, replacements)) = joined
            && let Some(slot) = flagged.get_mut(idx)
        {
            slot.replacements = replacements;
        }
    }

    DeprecatedPackagesAuditReport {
        total_foreign,
        flagged,
        healthy_count,
        aur_reachable: true,
        warning,
    }
}

// Static migration scripts receiving `old_pkg` strictly as `$1` and `new_pkg` strictly as `$2`.
// Never interpolate package names into shell strings, never run `pacman -Sy <pkg>`, and never `-Rns`.
const MIGRATE_OFFICIAL_SCRIPT: &str = r#"set -uo pipefail
old_pkg="$1"
new_pkg="$2"
echo "=== NiriDesk Studio: Migrate $old_pkg -> $new_pkg (official repo) ==="
if sudo pacman -Syu --needed -- "$new_pkg"; then
  if pacman -Q -- "$old_pkg" >/dev/null 2>&1; then
    echo
    echo "Removing old package $old_pkg (pacman -Rn)..."
    sudo pacman -Rn -- "$old_pkg"
    rc=$?
  else
    echo "$old_pkg is no longer installed (already replaced)."
    rc=0
  fi
else
  rc=$?
fi
echo
read -r -p "Press Enter to close... " _ || true
exit "$rc""#;

const MIGRATE_AUR_PARU_SCRIPT: &str = r#"set -uo pipefail
old_pkg="$1"
new_pkg="$2"
echo "=== NiriDesk Studio: Migrate $old_pkg -> $new_pkg (AUR via paru) ==="
if paru -S -- "$new_pkg"; then
  if pacman -Q -- "$old_pkg" >/dev/null 2>&1; then
    echo
    echo "Removing old package $old_pkg (pacman -Rn)..."
    sudo pacman -Rn -- "$old_pkg"
    rc=$?
  else
    echo "$old_pkg is no longer installed (already replaced)."
    rc=0
  fi
else
  rc=$?
fi
echo
read -r -p "Press Enter to close... " _ || true
exit "$rc""#;

const MIGRATE_AUR_YAY_SCRIPT: &str = r#"set -uo pipefail
old_pkg="$1"
new_pkg="$2"
echo "=== NiriDesk Studio: Migrate $old_pkg -> $new_pkg (AUR via yay) ==="
if yay -S -- "$new_pkg"; then
  if pacman -Q -- "$old_pkg" >/dev/null 2>&1; then
    echo
    echo "Removing old package $old_pkg (pacman -Rn)..."
    sudo pacman -Rn -- "$old_pkg"
    rc=$?
  else
    echo "$old_pkg is no longer installed (already replaced)."
    rc=0
  fi
else
  rc=$?
fi
echo
read -r -p "Press Enter to close... " _ || true
exit "$rc""#;

/// Build a safe interactive terminal command vector migrating `old_pkg` -> `new_pkg`.
///
/// Strictly validates both package names with [`validate_arch_package_name`], rejects identical
/// source/target names, blocks protected core OS packages via [`is_protected_core_package`],
/// passes package names solely as positional args (`$1`, `$2`) to a static `bash -c` script,
/// uses `pacman -Syu --needed` for official targets (never `-Sy <pkg>`), and uses `pacman -Rn`
/// for old-package removal (never `-Rns`).
pub fn build_terminal_migrate_package_command(
    old_pkg: &str,
    new_pkg: &str,
    new_is_aur: bool,
) -> Result<Vec<String>, SystemOpsError> {
    validate_arch_package_name(old_pkg)?;
    validate_arch_package_name(new_pkg)?;
    if old_pkg == new_pkg {
        return Err(SystemOpsError::Validation(format!(
            "old and new package names must differ ('{old_pkg}')"
        )));
    }
    if is_protected_core_package(old_pkg) {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to migrate/remove protected core package '{old_pkg}'"
        )));
    }

    let mut argv = resolve_terminal_exec_argv()?;
    let script = if new_is_aur {
        if command_in_path("paru") {
            MIGRATE_AUR_PARU_SCRIPT
        } else if command_in_path("yay") {
            MIGRATE_AUR_YAY_SCRIPT
        } else {
            return Err(SystemOpsError::CommandFailed(
                "no AUR helper (paru or yay) is installed for AUR replacement migration".into(),
            ));
        }
    } else {
        MIGRATE_OFFICIAL_SCRIPT
    };

    argv.extend([
        "bash".to_string(),
        "-c".to_string(),
        script.to_string(),
        "_".to_string(),
        old_pkg.to_string(),
        new_pkg.to_string(),
    ]);
    Ok(argv)
}

