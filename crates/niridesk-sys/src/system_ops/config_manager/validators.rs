//! Pure-Rust LCS unified diff generator and strict syntax validators for `config_manager`.
//!
//! - **Managed formats**: KDL (via `niri validate -c`), JSON/JSONC, TOML/INI, `environment.d`
//!   proxy/user env drop-ins, PipeWire SPA-JSON, `modules-load.d`, and `modprobe.d` blacklists.
//! - **Explicitly does NOT touch**: Disk writes, Polkit staging (`backups.rs`), or catalog entries (`catalog.rs`).
//! - **Safety invariants**: Rejects NUL bytes, oversized payloads, path/env injection, and protected kernel modules.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use serde_json::Value;

use crate::arch_maintenance::{validate_blacklist_module_name, validate_kernel_module_name};
use crate::arch_mirrors_bundle::{validate_env_value, validate_posix_env_key};
use crate::net_advanced::{validate_no_proxy_list, validate_proxy_url};

use super::SystemOpsError;


/// Pure-Rust LCS unified diff generator producing standard `--- a/<name>` / `+++ b/<name>` / `@@ ... @@` hunks.
pub fn generate_unified_diff(old_text: &str, new_text: &str, label: &str) -> String {
    if old_text == new_text {
        return String::new();
    }
    let old_lines: Vec<&str> = old_text.lines().collect();
    let new_lines: Vec<&str> = new_text.lines().collect();

    // Trim shared prefix and suffix so LCS matrix stays compact even on large configs.
    let mut prefix = 0;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut old_end = old_lines.len();
    let mut new_end = new_lines.len();
    while old_end > prefix
        && new_end > prefix
        && old_lines[old_end - 1] == new_lines[new_end - 1]
    {
        old_end -= 1;
        new_end -= 1;
    }

    let a = &old_lines[prefix..old_end];
    let b = &new_lines[prefix..new_end];

    let mut out = format!("--- a/{label}\n+++ b/{label}\n");
    let ctx_start = prefix.saturating_sub(2);
    let old_ctx_end = (old_end + 2).min(old_lines.len());
    let new_ctx_end = (new_end + 2).min(new_lines.len());
    out.push_str(&format!(
        "@@ -{},{} +{},{} @@\n",
        ctx_start + 1,
        old_ctx_end - ctx_start,
        ctx_start + 1,
        new_ctx_end - ctx_start
    ));

    for line in &old_lines[ctx_start..prefix] {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }

    if a.len().saturating_mul(b.len()) <= 250_000 {
        let rows = a.len() + 1;
        let cols = b.len() + 1;
        let mut dp = vec![0_u32; rows * cols];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                dp[i * cols + j] = if a[i] == b[j] {
                    dp[(i + 1) * cols + j + 1] + 1
                } else {
                    dp[(i + 1) * cols + j].max(dp[i * cols + j + 1])
                };
            }
        }
        let mut i = 0;
        let mut j = 0;
        while i < a.len() && j < b.len() {
            if a[i] == b[j] {
                out.push(' ');
                out.push_str(a[i]);
                out.push('\n');
                i += 1;
                j += 1;
            } else if dp[(i + 1) * cols + j] >= dp[i * cols + j + 1] {
                out.push('-');
                out.push_str(a[i]);
                out.push('\n');
                i += 1;
            } else {
                out.push('+');
                out.push_str(b[j]);
                out.push('\n');
                j += 1;
            }
        }
        while i < a.len() {
            out.push('-');
            out.push_str(a[i]);
            out.push('\n');
            i += 1;
        }
        while j < b.len() {
            out.push('+');
            out.push_str(b[j]);
            out.push('\n');
            j += 1;
        }
    } else {
        const MAX_DIFF_FALLBACK_LINES: usize = 2_000;
        let cap_a = a.len().min(MAX_DIFF_FALLBACK_LINES);
        for line in &a[..cap_a] {
            out.push('-');
            out.push_str(line);
            out.push('\n');
        }
        if a.len() > cap_a {
            out.push_str(&format!(
                "-... ({} more removed lines truncated)\n",
                a.len() - cap_a
            ));
        }
        let cap_b = b.len().min(MAX_DIFF_FALLBACK_LINES);
        for line in &b[..cap_b] {
            out.push('+');
            out.push_str(line);
            out.push('\n');
        }
        if b.len() > cap_b {
            out.push_str(&format!(
                "+... ({} more added lines truncated)\n",
                b.len() - cap_b
            ));
        }
    }

    for line in &old_lines[old_end..old_ctx_end] {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }

    out
}

pub(crate) fn validate_staged_polkit_file(staged_path: &Path) -> Result<(), SystemOpsError> {
    let meta = fs::symlink_metadata(staged_path).map_err(SystemOpsError::Io)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(SystemOpsError::PermissionDenied(
            "Polkit staged payload must be a regular non-symlink file".into(),
        ));
    }
    if (meta.permissions().mode() & 0o777) != 0o600 {
        return Err(SystemOpsError::PermissionDenied(
            "Polkit staged payload must have strict 0600 permissions".into(),
        ));
    }
    Ok(())
}

pub(crate) fn validate_ini_or_conf_text(text: &str) -> Result<(), SystemOpsError> {
    validate_toml_or_ini(text, false)
}

/// Strip `//` line comments, `/* ... */` block comments, and trailing commas before `}` / `]`
/// from JSONC documents (such as Zed's `settings.json`) while strictly preserving string literals.
pub(crate) fn validate_jsonc_text(raw: &str) -> Result<(), SystemOpsError> {
    let bytes = raw.as_bytes();
    let mut no_comments = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut in_string = false;
    let mut escaped = false;

    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            no_comments.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_string = true;
            no_comments.push(b);
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            let mut closed = false;
            while i + 1 < bytes.len() {
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    closed = true;
                    break;
                }
                if bytes[i] == b'\n' {
                    no_comments.push(b'\n');
                }
                i += 1;
            }
            if !closed {
                return Err(SystemOpsError::Validation(
                    "unclosed block comment /* ... */ in JSONC configuration".into(),
                ));
            }
            continue;
        }
        no_comments.push(b);
        i += 1;
    }

    // Second pass: drop trailing commas followed only by ASCII whitespace before `}` or `]`.
    let mut cleaned = Vec::with_capacity(no_comments.len());
    let mut j = 0;
    in_string = false;
    escaped = false;
    while j < no_comments.len() {
        let b = no_comments[j];
        if in_string {
            cleaned.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            j += 1;
            continue;
        }
        if b == b'"' {
            in_string = true;
            cleaned.push(b);
            j += 1;
            continue;
        }
        if b == b',' {
            let mut k = j + 1;
            while k < no_comments.len() && no_comments[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < no_comments.len() && matches!(no_comments[k], b'}' | b']') {
                j += 1;
                continue;
            }
        }
        cleaned.push(b);
        j += 1;
    }

    let clean_str = String::from_utf8(cleaned)
        .map_err(|_| SystemOpsError::Validation("JSONC configuration must be valid UTF-8".into()))?;
    serde_json::from_str::<Value>(&clean_str)?;
    Ok(())
}

fn unquote_environment_d_value(raw: &str) -> Result<String, SystemOpsError> {
    let t = raw.trim();
    if t.starts_with('"') {
        if t.len() < 2 || !t.ends_with('"') {
            return Err(SystemOpsError::Validation(
                "unclosed double-quoted environment value".into(),
            ));
        }
        let inner = &t[1..t.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        let mut trailing_escape = false;
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                if let Some(next_ch) = chars.next() {
                    out.push(next_ch);
                } else {
                    trailing_escape = true;
                }
            } else {
                out.push(ch);
            }
        }
        if trailing_escape {
            return Err(SystemOpsError::Validation(
                "unclosed double-quoted environment value (trailing backslash)".into(),
            ));
        }
        return Ok(out);
    }
    if t.starts_with('\'') {
        if t.len() < 2 || !t.ends_with('\'') {
            return Err(SystemOpsError::Validation(
                "unclosed single-quoted environment value".into(),
            ));
        }
        return Ok(t[1..t.len() - 1].to_string());
    }
    if t.contains('"') || t.contains('\'') {
        return Err(SystemOpsError::Validation(
            "unexpected quote inside unquoted environment value".into(),
        ));
    }
    Ok(t.to_string())
}

/// Validate `$XDG_CONFIG_HOME/environment.d/60-niridesk-proxy.conf` syntax and proxy URLs.
pub(crate) fn validate_proxy_env_dropin_text(raw: &str) -> Result<(), SystemOpsError> {
    if raw.contains('\0') {
        return Err(SystemOpsError::Validation(
            "proxy config must not contain NUL bytes".into(),
        ));
    }
    for (idx, line_raw) in raw.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = line_raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((k_raw, v_raw)) = trimmed.split_once('=') else {
            return Err(SystemOpsError::Validation(format!(
                "expected KEY=VALUE assignment on line {line_no}"
            )));
        };
        let key = k_raw.trim();
        if key.is_empty()
            || key.len() > 64
            || !(key.as_bytes()[0].is_ascii_alphabetic() || key.as_bytes()[0] == b'_')
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(SystemOpsError::Validation(format!(
                "invalid proxy environment variable '{key}' on line {line_no}"
            )));
        }
        let unquoted = unquote_environment_d_value(v_raw)?;
        if unquoted.chars().any(char::is_control) {
            return Err(SystemOpsError::Validation(format!(
                "control characters are forbidden in proxy value on line {line_no}"
            )));
        }
        match key {
            "HTTP_PROXY" | "http_proxy" | "HTTPS_PROXY" | "https_proxy" | "ALL_PROXY"
            | "all_proxy" | "FTP_PROXY" | "ftp_proxy" => {
                validate_proxy_url(&unquoted)?;
            }
            "NO_PROXY" | "no_proxy" => {
                validate_no_proxy_list(&unquoted)?;
            }
            _ => {
                if unquoted.is_empty() {
                    return Err(SystemOpsError::Validation(format!(
                        "environment variable '{key}' has empty value on line {line_no}"
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Validate `$XDG_CONFIG_HOME/environment.d/61-niridesk-user-env.conf` syntax and POSIX env vars.
pub(crate) fn validate_user_env_dropin_text(raw: &str) -> Result<(), SystemOpsError> {
    if raw.contains('\0') {
        return Err(SystemOpsError::Validation(
            "user environment config must not contain NUL bytes".into(),
        ));
    }
    for (idx, line_raw) in raw.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = line_raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((k_raw, v_raw)) = trimmed.split_once('=') else {
            return Err(SystemOpsError::Validation(format!(
                "expected KEY=VALUE assignment on line {line_no}"
            )));
        };
        validate_posix_env_key(k_raw)?;
        let unquoted = unquote_environment_d_value(v_raw)?;
        validate_env_value(&unquoted)?;
    }
    Ok(())
}

/// Validate PipeWire SPA-JSON syntax (balanced `{ }`, `[ ]`, and `"..."` literals outside `#` comments).
pub(super) fn validate_spa_json_text(raw: &str) -> Result<(), SystemOpsError> {
    let mut brace_depth: i32 = 0;
    let mut bracket_depth: i32 = 0;
    for (idx, line) in raw.lines().enumerate() {
        let line_no = idx + 1;
        let mut in_dq = false;
        let mut escaped = false;
        for b in line.bytes() {
            if in_dq {
                if escaped {
                    escaped = false;
                } else if b == b'\\' {
                    escaped = true;
                } else if b == b'"' {
                    in_dq = false;
                }
                continue;
            }
            match b {
                b'#' => break,
                b'"' => in_dq = true,
                b'{' => brace_depth += 1,
                b'}' => {
                    brace_depth -= 1;
                    if brace_depth < 0 {
                        return Err(SystemOpsError::Validation(format!(
                            "unexpected '}}' in PipeWire SPA-JSON on line {line_no}"
                        )));
                    }
                }
                b'[' => bracket_depth += 1,
                b']' => {
                    bracket_depth -= 1;
                    if bracket_depth < 0 {
                        return Err(SystemOpsError::Validation(format!(
                            "unexpected ']' in PipeWire SPA-JSON on line {line_no}"
                        )));
                    }
                }
                _ => {}
            }
        }
        if in_dq {
            return Err(SystemOpsError::Validation(format!(
                "unclosed string literal in PipeWire SPA-JSON on line {line_no}"
            )));
        }
    }
    if brace_depth != 0 || bracket_depth != 0 {
        return Err(SystemOpsError::Validation(
            "unbalanced '{' or '[' block in PipeWire SPA-JSON configuration".into(),
        ));
    }
    Ok(())
}

pub(super) fn validate_modules_load_text(raw: &str) -> Result<(), SystemOpsError> {
    for raw_line in raw.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        validate_kernel_module_name(trimmed)?;
    }
    Ok(())
}

pub(super) fn validate_modprobe_blacklist_text(raw: &str) -> Result<(), SystemOpsError> {
    for (idx, raw_line) in raw.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(directive) = parts.next() else {
            continue;
        };
        match directive {
            "blacklist" => {
                let Some(mod_name) = parts.next() else {
                    return Err(SystemOpsError::Validation(format!(
                        "missing module name after 'blacklist' on line {line_no}"
                    )));
                };
                if parts.next().is_some() {
                    return Err(SystemOpsError::Validation(format!(
                        "unexpected extra token after 'blacklist {mod_name}' on line {line_no}"
                    )));
                }
                validate_blacklist_module_name(mod_name)?;
            }
            "install" | "remove" => {
                let Some(mod_name) = parts.next() else {
                    return Err(SystemOpsError::Validation(format!(
                        "missing module name after '{directive}' on line {line_no}"
                    )));
                };
                if parts.next().is_none() {
                    return Err(SystemOpsError::Validation(format!(
                        "missing command after '{directive} {mod_name}' on line {line_no}"
                    )));
                }
                validate_blacklist_module_name(mod_name)?;
            }
            "options" => {
                let Some(mod_name) = parts.next() else {
                    return Err(SystemOpsError::Validation(format!(
                        "missing module name after 'options' on line {line_no}"
                    )));
                };
                if parts.next().is_none() {
                    return Err(SystemOpsError::Validation(format!(
                        "missing module option after 'options {mod_name}' on line {line_no}"
                    )));
                }
                validate_kernel_module_name(mod_name)?;
            }
            "alias" | "softdep" | "weakdep" => {
                if parts.next().is_none() || parts.next().is_none() {
                    return Err(SystemOpsError::Validation(format!(
                        "incomplete '{directive}' directive on line {line_no}"
                    )));
                }
            }
            _ => {
                return Err(SystemOpsError::Validation(format!(
                    "unsupported modprobe.d directive '{directive}' on line {line_no}"
                )));
            }
        }
    }
    Ok(())
}


fn strip_toml_ini_comment(raw: &str, allow_semicolon_comment: bool) -> &str {
    let mut in_dq = false;
    let mut in_sq = false;
    let mut escaped = false;
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_dq {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_dq = false;
            }
        } else if in_sq {
            if b == b'\'' {
                in_sq = false;
            }
        } else if b == b'"' {
            in_dq = true;
        } else if b == b'\'' {
            in_sq = true;
        } else if b == b'#' || (allow_semicolon_comment && b == b';') {
            return raw[..i].trim();
        }
        i += 1;
    }
    raw.trim()
}

pub(super) fn validate_toml_or_ini(text: &str, strict_toml: bool) -> Result<(), SystemOpsError> {
    let mut bracket_depth: i32 = 0;
    let mut brace_depth: i32 = 0;
    let mut in_multiline_dq = false;
    let mut in_multiline_sq = false;

    for (idx, raw) in text.lines().enumerate() {
        let line_no = idx + 1;
        if in_multiline_dq {
            if raw.contains("\"\"\"") {
                in_multiline_dq = false;
            }
            continue;
        }
        if in_multiline_sq {
            if raw.contains("'''") {
                in_multiline_sq = false;
            }
            continue;
        }

        let line = strip_toml_ini_comment(raw, !strict_toml);
        if line.is_empty() {
            continue;
        }

        // Check multiline string openings before single-line syntax rules
        if strict_toml && (line.contains("\"\"\"") || line.contains("'''")) {
            let dq_cnt = line.matches("\"\"\"").count();
            let sq_cnt = line.matches("'''").count();
            if dq_cnt % 2 == 1 {
                in_multiline_dq = true;
            }
            if sq_cnt % 2 == 1 {
                in_multiline_sq = true;
            }
        } else {
            // Verify single-line quote balance outside multiline strings.
            // In plain INI/conf files apostrophes (e.g. `Name=Selandia's Profile`) are literal.
            let mut in_dq = false;
            let mut in_sq = false;
            let mut escaped = false;
            for b in line.bytes() {
                if in_dq {
                    if escaped {
                        escaped = false;
                    } else if b == b'\\' {
                        escaped = true;
                    } else if b == b'"' {
                        in_dq = false;
                    }
                } else if in_sq {
                    if b == b'\'' {
                        in_sq = false;
                    }
                } else if b == b'"' {
                    in_dq = true;
                } else if strict_toml && b == b'\'' {
                    in_sq = true;
                }
            }
            if in_dq || in_sq {
                return Err(SystemOpsError::Validation(format!(
                    "unclosed string literal on line {line_no}"
                )));
            }
        }

        if bracket_depth == 0 && brace_depth == 0 && line.starts_with('[') {
            if strict_toml && line.starts_with("[[") {
                if !line.ends_with("]]") || line.len() <= 4 {
                    return Err(SystemOpsError::Validation(format!(
                        "invalid TOML array-of-tables header on line {line_no}"
                    )));
                }
            } else if !line.ends_with(']') || line.len() <= 2 {
                return Err(SystemOpsError::Validation(format!(
                    "unclosed or empty section header on line {line_no}"
                )));
            }
            continue;
        }

        if bracket_depth == 0 && brace_depth == 0 {
            if let Some((lhs, _rhs)) = line.split_once('=') {
                if lhs.trim().is_empty() {
                    return Err(SystemOpsError::Validation(format!(
                        "missing key before '=' on line {line_no}"
                    )));
                }
            } else if strict_toml {
                return Err(SystemOpsError::Validation(format!(
                    "expected key = value assignment on line {line_no}"
                )));
            }
        }

        if strict_toml {
            let mut in_dq = false;
            let mut in_sq = false;
            let mut escaped = false;
            for b in line.bytes() {
                if in_dq {
                    if escaped {
                        escaped = false;
                    } else if b == b'\\' {
                        escaped = true;
                    } else if b == b'"' {
                        in_dq = false;
                    }
                    continue;
                }
                if in_sq {
                    if b == b'\'' {
                        in_sq = false;
                    }
                    continue;
                }
                match b {
                    b'"' => in_dq = true,
                    b'\'' => in_sq = true,
                    b'[' => bracket_depth += 1,
                    b']' => {
                        bracket_depth -= 1;
                        if bracket_depth < 0 {
                            return Err(SystemOpsError::Validation(format!(
                                "unexpected ']' on line {line_no}"
                            )));
                        }
                    }
                    b'{' => brace_depth += 1,
                    b'}' => {
                        brace_depth -= 1;
                        if brace_depth < 0 {
                            return Err(SystemOpsError::Validation(format!(
                                "unexpected '}}' on line {line_no}"
                            )));
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    if in_multiline_dq || in_multiline_sq {
        return Err(SystemOpsError::Validation(
            "unclosed multiline string literal".into(),
        ));
    }
    if bracket_depth != 0 || brace_depth != 0 {
        return Err(SystemOpsError::Validation(
            "unbalanced '[' or '{' container in configuration".into(),
        ));
    }
    Ok(())
}
