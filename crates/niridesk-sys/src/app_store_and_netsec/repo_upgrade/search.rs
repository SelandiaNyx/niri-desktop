//! Live `pacman` / `paru` / `yay -Ss` Search Runner and Sanitized Output Parser
//! for `app_store_and_netsec::repo_upgrade`.
//!
//! - **What this file owns**:
//!   - `RepoSearchResult` data model.
//!   - `parse_pacman_ss_output`: parses 2-line `repo/name version [installed]\n    description`
//!     output from `pacman`, `paru`, and `yay` with ANSI stripping, whitespace-first Bidi/control
//!     sanitization, per-field character caps, and a hard [`MAX_SEARCH_RESULTS`] entry ceiling.
//!   - `search_arch_packages`: read-only async search with `env_clear()`, sanitized `PATH`,
//!     `6s` timeout, `1 MiB` bounded pipe capture, `--` end-of-options, and graceful fallback from
//!     `paru`/`yay` to official `pacman -Ss`.
//! - **Explicitly does NOT touch**: Privileged `pkexec` operations (`polkit_ops`), local pacman DB
//!   scanning (`catalog_store`), or Studio GTK4 widgets.
//! - **Safety & fault-isolation boundaries**: Never runs with `pkexec`; drains and caps subprocess
//!   stdout/stderr via `run_command_output_bounded_async` so runaway output cannot exhaust memory
//!   or deadlock the child pipe.

use std::env;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::app_store_and_netsec::command_in_path;
use crate::cmd_env::{SessionEnvScope, sanitized_tokio_command};
use crate::polkit::run_command_output_bounded_async;
use crate::system_ops::SystemOpsError;

use super::guard::{build_search_args, validate_arch_package_name, validate_arch_search_query};
use super::sanitize::{
    MAX_DESCRIPTION_CHARS, MAX_ERROR_CHARS, MAX_VERSION_CHARS, sanitize_append_description,
    sanitize_single_line, strip_ansi_sequences,
};

const SEARCH_TIMEOUT: Duration = Duration::from_secs(6);
/// Upper byte cap captured from each stdout/stderr pipe during repository/AUR search.
const MAX_SEARCH_OUTPUT_BYTES: usize = 1024 * 1024;
/// Hard ceiling on parsed `RepoSearchResult` entries returned from any single search output.
pub(super) const MAX_SEARCH_RESULTS: usize = 500;

/// Result item returned by [`parse_pacman_ss_output`] and [`search_arch_packages`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoSearchResult {
    pub repo: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub installed: bool,
    pub is_aur: bool,
}

pub(super) fn is_valid_repo_prefix(repo: &str) -> bool {
    !repo.is_empty()
        && repo.len() <= 64
        && repo
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'_' | b'-'))
}

fn parse_pacman_ss_header_line(line: &str) -> Option<RepoSearchResult> {
    if line.is_empty() || line.starts_with(' ') || line.starts_with('\t') {
        return None;
    }
    let mut parts = line.split_whitespace();
    let repo_pkg = parts.next()?;
    let (repo, name) = repo_pkg.split_once('/')?;
    if !is_valid_repo_prefix(repo) || validate_arch_package_name(name).is_err() {
        return None;
    }

    let raw_version = parts.next().unwrap_or("");
    let version = sanitize_single_line(raw_version, MAX_VERSION_CHARS);
    let rest_lower = parts.collect::<Vec<_>>().join(" ").to_ascii_lowercase();
    let installed = rest_lower.contains("[installed]") || rest_lower.contains("[installed:");
    let is_aur = repo.eq_ignore_ascii_case("aur");

    Some(RepoSearchResult {
        repo: repo.to_string(),
        name: name.to_string(),
        version,
        description: String::new(),
        installed,
        is_aur,
    })
}

/// Parse standard 2-line `repo/name version [installed]\n    description` output produced by
/// `pacman -Ss`, `paru -Ss`, and `yay -Ss` (including size/vote brackets and `[Installed]` variants).
///
/// Strips ANSI CSI/OSC escapes, applies whitespace-first Bidi/control sanitization to `version`
/// and `description`, bounds field lengths, and stops at [`MAX_SEARCH_RESULTS`] entries.
pub fn parse_pacman_ss_output(raw: &str) -> Vec<RepoSearchResult> {
    let mut results = Vec::new();
    let mut current: Option<RepoSearchResult> = None;

    for raw_line in raw.lines() {
        let stripped = strip_ansi_sequences(raw_line);
        let line_no_cr = stripped.strip_suffix('\r').unwrap_or(&stripped);
        if line_no_cr.trim().is_empty() {
            if let Some(item) = current.take() {
                results.push(item);
                if results.len() >= MAX_SEARCH_RESULTS {
                    break;
                }
            }
            continue;
        }
        if (line_no_cr.starts_with(' ') || line_no_cr.starts_with('\t'))
            && let Some(ref mut item) = current
        {
            sanitize_append_description(&mut item.description, line_no_cr, MAX_DESCRIPTION_CHARS);
            continue;
        }
        if let Some(header) = parse_pacman_ss_header_line(line_no_cr) {
            if let Some(prev) = current.take() {
                results.push(prev);
                if results.len() >= MAX_SEARCH_RESULTS {
                    break;
                }
            }
            current = Some(header);
        } else if let Some(prev) = current.take() {
            results.push(prev);
            if results.len() >= MAX_SEARCH_RESULTS {
                break;
            }
        }
    }

    if results.len() < MAX_SEARCH_RESULTS
        && let Some(last) = current.take()
    {
        results.push(last);
    }

    results
}

fn is_valid_abs_xdg_path(val: &OsStr) -> bool {
    let bytes = val.as_bytes();
    !bytes.is_empty()
        && !bytes.iter().any(|&b| b < 0x20 || b == 0x7f)
        && val.to_str().is_none_or(|s| !s.chars().any(char::is_control))
        && Path::new(val).is_absolute()
}

async fn run_search_tool(
    bin: &str,
    terms: &[String],
) -> Result<(bool, i32, String, String), SystemOpsError> {
    let args = build_search_args(terms);
    let mut cmd = sanitized_tokio_command(bin, SessionEnvScope::Minimal)
        .map_err(|err| SystemOpsError::CommandFailed(err.to_string()))?;
    cmd.args(&args);

    // `sanitized_tokio_command` already provides trusted `HOME`. AUR helpers may also read
    // custom XDG config/cache paths; forward only validated absolute paths free of control chars.
    if bin != "pacman" {
        for key in ["XDG_CONFIG_HOME", "XDG_CACHE_HOME"] {
            if let Some(val) = env::var_os(key).filter(|v| is_valid_abs_xdg_path(v)) {
                cmd.env(key, val);
            }
        }
    }

    let label = format!("{bin} package search");
    let out = run_command_output_bounded_async(
        cmd,
        SEARCH_TIMEOUT,
        MAX_SEARCH_OUTPUT_BYTES,
        &label,
    )
    .await
    .map_err(|err| SystemOpsError::CommandFailed(err.to_string()))?;

    let code = out.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = sanitize_single_line(&String::from_utf8_lossy(&out.stderr), MAX_ERROR_CHARS);
    Ok((out.status.success(), code, stdout, stderr))
}

/// Live Arch official repository & AUR package search (`6s` timeout, bounded output & entry cap).
///
/// Uses `paru -Ss` or `yay -Ss` when `include_aur` is true and an AUR helper is available,
/// falling back gracefully to `pacman -Ss` when no AUR helper is installed or AUR is unreachable.
pub async fn search_arch_packages(
    query: &str,
    include_aur: bool,
    limit: usize,
) -> Result<Vec<RepoSearchResult>, SystemOpsError> {
    let terms = validate_arch_search_query(query)?;
    if limit == 0 {
        return Ok(Vec::new());
    }
    let effective_limit = limit.min(MAX_SEARCH_RESULTS);

    let aur_bin = if include_aur {
        if command_in_path("paru") {
            Some("paru")
        } else if command_in_path("yay") {
            Some("yay")
        } else {
            None
        }
    } else {
        None
    };

    if let Some(helper) = aur_bin {
        match run_search_tool(helper, &terms).await {
            Ok((ok, code, stdout, stderr)) => {
                let mut parsed = parse_pacman_ss_output(&stdout);
                if !parsed.is_empty() {
                    parsed.truncate(effective_limit);
                    return Ok(parsed);
                }
                // `pacman`/`paru`/`yay -Ss` exits with status 1 when 0 packages match.
                if ok || (code == 1 && stderr.is_empty()) {
                    return Ok(Vec::new());
                }
                // AUR helper failed (e.g. AUR offline): fall back gracefully to official `pacman -Ss`.
            }
            Err(_) => {
                // AUR helper timed out or errored: fall back gracefully to official `pacman -Ss`.
            }
        }
    }

    if !command_in_path("pacman") {
        return Err(SystemOpsError::CommandFailed(
            "pacman is not available in PATH".into(),
        ));
    }

    let (ok, code, stdout, stderr) = run_search_tool("pacman", &terms).await?;
    if !ok {
        if code == 1 && stderr.is_empty() {
            return Ok(Vec::new());
        }
        return Err(SystemOpsError::CommandFailed(if stderr.is_empty() {
            format!("pacman -Ss exited with status {code}")
        } else {
            stderr
        }));
    }

    let mut parsed = parse_pacman_ss_output(&stdout);
    parsed.truncate(effective_limit);
    Ok(parsed)
}
