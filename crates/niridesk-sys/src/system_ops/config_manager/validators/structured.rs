//! Structured syntax validators for JSONC, PipeWire SPA-JSON, strict TOML, and INI/conf.
//!
//! - **What this file owns**: `validate_ini_or_conf_text`, `validate_jsonc_text`,
//!   `validate_spa_json_text`, and `validate_toml_or_ini`.
//! - **Explicitly does NOT touch**: Filesystem I/O, unified diffing (`diff.rs`), or env/kernel
//!   validators (`env_and_kernel.rs`).
//! - **Safety invariants**: Rejects embedded NUL bytes upfront; uses a unified byte scanner in
//!   strict TOML mode so triple-quoted multiline strings containing quotes or `[`/`{` never corrupt
//!   nesting depth or trigger false rejections.

use serde_json::Value;

use super::super::SystemOpsError;

#[cfg(test)]
pub(crate) fn validate_ini_or_conf_text(text: &str) -> Result<(), SystemOpsError> {
    validate_toml_or_ini(text, false)
}

/// Strip `//` line comments, `/* ... */` block comments, and trailing commas before `}` / `]`
/// from JSONC documents (such as Zed's `settings.json`) while strictly preserving string literals.
pub(crate) fn validate_jsonc_text(raw: &str) -> Result<(), SystemOpsError> {
    if raw.contains('\0') {
        return Err(SystemOpsError::Validation(
            "JSONC configuration must not contain NUL bytes".into(),
        ));
    }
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

/// Validate PipeWire SPA-JSON syntax (balanced `{ }`, `[ ]`, and `"..."` literals outside `#` comments).
pub(in crate::system_ops::config_manager) fn validate_spa_json_text(raw: &str) -> Result<(), SystemOpsError> {
    if raw.contains('\0') {
        return Err(SystemOpsError::Validation(
            "PipeWire SPA-JSON must not contain NUL bytes".into(),
        ));
    }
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

fn strip_ini_comment(raw: &str) -> &str {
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
            // Only enter single-quoted mode when `'` starts a token; literal apostrophes inside
            // unquoted words (e.g. `Name=It's fine # comment`) must not mask inline comments.
            let starts_quote = i == 0
                || bytes[i - 1].is_ascii_whitespace()
                || matches!(bytes[i - 1], b'=' | b',' | b':' | b'(' | b'[' | b'{');
            if starts_quote {
                in_sq = true;
            }
        } else if b == b'#' || b == b';' {
            return raw[..i].trim();
        }
        i += 1;
    }
    raw.trim()
}

fn is_single_toml_header(line: &str, is_array: bool) -> bool {
    let bytes = line.as_bytes();
    let start = if is_array { 2 } else { 1 };
    let mut i = start;
    let mut in_dq = false;
    let mut in_sq = false;
    let mut escaped = false;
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
        } else if b == b']' {
            return if is_array {
                i + 2 == bytes.len() && bytes[i + 1] == b']'
            } else {
                i + 1 == bytes.len()
            };
        }
        i += 1;
    }
    false
}

fn validate_strict_toml(text: &str) -> Result<(), SystemOpsError> {
    let mut bracket_depth: i32 = 0;
    let mut brace_depth: i32 = 0;
    let mut in_multiline_dq = false;
    let mut in_multiline_sq = false;

    for (idx, raw) in text.lines().enumerate() {
        let line_no = idx + 1;
        let started_in_multiline = in_multiline_dq || in_multiline_sq;
        let started_nested = bracket_depth > 0 || brace_depth > 0;
        let bytes = raw.as_bytes();
        let mut i = 0;
        let mut in_dq = false;
        let mut in_sq = false;
        let mut escaped = false;
        let mut code_end = bytes.len();
        let mut saw_code = false;
        let mut saw_eq_top = false;

        while i < bytes.len() {
            if in_multiline_dq {
                if escaped {
                    escaped = false;
                    i += 1;
                    continue;
                }
                if bytes[i] == b'\\' {
                    escaped = true;
                    i += 1;
                    continue;
                }
                if bytes[i..].starts_with(b"\"\"\"") {
                    in_multiline_dq = false;
                    i += 3;
                    continue;
                }
                i += 1;
                continue;
            }
            if in_multiline_sq {
                if bytes[i..].starts_with(b"'''") {
                    in_multiline_sq = false;
                    i += 3;
                    continue;
                }
                i += 1;
                continue;
            }

            let b = bytes[i];
            if in_dq {
                if escaped {
                    escaped = false;
                } else if b == b'\\' {
                    escaped = true;
                } else if b == b'"' {
                    in_dq = false;
                }
                i += 1;
                continue;
            }
            if in_sq {
                if b == b'\'' {
                    in_sq = false;
                }
                i += 1;
                continue;
            }

            if b == b'#' {
                code_end = i;
                break;
            }
            if !b.is_ascii_whitespace() {
                saw_code = true;
            }
            if bytes[i..].starts_with(b"\"\"\"") {
                in_multiline_dq = true;
                i += 3;
                continue;
            }
            if bytes[i..].starts_with(b"'''") {
                in_multiline_sq = true;
                i += 3;
                continue;
            }
            match b {
                b'"' => in_dq = true,
                b'\'' => in_sq = true,
                b'=' if bracket_depth == 0 && brace_depth == 0 => saw_eq_top = true,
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
            i += 1;
        }

        if in_dq || in_sq {
            return Err(SystemOpsError::Validation(format!(
                "unclosed string literal on line {line_no}"
            )));
        }
        if started_in_multiline || !saw_code {
            continue;
        }

        let line = raw[..code_end].trim();
        let line_started_container = !started_nested && line.starts_with('[');
        if line_started_container {
            if line.starts_with("[[") {
                if !line.ends_with("]]") || line.len() <= 4 || !is_single_toml_header(line, true) {
                    return Err(SystemOpsError::Validation(format!(
                        "invalid TOML array-of-tables header on line {line_no}"
                    )));
                }
            } else if !line.ends_with(']') || line.len() <= 2 || !is_single_toml_header(line, false) {
                return Err(SystemOpsError::Validation(format!(
                    "unclosed or empty section header on line {line_no}"
                )));
            }
            continue;
        }

        if !saw_eq_top && !started_nested {
            return Err(SystemOpsError::Validation(format!(
                "expected key = value assignment on line {line_no}"
            )));
        }
        if saw_eq_top
            && let Some((lhs, _rhs)) = line.split_once('=')
            && lhs.trim().is_empty()
        {
            return Err(SystemOpsError::Validation(format!(
                "missing key before '=' on line {line_no}"
            )));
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

pub(in crate::system_ops::config_manager) fn validate_toml_or_ini(text: &str, strict_toml: bool) -> Result<(), SystemOpsError> {
    if text.contains('\0') {
        return Err(SystemOpsError::Validation(
            "configuration must not contain NUL bytes".into(),
        ));
    }
    if strict_toml {
        return validate_strict_toml(text);
    }

    for (idx, raw) in text.lines().enumerate() {
        let line_no = idx + 1;
        let line = strip_ini_comment(raw);
        if line.is_empty() {
            continue;
        }

        // In plain INI/conf files apostrophes (e.g. `Name=Selandia's Profile`) are literal.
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
            } else if b == b'"' {
                in_dq = true;
            }
        }
        if in_dq {
            return Err(SystemOpsError::Validation(format!(
                "unclosed string literal on line {line_no}"
            )));
        }

        if line.starts_with('[') {
            if !line.ends_with(']') || line.len() <= 2 {
                return Err(SystemOpsError::Validation(format!(
                    "unclosed or empty section header on line {line_no}"
                )));
            }
            continue;
        }

        if let Some((lhs, _rhs)) = line.split_once('=')
            && lhs.trim().is_empty()
        {
            return Err(SystemOpsError::Validation(format!(
                "missing key before '=' on line {line_no}"
            )));
        }
    }
    Ok(())
}
