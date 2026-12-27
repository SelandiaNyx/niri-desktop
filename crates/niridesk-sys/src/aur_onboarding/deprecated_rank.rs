//! Foreign/AUR package health models, AUR RPC v5 JSON parser, stem normalization,
//! and URL encoding. Replacement candidate scoring lives in `deprecated_scoring`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::app_store_and_netsec::validate_arch_package_name;
use crate::http_client::sanitize_single_line;
use crate::system_ops::SystemOpsError;
use super::{MIN_NORMALIZED_STEM_LEN, OFFICIAL_AUR_URL, PACKAGE_VARIANT_SUFFIXES};

const MAX_AUR_RPC_RESULTS: usize = 512;
const MAX_AUR_DEP_ENTRIES: usize = 64;
const MAX_AUR_VERSION_CHARS: usize = 64;
const MAX_AUR_DESC_CHARS: usize = 512;
const MAX_AUR_LABEL_CHARS: usize = 128;
const MAX_AUR_ERROR_CHARS: usize = 256;

// ============================================================================
// 5. Deprecated / Orphaned / Out-of-Date Audit & Upstream Replacement Engine
// ============================================================================

/// Health classification for an installed foreign (`pacman -Qm`) package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum ForeignPackageHealthStatus {
    RemovedFromAur,
    Orphaned,
    OutOfDate { flagged_epoch: u64 },
    Healthy,
}

/// Foreign package discovered locally via `pacman -Qm`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledForeignPkg {
    pub name: String,
    pub version: String,
    pub description: String,
}

/// Normalized package record parsed from AUR RPC v5 JSON (`info` or `search`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AurRpcPackageInfo {
    pub name: String,
    pub version: String,
    pub description: String,
    pub maintainer: Option<String>,
    pub num_votes: u64,
    pub popularity: f64,
    pub out_of_date: Option<u64>,
    pub provides: Vec<String>,
    pub replaces: Vec<String>,
    pub conflicts: Vec<String>,
}

/// Ranked official-repo or maintained-AUR replacement suggestion for a flagged package.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackageReplacementCandidate {
    pub repo: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub maintainer: Option<String>,
    pub num_votes: u64,
    pub popularity: f64,
    pub is_official: bool,
    pub is_installed: bool,
    pub out_of_date: Option<u64>,
    pub score: i64,
    pub match_reason_zh: String,
    pub match_reason_en: String,
}

/// One deprecated, orphaned, or out-of-date foreign package plus suggested replacements.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlaggedPackageAuditItem {
    pub name: String,
    pub installed_version: String,
    pub installed_desc: String,
    pub status: ForeignPackageHealthStatus,
    pub aur_version: Option<String>,
    pub aur_url: String,
    pub maintainer: Option<String>,
    pub num_votes: u64,
    pub replacements: Vec<PackageReplacementCandidate>,
}

/// Full audit summary returned by [`audit_foreign_packages_and_replacements`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeprecatedPackagesAuditReport {
    pub total_foreign: usize,
    pub flagged: Vec<FlaggedPackageAuditItem>,
    pub healthy_count: usize,
    pub aur_reachable: bool,
    pub warning: Option<String>,
}

/// Iteratively strip packaging/channel suffixes (`-latest-bin`, `-bin`, `-git`, `-beta`, etc.)
/// while keeping a non-empty stem of at least `2` characters.
pub fn normalize_package_stem(name: &str) -> String {
    let mut stem = name.trim().to_ascii_lowercase();
    loop {
        let mut stripped = false;
        for suffix in PACKAGE_VARIANT_SUFFIXES {
            if let Some(prefix) = stem.strip_suffix(suffix)
                && prefix.len() >= MIN_NORMALIZED_STEM_LEN
            {
                stem = prefix.to_string();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    stem
}

/// Percent-encode a string strictly as an RFC 3986 path segment for AUR RPC v5 search URLs.
pub fn url_encode_path_segment(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(nibble_to_upper_hex(byte >> 4));
            out.push(nibble_to_upper_hex(byte & 0x0f));
        }
    }
    out
}

fn nibble_to_upper_hex(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        10..=15 => (b'A' + (n - 10)) as char,
        _ => '0',
    }
}

/// Validate `pkg` and return its canonical AUR package webpage URL.
pub fn aur_package_web_url(pkg: &str) -> Result<String, SystemOpsError> {
    validate_arch_package_name(pkg)?;
    Ok(format!("{OFFICIAL_AUR_URL}/packages/{pkg}"))
}

fn parse_string_array_field(obj: &Map<String, Value>, key: &str) -> Vec<String> {
    obj.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| sanitize_single_line(s, MAX_AUR_LABEL_CHARS))
                .filter(|s| !s.is_empty())
                .take(MAX_AUR_DEP_ENTRIES)
                .collect()
        })
        .unwrap_or_default()
}

/// Pure parser for AUR RPC v5 JSON responses (`info` and `search` endpoints).
/// Caps result/dependency arrays, validates package names, and strips Bidi/control chars.
pub fn parse_aur_rpc_v5_results(json_str: &str) -> Result<Vec<AurRpcPackageInfo>, SystemOpsError> {
    let root: Value = serde_json::from_str(json_str)?;
    let obj = root.as_object().ok_or_else(|| {
        SystemOpsError::Validation("AUR RPC v5 response root must be a JSON object".into())
    })?;

    if obj.get("type").and_then(Value::as_str) == Some("error") {
        let raw_msg = obj
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("unknown AUR RPC error");
        let msg = sanitize_single_line(raw_msg, MAX_AUR_ERROR_CHARS);
        return Err(SystemOpsError::CommandFailed(format!(
            "AUR RPC v5 error: {msg}"
        )));
    }

    let Some(results) = obj.get("results").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };

    let cap = results.len().min(MAX_AUR_RPC_RESULTS);
    let mut out = Vec::with_capacity(cap);
    for item in results {
        if out.len() >= MAX_AUR_RPC_RESULTS {
            break;
        }
        let Some(rec) = item.as_object() else {
            continue;
        };
        let Some(name) = rec
            .get("Name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| validate_arch_package_name(s).is_ok())
        else {
            continue;
        };
        let version = rec
            .get("Version")
            .and_then(Value::as_str)
            .map(|s| sanitize_single_line(s, MAX_AUR_VERSION_CHARS))
            .unwrap_or_default();
        let description = rec
            .get("Description")
            .and_then(Value::as_str)
            .map(|s| sanitize_single_line(s, MAX_AUR_DESC_CHARS))
            .unwrap_or_default();
        let maintainer = rec
            .get("Maintainer")
            .and_then(Value::as_str)
            .map(|s| sanitize_single_line(s, MAX_AUR_LABEL_CHARS))
            .filter(|s| !s.is_empty());
        let num_votes = rec.get("NumVotes").and_then(Value::as_u64).unwrap_or(0);
        let popularity = rec
            .get("Popularity")
            .and_then(Value::as_f64)
            .filter(|p| p.is_finite() && *p >= 0.0)
            .unwrap_or(0.0);
        let out_of_date = rec.get("OutOfDate").and_then(Value::as_u64);

        out.push(AurRpcPackageInfo {
            name: name.to_string(),
            version,
            description,
            maintainer,
            num_votes,
            popularity,
            out_of_date,
            provides: parse_string_array_field(rec, "Provides"),
            replaces: parse_string_array_field(rec, "Replaces"),
            conflicts: parse_string_array_field(rec, "Conflicts"),
        });
    }

    Ok(out)
}

/// Classify a foreign package's health from its optional AUR RPC `info` record.
pub fn classify_foreign_package(info: Option<&AurRpcPackageInfo>) -> ForeignPackageHealthStatus {
    match info {
        None => ForeignPackageHealthStatus::RemovedFromAur,
        Some(rec) if rec.maintainer.is_none() => ForeignPackageHealthStatus::Orphaned,
        Some(rec) => match rec.out_of_date {
            Some(ts) => ForeignPackageHealthStatus::OutOfDate { flagged_epoch: ts },
            None => ForeignPackageHealthStatus::Healthy,
        },
    }
}

/// Parse `pacman -Qm` stdout (`<pkg> <version>` per line) into [`InstalledForeignPkg`] entries.
pub fn parse_pacman_qm_output(stdout: &str) -> Vec<InstalledForeignPkg> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let mut parts = line.split_whitespace();
        let Some(name) = parts.next() else {
            continue;
        };
        let Some(version) = parts.next() else {
            continue;
        };
        if validate_arch_package_name(name).is_ok() {
            out.push(InstalledForeignPkg {
                name: name.to_string(),
                version: sanitize_single_line(version, MAX_AUR_VERSION_CHARS),
                description: String::new(),
            });
        }
    }
    out
}

pub(super) fn dep_spec_matches_target(spec: &str, target_lower: &str) -> bool {
    let bare = spec
        .split(['=', '<', '>'])
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    !bare.is_empty() && bare == target_lower
}

