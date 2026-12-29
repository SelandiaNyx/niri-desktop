//! Line-preserving edits for environment.d. Never regenerate the file from a
//! lossy list of rows. Preserve comments, ignored records, assignment order,
//! custom quoting and trailing newlines. Ambiguous multi-line values are a
//! read-only boundary: a physical line may belong to the preceding value.

use super::Kind;
use crate::arch_mirrors_bundle::UserEnvironment;
use crate::net_advanced::ProxyProfile;
use crate::system_ops::SystemOpsError;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) fn proxy_key(key: &str) -> bool {
    [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
        "FTP_PROXY",
    ]
    .iter()
    .any(|known| key.eq_ignore_ascii_case(known))
}

pub(crate) fn assignment(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    if line.starts_with(['#', ';']) {
        return None;
    }
    let (key, value) = line.split_once('=')?;
    Some((key.trim(), value.trim()))
}

fn unsupported() -> SystemOpsError {
    SystemOpsError::Validation("ambiguous or multi-line environment.d assignment".into())
}

pub(crate) fn check_document(raw: &str) -> Result<(), SystemOpsError> {
    if raw.contains('\0') {
        return Err(unsupported());
    }
    for line in raw.lines() {
        let Some((_, value)) = assignment(line) else {
            continue;
        };
        let mut quote = None;
        let mut escaped = false;
        for ch in value.chars() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' && quote != Some('\'') {
                escaped = true;
                continue;
            }
            if quote == Some(ch) {
                quote = None;
            } else if quote.is_none() && matches!(ch, '\'' | '"') {
                quote = Some(ch);
            }
        }
        if escaped || quote.is_some() {
            return Err(unsupported());
        }
    }
    Ok(())
}

/// Raw editing is restricted to comments and this domain's own assignments.
/// Keep malformed, unknown and reserved lines byte-for-byte in their original
/// order. An editor adding a final newline does not change an assignment.
fn protected(raw: &str, kind: Kind) -> impl Iterator<Item = &str> {
    raw.lines().filter(move |line| {
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with(['#', ';']) {
            return false;
        }
        let Some((key, value)) = assignment(line) else {
            return true;
        };
        match kind {
            Kind::Proxy => !ProxyProfile::owns_key(key),
            Kind::Variables => !UserEnvironment::owns_assignment(key, value),
        }
    })
}

pub(super) fn validate_edit(kind: Kind, before: &str, after: &str) -> Result<(), SystemOpsError> {
    match kind {
        Kind::Proxy => ProxyProfile::validate_text(after)?,
        Kind::Variables => UserEnvironment::validate_text(after)?,
    }
    if !protected(before, kind).eq(protected(after, kind)) {
        return Err(SystemOpsError::Validation(
            "cannot alter unrelated or protected environment entries".into(),
        ));
    }
    Ok(())
}

/// Only explicitly edited keys can be replaced or deleted. When no generated
/// lines remain, remove the file only if there is no user-authored text left.
pub(crate) fn patch_assignments(
    raw: &str,
    header: &str,
    changes: &[(String, String)],
    remove: &BTreeSet<String>,
) -> Result<Option<String>, SystemOpsError> {
    check_document(raw)?;
    let mut updates = BTreeMap::new();
    for (key, value) in changes {
        if updates.insert(key.as_str(), value.as_str()).is_some() || remove.contains(key) {
            return Err(unsupported());
        }
    }
    let mut out = String::new();
    let mut edited = BTreeSet::new();
    for line in raw.split_inclusive('\n') {
        if let Some((key, _)) = assignment(line) {
            if remove.contains(key) {
                if !edited.insert(key) {
                    return Err(unsupported());
                }
                continue;
            }
            if let Some(value) = updates.get(key) {
                if !edited.insert(key) {
                    return Err(unsupported());
                }
                let ending = if line.ends_with("\r\n") {
                    "\r\n"
                } else if line.ends_with('\n') {
                    "\n"
                } else {
                    ""
                };
                out.push_str(key);
                out.push('=');
                out.push_str(value);
                out.push_str(ending);
                continue;
            }
        }
        out.push_str(line);
    }
    if raw.is_empty() && !changes.is_empty() {
        out.push_str(header);
    }
    for (key, value) in changes {
        if edited.contains(key.as_str()) {
            continue;
        }
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(key);
        out.push('=');
        out.push_str(value);
        out.push('\n');
    }
    if out.is_empty() || out == header {
        return Ok(None);
    }
    check_document(&out)?;
    Ok(Some(out))
}
