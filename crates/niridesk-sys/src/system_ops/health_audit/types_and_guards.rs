//! Shared report models, kernel THP parser, KDL structural/window-rule validators, isolated
//! Niri guard inspector, session `environment.d` checker, and Intel Xe PSR probe.
//!
//! - **What this file owns**: `AuditSeverity`, `HealthAuditItem`, `SystemHealthAuditReport`,
//!   and pure/read-only validation helpers consumed by [`super::runner`].
//! - **Explicitly does NOT touch**: Never writes to disk, mutates configs, or invokes `pkexec`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::super::config_manager::{validate_proxy_env_dropin_text, validate_user_env_dropin_text};
use super::super::{SystemOpsError, command_in_path};
use crate::arch_mirrors_bundle::USER_ENV_DROPIN_REL_PATH;
use crate::net_advanced::PROXY_DROPIN_REL_PATH;
use crate::niri::validate_niri_config;
use crate::window_rules::{
    CUSTOM_WINDOW_RULES_BEGIN_MARKER, CUSTOM_WINDOW_RULES_END_MARKER, CustomWindowRule,
    validate_custom_window_rule,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditSeverity {
    Ok,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthAuditItem {
    /// Layer index `1..=7`.
    pub layer_index: u8,
    pub layer_zh: String,
    pub layer_en: String,
    pub title_zh: String,
    pub title_en: String,
    pub severity: AuditSeverity,
    pub detail_zh: String,
    pub detail_en: String,
    pub hint_zh: String,
    pub hint_en: String,
}

impl HealthAuditItem {
    pub fn layer_label(&self, is_zh: bool) -> &str {
        if is_zh { &self.layer_zh } else { &self.layer_en }
    }

    pub fn title(&self, is_zh: bool) -> &str {
        if is_zh { &self.title_zh } else { &self.title_en }
    }

    pub fn detail(&self, is_zh: bool) -> &str {
        if is_zh { &self.detail_zh } else { &self.detail_en }
    }

    pub fn hint(&self, is_zh: bool) -> &str {
        if is_zh { &self.hint_zh } else { &self.hint_en }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemHealthAuditReport {
    pub generated_at_ms: u64,
    pub ok_count: usize,
    pub warn_count: usize,
    pub error_count: usize,
    pub items: Vec<HealthAuditItem>,
}

/// Parse `/sys/kernel/mm/transparent_hugepage/enabled` (e.g. `always [madvise] never`)
/// into a canonical active mode token.
pub(super) fn parse_transparent_hugepage_mode(raw: &str) -> &'static str {
    for token in raw.split_whitespace() {
        if let Some(active) = token.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            return match active {
                "always" => "always",
                "madvise" => "madvise",
                "never" => "never",
                _ => "unknown",
            };
        }
    }
    "unavailable"
}

const MAX_THP_READ_BYTES: usize = 4 * 1024;

/// Read THP mode from `path` using bounded (`<= 4 KiB`) `O_NONBLOCK` I/O without `O_NOFOLLOW`
/// so kernel `/sys/*` symlinks resolve cleanly while rejecting oversized or non-regular files.
pub(super) fn read_transparent_hugepage_mode_from(path: &Path) -> &'static str {
    crate::fs_safe::read_string_bounded_strict(path, MAX_THP_READ_BYTES, false)
        .map(|s| parse_transparent_hugepage_mode(&s))
        .unwrap_or("unavailable")
}

pub(super) fn read_transparent_hugepage_mode() -> &'static str {
    read_transparent_hugepage_mode_from(Path::new("/sys/kernel/mm/transparent_hugepage/enabled"))
}

const MAX_AUDIT_CONFIG_BYTES: u64 = 512 * 1024;
const WINDOW_RULE_META_PREFIX: &str = "// @niridesk-window-rule ";

#[derive(Debug, Default)]
pub(super) struct NiriGuardsAudit {
    pub missing: Vec<&'static str>,
    pub invalid: Vec<&'static str>,
}

#[derive(Debug, Default)]
pub(super) struct SessionEnvAudit {
    pub present_ok: Vec<&'static str>,
    pub invalid: Vec<&'static str>,
}

/// Pure-Rust structural KDL check supporting `//` line comments, nested `/* ... */` block
/// comments, standard `"..."` strings, and `r#"..."#` raw strings.
pub(super) fn validate_kdl_structural_syntax(raw: &str) -> Result<(), String> {
    if raw.contains('\0') {
        return Err("KDL file contains NUL bytes".into());
    }
    let bytes = raw.as_bytes();
    let len = bytes.len();
    let mut i = 0_usize;
    let mut brace_depth = 0_i32;
    let mut block_comment_depth = 0_usize;

    while i < len {
        if block_comment_depth > 0 {
            if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                block_comment_depth += 1;
                i += 2;
            } else if i + 1 < len && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                block_comment_depth -= 1;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }

        match bytes[i] {
            b'/' if i + 1 < len && bytes[i + 1] == b'/' => {
                i += 2;
                while i < len && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if i + 1 < len && bytes[i + 1] == b'*' => {
                block_comment_depth += 1;
                i += 2;
            }
            b'r' if i == 0
                || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_') =>
            {
                let mut hashes = 0_usize;
                let mut j = i + 1;
                while j < len && bytes[j] == b'#' {
                    hashes += 1;
                    j += 1;
                }
                if j < len && bytes[j] == b'"' {
                    j += 1;
                    let mut closed = false;
                    while j < len {
                        if bytes[j] == b'"' {
                            let mut matched = 0_usize;
                            while matched < hashes
                                && j + 1 + matched < len
                                && bytes[j + 1 + matched] == b'#'
                            {
                                matched += 1;
                            }
                            if matched == hashes {
                                j += 1 + hashes;
                                closed = true;
                                break;
                            }
                        }
                        j += 1;
                    }
                    if !closed {
                        return Err("unclosed KDL raw string literal".into());
                    }
                    i = j;
                } else {
                    i += 1;
                }
            }
            b'"' => {
                i += 1;
                let mut escaped = false;
                let mut closed = false;
                while i < len {
                    let b = bytes[i];
                    i += 1;
                    if escaped {
                        escaped = false;
                    } else if b == b'\\' {
                        escaped = true;
                    } else if b == b'"' {
                        closed = true;
                        break;
                    }
                }
                if !closed {
                    return Err("unclosed KDL string literal".into());
                }
            }
            b'{' => {
                brace_depth += 1;
                i += 1;
            }
            b'}' => {
                brace_depth -= 1;
                if brace_depth < 0 {
                    return Err("unexpected '}' in KDL".into());
                }
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
    }

    if block_comment_depth != 0 {
        return Err("unclosed '/*' comment in KDL".into());
    }
    if brace_depth != 0 {
        return Err("unclosed '{' block in KDL".into());
    }
    Ok(())
}

fn validate_custom_window_rules_kdl_text(raw: &str) -> Result<(), String> {
    validate_kdl_structural_syntax(raw)?;

    let mut begin_count = 0_usize;
    let mut end_count = 0_usize;
    for line in raw.lines() {
        let t = line.trim();
        if t == CUSTOM_WINDOW_RULES_BEGIN_MARKER {
            begin_count += 1;
            if begin_count > 1 {
                return Err("duplicate BEGIN marker in custom-window-rules.kdl".into());
            }
        } else if t == CUSTOM_WINDOW_RULES_END_MARKER {
            if begin_count == 0 || end_count > 0 {
                return Err("unmatched END marker in custom-window-rules.kdl".into());
            }
            end_count += 1;
        } else if let Some(json_str) = t.strip_prefix(WINDOW_RULE_META_PREFIX) {
            let parsed = serde_json::from_str::<CustomWindowRule>(json_str.trim())
                .map_err(|e| format!("invalid window-rule metadata: {e}"))?;
            validate_custom_window_rule(&parsed).map_err(|e| e.to_string())?;
        }
    }

    if begin_count != end_count {
        return Err("unclosed BEGIN marker in custom-window-rules.kdl".into());
    }
    Ok(())
}

pub(super) async fn inspect_niri_guard_kdls(niri_dir: &Path) -> NiriGuardsAudit {
    let specs: [(&str, &str, bool); 4] = [
        (
            "conf/custom-window-rules.kdl",
            "custom-window-rules.kdl",
            true,
        ),
        ("conf/custom-binds.kdl", "custom-binds.kdl", false),
        ("conf/render-guard.kdl", "render-guard.kdl", false),
        ("conf/workspaces.kdl", "workspaces.kdl", false),
    ];

    let niri_canon = fs::canonicalize(niri_dir).ok();
    let mut audit = NiriGuardsAudit::default();
    let mut niri_validate_targets: Vec<(&'static str, PathBuf)> = Vec::new();

    for (rel, label, is_window_rules) in specs {
        let path = niri_dir.join(rel);
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                audit.missing.push(label);
                continue;
            }
            Err(_) => {
                audit.invalid.push(label);
                continue;
            }
        };

        if meta.file_type().is_symlink() {
            let Ok(target_c) = fs::canonicalize(&path) else {
                audit.invalid.push(label);
                continue;
            };
            // Allow valid regular-file symlinks (Stow / chezmoi dotfiles); reject dangling or non-file targets.
            if !target_c.is_file() {
                audit.invalid.push(label);
                continue;
            }
            let _ = &niri_canon;
        } else if !meta.is_file() {
            audit.invalid.push(label);
            continue;
        }

        if meta.len() > MAX_AUDIT_CONFIG_BYTES {
            audit.invalid.push(label);
            continue;
        }

        let Ok(raw) = crate::fs_safe::read_string_bounded_strict(
            &path,
            MAX_AUDIT_CONFIG_BYTES as usize,
            false,
        ) else {
            audit.invalid.push(label);
            continue;
        };

        let structural_res = if is_window_rules {
            validate_custom_window_rules_kdl_text(&raw)
        } else if label == "workspaces.kdl" {
            validate_kdl_structural_syntax(&raw)
                .and_then(|()| crate::workspaces_config::validate_workspaces_kdl_text(&raw))
        } else {
            validate_kdl_structural_syntax(&raw)
        };
        if structural_res.is_err() {
            audit.invalid.push(label);
            continue;
        }

        niri_validate_targets.push((label, path));
    }

    if command_in_path("niri") && !niri_validate_targets.is_empty() {
        let results = join_niri_guard_validations(niri_validate_targets).await;
        for (label, ok) in results {
            if !ok {
                audit.invalid.push(label);
            }
        }
    }

    audit
}

/// Concurrently validate an arbitrary number of Niri guard KDL files with per-file timeouts,
/// preserving input ordering and conservatively marking panicked tasks as invalid.
pub(super) async fn join_niri_guard_validations(
    targets: Vec<(&'static str, PathBuf)>,
) -> Vec<(&'static str, bool)> {
    let labels: Vec<&'static str> = targets.iter().map(|(label, _)| *label).collect();
    let mut ok_flags = vec![false; targets.len()];
    let mut join_set = tokio::task::JoinSet::new();

    for (idx, (_label, path)) in targets.into_iter().enumerate() {
        join_set.spawn(async move {
            let res =
                tokio::time::timeout(Duration::from_secs(3), validate_niri_config(&path)).await;
            (idx, matches!(res, Ok(Ok(()))))
        });
    }

    while let Some(joined) = join_set.join_next().await {
        if let Ok((idx, ok)) = joined
            && let Some(slot) = ok_flags.get_mut(idx)
        {
            *slot = ok;
        }
    }

    labels.into_iter().zip(ok_flags).collect()
}

pub(super) fn inspect_session_env_dropins(xdg_config_dir: &Path) -> SessionEnvAudit {
    let mut audit = SessionEnvAudit::default();
    let env_dir = xdg_config_dir.join("environment.d");
    let env_dir_is_symlink = fs::symlink_metadata(&env_dir)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false);

    type EnvDropinValidator = fn(&str) -> Result<(), SystemOpsError>;
    let checks: [(&str, &str, EnvDropinValidator); 2] = [
        (
            PROXY_DROPIN_REL_PATH,
            "60-niridesk-proxy.conf",
            validate_proxy_env_dropin_text,
        ),
        (
            USER_ENV_DROPIN_REL_PATH,
            "61-niridesk-user-env.conf",
            validate_user_env_dropin_text,
        ),
    ];

    for (rel, label, validator) in checks {
        let path = xdg_config_dir.join(rel);
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                audit.invalid.push(label);
                continue;
            }
        };
        if env_dir_is_symlink
            || meta.file_type().is_symlink()
            || !meta.is_file()
            || meta.len() > MAX_AUDIT_CONFIG_BYTES
        {
            audit.invalid.push(label);
            continue;
        }
        let Ok(raw) = crate::fs_safe::read_string_bounded_strict(
            &path,
            MAX_AUDIT_CONFIG_BYTES as usize,
            true,
        ) else {
            audit.invalid.push(label);
            continue;
        };
        if validator(&raw).is_ok() {
            audit.present_ok.push(label);
        } else {
            audit.invalid.push(label);
        }
    }

    audit
}

pub(super) fn has_active_xe_psr_guard() -> bool {
    if let Ok(cmdline) = fs::read_to_string("/proc/cmdline")
        && cmdline
            .split_whitespace()
            .any(|tok| tok == "xe.enable_psr=0")
    {
        return true;
    }
    if let Ok(entries) = fs::read_dir("/etc/modprobe.d") {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("conf")
                && let Ok(txt) = crate::fs_safe::read_string_bounded_strict(
                    &path,
                    MAX_AUDIT_CONFIG_BYTES as usize,
                    false,
                )
            {
                for raw in txt.lines() {
                    let line = raw.split('#').next().unwrap_or("").trim();
                    if line.starts_with("options xe ") && line.contains("enable_psr=0") {
                        return true;
                    }
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn read_transparent_hugepage_mode_bounds_and_follows_symlinks() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("nd-thp-guard-{}-{nanos}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let real = dir.join("enabled");
        fs::write(&real, "always [madvise] never\n").unwrap();
        assert_eq!(read_transparent_hugepage_mode_from(&real), "madvise");

        // Sysfs paths may traverse symlinks; `O_NOFOLLOW` must NOT be used here.
        let link = dir.join("enabled-link");
        symlink(&real, &link).unwrap();
        assert_eq!(read_transparent_hugepage_mode_from(&link), "madvise");

        // Oversized (> 4 KiB) files are rejected as unavailable.
        let huge = dir.join("huge");
        let mut payload = String::from("always [never] madvise ");
        payload.push_str(&"x".repeat(MAX_THP_READ_BYTES));
        fs::write(&huge, payload).unwrap();
        assert_eq!(read_transparent_hugepage_mode_from(&huge), "unavailable");

        // Directory and missing paths degrade to unavailable.
        assert_eq!(read_transparent_hugepage_mode_from(&dir), "unavailable");
        assert_eq!(
            read_transparent_hugepage_mode_from(&dir.join("missing")),
            "unavailable"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
