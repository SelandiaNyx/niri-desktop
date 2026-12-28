//! Explicit, bounded AUR RPC v5 lookup for a fixed selection of packages. Never
//! re-enumerate the installed list or send names during startup, hydration or refresh.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;

use crate::cmd_env::{SessionEnvScope, sanitized_tokio_command};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use super::deprecated_rank::{
    AurRpcPackageInfo, DeprecatedPackagesAuditReport, FlaggedPackageAuditItem,
    ForeignPackageHealthStatus, aur_package_web_url, classify_foreign_package,
    normalize_package_stem, parse_aur_rpc_v5_results, url_encode_path_segment,
};
use super::deprecated_scoring::{FlaggedPackageContext, rank_replacement_candidates_with_context};
use super::{
    AUR_CURL_MAX_TIME_SECS, AUR_INFO_BATCH_SIZE, AUR_RPC_V5_BASE, AUR_SUBPROCESS_GUARD_TIMEOUT,
    MAX_AUDIT_CONCURRENCY, MAX_REPLACEMENT_AUDIT_PKGS, OFFICIAL_AUR_URL, PACMAN_CMD_TIMEOUT,
    PACMAN_LOCAL_DB_PATH,
};
use crate::app_store_and_netsec::repo_upgrade::{RepoSearchResult, parse_pacman_ss_output};
use crate::polkit::{DEFAULT_MAX_OUTPUT_BYTES, run_command_output_bounded_async};
use crate::system_ops::{SystemOpsError, command_in_path};

const MAX_AUR_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

async fn get_aur_records(url: &str) -> Result<String, SystemOpsError> {
    let parsed = crate::http_client::validate_http_url_scheme(url, true)
        .map_err(SystemOpsError::Validation)?;
    if parsed.host_str() != Some("aur.archlinux.org") || parsed.port().is_some() {
        return Err(SystemOpsError::Validation("invalid AUR lookup host".into()));
    }
    let timeout = std::time::Duration::from_secs(AUR_CURL_MAX_TIME_SECS);
    let client = crate::http_client::build_direct_https_client(timeout)
        .map_err(|e| SystemOpsError::CommandFailed(format!("AUR TLS client init failed: {e}")))?;

    let mut resp = tokio::time::timeout(AUR_SUBPROCESS_GUARD_TIMEOUT, client.get(parsed).send())
        .await
        .map_err(|_| SystemOpsError::CommandFailed("AUR HTTPS request timed out".into()))?
        .map_err(|_| SystemOpsError::CommandFailed("AUR HTTPS request failed".to_owned()))?;

    if !resp.status().is_success() {
        return Err(SystemOpsError::CommandFailed(format!(
            "AUR RPC returned HTTP {}",
            resp.status().as_u16()
        )));
    }
    if resp
        .content_length()
        .is_some_and(|n| n > MAX_AUR_RESPONSE_BYTES as u64)
    {
        return Err(SystemOpsError::Validation(
            "AUR RPC response exceeded 4 MiB safety limit".into(),
        ));
    }
    let deadline = tokio::time::Instant::now() + AUR_SUBPROCESS_GUARD_TIMEOUT;
    let mut buf = Vec::new();
    while let Some(chunk) = tokio::time::timeout_at(deadline, resp.chunk())
        .await
        .map_err(|_| SystemOpsError::CommandFailed("AUR response stream timed out".into()))?
        .map_err(|_| SystemOpsError::CommandFailed("AUR response read failed".to_owned()))?
    {
        if buf.len().saturating_add(chunk.len()) > MAX_AUR_RESPONSE_BYTES {
            return Err(SystemOpsError::Validation(
                "AUR RPC response exceeded 4 MiB safety limit".into(),
            ));
        }
        buf.extend_from_slice(&chunk);
    }

    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn load_local_descriptions_and_names(
    local_db: &Path,
) -> (HashMap<String, String>, HashSet<String>) {
    let mut descs = HashMap::new();
    let mut names = HashSet::new();
    let Ok(entries) = fs::read_dir(local_db) else {
        return (descs, names);
    };
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|ft| ft.is_dir()) {
            continue;
        }
        let Ok(raw) = crate::fs_safe::read_string_bounded_strict(
            &entry.path().join("desc"),
            256 * 1024,
            false,
        ) else {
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

/// Only issue requests for reviewed rows. A search for a replacement can include
/// a normalized stem of that same name. No versions or descriptions leave the host.
pub async fn audit_foreign_packages_and_replacements(
    selection: super::ForeignSelection,
) -> DeprecatedPackagesAuditReport {
    let mut foreign_pkgs = selection.0;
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
        match get_aur_records(&url).await {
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
        let aur_url = aur_package_web_url(&pkg.name).unwrap_or_else(|_| {
            format!(
                "{OFFICIAL_AUR_URL}/packages/{}",
                url_encode_path_segment(&pkg.name)
            )
        });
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
            item.name.clone(),
            item.status.clone(),
            item.installed_version.clone(),
            item.aur_version.clone(),
            item.num_votes,
        );
        set.spawn(async move {
            let _permit = permit_sem.acquire_owned().await;
            let stem = normalize_package_stem(&pkg_name);
            let search_url = format!(
                "{AUR_RPC_V5_BASE}/search/{}",
                url_encode_path_segment(&stem)
            );
            let (official_hits, aur_hits) =
                tokio::join!(search_official_repo_for_stem(&stem), async {
                    match get_aur_records(&search_url).await {
                        Ok(body) => parse_aur_rpc_v5_results(&body).unwrap_or_default(),
                        Err(_) => Vec::new(),
                    }
                });
            let ctx = FlaggedPackageContext {
                name: &pkg_name,
                stem: &stem,
                status: &status,
                installed_version: &inst_ver,
                aur_version: aur_ver.as_deref(),
                num_votes: votes,
            };
            let replacements = rank_replacement_candidates_with_context(
                &ctx,
                &official_hits,
                &aur_hits,
                &installed_ref,
            );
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
