//! Arch Linux Mirrorlist Latency Benchmarker, Isolated User Session Environment Manager
//! (`61-niridesk-user-env.conf`), and Tar-Slip-Proof Portable Machine Migration Bundle
//! (`arch_mirrors_bundle`).
//!
//! - **What this file owns**:
//!   1. **Arch Mirrorlist Inspector & Benchmarker**: Losslessly parses `/etc/pacman.d/mirrorlist`
//!      (enabled vs commented `Server = https://...` lines, region/comment headers), validates
//!      `http://`/`https://` mirror URLs, runs bounded async `curl -fsSLI --max-time 3` latency
//!      probes (`<base>/core/os/x86_64/core.db` with HTTP-error fallback to mirror root, gracefully
//!      marking timeout/unreachable on offline hosts), sorts fastest-first, renders lossless updates
//!      (refusing zero enabled mirrors), backs up to `$XDG_STATE_HOME/niridesk/config-backups/`,
//!      and installs via `pkexec install -Dm0644`.
//!   2. **Isolated User Session Environment Variables**: Reads and writes
//!      `$XDG_CONFIG_HOME/environment.d/61-niridesk-user-env.conf` with strict POSIX identifier
//!      validation (`^[A-Z_][A-Z0-9_]{0,63}$`), control-character/newline rejection, symlink-safe
//!      atomic `0600` writes, and zero touch on sibling `60-niridesk-proxy.conf`.
//!   3. **Portable Machine Migration Bundle (`.tar.gz`)**: Exports an explicit allowlist of
//!      portable user-level Niri KDL modules, desktop app configs, and NiriDesk JSON preferences
//!      with manifest `niridesk-bundle.json` (strictly excluding `monitor.kdl`,
//!      `display-settings.kdl`, `render-guard.kdl`, `local.kdl`, `shell.db`/AI secrets, proxy
//!      drop-ins, and `/etc` host configs). Previews & transactionally imports bundles after
//!      strict tar-slip / symlink / allowlist / size-cap rejection, `0o700` staging extraction,
//!      `niri validate -c` verification, `config-backups/` snapshotting, and rollback-safe writes.
//! - **Explicitly does NOT touch**: Never modifies `60-niridesk-proxy.conf`, never exports or
//!   overwrites machine-specific display/render guard KDL files or secrets, never runs `pkexec`
//!   during probes or unit tests, and never extracts untrusted tar entries outside `0o700` staging.
//! - **Fault-isolation & safety boundaries**: Offline machines degrade cleanly in latency probes;
//!   all tar paths pass dual `-tzf` + `-tzvf` verification before extraction; KDL validation failures
//!   abort import before any live config file is modified.

use std::collections::{BTreeSet, HashSet};
use std::env;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::db::{sha256_hex, state_root_dir};
use crate::niri::{default_niri_config_path, validate_niri_config};
use crate::system_ops::{
    ConfigBackupMeta, SystemOpsError, atomic_write_file, command_in_path, copy_kdl_tree,
    create_config_backup_bytes, create_unique_stage_dir, current_unix_ms,
    ensure_command_available, run_pkexec_args, validate_staged_polkit_file,
    write_staged_polkit_file,
};

pub const PACMAN_MIRRORLIST_PATH: &str = "/etc/pacman.d/mirrorlist";
pub const USER_ENV_DROPIN_REL_PATH: &str = "environment.d/61-niridesk-user-env.conf";
pub const BUNDLE_MANIFEST_FILENAME: &str = "niridesk-bundle.json";
pub const BUNDLE_FORMAT_VERSION: u32 = 1;

const MIRROR_PROBE_TIMEOUT_SECS: u64 = 3;
const MIRROR_SUBPROCESS_GUARD_TIMEOUT: Duration = Duration::from_secs(5);
const MIRROR_MAX_CONCURRENCY: usize = 8;
const MAX_USER_ENV_VARS: usize = 128;
const MAX_USER_ENV_VALUE_BYTES: usize = 2048;

const TAR_OP_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_TAR_OUTPUT_BYTES: usize = 4 * 1024 * 1024;

/// Ensure a filesystem path handed to `tar` cannot be misinterpreted as an option (`-flag`).
fn safe_tar_path_arg(path: &Path) -> Result<String, SystemOpsError> {
    let s = path.to_string_lossy();
    if s.is_empty() || s.starts_with('-') || s.contains('\0') {
        return Err(SystemOpsError::Validation(format!(
            "unsafe archive path rejected for tar: {s}"
        )));
    }
    Ok(s.into_owned())
}
const MAX_BUNDLE_ARCHIVE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_BUNDLE_SINGLE_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_BUNDLE_TOTAL_UNCOMPRESSED_BYTES: u64 = 32 * 1024 * 1024;
const MAX_BUNDLE_ENTRIES: usize = 256;

// ============================================================================
// 1. Arch Mirrorlist Inspector & Live Latency Benchmarker
// ============================================================================

/// Live reachability state produced by [`probe_mirror_latency`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MirrorProbeStatus {
    Untested,
    Reachable,
    Timeout,
    Unreachable,
}

/// A single structured Arch mirror entry parsed from `/etc/pacman.d/mirrorlist`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchMirrorEntry {
    pub id: usize,
    pub url: String,
    pub enabled: bool,
    pub region_header: Option<String>,
    pub comment_header: Option<String>,
    pub rtt_ms: Option<u64>,
    pub probe_status: MirrorProbeStatus,
    pub probe_detail: Option<String>,
}

/// Result of probing one mirror endpoint with `curl -fsSLI --max-time 3`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorProbeOutcome {
    pub url: String,
    pub rtt_ms: Option<u64>,
    pub status: MirrorProbeStatus,
    pub used_root_fallback: bool,
    pub detail: Option<String>,
}

/// Parsed `/etc/pacman.d/mirrorlist` preserving non-mirror comments and layout lines.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchMirrorlistDocument {
    pub raw_lines: Vec<String>,
    /// Parallel to `raw_lines`: `Some(entry_id)` when that line corresponds to a mirror row.
    pub line_mirror_ids: Vec<Option<usize>>,
    pub entries: Vec<ArchMirrorEntry>,
    pub source_exists: bool,
}

/// Validate a mirror `Server = ...` URL (`http://` or `https://`, allowing Arch `$repo`/`$arch`).
pub fn validate_mirror_url(raw: &str) -> Result<String, SystemOpsError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 {
        return Err(SystemOpsError::Validation(
            "mirror URL must be between 1 and 512 characters".into(),
        ));
    }
    if trimmed.starts_with('-')
        || trimmed.chars().any(|c| {
            c.is_whitespace()
                || c.is_control()
                || matches!(c, '"' | '\'' | '`' | ';' | '|' | '&' | '<' | '>' | '#' | '\\')
        })
    {
        return Err(SystemOpsError::Validation(format!(
            "mirror URL contains invalid whitespace or shell characters: {trimmed:?}"
        )));
    }

    let Some((scheme_raw, rest)) = trimmed.split_once("://") else {
        return Err(SystemOpsError::Validation(format!(
            "mirror URL must begin with https:// or http://: {trimmed:?}"
        )));
    };
    let scheme = scheme_raw.to_ascii_lowercase();
    if scheme != "https" && scheme != "http" {
        return Err(SystemOpsError::Validation(format!(
            "unsupported mirror scheme '{scheme}' (expected https or http)"
        )));
    }
    if rest.is_empty() {
        return Err(SystemOpsError::Validation(format!(
            "mirror URL is missing host: {trimmed:?}"
        )));
    }

    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(SystemOpsError::Validation(format!(
            "mirror URL has empty host or forbidden userinfo: {trimmed:?}"
        )));
    }
    if let Some(after_open) = authority.strip_prefix('[') {
        let Some((v6, tail)) = after_open.split_once(']') else {
            return Err(SystemOpsError::Validation(format!(
                "unclosed IPv6 bracket in mirror URL: {trimmed:?}"
            )));
        };
        if v6.parse::<std::net::Ipv6Addr>().is_err() {
            return Err(SystemOpsError::Validation(format!(
                "invalid IPv6 host in mirror URL: {trimmed:?}"
            )));
        }
        if !tail.is_empty() {
            let Some(port_s) = tail.strip_prefix(':') else {
                return Err(SystemOpsError::Validation(format!(
                    "invalid trailing characters after IPv6 host in mirror URL: {trimmed:?}"
                )));
            };
            if port_s.parse::<u16>().ok().filter(|&p| p > 0).is_none() {
                return Err(SystemOpsError::Validation(format!(
                    "invalid port in mirror URL: {trimmed:?}"
                )));
            }
        }
    } else {
        let host = authority.rsplit_once(':').map_or(authority, |(h, _)| h);
        if host.is_empty()
            || host.starts_with('.')
            || host.ends_with('.')
            || !host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
        {
            return Err(SystemOpsError::Validation(format!(
                "invalid host '{host}' in mirror URL"
            )));
        }
        if let Some((_, port_s)) = authority.rsplit_once(':')
            && port_s.parse::<u16>().ok().filter(|&p| p > 0).is_none()
        {
            return Err(SystemOpsError::Validation(format!(
                "invalid port in mirror URL: {trimmed:?}"
            )));
        }
    }

    Ok(format!("{scheme}://{rest}"))
}

/// Derive `(primary_core_db_url, fallback_mirror_root_url)` for probing a mirror URL.
pub fn build_mirror_probe_urls(mirror_url: &str) -> Result<(String, String), SystemOpsError> {
    let clean = validate_mirror_url(mirror_url)?;
    let (scheme, rest) = clean
        .split_once("://")
        .ok_or_else(|| SystemOpsError::Validation("missing scheme".into()))?;
    let authority = rest.split('/').next().unwrap_or("");
    let root_url = format!("{scheme}://{authority}/");

    let primary_url = if clean.contains("$repo") || clean.contains("$arch") {
        let substituted = clean.replace("$repo", "core").replace("$arch", "x86_64");
        let trimmed = substituted.trim_end_matches('/');
        if trimmed.ends_with("/core.db") {
            trimmed.to_string()
        } else {
            format!("{trimmed}/core.db")
        }
    } else {
        let base = clean.trim_end_matches('/');
        if base.ends_with("/core.db") {
            base.to_string()
        } else {
            format!("{base}/core/os/x86_64/core.db")
        }
    };

    Ok((primary_url, root_url))
}

fn try_parse_mirror_server_line(raw_line: &str) -> Option<(bool, String, Option<String>)> {
    let trimmed = raw_line.trim_start();
    let (enabled, body) = if let Some(after_hash) = trimmed.strip_prefix('#') {
        (false, after_hash.trim_start())
    } else {
        (true, trimmed)
    };

    let after_kw = body.strip_prefix("Server")?;
    let first_ch = after_kw.chars().next()?;
    if !first_ch.is_ascii_whitespace() && first_ch != '=' {
        return None;
    }
    let after_eq = after_kw.trim_start().strip_prefix('=')?.trim_start();
    let (url_part, inline_comment) = match after_eq.split_once('#') {
        Some((u, c)) => {
            let c_trim = c.trim();
            (
                u.trim(),
                (!c_trim.is_empty()).then(|| c_trim.to_string()),
            )
        }
        None => (after_eq.trim(), None),
    };
    let url_tok = url_part.split_whitespace().next()?;
    let valid_url = validate_mirror_url(url_tok).ok()?;
    Some((enabled, valid_url, inline_comment))
}

/// Parse `/etc/pacman.d/mirrorlist` contents into a lossless [`ArchMirrorlistDocument`].
pub fn parse_mirrorlist(raw: &str) -> ArchMirrorlistDocument {
    let mut raw_lines = Vec::new();
    let mut line_mirror_ids = Vec::new();
    let mut entries = Vec::new();

    let mut current_region: Option<String> = None;
    let mut pending_comment: Option<String> = None;

    for line_raw in raw.lines() {
        let line = line_raw.trim_end_matches('\r');
        raw_lines.push(line.to_string());

        if let Some((enabled, url, inline_comment)) = try_parse_mirror_server_line(line) {
            let id = entries.len();
            line_mirror_ids.push(Some(id));
            let comment_header = pending_comment.take().or(inline_comment);
            entries.push(ArchMirrorEntry {
                id,
                url,
                enabled,
                region_header: current_region.clone(),
                comment_header,
                rtt_ms: None,
                probe_status: MirrorProbeStatus::Untested,
                probe_detail: None,
            });
            continue;
        }

        line_mirror_ids.push(None);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            pending_comment = None;
            continue;
        }
        if let Some(after_double) = trimmed.strip_prefix("##") {
            let header = after_double.trim();
            if !header.is_empty()
                && !header.starts_with("Arch Linux")
                && !header.starts_with("Generated on")
                && !header.chars().all(|c| c == '-' || c == '=' || c == '#')
            {
                current_region = Some(header.to_string());
                pending_comment = None;
            }
        } else if let Some(after_single) = trimmed.strip_prefix('#') {
            let note = after_single.trim();
            if !note.is_empty() && !note.chars().all(|c| c == '-' || c == '=' || c == '#') {
                pending_comment = Some(note.to_string());
            }
        }
    }

    ArchMirrorlistDocument {
        raw_lines,
        line_mirror_ids,
        entries,
        source_exists: true,
    }
}

/// Read `/etc/pacman.d/mirrorlist` cleanly (returning an empty document if missing/unreadable).
pub fn probe_pacman_mirrorlist() -> ArchMirrorlistDocument {
    probe_pacman_mirrorlist_at(Path::new(PACMAN_MIRRORLIST_PATH))
}

/// Testable mirrorlist reader against an explicit file path.
pub fn probe_pacman_mirrorlist_at(path: &Path) -> ArchMirrorlistDocument {
    let Ok(raw) = fs::read_to_string(path) else {
        return ArchMirrorlistDocument {
            source_exists: false,
            ..Default::default()
        };
    };
    parse_mirrorlist(&raw)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CurlProbeResult {
    Ok { rtt_ms: u64 },
    HttpError,
    Timeout,
    Unreachable,
}

pub(crate) fn parse_curl_time_total_ms(stdout: &str, elapsed: Duration) -> u64 {
    if let Ok(secs) = stdout.trim().parse::<f64>()
        && secs.is_finite()
        && secs >= 0.0
    {
        return (secs * 1000.0).round().max(1.0) as u64;
    }
    (elapsed.as_millis() as u64).max(1)
}

async fn run_curl_head_probe(url: &str) -> (CurlProbeResult, Option<String>) {
    let start = Instant::now();
    let mut cmd = Command::new("curl");
    // `-q` MUST be the very first argument so `~/.curlrc` cannot inject proxy/trace/insecure options.
    // Restrict both initial requests and `-L` redirects strictly to HTTP/HTTPS (blocks `file://`, etc.).
    cmd.args([
        "-q",
        "--disable",
        "--proto",
        "=http,https",
        "--proto-redir",
        "=http,https",
        "-fsSLI",
        "--max-time",
        &MIRROR_PROBE_TIMEOUT_SECS.to_string(),
        "-o",
        "/dev/null",
        "-w",
        "%{time_total}",
        "--",
        url,
    ])
    .env("LC_ALL", "C")
    .stdin(Stdio::null())
    .kill_on_drop(true);

    let out = match tokio::time::timeout(MIRROR_SUBPROCESS_GUARD_TIMEOUT, cmd.output()).await {
        Ok(Ok(o)) => o,
        Ok(Err(e)) => return (CurlProbeResult::Unreachable, Some(e.to_string())),
        Err(_) => return (CurlProbeResult::Timeout, Some("probe timeout".into())),
    };

    if out.status.success() {
        let stdout = String::from_utf8_lossy(&out.stdout);
        let rtt_ms = parse_curl_time_total_ms(&stdout, start.elapsed());
        return (CurlProbeResult::Ok { rtt_ms }, None);
    }

    let code = out.status.code().unwrap_or(-1);
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let detail = if stderr.is_empty() {
        Some(format!("curl exit {code}"))
    } else {
        Some(stderr)
    };

    match code {
        28 => (CurlProbeResult::Timeout, detail),
        22 => (CurlProbeResult::HttpError, detail),
        _ => (CurlProbeResult::Unreachable, detail),
    }
}

/// Probe live HTTP/HTTPS RTT of a single Arch mirror using `curl -fsSLI --max-time 3`
/// against `<base>/core/os/x86_64/core.db` with HTTP-error fallback to mirror root.
///
/// Never fails on offline machines — cleanly classifies unreachable or timed-out mirrors.
pub async fn probe_mirror_latency(mirror_url: &str) -> MirrorProbeOutcome {
    let Ok((primary_url, root_url)) = build_mirror_probe_urls(mirror_url) else {
        return MirrorProbeOutcome {
            url: mirror_url.to_string(),
            rtt_ms: None,
            status: MirrorProbeStatus::Unreachable,
            used_root_fallback: false,
            detail: Some("invalid mirror URL".into()),
        };
    };

    if !command_in_path("curl") {
        return MirrorProbeOutcome {
            url: mirror_url.to_string(),
            rtt_ms: None,
            status: MirrorProbeStatus::Unreachable,
            used_root_fallback: false,
            detail: Some("curl binary unavailable".into()),
        };
    }

    let (primary_res, primary_detail) = run_curl_head_probe(&primary_url).await;
    match primary_res {
        CurlProbeResult::Ok { rtt_ms } => MirrorProbeOutcome {
            url: mirror_url.to_string(),
            rtt_ms: Some(rtt_ms),
            status: MirrorProbeStatus::Reachable,
            used_root_fallback: false,
            detail: None,
        },
        // Only try mirror root when the host actually responded with an HTTP error (e.g. 404 on core.db).
        // DNS / TCP / timeout failures fail fast without doubling offline wait time.
        CurlProbeResult::HttpError if root_url != primary_url => {
            let (root_res, root_detail) = run_curl_head_probe(&root_url).await;
            match root_res {
                CurlProbeResult::Ok { rtt_ms } => MirrorProbeOutcome {
                    url: mirror_url.to_string(),
                    rtt_ms: Some(rtt_ms),
                    status: MirrorProbeStatus::Reachable,
                    used_root_fallback: true,
                    detail: None,
                },
                CurlProbeResult::Timeout => MirrorProbeOutcome {
                    url: mirror_url.to_string(),
                    rtt_ms: None,
                    status: MirrorProbeStatus::Timeout,
                    used_root_fallback: true,
                    detail: root_detail,
                },
                CurlProbeResult::HttpError | CurlProbeResult::Unreachable => MirrorProbeOutcome {
                    url: mirror_url.to_string(),
                    rtt_ms: None,
                    status: MirrorProbeStatus::Unreachable,
                    used_root_fallback: true,
                    detail: root_detail.or(primary_detail),
                },
            }
        }
        CurlProbeResult::Timeout => MirrorProbeOutcome {
            url: mirror_url.to_string(),
            rtt_ms: None,
            status: MirrorProbeStatus::Timeout,
            used_root_fallback: false,
            detail: primary_detail,
        },
        CurlProbeResult::HttpError | CurlProbeResult::Unreachable => MirrorProbeOutcome {
            url: mirror_url.to_string(),
            rtt_ms: None,
            status: MirrorProbeStatus::Unreachable,
            used_root_fallback: false,
            detail: primary_detail,
        },
    }
}

/// Concurrently benchmark all `entries` with a bounded semaphore (`8` parallel `curl` probes).
pub async fn benchmark_mirrors(entries: &[ArchMirrorEntry]) -> Vec<ArchMirrorEntry> {
    let mut updated = entries.to_vec();
    if updated.is_empty() {
        return updated;
    }

    let sem = Arc::new(Semaphore::new(MIRROR_MAX_CONCURRENCY));
    let mut set = JoinSet::new();

    for (idx, entry) in updated.iter().enumerate() {
        let permit_sem = Arc::clone(&sem);
        let url = entry.url.clone();
        set.spawn(async move {
            let _permit = permit_sem.acquire_owned().await;
            let outcome = probe_mirror_latency(&url).await;
            (idx, outcome)
        });
    }

    while let Some(joined) = set.join_next().await {
        if let Ok((idx, outcome)) = joined
            && let Some(slot) = updated.get_mut(idx)
        {
            slot.rtt_ms = outcome.rtt_ms;
            slot.probe_status = outcome.status;
            slot.probe_detail = outcome.detail;
        }
    }

    updated
}

/// Sort mirrors fastest-first: reachable mirrors ascending by RTT, then untested/unreachable,
/// preserving enabled-over-disabled and original ID order on ties.
pub fn sort_mirrors_fastest_first(entries: &mut [ArchMirrorEntry]) {
    entries.sort_by(|a, b| {
        let rank_a = match (a.probe_status, a.rtt_ms) {
            (MirrorProbeStatus::Reachable, Some(ms)) => (0_u8, ms),
            (MirrorProbeStatus::Untested, _) => (1_u8, u64::MAX),
            (MirrorProbeStatus::Timeout, _) => (2_u8, u64::MAX),
            _ => (3_u8, u64::MAX),
        };
        let rank_b = match (b.probe_status, b.rtt_ms) {
            (MirrorProbeStatus::Reachable, Some(ms)) => (0_u8, ms),
            (MirrorProbeStatus::Untested, _) => (1_u8, u64::MAX),
            (MirrorProbeStatus::Timeout, _) => (2_u8, u64::MAX),
            _ => (3_u8, u64::MAX),
        };
        rank_a
            .cmp(&rank_b)
            .then_with(|| b.enabled.cmp(&a.enabled))
            .then_with(|| a.id.cmp(&b.id))
    });
}

fn format_server_line(url: &str, enabled: bool) -> String {
    if enabled {
        format!("Server = {url}")
    } else {
        format!("#Server = {url}")
    }
}

/// Losslessly render an updated `/etc/pacman.d/mirrorlist`, refusing zero enabled mirrors.
///
/// - When `entries` preserves the original document's entry order, original lines, headers, and
///   comments are patched in-place verbatim (only toggling `Server = ...` vs `#Server = ...`).
/// - When `entries` has been reordered (e.g. fastest-first), the file's top preamble comments
///   and per-mirror region/comment headers are preserved cleanly without duplication.
pub fn render_mirrorlist(
    doc: &ArchMirrorlistDocument,
    entries: &[ArchMirrorEntry],
) -> Result<String, SystemOpsError> {
    if entries.is_empty() || !entries.iter().any(|e| e.enabled) {
        return Err(SystemOpsError::Validation(
            "refusing to save mirrorlist with zero enabled mirrors".into(),
        ));
    }

    let mut clean_entries = Vec::with_capacity(entries.len());
    let mut seen_urls = HashSet::new();
    for e in entries {
        let valid_url = validate_mirror_url(&e.url)?;
        if seen_urls.insert(valid_url.to_ascii_lowercase()) {
            let mut cloned = e.clone();
            cloned.url = valid_url;
            clean_entries.push(cloned);
        }
    }
    if !clean_entries.iter().any(|e| e.enabled) {
        return Err(SystemOpsError::Validation(
            "refusing to save mirrorlist with zero enabled mirrors".into(),
        ));
    }

    let same_order = !doc.raw_lines.is_empty()
        && clean_entries.len() == doc.entries.len()
        && clean_entries
            .iter()
            .zip(doc.entries.iter())
            .all(|(a, b)| a.id == b.id && a.url.eq_ignore_ascii_case(&b.url));

    if same_order {
        let mut by_id = std::collections::HashMap::with_capacity(clean_entries.len());
        for e in &clean_entries {
            by_id.insert(e.id, e);
        }
        let mut out_lines = Vec::with_capacity(doc.raw_lines.len());
        for (line_idx, raw_line) in doc.raw_lines.iter().enumerate() {
            if let Some(Some(id)) = doc.line_mirror_ids.get(line_idx)
                && let Some(entry) = by_id.get(id)
            {
                let trailing = try_parse_mirror_server_line(raw_line)
                    .and_then(|(_, _, c)| c)
                    .map(|c| format!(" # {c}"))
                    .unwrap_or_default();
                out_lines.push(format!("{}{}", format_server_line(&entry.url, entry.enabled), trailing));
                continue;
            }
            out_lines.push(raw_line.clone());
        }
        let mut text = out_lines.join("\n");
        text.push('\n');
        return Ok(text);
    }

    // Reordered path: preserve leading file banner before the first region or mirror line.
    let mut out = String::new();
    let first_body_idx = doc
        .raw_lines
        .iter()
        .enumerate()
        .position(|(i, line)| {
            doc.line_mirror_ids.get(i).copied().flatten().is_some()
                || line.trim_start().starts_with("##")
                    && !line.contains("Arch Linux")
                    && !line.contains("Generated on")
                    && !line.trim().chars().all(|c| c == '#')
        })
        .unwrap_or(doc.raw_lines.len());

    let mut had_preamble = false;
    for line in &doc.raw_lines[..first_body_idx] {
        out.push_str(line);
        out.push('\n');
        had_preamble = true;
    }
    if !had_preamble {
        out.push_str("# Managed by NiriDesk Studio · Arch Linux Mirrorlist\n");
    }

    let mut last_region: Option<String> = None;
    for entry in &clean_entries {
        if let Some(ref reg) = entry.region_header
            && last_region.as_deref() != Some(reg.as_str())
        {
            let clean_reg: String = reg
                .replace(['\r', '\n'], " ")
                .chars()
                .filter(|c| !c.is_control())
                .collect();
            let clean_reg = clean_reg.trim();
            if !clean_reg.is_empty() {
                if !out.ends_with("\n\n") && !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&format!("## {clean_reg}\n"));
                last_region = Some(reg.clone());
            }
        }
        if let Some(ref comment) = entry.comment_header {
            let clean_comment = comment.replace(['\r', '\n'], " ").trim().to_string();
            if !clean_comment.is_empty() {
                out.push_str(&format!("# {clean_comment}\n"));
            }
        }
        out.push_str(&format_server_line(&entry.url, entry.enabled));
        out.push('\n');
    }

    Ok(out)
}

/// Build validated `pkexec` argv (`install -Dm0644`, no shell) for `/etc/pacman.d/mirrorlist`.
pub fn build_mirrorlist_polkit_args(staged_path: &Path) -> Result<Vec<String>, SystemOpsError> {
    validate_staged_polkit_file(staged_path)?;
    Ok(vec![
        "install".to_string(),
        "-Dm0644".to_string(),
        staged_path.to_string_lossy().into_owned(),
        PACMAN_MIRRORLIST_PATH.to_string(),
    ])
}

/// Pure testable helper validating rendered mirrorlist and backing up existing file to `backups_root`.
pub fn prepare_mirrorlist_save_in(
    mirrorlist_path: &Path,
    backups_root: &Path,
    doc: &ArchMirrorlistDocument,
    entries: &[ArchMirrorEntry],
) -> Result<(Option<ConfigBackupMeta>, String), SystemOpsError> {
    let rendered = render_mirrorlist(doc, entries)?;
    let backup = if mirrorlist_path.is_file() {
        match fs::read(mirrorlist_path) {
            Ok(old_bytes) => Some(create_config_backup_bytes(
                backups_root,
                "etc.pacman_mirrorlist",
                &old_bytes,
            )?),
            Err(err) if err.kind() == ErrorKind::PermissionDenied => None,
            Err(err) => return Err(SystemOpsError::Io(err)),
        }
    } else {
        None
    };
    Ok((backup, rendered))
}

/// Validate, back up to `$XDG_STATE_HOME/niridesk/config-backups/`, and atomically install
/// `/etc/pacman.d/mirrorlist` via Polkit `pkexec install -Dm0644`.
pub async fn save_mirrorlist_via_polkit(
    doc: &ArchMirrorlistDocument,
    entries: &[ArchMirrorEntry],
) -> Result<Option<ConfigBackupMeta>, SystemOpsError> {
    if !ensure_command_available("install") {
        return Err(SystemOpsError::CommandFailed(
            "install is unavailable".into(),
        ));
    }
    let backups_root = state_root_dir().join("config-backups");
    let (backup_meta, rendered) = prepare_mirrorlist_save_in(
        Path::new(PACMAN_MIRRORLIST_PATH),
        &backups_root,
        doc,
        entries,
    )?;
    let staged = write_staged_polkit_file(rendered.as_bytes())?;
    let args = build_mirrorlist_polkit_args(&staged.file_path)?;
    run_pkexec_args(&args).await?;
    Ok(backup_meta)
}

// ============================================================================
// 2. Isolated User Session Environment Variables (`61-niridesk-user-env.conf`)
// ============================================================================

/// A validated user session environment variable inside `61-niridesk-user-env.conf`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserEnvEntry {
    pub key: String,
    pub value: String,
}

/// Curated Wayland / Arch session environment variable hint for Studio UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserEnvPreset {
    pub key: &'static str,
    pub suggested_value: &'static str,
    pub desc_zh: &'static str,
    pub desc_en: &'static str,
}

const USER_ENV_PRESETS: &[UserEnvPreset] = &[
    UserEnvPreset {
        key: "EDITOR",
        suggested_value: "nvim",
        desc_zh: "终端与工具默认文本编辑器",
        desc_en: "Default terminal text editor",
    },
    UserEnvPreset {
        key: "PROTON_ENABLE_WAYLAND",
        suggested_value: "1",
        desc_zh: "启用 Proton 原生 Wayland 驱动",
        desc_en: "Enable native Proton Wayland backend",
    },
    UserEnvPreset {
        key: "ELECTRON_OZONE_PLATFORM_HINT",
        suggested_value: "wayland",
        desc_zh: "让 Electron 应用优先走原生 Wayland",
        desc_en: "Hint Electron apps to use native Wayland",
    },
    UserEnvPreset {
        key: "SDL_VIDEODRIVER",
        suggested_value: "wayland",
        desc_zh: "SDL 游戏优先使用 Wayland 视频后端",
        desc_en: "Prefer Wayland video driver for SDL games",
    },
    UserEnvPreset {
        key: "MOZ_ENABLE_WAYLAND",
        suggested_value: "1",
        desc_zh: "Firefox 等 Mozilla 应用启用 Wayland",
        desc_en: "Enable native Wayland in Mozilla apps",
    },
    UserEnvPreset {
        key: "QT_QPA_PLATFORM",
        suggested_value: "wayland;xcb",
        desc_zh: "Qt 应用优先 Wayland 并保留兼容回退",
        desc_en: "Prefer Wayland for Qt apps with X11 fallback",
    },
];

pub fn curated_user_env_presets() -> &'static [UserEnvPreset] {
    USER_ENV_PRESETS
}

/// Resolve `$XDG_CONFIG_HOME` (honoring `$HOME/.config`, trusted `getpwuid_r`, or UID-private `0700` dir).
pub fn default_xdg_config_dir() -> PathBuf {
    crate::fs_safe::resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config")
}

/// Resolve `$XDG_CONFIG_HOME/environment.d/61-niridesk-user-env.conf`.
pub fn default_user_env_dropin_path() -> PathBuf {
    default_xdg_config_dir().join(USER_ENV_DROPIN_REL_PATH)
}

/// Validate a POSIX environment variable name strictly matching `^[A-Z_][A-Z0-9_]{0,63}$`.
pub fn validate_posix_env_key(raw: &str) -> Result<String, SystemOpsError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err(SystemOpsError::Validation(
            "environment variable key must be 1..=64 characters".into(),
        ));
    }
    let bytes = trimmed.as_bytes();
    if !(bytes[0].is_ascii_uppercase() || bytes[0] == b'_') {
        return Err(SystemOpsError::Validation(format!(
            "environment variable '{trimmed}' must start with A-Z or '_'"
        )));
    }
    if !bytes
        .iter()
        .all(|&b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err(SystemOpsError::Validation(format!(
            "environment variable '{trimmed}' must match ^[A-Z_][A-Z0-9_]{{0,63}}$"
        )));
    }
    Ok(trimmed.to_string())
}

/// Validate an environment variable value (non-empty, `<= 2048` bytes, no control chars/newlines/NUL).
pub fn validate_env_value(raw: &str) -> Result<String, SystemOpsError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SystemOpsError::Validation(
            "environment variable value must not be empty".into(),
        ));
    }
    if trimmed.len() > MAX_USER_ENV_VALUE_BYTES {
        return Err(SystemOpsError::Validation(format!(
            "environment variable value exceeds {MAX_USER_ENV_VALUE_BYTES} bytes"
        )));
    }
    if raw.chars().any(|c| c == '\0' || c.is_control()) {
        return Err(SystemOpsError::Validation(
            "environment variable value must not contain newlines or control characters".into(),
        ));
    }
    Ok(trimmed.to_string())
}

fn unquote_systemd_env_value(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        let inner = &t[1..t.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\'
                && let Some(next_ch) = chars.next()
            {
                out.push(next_ch);
            } else {
                out.push(ch);
            }
        }
        return out;
    }
    if t.len() >= 2 && t.starts_with('\'') && t.ends_with('\'') {
        return t[1..t.len() - 1].to_string();
    }
    t.to_string()
}

fn format_systemd_env_value(val: &str) -> String {
    let needs_quotes = val
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '#' | '"' | '\'' | '\\' | '$'));
    if !needs_quotes {
        return val.to_string();
    }
    let escaped = val.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

/// Parse `environment.d/61-niridesk-user-env.conf` contents into validated [`UserEnvEntry`] rows.
pub fn parse_user_env_conf(raw: &str) -> Vec<UserEnvEntry> {
    let mut entries = Vec::new();
    let mut seen = BTreeSet::new();

    for line_raw in raw.lines() {
        let trimmed = line_raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((k_raw, v_raw)) = trimmed.split_once('=') else {
            continue;
        };
        let Ok(key) = validate_posix_env_key(k_raw) else {
            continue;
        };
        let unquoted = unquote_systemd_env_value(v_raw);
        let Ok(value) = validate_env_value(&unquoted) else {
            continue;
        };
        if seen.insert(key.clone()) {
            entries.push(UserEnvEntry { key, value });
        }
    }

    entries
}

/// Validate and render `environment.d/61-niridesk-user-env.conf`.
pub fn render_user_env_conf(entries: &[UserEnvEntry]) -> Result<String, SystemOpsError> {
    if entries.len() > MAX_USER_ENV_VARS {
        return Err(SystemOpsError::Validation(format!(
            "cannot store more than {MAX_USER_ENV_VARS} user session variables"
        )));
    }

    let mut clean: Vec<UserEnvEntry> = Vec::with_capacity(entries.len());
    let mut seen = HashSet::new();
    for entry in entries {
        let key = validate_posix_env_key(&entry.key)?;
        let value = validate_env_value(&entry.value)?;
        if !seen.insert(key.clone()) {
            return Err(SystemOpsError::Validation(format!(
                "duplicate environment variable key '{key}'"
            )));
        }
        clean.push(UserEnvEntry { key, value });
    }

    let mut out = String::from(
        "# Managed by NiriDesk Studio · Isolated User Session Environment Variables\n\
         # Completely isolated from 60-niridesk-proxy.conf.\n",
    );
    for entry in clean {
        out.push_str(&entry.key);
        out.push('=');
        out.push_str(&format_systemd_env_value(&entry.value));
        out.push('\n');
    }
    Ok(out)
}

/// Read `$XDG_CONFIG_HOME/environment.d/61-niridesk-user-env.conf`.
pub fn load_user_env_vars() -> Result<Vec<UserEnvEntry>, SystemOpsError> {
    load_user_env_vars_at(&default_user_env_dropin_path())
}

/// Symlink-safe reader for `61-niridesk-user-env.conf` at an explicit path.
pub fn load_user_env_vars_at(path: &Path) -> Result<Vec<UserEnvEntry>, SystemOpsError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(SystemOpsError::PermissionDenied(format!(
                    "refusing to read symlinked environment drop-in: {}",
                    path.display()
                )));
            }
            if !meta.is_file() {
                return Err(SystemOpsError::Validation(format!(
                    "expected regular file at {}",
                    path.display()
                )));
            }
            let raw = fs::read_to_string(path)?;
            Ok(parse_user_env_conf(&raw))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(SystemOpsError::Io(e)),
    }
}

/// Write `$XDG_CONFIG_HOME/environment.d/61-niridesk-user-env.conf` atomically (mode `0600`).
pub fn save_user_env_vars(entries: &[UserEnvEntry]) -> Result<(), SystemOpsError> {
    save_user_env_vars_at(&default_user_env_dropin_path(), entries)
}

/// Symlink-safe atomic `0600` writer for `61-niridesk-user-env.conf` at an explicit path.
pub fn save_user_env_vars_at(path: &Path, entries: &[UserEnvEntry]) -> Result<(), SystemOpsError> {
    if let Some(parent) = path.parent()
        && let Ok(pmeta) = fs::symlink_metadata(parent)
        && pmeta.file_type().is_symlink()
    {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to write inside symlinked environment.d directory: {}",
            parent.display()
        )));
    }
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to overwrite symlinked environment drop-in: {}",
            path.display()
        )));
    }

    if entries.is_empty() {
        match fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(SystemOpsError::Io(e)),
        }
    }

    let rendered = render_user_env_conf(entries)?;
    atomic_write_file(path, rendered.as_bytes(), 0o600)?;
    Ok(())
}

// ============================================================================
// 3. Portable Machine Migration Bundle (`.tar.gz` Export, Preview & Import)
// ============================================================================

/// Category of a portable user-level file inside a NiriDesk migration bundle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortableFileCategory {
    NiriConfig,
    DesktopConfig,
    NiriDeskState,
}

/// Explicit filesystem roots used to export and restore portable user configs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortableBundleRoots {
    pub niri_dir: PathBuf,
    pub xdg_config_dir: PathBuf,
    pub state_dir: PathBuf,
    pub backups_root: PathBuf,
}

impl PortableBundleRoots {
    pub fn from_default_paths() -> Self {
        let niri_cfg = default_niri_config_path();
        let niri_dir = niri_cfg
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        let xdg_config_dir = default_xdg_config_dir();
        let state_dir = state_root_dir();
        let backups_root = state_dir.join("config-backups");
        Self {
            niri_dir,
            xdg_config_dir,
            state_dir,
            backups_root,
        }
    }

    fn resolve_target_path(&self, archive_path: &str) -> Option<(PathBuf, u32)> {
        if let Some(rel) = archive_path.strip_prefix("niri/") {
            Some((self.niri_dir.join(rel), 0o644))
        } else if let Some(rel) = archive_path.strip_prefix("config/") {
            let mode = if rel == USER_ENV_DROPIN_REL_PATH {
                0o600
            } else {
                0o644
            };
            Some((self.xdg_config_dir.join(rel), mode))
        } else {
            archive_path
                .strip_prefix("state/")
                .map(|rel| (self.state_dir.join(rel), 0o600))
        }
    }
}

/// Explicit allowlist of portable user-level NiriDesk configs.
///
/// Machine-specific hardware/display configs (`monitor.kdl`, `display-settings.kdl`,
/// `render-guard.kdl`, `local.kdl`), secrets/history (`shell.db`, `state.db`, `ai-workspace.json`,
/// `steam-community-session.json`, `60-niridesk-proxy.conf`), and `/etc` host files are
/// **strictly excluded** by omission here.
pub const PORTABLE_BUNDLE_ALLOWLIST: &[(&str, PortableFileCategory)] = &[
    // Niri portable modules
    ("niri/config.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/00-environment.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/01-startup.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/animations.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/appearance.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/binds.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/binds/apps.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/binds/media-system.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/binds/windows.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/binds/workspaces.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/custom-binds.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/custom-window-rules.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/desktop-settings.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/input.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/language.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/layer-rules.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/layout.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/window-rules-games.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/windows.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/workspaces.kdl", PortableFileCategory::NiriConfig),
    ("niri/theme/theme.kdl", PortableFileCategory::NiriConfig),
    ("niri/theme/alacritty.toml", PortableFileCategory::NiriConfig),
    // Portable user XDG configs
    ("config/environment.d/61-niridesk-user-env.conf", PortableFileCategory::DesktopConfig),
    ("config/alacritty/alacritty.toml", PortableFileCategory::DesktopConfig),
    ("config/gtk-3.0/settings.ini", PortableFileCategory::DesktopConfig),
    ("config/gtk-4.0/settings.ini", PortableFileCategory::DesktopConfig),
    ("config/qt6ct/qt6ct.conf", PortableFileCategory::DesktopConfig),
    ("config/yazi/yazi.toml", PortableFileCategory::DesktopConfig),
    ("config/zed/settings.json", PortableFileCategory::DesktopConfig),
    ("config/mpv/mpv.conf", PortableFileCategory::DesktopConfig),
    ("config/fcitx5/config", PortableFileCategory::DesktopConfig),
    ("config/fcitx5/profile", PortableFileCategory::DesktopConfig),
    ("config/xdg-desktop-portal/niri-portals.conf", PortableFileCategory::DesktopConfig),
    (
        "config/pipewire/pipewire.conf.d/52-niridesk-echo-cancel.conf",
        PortableFileCategory::DesktopConfig,
    ),
    (
        "config/pipewire/pipewire-pulse.conf.d/51-niridesk-wine-audio.conf",
        PortableFileCategory::DesktopConfig,
    ),
    // Portable user-level NiriDesk JSON state (zero secrets, zero SQLite DB)
    ("state/appearance.json", PortableFileCategory::NiriDeskState),
    ("state/language.json", PortableFileCategory::NiriDeskState),
    ("state/performance.json", PortableFileCategory::NiriDeskState),
    ("state/power.json", PortableFileCategory::NiriDeskState),
    ("state/night-light.json", PortableFileCategory::NiriDeskState),
    ("state/notification_rules.json", PortableFileCategory::NiriDeskState),
    ("state/gpu_app_prefs.json", PortableFileCategory::NiriDeskState),
    ("state/app_launch_profiles.json", PortableFileCategory::NiriDeskState),
];

/// Return the [`PortableFileCategory`] if `rel_path` is strictly in [`PORTABLE_BUNDLE_ALLOWLIST`].
pub fn is_portable_bundle_allowlisted(rel_path: &str) -> Option<PortableFileCategory> {
    PORTABLE_BUNDLE_ALLOWLIST
        .iter()
        .find(|&&(p, _)| p == rel_path)
        .map(|&(_, cat)| cat)
}

fn is_allowlisted_parent_dir(dir_rel: &str) -> bool {
    let trimmed = dir_rel.trim_end_matches('/');
    if trimmed.is_empty() {
        return false;
    }
    let prefix = format!("{trimmed}/");
    PORTABLE_BUNDLE_ALLOWLIST
        .iter()
        .any(|&(p, _)| p.starts_with(&prefix))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableBundleFileMeta {
    pub archive_path: String,
    pub category: PortableFileCategory,
    pub byte_len: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableBundleManifest {
    pub format_version: u32,
    pub created_at_ms: u64,
    pub niridesk_version: String,
    pub files: Vec<PortableBundleFileMeta>,
    pub excluded_note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableBundleExportOutcome {
    pub archive_path: PathBuf,
    pub manifest: PortableBundleManifest,
    pub archive_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableBundlePreviewEntry {
    pub archive_path: String,
    pub category: Option<PortableFileCategory>,
    pub byte_len: u64,
    pub is_manifest: bool,
    pub existing_target_will_overwrite: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableBundlePreview {
    pub archive_path: PathBuf,
    pub manifest: Option<PortableBundleManifest>,
    pub archive_entries: Vec<PortableBundlePreviewEntry>,
    pub total_uncompressed_bytes: u64,
    pub has_niri_kdl: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableBundleImportOutcome {
    pub imported_files: Vec<String>,
    pub backup_count: usize,
    pub kdl_validated: bool,
}

fn unix_secs_to_yyyymmdd(secs: u64) -> String {
    // Howard Hinnant's civil-from-days algorithm in pure integer arithmetic (UTC date).
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}{m:02}{d:02}")
}

/// Resolve a safe default `.tar.gz` bundle export path (`~/Documents/niridesk-portable-bundle-<date>.tar.gz`).
pub fn default_bundle_export_path() -> PathBuf {
    let dir = env::var_os("XDG_DOCUMENTS_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .or_else(|| {
            crate::fs_safe::resolve_home_dir_trusted()
                .ok()
                .map(|h| h.join("Documents"))
                .filter(|p| p.is_dir())
        })
        .or_else(|| crate::fs_safe::resolve_home_dir_trusted().ok().filter(|p| p.is_dir()))
        .unwrap_or_else(|| {
            crate::fs_safe::resolve_xdg_dir_private_fallback("XDG_STATE_HOME", ".local/state", "bundles")
        });

    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let stamp = unix_secs_to_yyyymmdd(secs);
    dir.join(format!("niridesk-portable-bundle-{stamp}.tar.gz"))
}

fn ensure_no_symlink_components_under(root: &Path, target: &Path) -> Result<(), SystemOpsError> {
    let rel = target.strip_prefix(root).map_err(|_| {
        SystemOpsError::PermissionDenied("target path escaped portable bundle root".into())
    })?;
    let mut cur = root.to_path_buf();
    for comp in rel.components() {
        let Component::Normal(seg) = comp else {
            return Err(SystemOpsError::PermissionDenied(
                "invalid path component in target path".into(),
            ));
        };
        cur.push(seg);
        if let Ok(meta) = fs::symlink_metadata(&cur)
            && meta.file_type().is_symlink()
        {
            return Err(SystemOpsError::PermissionDenied(format!(
                "refusing to traverse or overwrite symlinked target path: {}",
                cur.display()
            )));
        }
    }
    Ok(())
}

/// Export all existing allowlisted portable configs into `dest_archive` (`.tar.gz`).
pub async fn export_portable_bundle(
    dest_archive: &Path,
) -> Result<PortableBundleExportOutcome, SystemOpsError> {
    let roots = PortableBundleRoots::from_default_paths();
    export_portable_bundle_from(&roots, dest_archive).await
}

/// Testable portable migration bundle exporter operating on explicit [`PortableBundleRoots`].
pub async fn export_portable_bundle_from(
    roots: &PortableBundleRoots,
    dest_archive: &Path,
) -> Result<PortableBundleExportOutcome, SystemOpsError> {
    if !ensure_command_available("tar") {
        return Err(SystemOpsError::CommandFailed(
            "tar command is unavailable".into(),
        ));
    }
    if dest_archive.as_os_str().is_empty()
        || dest_archive
            .components()
            .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(SystemOpsError::Validation(
            "invalid destination bundle path".into(),
        ));
    }
    if let Ok(meta) = fs::symlink_metadata(dest_archive)
        && meta.file_type().is_symlink()
    {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to overwrite symlinked bundle target: {}",
            dest_archive.display()
        )));
    }

    let roots_owned = roots.clone();
    let dest_owned = dest_archive.to_path_buf();

    let (stage_guard, manifest, archive_rel_args, tmp_dest) = tokio::task::spawn_blocking(
        move || -> Result<_, SystemOpsError> {
            let stage = create_unique_stage_dir("niridesk-bundle-export")?;
            let mut file_metas = Vec::new();
            let mut archive_rel_args = Vec::new();
            let mut total_bytes: u64 = 0;

            for &(archive_rel, category) in PORTABLE_BUNDLE_ALLOWLIST {
                let Some((src_path, _mode)) = roots_owned.resolve_target_path(archive_rel) else {
                    continue;
                };
                // Skip missing or symlinked per-file entries cleanly.
                let Ok(meta) = fs::symlink_metadata(&src_path) else {
                    continue;
                };
                if meta.file_type().is_symlink() || !meta.is_file() {
                    continue;
                }
                if meta.len() > MAX_BUNDLE_SINGLE_FILE_BYTES {
                    continue;
                }
                total_bytes = total_bytes.saturating_add(meta.len());
                if total_bytes > MAX_BUNDLE_TOTAL_UNCOMPRESSED_BYTES {
                    break;
                }
                let bytes = fs::read(&src_path)?;
                let staged_dst = stage.0.join(archive_rel);
                atomic_write_file(&staged_dst, &bytes, 0o600)?;

                file_metas.push(PortableBundleFileMeta {
                    archive_path: archive_rel.to_string(),
                    category,
                    byte_len: bytes.len() as u64,
                    sha256: sha256_hex(&bytes),
                });
                archive_rel_args.push(archive_rel.to_string());
            }

            if file_metas.is_empty() {
                return Err(SystemOpsError::Validation(
                    "no portable NiriDesk configuration files found to export".into(),
                ));
            }

            let manifest = PortableBundleManifest {
                format_version: BUNDLE_FORMAT_VERSION,
                created_at_ms: current_unix_ms(),
                niridesk_version: env!("CARGO_PKG_VERSION").to_string(),
                files: file_metas,
                excluded_note: "Excluded machine-specific monitor.kdl, display-settings.kdl, render-guard.kdl, local.kdl, 60-niridesk-proxy.conf, shell.db/AI secrets, and /etc host files.".into(),
            };
            let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
            atomic_write_file(&stage.0.join(BUNDLE_MANIFEST_FILENAME), &manifest_bytes, 0o600)?;
            archive_rel_args.insert(0, BUNDLE_MANIFEST_FILENAME.to_string());

            let parent = dest_owned
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            fs::create_dir_all(parent)?;
            let canon_parent = fs::canonicalize(parent)?;
            static BUNDLE_TMP_SEQ: AtomicU64 = AtomicU64::new(1);
            let seq = BUNDLE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let base_name = dest_owned
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("bundle.tar.gz");
            let tmp_dest = canon_parent.join(format!(
                ".{base_name}.niridesk-tmp-{}-{seq}",
                std::process::id()
            ));
            let _ = safe_tar_path_arg(&tmp_dest)?;

            Ok((stage, manifest, archive_rel_args, tmp_dest))
        },
    )
    .await
    .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

    let tmp_dest_arg = safe_tar_path_arg(&tmp_dest)?;
    let stage_dir_arg = safe_tar_path_arg(&stage_guard.0)?;
    let mut cmd = Command::new("tar");
    cmd.arg("--numeric-owner")
        .arg("-czf")
        .arg(&tmp_dest_arg)
        .arg("-C")
        .arg(&stage_dir_arg)
        .arg("--");
    for rel in &archive_rel_args {
        if rel.starts_with('-') {
            let _ = fs::remove_file(&tmp_dest);
            return Err(SystemOpsError::Validation(format!(
                "unsafe relative archive member rejected for tar: {rel}"
            )));
        }
        cmd.arg(rel);
    }
    cmd.env("LC_ALL", "C");

    let tar_res = crate::polkit::run_command_output_bounded_async(
        cmd,
        TAR_OP_TIMEOUT,
        MAX_TAR_OUTPUT_BYTES,
        "creating portable bundle archive",
    )
    .await;
    drop(stage_guard);

    let out = match tar_res {
        Ok(o) => o,
        Err(err) => {
            let _ = fs::remove_file(&tmp_dest);
            return Err(SystemOpsError::CommandFailed(err.to_string()));
        }
    };

    if !out.status.success() {
        let _ = fs::remove_file(&tmp_dest);
        let err_txt = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(SystemOpsError::CommandFailed(if err_txt.is_empty() {
            "tar archive creation failed".into()
        } else {
            err_txt
        }));
    }

    let archive_bytes = fs::metadata(&tmp_dest).map(|m| m.len()).unwrap_or(0);
    let _ = fs::set_permissions(&tmp_dest, fs::Permissions::from_mode(0o600));
    if let Err(e) = fs::rename(&tmp_dest, dest_archive) {
        let _ = fs::remove_file(&tmp_dest);
        return Err(SystemOpsError::Io(e));
    }

    Ok(PortableBundleExportOutcome {
        archive_path: dest_archive.to_path_buf(),
        manifest,
        archive_bytes,
    })
}

fn validate_single_tar_path(raw_path: &str, is_dir: bool) -> Result<(), SystemOpsError> {
    if raw_path.is_empty()
        || raw_path.starts_with('/')
        || raw_path.starts_with("./")
        || raw_path.contains('\\')
        || raw_path.contains('\0')
        || raw_path.chars().any(char::is_control)
    {
        return Err(SystemOpsError::PermissionDenied(format!(
            "tar-slip guard rejected unsafe archive entry path: {raw_path:?}"
        )));
    }
    if Path::new(raw_path)
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
    {
        return Err(SystemOpsError::PermissionDenied(format!(
            "tar-slip guard rejected '..' or root traversal in archive entry: {raw_path:?}"
        )));
    }

    if is_dir {
        if is_allowlisted_parent_dir(raw_path) {
            return Ok(());
        }
        return Err(SystemOpsError::PermissionDenied(format!(
            "archive directory outside portable allowlist: {raw_path:?}"
        )));
    }

    if raw_path == BUNDLE_MANIFEST_FILENAME || is_portable_bundle_allowlisted(raw_path).is_some() {
        return Ok(());
    }

    Err(SystemOpsError::PermissionDenied(format!(
        "archive entry outside portable allowlist: {raw_path:?}"
    )))
}

/// Strictly validate `tar -tzf` and `tar -tzvf` (`LC_ALL=C`) outputs for tar-slip traversal,
/// symlinks/hardlinks/special files, gzip bombs, and unallowlisted paths.
///
/// Returns regular file `(archive_path, byte_len)` pairs.
pub fn validate_tar_entry_specs(
    tzf_out: &str,
    tzvf_out: &str,
) -> Result<Vec<(String, u64)>, SystemOpsError> {
    let tzf_lines: Vec<&str> = tzf_out.lines().filter(|l| !l.is_empty()).collect();
    let tzvf_lines: Vec<&str> = tzvf_out.lines().filter(|l| !l.is_empty()).collect();

    if tzf_lines.is_empty() || tzf_lines.len() != tzvf_lines.len() {
        return Err(SystemOpsError::Validation(
            "archive entry table is empty or contains malformed multi-line filenames".into(),
        ));
    }
    if tzf_lines.len() > MAX_BUNDLE_ENTRIES {
        return Err(SystemOpsError::Validation(format!(
            "archive exceeds maximum entry limit ({MAX_BUNDLE_ENTRIES})"
        )));
    }

    let mut files = Vec::new();
    let mut seen_files = HashSet::new();
    let mut total_bytes: u64 = 0;
    let mut has_manifest = false;

    for (raw_name, raw_verbose) in tzf_lines.iter().zip(tzvf_lines.iter()) {
        // Parse GNU `tar -tvf` (`LC_ALL=C`) columns:
        // `<perms> <owner/group> <size> <YYYY-MM-DD> <HH:MM> <name...>`
        let mut iter = raw_verbose.split_whitespace();
        let perms = iter.next().ok_or_else(|| {
            SystemOpsError::Validation("malformed tar verbose listing (missing perms)".into())
        })?;
        let _owner = iter.next().ok_or_else(|| {
            SystemOpsError::Validation("malformed tar verbose listing (missing owner)".into())
        })?;
        let size_s = iter.next().ok_or_else(|| {
            SystemOpsError::Validation("malformed tar verbose listing (missing size)".into())
        })?;
        let _date = iter.next().ok_or_else(|| {
            SystemOpsError::Validation("malformed tar verbose listing (missing date)".into())
        })?;
        let _time = iter.next().ok_or_else(|| {
            SystemOpsError::Validation("malformed tar verbose listing (missing time)".into())
        })?;
        let rest_name = iter.collect::<Vec<&str>>().join(" ");

        let kind_ch = perms.chars().next().unwrap_or('?');
        match kind_ch {
            '-' => {
                // Regular file ONLY: `tar -tzf` name MUST match verbose tail exactly (no ` -> ` or ` link to `).
                if rest_name != *raw_name {
                    return Err(SystemOpsError::PermissionDenied(format!(
                        "tar-slip guard rejected mismatched or linked entry: {raw_verbose:?}"
                    )));
                }
                let size: u64 = size_s.parse().map_err(|_| {
                    SystemOpsError::Validation(format!("invalid file size in tar: {size_s:?}"))
                })?;
                if size > MAX_BUNDLE_SINGLE_FILE_BYTES {
                    return Err(SystemOpsError::Validation(format!(
                        "bundled file '{raw_name}' exceeds {MAX_BUNDLE_SINGLE_FILE_BYTES} bytes"
                    )));
                }
                total_bytes = total_bytes.saturating_add(size);
                if total_bytes > MAX_BUNDLE_TOTAL_UNCOMPRESSED_BYTES {
                    return Err(SystemOpsError::Validation(format!(
                        "bundle exceeds total uncompressed limit ({MAX_BUNDLE_TOTAL_UNCOMPRESSED_BYTES} bytes)"
                    )));
                }
                validate_single_tar_path(raw_name, false)?;
                if !seen_files.insert(raw_name.to_string()) {
                    return Err(SystemOpsError::Validation(format!(
                        "duplicate archive entry '{raw_name}'"
                    )));
                }
                if *raw_name == BUNDLE_MANIFEST_FILENAME {
                    has_manifest = true;
                } else {
                    files.push((raw_name.to_string(), size));
                }
            }
            'd' => {
                if rest_name != *raw_name {
                    return Err(SystemOpsError::PermissionDenied(format!(
                        "tar-slip guard rejected malformed directory entry: {raw_verbose:?}"
                    )));
                }
                validate_single_tar_path(raw_name, true)?;
            }
            'l' | 'h' => {
                return Err(SystemOpsError::PermissionDenied(format!(
                    "tar-slip guard rejected symlink or hardlink entry: {raw_verbose:?}"
                )));
            }
            _ => {
                return Err(SystemOpsError::PermissionDenied(format!(
                    "tar-slip guard rejected special non-regular archive entry: {raw_verbose:?}"
                )));
            }
        }
    }

    if !has_manifest {
        return Err(SystemOpsError::Validation(
            "archive is missing niridesk-bundle.json manifest".into(),
        ));
    }
    if files.is_empty() {
        return Err(SystemOpsError::Validation(
            "bundle contains zero portable configuration files".into(),
        ));
    }

    Ok(files)
}

async fn run_tar_checked(args: &[&str]) -> Result<String, SystemOpsError> {
    let mut cmd = Command::new("tar");
    cmd.args(args).env("LC_ALL", "C");

    let out = crate::polkit::run_command_output_bounded_async(
        cmd,
        TAR_OP_TIMEOUT,
        MAX_TAR_OUTPUT_BYTES,
        "tar archive command",
    )
    .await
    .map_err(|err| SystemOpsError::CommandFailed(err.to_string()))?;

    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(SystemOpsError::CommandFailed(if err.is_empty() {
            "tar command failed".into()
        } else {
            err
        }));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn verify_archive_file_metadata(archive_path: &Path) -> Result<(), SystemOpsError> {
    let meta = fs::symlink_metadata(archive_path).map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            SystemOpsError::Validation(format!(
                "bundle archive does not exist: {}",
                archive_path.display()
            ))
        } else {
            SystemOpsError::Io(e)
        }
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(SystemOpsError::PermissionDenied(format!(
            "bundle archive must be a regular non-symlink file: {}",
            archive_path.display()
        )));
    }
    if meta.len() > MAX_BUNDLE_ARCHIVE_BYTES {
        return Err(SystemOpsError::Validation(format!(
            "bundle archive exceeds {MAX_BUNDLE_ARCHIVE_BYTES} byte limit"
        )));
    }
    Ok(())
}

async fn inspect_and_extract_bundle_staged(
    archive_path: &Path,
) -> Result<(crate::system_ops::TempStageDir, Vec<(String, u64)>, PortableBundleManifest), SystemOpsError>
{
    if !ensure_command_available("tar") {
        return Err(SystemOpsError::CommandFailed(
            "tar command is unavailable".into(),
        ));
    }
    verify_archive_file_metadata(archive_path)?;

    // Guard against GNU `tar` flag injection by canonicalizing archive paths and rejecting
    // leading `-` paths (plus `--` after options).
    let canon_archive = fs::canonicalize(archive_path).map_err(SystemOpsError::Io)?;
    let archive_str = canon_archive.to_string_lossy().into_owned();
    if archive_str.starts_with('-') || archive_str.contains('\0') {
        return Err(SystemOpsError::PermissionDenied(
            "refusing unsafe archive path".into(),
        ));
    }
    let tzf_out = run_tar_checked(&["-tzf", &archive_str, "--"]).await?;
    let tzvf_out = run_tar_checked(&["-tzvf", &archive_str, "--"]).await?;
    let regular_entries = validate_tar_entry_specs(&tzf_out, &tzvf_out)?;

    let stage = tokio::task::spawn_blocking(|| create_unique_stage_dir("niridesk-bundle-stage"))
        .await
        .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

    let stage_str = stage.0.to_string_lossy().into_owned();
    run_tar_checked(&[
        "--no-same-owner",
        "--no-same-permissions",
        "-xzf",
        &archive_str,
        "-C",
        &stage_str,
        "--",
    ])
    .await?;

    // Post-extraction filesystem verification inside `0o700` staging tree:
    // verify zero symlinks on disk, manifest integrity, SHA-256 digests, and config syntax.
    let stage_root = stage.0.clone();
    let entries_clone = regular_entries.clone();
    let manifest = tokio::task::spawn_blocking(move || -> Result<PortableBundleManifest, SystemOpsError> {
        verify_extracted_tree_recursive(&stage_root, &stage_root)?;

        let manifest_path = stage_root.join(BUNDLE_MANIFEST_FILENAME);
        let manifest_bytes = fs::read(&manifest_path)?;
        let manifest: PortableBundleManifest = serde_json::from_slice(&manifest_bytes)?;
        if manifest.format_version != BUNDLE_FORMAT_VERSION {
            return Err(SystemOpsError::Validation(format!(
                "unsupported portable bundle version {}",
                manifest.format_version
            )));
        }

        let digest_map: std::collections::HashMap<&str, &str> = manifest
            .files
            .iter()
            .map(|f| (f.archive_path.as_str(), f.sha256.as_str()))
            .collect();

        // Fail closed: EVERY non-manifest file extracted from the archive MUST appear in
        // `manifest.files` with a matching SHA-256 digest, and no orphan manifest entry may remain.
        let mut seen_manifest_paths = std::collections::HashSet::with_capacity(entries_clone.len());
        for (rel, _) in &entries_clone {
            if rel.starts_with('/') || rel.contains("..") || rel.starts_with('-') {
                return Err(SystemOpsError::PermissionDenied(format!(
                    "unsafe archive member path '{rel}'"
                )));
            }
            let extracted_file = stage_root.join(rel);
            let bytes = fs::read(&extracted_file)?;
            let Some(&expected_sha) = digest_map.get(rel.as_str()) else {
                return Err(SystemOpsError::Validation(format!(
                    "archive member '{rel}' is missing from manifest.files"
                )));
            };
            seen_manifest_paths.insert(rel.as_str());
            if sha256_hex(&bytes) != expected_sha {
                return Err(SystemOpsError::Validation(format!(
                    "SHA-256 checksum mismatch for '{rel}' in portable bundle"
                )));
            }

            if rel == "config/zed/settings.json" {
                let text = std::str::from_utf8(&bytes).map_err(|_| {
                    SystemOpsError::Validation("config/zed/settings.json must be valid UTF-8".into())
                })?;
                crate::system_ops::validate_jsonc_text(text).map_err(|e| {
                    SystemOpsError::Validation(format!("invalid JSONC in '{rel}': {e}"))
                })?;
            } else if rel.ends_with(".json") {
                serde_json::from_slice::<serde_json::Value>(&bytes).map_err(|e| {
                    SystemOpsError::Validation(format!("invalid JSON in '{rel}': {e}"))
                })?;
            } else if rel == "config/environment.d/61-niridesk-user-env.conf" {
                let text = std::str::from_utf8(&bytes).map_err(|_| {
                    SystemOpsError::Validation("61-niridesk-user-env.conf must be valid UTF-8".into())
                })?;
                for line in text.lines() {
                    let t = line.trim();
                    if t.is_empty() || t.starts_with('#') {
                        continue;
                    }
                    let (k, v) = t.split_once('=').ok_or_else(|| {
                        SystemOpsError::Validation("invalid assignment in 61-niridesk-user-env.conf".into())
                    })?;
                    validate_posix_env_key(k)?;
                    validate_env_value(&unquote_systemd_env_value(v))?;
                }
            }
        }

        for f in &manifest.files {
            if !seen_manifest_paths.contains(f.archive_path.as_str()) {
                return Err(SystemOpsError::Validation(format!(
                    "manifest entry '{}' missing from archive payload",
                    f.archive_path
                )));
            }
        }

        Ok(manifest)
    })
    .await
    .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

    Ok((stage, regular_entries, manifest))
}

fn verify_extracted_tree_recursive(base: &Path, dir: &Path) -> Result<(), SystemOpsError> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            return Err(SystemOpsError::PermissionDenied(format!(
                "tar-slip guard detected symlink after extraction: {}",
                path.display()
            )));
        }
        let rel = path
            .strip_prefix(base)
            .map_err(|_| SystemOpsError::PermissionDenied("path escaped staging root".into()))?
            .to_string_lossy()
            .into_owned();
        if meta.is_dir() {
            if !is_allowlisted_parent_dir(&rel) {
                return Err(SystemOpsError::PermissionDenied(format!(
                    "unexpected directory in bundle: {rel}"
                )));
            }
            verify_extracted_tree_recursive(base, &path)?;
        } else if meta.is_file() {
            if rel != BUNDLE_MANIFEST_FILENAME && is_portable_bundle_allowlisted(&rel).is_none() {
                return Err(SystemOpsError::PermissionDenied(format!(
                    "unexpected file in bundle: {rel}"
                )));
            }
        } else {
            return Err(SystemOpsError::PermissionDenied(format!(
                "non-regular file in bundle: {rel}"
            )));
        }
    }
    Ok(())
}

/// Preview a portable `.tar.gz` migration bundle using tar-slip-proof `-tzf` + `-tzvf` inspection
/// and `0o700` staged manifest verification without mutating any host config files.
pub async fn preview_portable_bundle(
    archive_path: &Path,
) -> Result<PortableBundlePreview, SystemOpsError> {
    let roots = PortableBundleRoots::from_default_paths();
    preview_portable_bundle_in(&roots, archive_path).await
}

/// Testable tar-slip-proof bundle preview against explicit [`PortableBundleRoots`].
pub async fn preview_portable_bundle_in(
    roots: &PortableBundleRoots,
    archive_path: &Path,
) -> Result<PortableBundlePreview, SystemOpsError> {
    let (stage, regular_entries, manifest) = inspect_and_extract_bundle_staged(archive_path).await?;
    drop(stage);

    let mut total_uncompressed_bytes = 0_u64;
    let mut has_niri_kdl = false;
    let mut archive_entries = Vec::with_capacity(regular_entries.len());

    for (rel, byte_len) in regular_entries {
        total_uncompressed_bytes = total_uncompressed_bytes.saturating_add(byte_len);
        if rel.starts_with("niri/") && rel.ends_with(".kdl") {
            has_niri_kdl = true;
        }
        let category = is_portable_bundle_allowlisted(&rel);
        let will_overwrite = roots
            .resolve_target_path(&rel)
            .is_some_and(|(dst, _)| dst.exists());
        archive_entries.push(PortableBundlePreviewEntry {
            archive_path: rel,
            category,
            byte_len,
            is_manifest: false,
            existing_target_will_overwrite: will_overwrite,
        });
    }

    Ok(PortableBundlePreview {
        archive_path: archive_path.to_path_buf(),
        manifest: Some(manifest),
        archive_entries,
        total_uncompressed_bytes,
        has_niri_kdl,
    })
}

/// Transactionally import a portable `.tar.gz` bundle into user config/state directories:
/// 1. Validates tar entries against tar-slip, symlinks, and explicit portable allowlist.
/// 2. Extracts to `0o700` temp staging dir and verifies manifest & SHA-256 digests.
/// 3. Validates bundled Niri KDL files in an isolated staging copy via `niri validate -c`.
/// 4. Backs up every existing target file into `config-backups/` before applying.
/// 5. Atomically writes each file with symlink checks and full rollback on any error.
pub async fn import_portable_bundle_transactional(
    archive_path: &Path,
) -> Result<PortableBundleImportOutcome, SystemOpsError> {
    let roots = PortableBundleRoots::from_default_paths();
    import_portable_bundle_transactional_in(&roots, archive_path).await
}

/// Testable transactional bundle importer against explicit [`PortableBundleRoots`].
pub async fn import_portable_bundle_transactional_in(
    roots: &PortableBundleRoots,
    archive_path: &Path,
) -> Result<PortableBundleImportOutcome, SystemOpsError> {
    let (stage_extract, regular_entries, _manifest) =
        inspect_and_extract_bundle_staged(archive_path).await?;

    let kdl_rel_paths: Vec<String> = regular_entries
        .iter()
        .filter(|(r, _)| r.starts_with("niri/") && r.ends_with(".kdl"))
        .map(|(r, _)| r.clone())
        .collect();

    let mut kdl_validated = false;
    if !kdl_rel_paths.is_empty() && command_in_path("niri") {
        let host_niri_dir = roots.niri_dir.clone();
        let stage_niri_src = stage_extract.0.join("niri");
        let kdl_rels_clone = kdl_rel_paths.clone();

        let (kdl_stage, validate_targets) = tokio::task::spawn_blocking(
            move || -> Result<(crate::system_ops::TempStageDir, Vec<PathBuf>), SystemOpsError> {
                let kdl_stage = create_unique_stage_dir("niridesk-bundle-kdl-val")?;
                copy_kdl_tree(&host_niri_dir, &kdl_stage.0)?;

                let mut targets = Vec::new();
                for rel in &kdl_rels_clone {
                    let sub_rel = rel.strip_prefix("niri/").unwrap_or(rel);
                    let src = stage_niri_src.join(sub_rel);
                    let dst = kdl_stage.0.join(sub_rel);
                    let bytes = fs::read(&src)?;
                    atomic_write_file(&dst, &bytes, 0o600)?;
                    targets.push(dst);
                }

                let root_cfg = kdl_stage.0.join("config.kdl");
                if root_cfg.is_file() {
                    Ok((kdl_stage, vec![root_cfg]))
                } else {
                    Ok((kdl_stage, targets))
                }
            },
        )
        .await
        .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

        for target in &validate_targets {
            validate_niri_config(target).await?;
        }
        drop(kdl_stage);
        kdl_validated = true;
    }

    let roots_owned = roots.clone();
    let stage_root = stage_extract.0.clone();
    let entries_to_apply = regular_entries.clone();

    let apply_res = tokio::task::spawn_blocking(move || -> Result<PortableBundleImportOutcome, SystemOpsError> {
        let mut prepared: Vec<(PathBuf, PathBuf, u32, Vec<u8>, String)> =
            Vec::with_capacity(entries_to_apply.len());

        for (rel, _) in &entries_to_apply {
            let Some((dst_path, mode)) = roots_owned.resolve_target_path(rel) else {
                continue;
            };
            let base_root = if rel.starts_with("niri/") {
                &roots_owned.niri_dir
            } else if rel.starts_with("config/") {
                &roots_owned.xdg_config_dir
            } else {
                &roots_owned.state_dir
            };
            ensure_no_symlink_components_under(base_root, &dst_path)?;
            let bytes = fs::read(stage_root.join(rel))?;
            prepared.push((dst_path, base_root.clone(), mode, bytes, rel.clone()));
        }

        // Snapshot existing files into `config-backups/` and retain in-memory rollback buffers.
        let mut rollback: Vec<(PathBuf, u32, Option<Vec<u8>>)> = Vec::with_capacity(prepared.len());
        let mut backup_count = 0_usize;

        for (dst_path, _root, target_mode, _bytes, rel) in &prepared {
            if dst_path.is_file() {
                let orig_mode = fs::metadata(dst_path)
                    .map(|m| m.permissions().mode() & 0o777)
                    .unwrap_or(*target_mode);
                let old_bytes = fs::read(dst_path)?;
                let spec_id = format!("bundle_import.{}", rel.replace('/', "_"));
                create_config_backup_bytes(&roots_owned.backups_root, &spec_id, &old_bytes)?;
                backup_count += 1;
                rollback.push((dst_path.clone(), orig_mode, Some(old_bytes)));
            } else {
                rollback.push((dst_path.clone(), *target_mode, None));
            }
        }

        // Commit all imported files atomically; roll back all prior writes if any step fails.
        let mut imported_files = Vec::with_capacity(prepared.len());
        for (idx, (dst_path, _root, mode, bytes, rel)) in prepared.iter().enumerate() {
            if let Err(err) = atomic_write_file(dst_path, bytes, *mode) {
                for (rb_path, rb_mode, prev_opt) in rollback.iter().take(idx).rev() {
                    match prev_opt {
                        Some(prev_bytes) => {
                            let _ = atomic_write_file(rb_path, prev_bytes, *rb_mode);
                        }
                        None => {
                            let _ = fs::remove_file(rb_path);
                        }
                    }
                }
                return Err(SystemOpsError::Io(err));
            }
            imported_files.push(rel.clone());
        }

        Ok(PortableBundleImportOutcome {
            imported_files,
            backup_count,
            kdl_validated,
        })
    })
    .await
    .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))?;

    drop(stage_extract);
    apply_res
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn unique_tmp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let p = env::temp_dir().join(format!("niridesk-{tag}-{}-{nanos}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn mirrorlist_parser_validator_lossless_render_and_zero_enabled_guard() {
        let sample = "\
##
## Arch Linux repository mirrorlist
## Generated on 2026-12-01
##

## China
# USTC mirror
#Server = https://mirrors.ustc.edu.cn/archlinux/$repo/os/$arch
Server = https://mirrors.nju.edu.cn/archlinux/$repo/os/$arch
# Not a server: Server = ftp://bad.example.com/$repo/os/$arch

## Germany
Server = https://mirror.hetzner.de/archlinux/$repo/os/$arch
";

        let doc = parse_mirrorlist(sample);
        assert_eq!(doc.entries.len(), 3);
        assert!(!doc.entries[0].enabled);
        assert_eq!(
            doc.entries[0].url,
            "https://mirrors.ustc.edu.cn/archlinux/$repo/os/$arch"
        );
        assert_eq!(doc.entries[0].region_header.as_deref(), Some("China"));
        assert_eq!(doc.entries[0].comment_header.as_deref(), Some("USTC mirror"));
        assert!(doc.entries[1].enabled);
        assert!(doc.entries[2].enabled);
        assert_eq!(doc.entries[2].region_header.as_deref(), Some("Germany"));

        // Lossless in-place toggle keeps all comments & headers verbatim
        let mut toggled = doc.entries.clone();
        toggled[0].enabled = true;
        toggled[1].enabled = false;
        let rendered_same_order = render_mirrorlist(&doc, &toggled).unwrap();
        assert!(rendered_same_order.contains("# USTC mirror\nServer = https://mirrors.ustc.edu.cn"));
        assert!(rendered_same_order.contains("#Server = https://mirrors.nju.edu.cn"));
        assert!(rendered_same_order.contains("# Not a server: Server = ftp://bad.example.com"));

        // Fastest-first sort & reordered render preserves preamble and refuses 0 enabled mirrors
        let mut reordered = toggled.clone();
        reordered[0].probe_status = MirrorProbeStatus::Reachable;
        reordered[0].rtt_ms = Some(120);
        reordered[2].probe_status = MirrorProbeStatus::Reachable;
        reordered[2].rtt_ms = Some(28);
        reordered[1].probe_status = MirrorProbeStatus::Timeout;
        sort_mirrors_fastest_first(&mut reordered);
        assert_eq!(
            reordered[0].url,
            "https://mirror.hetzner.de/archlinux/$repo/os/$arch"
        );
        assert_eq!(
            reordered[1].url,
            "https://mirrors.ustc.edu.cn/archlinux/$repo/os/$arch"
        );

        let rendered_reordered = render_mirrorlist(&doc, &reordered).unwrap();
        assert!(rendered_reordered.contains("## Germany\nServer = https://mirror.hetzner.de"));
        assert!(rendered_reordered.contains("## China\n# USTC mirror\nServer = https://mirrors.ustc.edu.cn"));

        // Refuse zero enabled mirrors
        let mut all_disabled = reordered.clone();
        for m in &mut all_disabled {
            m.enabled = false;
        }
        assert!(matches!(
            render_mirrorlist(&doc, &all_disabled),
            Err(SystemOpsError::Validation(_))
        ));

        // Reject invalid URLs & verify probe URL derivation
        assert!(validate_mirror_url("ftp://mirrors.example.com/arch").is_err());
        assert!(validate_mirror_url("https://bad host/arch").is_err());
        assert!(validate_mirror_url("https://user:pass@evil.example/arch").is_err());
        assert!(validate_mirror_url("https://mirrors.example.com/$repo/os/$arch;rm").is_err());
        let (p_url, r_url) =
            build_mirror_probe_urls("https://mirrors.ustc.edu.cn/archlinux/$repo/os/$arch").unwrap();
        assert_eq!(
            p_url,
            "https://mirrors.ustc.edu.cn/archlinux/core/os/x86_64/core.db"
        );
        assert_eq!(r_url, "https://mirrors.ustc.edu.cn/");

        // Verify backup creation and pkexec install args
        let tmp = unique_tmp_dir("mirror-bak");
        let mirror_f = tmp.join("mirrorlist");
        let bak_dir = tmp.join("config-backups");
        fs::write(&mirror_f, sample).unwrap();
        let (bak_meta, _) = prepare_mirrorlist_save_in(&mirror_f, &bak_dir, &doc, &reordered).unwrap();
        assert!(bak_meta.unwrap().backup_path.is_file());
        let staged = write_staged_polkit_file(rendered_reordered.as_bytes()).unwrap();
        let args = build_mirrorlist_polkit_args(&staged.file_path).unwrap();
        assert_eq!(args[0], "install");
        assert_eq!(args[1], "-Dm0644");
        assert_eq!(args[3], PACMAN_MIRRORLIST_PATH);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn mirror_latency_probe_handles_local_http_root_fallback_and_offline_gracefully() {
        // Offline / closed-port unreachable probe must never panic or return Err
        let offline =
            probe_mirror_latency("http://127.0.0.1:9/archlinux/$repo/os/$arch").await;
        assert_eq!(offline.status, MirrorProbeStatus::Unreachable);
        assert!(offline.rtt_ms.is_none());

        if !command_in_path("curl") {
            return;
        }

        // Local mock HTTP mirror serving 404 on core.db and 200 OK on root `/`
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for _ in 0..4 {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0_u8; 1024];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let resp = if req.contains("core.db") {
                        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    } else {
                        "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    };
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let base_url = format!("http://127.0.0.1:{}/archlinux/$repo/os/$arch", addr.port());
        let outcome = probe_mirror_latency(&base_url).await;
        assert_eq!(outcome.status, MirrorProbeStatus::Reachable);
        assert!(outcome.used_root_fallback);
        assert!(outcome.rtt_ms.is_some());

        server.abort();
    }

    #[test]
    fn user_session_env_validates_keys_values_atomic_0600_and_isolates_proxy_file() {
        let tmp = unique_tmp_dir("user-env");
        let env_dir = tmp.join("environment.d");
        fs::create_dir_all(&env_dir).unwrap();
        let proxy_file = env_dir.join("60-niridesk-proxy.conf");
        let user_file = env_dir.join("61-niridesk-user-env.conf");
        let proxy_orig = "HTTP_PROXY=http://127.0.0.1:7890\n";
        fs::write(&proxy_file, proxy_orig).unwrap();

        // Key & value validation
        assert!(validate_posix_env_key("EDITOR").is_ok());
        assert!(validate_posix_env_key("_JAVA_AWT_WM_NONREPARENTING").is_ok());
        assert!(validate_posix_env_key("lower_case").is_err());
        assert!(validate_posix_env_key("1BAD").is_err());
        assert!(validate_posix_env_key("BAD-KEY").is_err());
        assert!(validate_posix_env_key(&"A".repeat(65)).is_err());
        assert!(validate_env_value("wayland;xcb").is_ok());
        assert!(validate_env_value("bad\nline").is_err());
        assert!(validate_env_value("bad\0nul").is_err());
        assert!(validate_env_value("   ").is_err());

        let entries = vec![
            UserEnvEntry {
                key: "EDITOR".into(),
                value: "nvim".into(),
            },
            UserEnvEntry {
                key: "MAKEFLAGS".into(),
                value: "-j8 --output-sync".into(),
            },
            UserEnvEntry {
                key: "PROTON_ENABLE_WAYLAND".into(),
                value: "1".into(),
            },
        ];
        save_user_env_vars_at(&user_file, &entries).unwrap();
        let mode = fs::metadata(&user_file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        let loaded = load_user_env_vars_at(&user_file).unwrap();
        assert_eq!(loaded, entries);
        assert_eq!(fs::read_to_string(&proxy_file).unwrap(), proxy_orig);

        // Symlink refusal
        let sym_env = env_dir.join("sym.conf");
        std::os::unix::fs::symlink(&proxy_file, &sym_env).unwrap();
        assert!(matches!(
            save_user_env_vars_at(&sym_env, &entries),
            Err(SystemOpsError::PermissionDenied(_))
        ));

        // Clearing removes ONLY 61-niridesk-user-env.conf and leaves 60-niridesk-proxy.conf intact
        save_user_env_vars_at(&user_file, &[]).unwrap();
        assert!(!user_file.exists());
        assert_eq!(fs::read_to_string(&proxy_file).unwrap(), proxy_orig);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn portable_bundle_export_preview_import_excludes_machine_files_and_blocks_tarslip() {
        // 1. Pure tar-slip / allowlist rejection matrix
        assert!(validate_tar_entry_specs("niridesk-bundle.json\nniri/config.kdl\n", "-rw-r--r-- 0/0 100 2026-12-18 10:00 niridesk-bundle.json\n-rw-r--r-- 0/0 20 2026-12-18 10:00 niri/config.kdl\n").is_ok());

        for (bad_tzf, bad_tzvf, reason) in [
            (
                "niridesk-bundle.json\n/etc/passwd\n",
                "-rw-r--r-- 0/0 100 2026-12-18 10:00 niridesk-bundle.json\n-rw-r--r-- 0/0 10 2026-12-18 10:00 /etc/passwd\n",
                "absolute path",
            ),
            (
                "niridesk-bundle.json\nniri/../../evil.kdl\n",
                "-rw-r--r-- 0/0 100 2026-12-18 10:00 niridesk-bundle.json\n-rw-r--r-- 0/0 10 2026-12-18 10:00 niri/../../evil.kdl\n",
                "parent traversal",
            ),
            (
                "niridesk-bundle.json\nniri/sym.kdl\n",
                "-rw-r--r-- 0/0 100 2026-12-18 10:00 niridesk-bundle.json\nlrwxrwxrwx 0/0 0 2026-12-18 10:00 niri/sym.kdl -> /etc/shadow\n",
                "symlink",
            ),
            (
                "niridesk-bundle.json\nniri/monitor.kdl\n",
                "-rw-r--r-- 0/0 100 2026-12-18 10:00 niridesk-bundle.json\n-rw-r--r-- 0/0 10 2026-12-18 10:00 niri/monitor.kdl\n",
                "machine-specific monitor.kdl",
            ),
            (
                "niridesk-bundle.json\nstate/shell.db\n",
                "-rw-r--r-- 0/0 100 2026-12-18 10:00 niridesk-bundle.json\n-rw-r--r-- 0/0 10 2026-12-18 10:00 state/shell.db\n",
                "state/shell.db secret",
            ),
        ] {
            assert!(
                validate_tar_entry_specs(bad_tzf, bad_tzvf).is_err(),
                "expected tar-slip validator to reject {reason}"
            );
        }

        if !command_in_path("tar") {
            return;
        }

        // 2. End-to-end export -> preview -> transactional import -> backup verification
        let tmp = unique_tmp_dir("portable-bundle");
        let src_roots = PortableBundleRoots {
            niri_dir: tmp.join("src/niri"),
            xdg_config_dir: tmp.join("src/config"),
            state_dir: tmp.join("src/state"),
            backups_root: tmp.join("src/state/config-backups"),
        };
        fs::create_dir_all(src_roots.niri_dir.join("conf")).unwrap();
        fs::create_dir_all(src_roots.xdg_config_dir.join("environment.d")).unwrap();
        fs::create_dir_all(&src_roots.state_dir).unwrap();

        // Populate portable files + machine-specific & secret files that MUST be excluded
        fs::write(
            src_roots.niri_dir.join("config.kdl"),
            "include optional=true \"conf/display-settings.kdl\"\ninclude \"conf/input.kdl\"\n",
        )
        .unwrap();
        fs::write(
            src_roots.niri_dir.join("conf/input.kdl"),
            "input {\n    keyboard {\n        numlock\n    }\n}\n",
        )
        .unwrap();
        fs::write(src_roots.niri_dir.join("monitor.kdl"), "output \"DP-9\" {}\n").unwrap();
        fs::write(
            src_roots.niri_dir.join("conf/display-settings.kdl"),
            "output \"HDMI-A-1\" {}\n",
        )
        .unwrap();
        fs::write(
            src_roots.niri_dir.join("conf/render-guard.kdl"),
            "// PCI guard\n",
        )
        .unwrap();
        fs::write(
            src_roots.xdg_config_dir.join("environment.d/61-niridesk-user-env.conf"),
            "EDITOR=nvim\nPROTON_ENABLE_WAYLAND=1\n",
        )
        .unwrap();
        fs::write(
            src_roots.xdg_config_dir.join("environment.d/60-niridesk-proxy.conf"),
            "HTTP_PROXY=http://127.0.0.1:7890\n",
        )
        .unwrap();
        fs::write(
            src_roots.state_dir.join("appearance.json"),
            r#"{"preset_id":"miku-teal"}"#,
        )
        .unwrap();
        fs::write(
            src_roots.state_dir.join("ai-workspace.json"),
            r#"{"api_key":"sk-secret"}"#,
        )
        .unwrap();
        fs::write(src_roots.state_dir.join("shell.db"), b"sqlite-secret").unwrap();

        let bundle_path = tmp.join("niridesk-test-bundle.tar.gz");
        let exported = export_portable_bundle_from(&src_roots, &bundle_path)
            .await
            .unwrap();
        assert!(bundle_path.is_file());
        let exported_paths: Vec<&str> = exported
            .manifest
            .files
            .iter()
            .map(|f| f.archive_path.as_str())
            .collect();
        assert!(exported_paths.contains(&"niri/config.kdl"));
        assert!(exported_paths.contains(&"niri/conf/input.kdl"));
        assert!(exported_paths.contains(&"config/environment.d/61-niridesk-user-env.conf"));
        assert!(exported_paths.contains(&"state/appearance.json"));
        assert!(!exported_paths.iter().any(|p| p.contains("monitor.kdl")));
        assert!(!exported_paths.iter().any(|p| p.contains("display-settings.kdl")));
        assert!(!exported_paths.iter().any(|p| p.contains("render-guard.kdl")));
        assert!(!exported_paths.iter().any(|p| p.contains("60-niridesk-proxy")));
        assert!(!exported_paths.iter().any(|p| p.contains("ai-workspace")));
        assert!(!exported_paths.iter().any(|p| p.contains("shell.db")));

        // Target machine has its own display-settings.kdl + existing appearance.json
        let dst_roots = PortableBundleRoots {
            niri_dir: tmp.join("dst/niri"),
            xdg_config_dir: tmp.join("dst/config"),
            state_dir: tmp.join("dst/state"),
            backups_root: tmp.join("dst/state/config-backups"),
        };
        fs::create_dir_all(dst_roots.niri_dir.join("conf")).unwrap();
        fs::create_dir_all(&dst_roots.state_dir).unwrap();
        fs::write(
            dst_roots.niri_dir.join("conf/display-settings.kdl"),
            "output \"eDP-1\" { scale 1.5; }\n",
        )
        .unwrap();
        fs::write(
            dst_roots.state_dir.join("appearance.json"),
            r#"{"preset_id":"old-theme"}"#,
        )
        .unwrap();

        let preview = preview_portable_bundle_in(&dst_roots, &bundle_path)
            .await
            .unwrap();
        assert!(preview.has_niri_kdl);
        assert!(
            preview
                .archive_entries
                .iter()
                .any(|e| e.archive_path == "state/appearance.json"
                    && e.existing_target_will_overwrite)
        );

        let imported = import_portable_bundle_transactional_in(&dst_roots, &bundle_path)
            .await
            .unwrap();
        assert!(imported.backup_count >= 1);
        assert_eq!(
            fs::read_to_string(dst_roots.niri_dir.join("conf/display-settings.kdl")).unwrap(),
            "output \"eDP-1\" { scale 1.5; }\n"
        );
        assert_eq!(
            fs::read_to_string(dst_roots.state_dir.join("appearance.json")).unwrap(),
            r#"{"preset_id":"miku-teal"}"#
        );
        assert_eq!(
            fs::read_to_string(
                dst_roots
                    .xdg_config_dir
                    .join("environment.d/61-niridesk-user-env.conf")
            )
            .unwrap(),
            "EDITOR=nvim\nPROTON_ENABLE_WAYLAND=1\n"
        );
        let bak_list = crate::list_all_config_backups_in(&dst_roots.backups_root, 10);
        assert!(!bak_list.is_empty());

        // 3. Invalid KDL in a crafted bundle must be rejected BEFORE mutating dst_roots
        if command_in_path("niri") {
            let bad_src = tmp.join("bad_stage");
            fs::create_dir_all(bad_src.join("niri/conf")).unwrap();
            let bad_kdl = b"input { invalid-kdl-directive-xyz {{{";
            fs::write(bad_src.join("niri/conf/input.kdl"), bad_kdl).unwrap();
            let bad_manifest = PortableBundleManifest {
                format_version: BUNDLE_FORMAT_VERSION,
                created_at_ms: current_unix_ms(),
                niridesk_version: "0.1.0".into(),
                files: vec![PortableBundleFileMeta {
                    archive_path: "niri/conf/input.kdl".into(),
                    category: PortableFileCategory::NiriConfig,
                    byte_len: bad_kdl.len() as u64,
                    sha256: sha256_hex(bad_kdl),
                }],
                excluded_note: String::new(),
            };
            fs::write(
                bad_src.join(BUNDLE_MANIFEST_FILENAME),
                serde_json::to_vec(&bad_manifest).unwrap(),
            )
            .unwrap();
            let bad_tar = tmp.join("bad-kdl.tar.gz");
            let status = std::process::Command::new("tar")
                .args([
                    "-czf",
                    bad_tar.to_str().unwrap(),
                    "-C",
                    bad_src.to_str().unwrap(),
                    BUNDLE_MANIFEST_FILENAME,
                    "niri/conf/input.kdl",
                ])
                .status()
                .unwrap();
            assert!(status.success());
            let import_bad = import_portable_bundle_transactional_in(&dst_roots, &bad_tar).await;
            assert!(import_bad.is_err());
            assert!(
                fs::read_to_string(dst_roots.niri_dir.join("conf/input.kdl"))
                    .unwrap()
                    .contains("numlock")
            );
        }

        let _ = fs::remove_dir_all(&tmp);
    }
}
