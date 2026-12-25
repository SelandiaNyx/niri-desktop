//! Arch `/etc/pacman.d/mirrorlist` parser, URL validator, fastest-first sorter,
//! lossless renderer, and staged Polkit writer.
//!
//! Does NOT perform network latency probes (`speedtest.rs`) or touch user env / bundles.

use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::db::state_root_dir;
use crate::system_ops::{
    ConfigBackupMeta, SystemOpsError, create_config_backup_bytes, ensure_command_available,
    run_pkexec_args, validate_staged_polkit_file, write_staged_polkit_file,
};
use super::PACMAN_MIRRORLIST_PATH;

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
    let Ok(raw) = crate::fs_safe::read_string_bounded_strict(path, 1024 * 1024, false) else {
        return ArchMirrorlistDocument {
            source_exists: false,
            ..Default::default()
        };
    };
    parse_mirrorlist(&raw)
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
    let backup = match crate::fs_safe::read_bytes_bounded_strict(mirrorlist_path, 1024 * 1024, false) {
        Ok(old_bytes) => Some(create_config_backup_bytes(
            backups_root,
            "etc.pacman_mirrorlist",
            &old_bytes,
        )?),
        Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::PermissionDenied) => None,
        Err(err) => return Err(SystemOpsError::Io(err)),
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

