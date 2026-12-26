//! Pure-Rust KDL structural syntax checker and custom window-rules marker/metadata validator.
//!
//! - **What this file owns**: `validate_kdl_structural_syntax` (comments, strings, raw strings,
//!   and balanced braces) and `validate_custom_window_rules_kdl_text`.
//! - **Explicitly does NOT touch**: Disk I/O or spawning `niri validate`.

use crate::window_rules::{
    CUSTOM_WINDOW_RULES_BEGIN_MARKER, CUSTOM_WINDOW_RULES_END_MARKER, CustomWindowRule,
    validate_custom_window_rule,
};

const WINDOW_RULE_META_PREFIX: &str = "// @niridesk-window-rule ";
/// Upper bound on `#` delimiter count for KDL raw strings (`r###"..."###`) to avoid quadratic scans.
const MAX_KDL_RAW_HASHES: usize = 64;

/// Pure-Rust structural KDL check supporting `//` line comments, nested `/* ... */` block
/// comments, standard `"..."` strings, and `r#"..."#` raw strings.
pub(in crate::system_ops::health_audit) fn validate_kdl_structural_syntax(raw: &str) -> Result<(), String> {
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
                    if hashes > MAX_KDL_RAW_HASHES {
                        return Err("KDL raw string delimiter exceeds max hash count".into());
                    }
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

/// Validate `custom-window-rules.kdl` structural syntax, balanced BEGIN/END markers, and
/// embedded `// @niridesk-window-rule ` JSON metadata records.
pub(super) fn validate_custom_window_rules_kdl_text(raw: &str) -> Result<(), String> {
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
