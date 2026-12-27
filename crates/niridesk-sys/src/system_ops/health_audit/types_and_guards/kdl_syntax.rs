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

/// Returns `true` when `bytes[i]` (`b'r'`) may begin a KDL raw string (`r"..."` / `r#"..."#`).
/// Excludes KDL identifier continuation bytes (ASCII alphanumeric, `_`, and `-`) before `r`.
fn is_raw_string_prefix_start(bytes: &[u8], i: usize) -> bool {
    i == 0
        || !(bytes[i - 1].is_ascii_alphanumeric()
            || bytes[i - 1] == b'_'
            || bytes[i - 1] == b'-')
}

/// Shared lexer state across `validate_kdl_structural_syntax` and line-oriented marker scans so
/// nested `/* ... */` comments, `"..."` strings, and `r#"..."#` raw strings stay consistent.
#[derive(Default)]
struct KdlScanState {
    block_comment_depth: usize,
    in_string: bool,
    escaped: bool,
    /// Active raw string `#` delimiter count when inside `r"..."` / `r#"..."#`.
    raw_hashes: Option<usize>,
    brace_depth: i32,
}

impl KdlScanState {
    fn is_top_level(&self) -> bool {
        self.block_comment_depth == 0 && !self.in_string && self.raw_hashes.is_none()
    }

    fn scan_slice(&mut self, bytes: &[u8]) -> Result<(), String> {
        let len = bytes.len();
        let mut i = 0_usize;

        while i < len {
            if self.block_comment_depth > 0 {
                if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    self.block_comment_depth += 1;
                    i += 2;
                } else if i + 1 < len && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    self.block_comment_depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
                continue;
            }

            if let Some(hashes) = self.raw_hashes {
                if bytes[i] == b'"' {
                    let mut matched = 0_usize;
                    while matched < hashes
                        && i + 1 + matched < len
                        && bytes[i + 1 + matched] == b'#'
                    {
                        matched += 1;
                    }
                    if matched == hashes {
                        i += 1 + hashes;
                        self.raw_hashes = None;
                        continue;
                    }
                }
                i += 1;
                continue;
            }

            if self.in_string {
                let b = bytes[i];
                i += 1;
                if self.escaped {
                    self.escaped = false;
                } else if b == b'\\' {
                    self.escaped = true;
                } else if b == b'"' {
                    self.in_string = false;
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
                    self.block_comment_depth += 1;
                    i += 2;
                }
                b'r' if is_raw_string_prefix_start(bytes, i) => {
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
                        self.raw_hashes = Some(hashes);
                        i = j + 1;
                    } else {
                        i += 1;
                    }
                }
                b'"' => {
                    self.in_string = true;
                    self.escaped = false;
                    i += 1;
                }
                b'{' => {
                    self.brace_depth += 1;
                    i += 1;
                }
                b'}' => {
                    self.brace_depth -= 1;
                    if self.brace_depth < 0 {
                        return Err("unexpected '}' in KDL".into());
                    }
                    i += 1;
                }
                _ => {
                    i += 1;
                }
            }
        }

        Ok(())
    }

    fn finish(&self) -> Result<(), String> {
        if self.raw_hashes.is_some() {
            return Err("unclosed KDL raw string literal".into());
        }
        if self.in_string {
            return Err("unclosed KDL string literal".into());
        }
        if self.block_comment_depth != 0 {
            return Err("unclosed '/*' comment in KDL".into());
        }
        if self.brace_depth != 0 {
            return Err("unclosed '{' block in KDL".into());
        }
        Ok(())
    }
}

/// Pure-Rust structural KDL check supporting `//` line comments, nested `/* ... */` block
/// comments, standard `"..."` strings, and `r#"..."#` raw strings.
pub(in crate::system_ops::health_audit) fn validate_kdl_structural_syntax(raw: &str) -> Result<(), String> {
    if raw.contains('\0') {
        return Err("KDL file contains NUL bytes".into());
    }
    let mut state = KdlScanState::default();
    state.scan_slice(raw.as_bytes())?;
    state.finish()
}

/// Validate `custom-window-rules.kdl` structural syntax, balanced BEGIN/END markers, and
/// embedded `// @niridesk-window-rule ` JSON metadata records.
///
/// Tracks nested `/* ... */` block comments, quoted strings, and raw strings so markers or
/// metadata lines commented out or embedded in string literals are ignored cleanly.
pub(super) fn validate_custom_window_rules_kdl_text(raw: &str) -> Result<(), String> {
    validate_kdl_structural_syntax(raw)?;

    let mut begin_count = 0_usize;
    let mut end_count = 0_usize;
    let mut state = KdlScanState::default();
    // Use `split_inclusive('\n')` so trailing `\` escapes before newlines are preserved accurately.
    for segment in raw.split_inclusive('\n') {
        if state.is_top_level() {
            let t = segment.trim();
            if t == CUSTOM_WINDOW_RULES_BEGIN_MARKER {
                begin_count += 1;
                if begin_count > 1 {
                    return Err("duplicate BEGIN marker in custom-window-rules.kdl".into());
                }
                continue;
            } else if t == CUSTOM_WINDOW_RULES_END_MARKER {
                if begin_count == 0 || end_count > 0 {
                    return Err("unmatched END marker in custom-window-rules.kdl".into());
                }
                end_count += 1;
                continue;
            } else if let Some(json_str) = t.strip_prefix(WINDOW_RULE_META_PREFIX) {
                let parsed = serde_json::from_str::<CustomWindowRule>(json_str.trim())
                    .map_err(|e| format!("invalid window-rule metadata: {e}"))?;
                validate_custom_window_rule(&parsed).map_err(|e| e.to_string())?;
                continue;
            } else if t.starts_with("//") {
                continue;
            }
        }
        state.scan_slice(segment.as_bytes())?;
    }

    if begin_count != end_count {
        return Err("unclosed BEGIN marker in custom-window-rules.kdl".into());
    }
    Ok(())
}
