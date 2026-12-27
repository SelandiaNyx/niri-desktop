//! Marker-bounded KDL block renderer, parser, and lossless upsert codec for
//! `conf/custom-window-rules.kdl`.
//!
//! - **What this file owns**: [`render_custom_window_rules_block`],
//!   [`parse_custom_window_rules_from_kdl`], [`upsert_custom_window_rules_in_kdl`], marker span
//!   scanning, raw KDL fallback parsing, and quote-aware brace counting.
//! - **Does NOT own**: Regex/bounds validation (`validation.rs`) or disk/D-Bus I/O
//!   (`persistence_and_notify.rs`).
//! - **Safety boundaries**: Rejects duplicate or unmatched markers; strictly preserves every line
//!   outside `CUSTOM_WINDOW_RULES_BEGIN_MARKER` .. `CUSTOM_WINDOW_RULES_END_MARKER`.

use std::collections::HashSet;

use crate::system_ops::SystemOpsError;

use super::persistence_and_notify::MAX_CUSTOM_WINDOW_RULES_BYTES;
use super::validation::{
    CUSTOM_WINDOW_RULES_BEGIN_MARKER, CUSTOM_WINDOW_RULES_END_MARKER, CustomWindowRule,
    MAX_WINDOW_RULE_COLUMN_PROPORTION, MAX_WINDOW_RULE_OPACITY,
    MIN_WINDOW_RULE_COLUMN_PROPORTION, MIN_WINDOW_RULE_OPACITY, WINDOW_RULE_META_PREFIX,
    escape_kdl_string, validate_custom_window_rule,
};

const MAX_CUSTOM_WINDOW_RULES: usize = 256;
/// Upper bound on `#` delimiter count for KDL raw strings (`r###"..."###`) to match `kdl_syntax.rs`.
const MAX_KDL_RAW_HASHES: usize = 64;

fn is_raw_string_prefix_start(bytes: &[u8], i: usize) -> bool {
    i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_' || bytes[i - 1] == b'-')
}

/// Lexer state tracking nested `/* ... */` comments, `"..."` strings, and `r#"..."#` raw strings
/// across line boundaries (matching `health_audit::types_and_guards::kdl_syntax::KdlScanState`).
#[derive(Default)]
struct KdlScanState {
    block_comment_depth: usize,
    in_string: bool,
    escaped: bool,
    raw_hashes: Option<usize>,
}

impl KdlScanState {
    fn is_top_level(&self) -> bool {
        self.block_comment_depth == 0 && !self.in_string && self.raw_hashes.is_none()
    }

    /// Scan `bytes`, updating comment/string state and returning the top-level `{` - `}` delta.
    fn scan_slice(&mut self, bytes: &[u8]) -> Result<i32, SystemOpsError> {
        let (len, mut i, mut brace_delta) = (bytes.len(), 0_usize, 0_i32);
        while i < len {
            if self.block_comment_depth > 0 {
                if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    self.block_comment_depth += 1; i += 2;
                } else if i + 1 < len && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    self.block_comment_depth -= 1; i += 2;
                } else { i += 1; }
                continue;
            }
            if let Some(hashes) = self.raw_hashes {
                if bytes[i] == b'"' {
                    let mut m = 0_usize;
                    while m < hashes && i + 1 + m < len && bytes[i + 1 + m] == b'#' { m += 1; }
                    if m == hashes { i += 1 + hashes; self.raw_hashes = None; continue; }
                }
                i += 1; continue;
            }
            if self.in_string {
                let b = bytes[i]; i += 1;
                if self.escaped { self.escaped = false; }
                else if b == b'\\' { self.escaped = true; }
                else if b == b'"' { self.in_string = false; }
                continue;
            }
            match bytes[i] {
                b'/' if i + 1 < len && bytes[i + 1] == b'/' => {
                    i += 2;
                    while i < len && bytes[i] != b'\n' { i += 1; }
                }
                b'/' if i + 1 < len && bytes[i + 1] == b'*' => { self.block_comment_depth += 1; i += 2; }
                b'r' if is_raw_string_prefix_start(bytes, i) => {
                    let (mut hashes, mut j) = (0_usize, i + 1);
                    while j < len && bytes[j] == b'#' {
                        hashes += 1;
                        if hashes > MAX_KDL_RAW_HASHES {
                            return Err(SystemOpsError::Validation("KDL raw string delimiter exceeds max hash count".into()));
                        }
                        j += 1;
                    }
                    if j < len && bytes[j] == b'"' { self.raw_hashes = Some(hashes); i = j + 1; } else { i += 1; }
                }
                b'"' => { self.in_string = true; self.escaped = false; i += 1; }
                b'{' => { brace_delta += 1; i += 1; }
                b'}' => { brace_delta -= 1; i += 1; }
                _ => i += 1,
            }
        }
        Ok(brace_delta)
    }
}

fn render_single_rule_kdl(rule: &CustomWindowRule) -> Vec<String> {
    let mut lines = Vec::with_capacity(10);
    lines.push("window-rule {".to_string());

    let mut match_line = format!(
        "    match app-id=\"{}\"",
        escape_kdl_string(&rule.app_id_regex)
    );
    if let Some(ref title) = rule.title_regex {
        match_line.push_str(&format!(" title=\"{}\"", escape_kdl_string(title)));
    }
    lines.push(match_line);

    if rule.open_floating { lines.push("    open-floating true".to_string()); }
    if rule.open_maximized { lines.push("    open-maximized true".to_string()); }
    if rule.open_fullscreen { lines.push("    open-fullscreen true".to_string()); }
    if let Some(opacity) = rule.opacity && opacity.is_finite() {
        let clamped = opacity.clamp(MIN_WINDOW_RULE_OPACITY, MAX_WINDOW_RULE_OPACITY);
        lines.push(format!("    opacity {clamped:.2}"));
    }
    if rule.block_out_from_screencast {
        lines.push("    block-out-from \"screen-capture\"".to_string());
    }
    if let Some(prop) = rule.default_column_width_proportion && prop.is_finite() {
        let clamped = prop.clamp(MIN_WINDOW_RULE_COLUMN_PROPORTION, MAX_WINDOW_RULE_COLUMN_PROPORTION);
        lines.push(format!("    default-column-width {{ proportion {clamped:.2}; }}"));
    }
    if let Some(ref ws) = rule.open_on_workspace {
        lines.push(format!("    open-on-workspace \"{}\"", escape_kdl_string(ws)));
    }

    lines.push("}".to_string());
    lines
}

/// Render the deterministic managed KDL block bounded by [`CUSTOM_WINDOW_RULES_BEGIN_MARKER`] and
/// [`CUSTOM_WINDOW_RULES_END_MARKER`].
pub fn render_custom_window_rules_block(
    rules: &[CustomWindowRule],
) -> Result<String, SystemOpsError> {
    if rules.len() > MAX_CUSTOM_WINDOW_RULES {
        return Err(SystemOpsError::Validation(format!(
            "custom window rule count exceeds maximum of {MAX_CUSTOM_WINDOW_RULES}"
        )));
    }
    let mut seen_ids = HashSet::with_capacity(rules.len());
    let mut normalized = Vec::with_capacity(rules.len());
    for rule in rules {
        let clean = validate_custom_window_rule(rule)?;
        if !seen_ids.insert(clean.id.clone()) {
            return Err(SystemOpsError::Validation(format!(
                "duplicate window rule id '{}'",
                clean.id
            )));
        }
        normalized.push(clean);
    }

    let mut out = String::new();
    out.push_str(CUSTOM_WINDOW_RULES_BEGIN_MARKER);
    out.push('\n');
    for rule in &normalized {
        let meta_json = serde_json::to_string(rule)?;
        out.push_str(WINDOW_RULE_META_PREFIX);
        out.push_str(&meta_json);
        out.push('\n');
        for line in render_single_rule_kdl(rule) {
            if !rule.enabled {
                out.push_str("// ");
            }
            out.push_str(&line);
            out.push('\n');
        }
    }
    out.push_str(CUSTOM_WINDOW_RULES_END_MARKER);
    out.push('\n');
    Ok(out)
}

fn find_marker_line_span(raw: &str) -> Result<Option<(usize, usize)>, SystemOpsError> {
    let (mut begin_byte, mut end_byte, mut offset) = (None, None, 0_usize);
    let mut state = KdlScanState::default();
    for segment in raw.split_inclusive('\n') {
        let line_end = offset + segment.len();
        if state.is_top_level() {
            let line_no_nl = segment.trim_end_matches(['\r', '\n']).trim();
            if line_no_nl == CUSTOM_WINDOW_RULES_BEGIN_MARKER {
                if begin_byte.is_some() {
                    return Err(SystemOpsError::Validation("duplicate BEGIN NIRIDESK CUSTOM WINDOW RULES marker in custom window rules KDL".into()));
                }
                begin_byte = Some(offset);
                offset = line_end;
                continue;
            } else if line_no_nl == CUSTOM_WINDOW_RULES_END_MARKER {
                if begin_byte.is_none() || end_byte.is_some() {
                    return Err(SystemOpsError::Validation("unmatched END NIRIDESK CUSTOM WINDOW RULES marker in custom window rules KDL".into()));
                }
                end_byte = Some(line_end);
                offset = line_end;
                continue;
            } else if line_no_nl.starts_with("//") {
                offset = line_end;
                continue;
            }
        }
        let _ = state.scan_slice(segment.as_bytes())?;
        offset = line_end;
    }
    match (begin_byte, end_byte) {
        (None, None) => Ok(None),
        (Some(b), Some(e)) => Ok(Some((b, e))),
        (Some(_), None) => Err(SystemOpsError::Validation("unclosed BEGIN NIRIDESK CUSTOM WINDOW RULES marker in custom window rules KDL".into())),
        (None, Some(_)) => Err(SystemOpsError::Validation("unmatched END NIRIDESK CUSTOM WINDOW RULES marker in custom window rules KDL".into())),
    }
}

fn parse_kdl_quoted_after(s: &str, key: &str) -> Option<String> {
    let idx = s.find(key)?;
    let mut rest = s[idx + key.len()..].trim_start();
    if let Some(after_raw) = rest.strip_prefix("r#\"") {
        let end = after_raw.find("\"#")?;
        return Some(after_raw[..end].to_string());
    }
    if rest.starts_with('"') {
        rest = &rest[1..];
        let mut out = String::new();
        let mut chars = rest.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                if let Some(esc) = chars.next() {
                    match esc {
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        other => out.push(other),
                    }
                }
            } else if ch == '"' {
                return Some(out);
            } else {
                out.push(ch);
            }
        }
    }
    None
}

fn parse_raw_window_rule_block(block: &str, fallback_idx: usize) -> Option<CustomWindowRule> {
    let mut app_id_regex = None;
    let mut title_regex = None;
    let mut open_floating = false;
    let mut open_maximized = false;
    let mut open_fullscreen = false;
    let mut opacity = None;
    let mut block_out_from_screencast = false;
    let mut default_column_width_proportion = None;
    let mut open_on_workspace = None;

    for raw_line in block.lines() {
        let line = raw_line.trim().trim_end_matches(';').trim();
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        if line.starts_with("match ") || line.starts_with("match\t") {
            if app_id_regex.is_none() {
                app_id_regex = parse_kdl_quoted_after(line, "app-id=");
            }
            if title_regex.is_none() {
                title_regex = parse_kdl_quoted_after(line, "title=");
            }
        } else if line.starts_with("open-floating") && line.contains("true") {
            open_floating = true;
        } else if line.starts_with("open-maximized") && line.contains("true") {
            open_maximized = true;
        } else if line.starts_with("open-fullscreen") && line.contains("true") {
            open_fullscreen = true;
        } else if let Some(rest) = line.strip_prefix("opacity") {
            if let Ok(v) = rest.trim().parse::<f32>()
                && v.is_finite()
                && (MIN_WINDOW_RULE_OPACITY..=MAX_WINDOW_RULE_OPACITY).contains(&v)
            {
                opacity = Some(v);
            }
        } else if line.starts_with("block-out-from") && line.contains("screen-capture") {
            block_out_from_screencast = true;
        } else if line.starts_with("default-column-width")
            && let Some(prop_idx) = line.find("proportion")
        {
            let after = line[prop_idx + "proportion".len()..]
                .trim()
                .trim_matches(|c: char| matches!(c, '{' | '}' | ';'))
                .trim();
            if let Ok(v) = after.split_whitespace().next().unwrap_or("").parse::<f32>()
                && v.is_finite()
                && (MIN_WINDOW_RULE_COLUMN_PROPORTION..=MAX_WINDOW_RULE_COLUMN_PROPORTION)
                    .contains(&v)
            {
                default_column_width_proportion = Some(v);
            }
        } else if line.starts_with("open-on-workspace") {
            open_on_workspace = parse_kdl_quoted_after(line, "open-on-workspace");
        }
    }

    let app_id = app_id_regex?;
    let candidate = CustomWindowRule {
        id: format!("kdl-rule-{fallback_idx:02}"),
        name: app_id.clone(),
        app_id_regex: app_id,
        title_regex,
        open_floating,
        open_maximized,
        open_fullscreen,
        opacity,
        block_out_from_screencast,
        default_column_width_proportion,
        open_on_workspace,
        enabled: true,
    };
    validate_custom_window_rule(&candidate).ok()
}

/// Parse Studio-managed custom window rules from `conf/custom-window-rules.kdl` inside the
/// `// BEGIN NIRIDESK CUSTOM WINDOW RULES` .. `// END NIRIDESK CUSTOM WINDOW RULES` block.
pub fn parse_custom_window_rules_from_kdl(raw: &str) -> Vec<CustomWindowRule> {
    if raw.len() > MAX_CUSTOM_WINDOW_RULES_BYTES {
        return Vec::new();
    }
    let Ok(Some((begin_idx, end_idx))) = find_marker_line_span(raw) else {
        return Vec::new();
    };
    let section = &raw[begin_idx..end_idx];

    let mut rules = Vec::new();
    let (mut skip_next_rule_block, mut in_raw_block, mut brace_depth) = (false, false, 0_i32);
    let (mut raw_buf, mut fallback_idx, mut state) = (String::new(), 1_usize, KdlScanState::default());
    // Use `split_inclusive('\n')` so trailing `\` escapes before newlines survive lexer tracking.
    for segment in section.split_inclusive('\n') {
        let raw_line = segment.trim_end_matches(['\r', '\n']);
        let trimmed = raw_line.trim();
        if !state.is_top_level() {
            let Ok(delta) = state.scan_slice(segment.as_bytes()) else { return Vec::new(); };
            if in_raw_block {
                raw_buf.push_str(raw_line);
                raw_buf.push('\n');
                brace_depth += delta;
                if brace_depth <= 0 && state.is_top_level() {
                    if let Some(parsed) = parse_raw_window_rule_block(&raw_buf, fallback_idx) {
                        rules.push(parsed);
                        fallback_idx += 1;
                    }
                    in_raw_block = false;
                    brace_depth = 0;
                    raw_buf.clear();
                }
            }
            continue;
        }
        if trimmed == CUSTOM_WINDOW_RULES_BEGIN_MARKER || trimmed == CUSTOM_WINDOW_RULES_END_MARKER {
            continue;
        }
        if let Some(json_str) = trimmed.strip_prefix(WINDOW_RULE_META_PREFIX) {
            if let Ok(parsed) = serde_json::from_str::<CustomWindowRule>(json_str.trim())
                && let Ok(clean) = validate_custom_window_rule(&parsed)
            {
                rules.push(clean);
                skip_next_rule_block = true;
                in_raw_block = false;
                brace_depth = 0;
                raw_buf.clear();
                continue;
            }
            skip_next_rule_block = false;
        }
        if skip_next_rule_block {
            let uncommented = trimmed.strip_prefix("//").map_or(trimmed, str::trim);
            if uncommented.starts_with("window-rule") && uncommented.contains('{') {
                brace_depth = count_kdl_braces_outside_quotes(uncommented);
                if brace_depth <= 0 { brace_depth = 0; skip_next_rule_block = false; }
                continue;
            }
            if brace_depth > 0 {
                brace_depth += count_kdl_braces_outside_quotes(uncommented);
                if brace_depth <= 0 { brace_depth = 0; skip_next_rule_block = false; }
                continue;
            }
            if !trimmed.is_empty() && !trimmed.starts_with("//") { skip_next_rule_block = false; } else { continue; }
        }
        if trimmed.starts_with("//") { continue; }
        let Ok(delta) = state.scan_slice(segment.as_bytes()) else { return Vec::new(); };
        if !in_raw_block && trimmed.starts_with("window-rule") && trimmed.contains('{') {
            in_raw_block = true;
            raw_buf.clear();
            raw_buf.push_str(raw_line);
            raw_buf.push('\n');
            brace_depth = delta;
        } else if in_raw_block {
            raw_buf.push_str(raw_line);
            raw_buf.push('\n');
            brace_depth += delta;
        }
        if in_raw_block && brace_depth <= 0 && state.is_top_level() {
            if let Some(parsed) = parse_raw_window_rule_block(&raw_buf, fallback_idx) {
                rules.push(parsed);
                fallback_idx += 1;
            }
            in_raw_block = false;
            brace_depth = 0;
            raw_buf.clear();
        }
    }

    rules
}

fn count_kdl_braces_outside_quotes(line: &str) -> i32 {
    KdlScanState::default().scan_slice(line.as_bytes()).unwrap_or(0)
}

/// Upsert or remove the `// BEGIN NIRIDESK CUSTOM WINDOW RULES` .. `// END NIRIDESK CUSTOM WINDOW RULES`
/// managed block in a KDL buffer, strictly preserving every line outside those markers.
pub fn upsert_custom_window_rules_in_kdl(
    existing: &str,
    rules: &[CustomWindowRule],
) -> Result<String, SystemOpsError> {
    if existing.len() > MAX_CUSTOM_WINDOW_RULES_BYTES {
        return Err(SystemOpsError::Validation(format!(
            "custom window rules KDL buffer exceeds maximum size of {MAX_CUSTOM_WINDOW_RULES_BYTES} bytes"
        )));
    }
    let span = find_marker_line_span(existing)?;

    if rules.is_empty() {
        let Some((begin_idx, end_idx)) = span else {
            return Ok(existing.to_string());
        };
        let mut prefix = existing[..begin_idx].to_string();
        let mut suffix = existing[end_idx..].to_string();

        if prefix.ends_with("\n\n") && (suffix.is_empty() || suffix.starts_with('\n')) {
            prefix.pop();
        } else if (prefix.is_empty() || prefix.ends_with('\n')) && suffix.starts_with('\n') {
            suffix.remove(0);
        }

        let mut merged = String::with_capacity(prefix.len() + suffix.len());
        merged.push_str(&prefix);
        merged.push_str(&suffix);
        return Ok(merged);
    }

    let rendered = render_custom_window_rules_block(rules)?;

    if let Some((begin_idx, end_idx)) = span {
        let prefix = &existing[..begin_idx];
        let suffix = &existing[end_idx..];
        let mut out = String::with_capacity(prefix.len() + rendered.len() + suffix.len() + 2);
        out.push_str(prefix);
        out.push_str(&rendered);
        if !suffix.is_empty() && !rendered.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(suffix);
        return Ok(out);
    }

    let mut out = String::with_capacity(existing.len() + rendered.len() + 4);
    out.push_str(existing);
    if !out.trim().is_empty() {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        if !out.ends_with("\n\n") {
            out.push('\n');
        }
    } else if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&rendered);
    Ok(out)
}
