//! Constants, [`CustomWindowRule`] model, KDL escaping, recursive-descent regex syntax
//! validation, and rule bounds normalization for `niridesk_sys::window_rules`.
//!
//! - **What this file owns**: Managed marker constants, numeric bounds, [`CustomWindowRule`],
//!   [`escape_kdl_string`], [`validate_window_rule_regex`], and [`validate_custom_window_rule`].
//! - **Does NOT own**: KDL block rendering/parsing (`kdl_codec.rs`) or disk/D-Bus I/O
//!   (`persistence_and_notify.rs`).
//! - **Safety boundaries**: Pure validation; rejects control/newline chars, unbalanced groups or
//!   classes, dangling/stacked quantifiers, excessive nesting, and non-finite/out-of-range floats.

use serde::{Deserialize, Serialize};

use crate::system_ops::{SystemOpsError, default_true_val};

/// Beginning marker for Studio-managed custom window rules inside `conf/custom-window-rules.kdl`.
/// Uses KDL `//` comment syntax because `#` is rejected as an identifier token by `niri validate`.
pub const CUSTOM_WINDOW_RULES_BEGIN_MARKER: &str = "// BEGIN NIRIDESK CUSTOM WINDOW RULES";
/// Ending marker for Studio-managed custom window rules inside `conf/custom-window-rules.kdl`.
pub const CUSTOM_WINDOW_RULES_END_MARKER: &str = "// END NIRIDESK CUSTOM WINDOW RULES";

/// Relative path under `niri_dir` for isolated Studio-managed custom window rules.
pub const CUSTOM_WINDOW_RULES_REL_PATH: &str = "conf/custom-window-rules.kdl";

/// Minimum allowed window rule opacity (`0.20`).
pub const MIN_WINDOW_RULE_OPACITY: f32 = 0.2;
/// Maximum allowed window rule opacity (`1.00`).
pub const MAX_WINDOW_RULE_OPACITY: f32 = 1.0;
/// Minimum allowed default column width proportion (`0.20`).
pub const MIN_WINDOW_RULE_COLUMN_PROPORTION: f32 = 0.2;
/// Maximum allowed default column width proportion (`1.00`).
pub const MAX_WINDOW_RULE_COLUMN_PROPORTION: f32 = 1.0;

pub(super) const WINDOW_RULE_META_PREFIX: &str = "// @niridesk-window-rule ";
const MAX_REGEX_DEPTH: usize = 64;
const MAX_REGEX_LEN: usize = 512;

/// Clean, valid commented header written when `conf/custom-window-rules.kdl` is initialized.
pub const CUSTOM_WINDOW_RULES_FILE_HEADER: &str = "\
// NiriDesk · Studio-Managed Custom Window Rules\n\
// Responsibility: Exclusively stores per-application window rules created, validated (`niri validate`),\n\
//   and persisted by NiriDesk Studio (`crates/niridesk-sys/src/window_rules/`).\n\
// Does NOT touch: Native desktop/privacy rules (`conf/windows.kdl`), universal game rules\n\
//   (`conf/window-rules-games.kdl`), GPU render guard (`conf/render-guard.kdl`), or user overrides (`conf/local.kdl`).\n\
// Fault-isolation boundary: Safe to delete, clear, or reset independently without affecting\n\
//   built-in window rules, GPU render-guard rules, or core compositor stability.\n";

/// Structured per-application Niri window rule persisted in `niri/conf/custom-window-rules.kdl`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomWindowRule {
    pub id: String,
    pub name: String,
    pub app_id_regex: String,
    #[serde(default)]
    pub title_regex: Option<String>,
    #[serde(default)]
    pub open_floating: bool,
    #[serde(default)]
    pub open_maximized: bool,
    #[serde(default)]
    pub open_fullscreen: bool,
    #[serde(default)]
    pub opacity: Option<f32>,
    #[serde(default)]
    pub block_out_from_screencast: bool,
    #[serde(default)]
    pub default_column_width_proportion: Option<f32>,
    #[serde(default)]
    pub open_on_workspace: Option<String>,
    #[serde(default = "default_true_val")]
    pub enabled: bool,
}

/// Canonical 17 Unicode Bidi override/isolate and zero-width format chars.
pub(crate) use crate::text_sanitize::is_bidi_or_invisible_format as is_bidi_format_char;

/// Escape an arbitrary string for safe placement inside a double-quoted KDL literal `"..."`.
/// Strips NUL, remaining ASCII control chars, and canonical 17-char Unicode Bidi format controls.
pub fn escape_kdl_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control()
                || matches!(c, '\u{2028}' | '\u{2029}')
                || is_bidi_format_char(c) => {}
            _ => out.push(ch),
        }
    }
    out
}

pub(super) fn validate_no_control_chars(label: &str, value: &str) -> Result<(), SystemOpsError> {
    if value
        .chars()
        // KDL also ends a line comment at Unicode line/paragraph separators.
        // An embedded separator in JSON metadata must never expose a node.
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') || is_bidi_format_char(c))
    {
        return Err(SystemOpsError::Validation(format!(
            "{label} must not contain control, Bidi, or newline characters"
        )));
    }
    Ok(())
}

/// Validate a Niri window-rule regex pattern (`app-id` or `title`) against structural syntax errors
/// (unbalanced `()` / `[]`, dangling quantifiers `*`/`+`/`?`/`{m,n}`, invalid `(?...)`, trailing `\`,
/// excessive nesting, and control/newline characters) without spawning external processes.
pub fn validate_window_rule_regex(pattern: &str) -> Result<(), SystemOpsError> {
    if pattern.is_empty() {
        return Err(SystemOpsError::Validation(
            "window rule regex pattern must not be empty".into(),
        ));
    }
    if pattern.len() > MAX_REGEX_LEN {
        return Err(SystemOpsError::Validation(format!(
            "window rule regex exceeds maximum length ({MAX_REGEX_LEN} bytes)"
        )));
    }
    validate_no_control_chars("window rule regex", pattern)?;

    let chars: Vec<char> = pattern.chars().collect();
    let mut pos = 0_usize;
    validate_regex_alt(&chars, &mut pos, false, 0)?;
    if pos != chars.len() {
        return Err(SystemOpsError::Validation(
            "unexpected unmatched ')' in window rule regex".into(),
        ));
    }
    Ok(())
}

fn validate_regex_alt(
    chars: &[char],
    pos: &mut usize,
    in_group: bool,
    depth: usize,
) -> Result<(), SystemOpsError> {
    if depth > MAX_REGEX_DEPTH {
        return Err(SystemOpsError::Validation(
            "window rule regex nesting depth exceeded".into(),
        ));
    }
    validate_regex_seq(chars, pos, in_group, depth)?;
    while *pos < chars.len() && chars[*pos] == '|' {
        *pos += 1;
        validate_regex_seq(chars, pos, in_group, depth)?;
    }
    Ok(())
}

fn validate_regex_seq(
    chars: &[char],
    pos: &mut usize,
    in_group: bool,
    depth: usize,
) -> Result<(), SystemOpsError> {
    while *pos < chars.len() {
        let ch = chars[*pos];
        if ch == '|' || (in_group && ch == ')') {
            break;
        }
        if ch == ')' {
            return Err(SystemOpsError::Validation(
                "unmatched ')' in window rule regex".into(),
            ));
        }

        // Inline flag block `(?i)` / `(?i-m)` or scoped `(?ims:...)`
        if ch == '(' && *pos + 1 < chars.len() && chars[*pos + 1] == '?' {
            *pos += 2;
            let mut saw_flag = false;
            let mut saw_minus = false;
            while *pos < chars.len() {
                let f = chars[*pos];
                if matches!(f, 'i' | 'm' | 's' | 'U' | 'x' | 'u') {
                    saw_flag = true;
                    *pos += 1;
                } else if f == '-' && !saw_minus {
                    saw_minus = true;
                    *pos += 1;
                } else {
                    break;
                }
            }
            if *pos < chars.len() && chars[*pos] == ')' {
                if !saw_flag {
                    return Err(SystemOpsError::Validation(
                        "empty '(?)' group in window rule regex".into(),
                    ));
                }
                *pos += 1;
                continue;
            }
            if *pos < chars.len() && chars[*pos] == ':' {
                *pos += 1;
                validate_regex_alt(chars, pos, true, depth + 1)?;
                if *pos >= chars.len() || chars[*pos] != ')' {
                    return Err(SystemOpsError::Validation(
                        "unclosed '(?:' group in window rule regex".into(),
                    ));
                }
                *pos += 1;
                validate_optional_quantifier(chars, pos)?;
                continue;
            }
            return Err(SystemOpsError::Validation(
                "unsupported or malformed '(?' extension in window rule regex".into(),
            ));
        }

        validate_regex_atom(chars, pos, depth)?;
        validate_optional_quantifier(chars, pos)?;
    }
    Ok(())
}

fn validate_regex_atom(
    chars: &[char],
    pos: &mut usize,
    depth: usize,
) -> Result<(), SystemOpsError> {
    let ch = chars[*pos];
    *pos += 1;
    match ch {
        '*' | '+' | '?' => Err(SystemOpsError::Validation(format!(
            "dangling quantifier '{ch}' in window rule regex"
        ))),
        '{' => Err(SystemOpsError::Validation(
            "dangling '{' repetition in window rule regex".into(),
        )),
        '(' => {
            if depth >= MAX_REGEX_DEPTH {
                return Err(SystemOpsError::Validation(
                    "window rule regex nesting depth exceeded".into(),
                ));
            }
            validate_regex_alt(chars, pos, true, depth + 1)?;
            if *pos >= chars.len() || chars[*pos] != ')' {
                return Err(SystemOpsError::Validation(
                    "unclosed '(' group in window rule regex".into(),
                ));
            }
            *pos += 1;
            Ok(())
        }
        '[' => {
            if *pos < chars.len() && chars[*pos] == '^' {
                *pos += 1;
            }
            let mut first = true;
            while *pos < chars.len() {
                let c = chars[*pos];
                if c == ']' && !first {
                    *pos += 1;
                    return Ok(());
                }
                first = false;
                *pos += 1;
                if c == '\\' {
                    if *pos >= chars.len() {
                        return Err(SystemOpsError::Validation(
                            "trailing '\\' inside character class".into(),
                        ));
                    }
                    *pos += 1;
                }
            }
            Err(SystemOpsError::Validation(
                "unclosed '[' character class in window rule regex".into(),
            ))
        }
        '\\' => {
            if *pos >= chars.len() {
                return Err(SystemOpsError::Validation(
                    "trailing '\\' escape in window rule regex".into(),
                ));
            }
            *pos += 1;
            Ok(())
        }
        _ => Ok(()),
    }
}

fn validate_optional_quantifier(chars: &[char], pos: &mut usize) -> Result<(), SystemOpsError> {
    if *pos >= chars.len() {
        return Ok(());
    }
    match chars[*pos] {
        '*' | '+' | '?' => {
            *pos += 1;
            // Optional lazy `?` modifier (e.g. `.*?`)
            if *pos < chars.len() && chars[*pos] == '?' {
                *pos += 1;
            }
            // Reject stacked quantifiers like `a+*`
            if *pos < chars.len() && matches!(chars[*pos], '*' | '+' | '?' | '{') {
                return Err(SystemOpsError::Validation(
                    "stacked quantifier in window rule regex".into(),
                ));
            }
        }
        '{' => {
            let start = *pos + 1;
            let mut scan = start;
            let mut first_digits = String::new();
            while scan < chars.len() && chars[scan].is_ascii_digit() {
                first_digits.push(chars[scan]);
                scan += 1;
            }
            if first_digits.is_empty() || scan >= chars.len() {
                return Err(SystemOpsError::Validation(
                    "malformed '{...}' repetition in window rule regex".into(),
                ));
            }
            let min_val: u32 = first_digits.parse().map_err(|_| {
                SystemOpsError::Validation("repetition count overflow in window rule regex".into())
            })?;
            if chars[scan] == '}' {
                *pos = scan + 1;
            } else if chars[scan] == ',' {
                scan += 1;
                let mut max_digits = String::new();
                while scan < chars.len() && chars[scan].is_ascii_digit() {
                    max_digits.push(chars[scan]);
                    scan += 1;
                }
                if scan >= chars.len() || chars[scan] != '}' {
                    return Err(SystemOpsError::Validation(
                        "unclosed '{m,n}' repetition in window rule regex".into(),
                    ));
                }
                if !max_digits.is_empty() {
                    let max_val: u32 = max_digits.parse().map_err(|_| {
                        SystemOpsError::Validation(
                            "repetition upper bound overflow in window rule regex".into(),
                        )
                    })?;
                    if max_val < min_val {
                        return Err(SystemOpsError::Validation(
                            "repetition upper bound is less than lower bound".into(),
                        ));
                    }
                }
                *pos = scan + 1;
            } else {
                return Err(SystemOpsError::Validation(
                    "malformed '{...}' repetition in window rule regex".into(),
                ));
            }
            if *pos < chars.len() && chars[*pos] == '?' {
                *pos += 1;
            }
            if *pos < chars.len() && matches!(chars[*pos], '*' | '+' | '?' | '{') {
                return Err(SystemOpsError::Validation(
                    "stacked quantifier in window rule regex".into(),
                ));
            }
        }
        _ => {}
    }
    Ok(())
}

/// Validate a [`CustomWindowRule`] (ID, name, regex syntax, opacity/width bounds, workspace name)
/// and return a trimmed, normalized copy ready for KDL serialization.
pub fn validate_custom_window_rule(
    rule: &CustomWindowRule,
) -> Result<CustomWindowRule, SystemOpsError> {
    let id = rule.id.trim();
    if id.is_empty() || id.len() > 64 {
        return Err(SystemOpsError::Validation(
            "window rule id must be between 1 and 64 characters".into(),
        ));
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err(SystemOpsError::Validation(format!(
            "window rule id '{id}' may only contain ASCII letters, digits, '-' or '_'"
        )));
    }

    let name = rule.name.trim();
    if name.len() > 128 {
        return Err(SystemOpsError::Validation(
            "window rule name must not exceed 128 characters".into(),
        ));
    }
    validate_no_control_chars("window rule name", name)?;

    let app_id_regex = rule.app_id_regex.trim();
    validate_window_rule_regex(app_id_regex)?;

    let title_regex = match rule.title_regex.as_deref().map(str::trim) {
        Some("") | None => None,
        Some(pat) => {
            validate_window_rule_regex(pat)?;
            Some(pat.to_string())
        }
    };

    if let Some(opacity) = rule.opacity
        && (!opacity.is_finite()
            || !(MIN_WINDOW_RULE_OPACITY..=MAX_WINDOW_RULE_OPACITY).contains(&opacity))
    {
        return Err(SystemOpsError::Validation(format!(
            "window rule opacity must be between {MIN_WINDOW_RULE_OPACITY:.1} and {MAX_WINDOW_RULE_OPACITY:.1}"
        )));
    }

    if let Some(prop) = rule.default_column_width_proportion
        && (!prop.is_finite()
            || !(MIN_WINDOW_RULE_COLUMN_PROPORTION..=MAX_WINDOW_RULE_COLUMN_PROPORTION)
                .contains(&prop))
    {
        return Err(SystemOpsError::Validation(format!(
            "default column width proportion must be between {MIN_WINDOW_RULE_COLUMN_PROPORTION:.1} and {MAX_WINDOW_RULE_COLUMN_PROPORTION:.1}"
        )));
    }

    let open_on_workspace = match rule.open_on_workspace.as_deref().map(str::trim) {
        Some("") | None => None,
        Some(ws) => {
            if ws.len() > 64 {
                return Err(SystemOpsError::Validation(
                    "workspace name must not exceed 64 characters".into(),
                ));
            }
            validate_no_control_chars("workspace name", ws)?;
            Some(ws.to_string())
        }
    };

    Ok(CustomWindowRule {
        id: id.to_string(),
        name: name.to_string(),
        app_id_regex: app_id_regex.to_string(),
        title_regex,
        open_floating: rule.open_floating,
        open_maximized: rule.open_maximized,
        open_fullscreen: rule.open_fullscreen,
        opacity: rule.opacity,
        block_out_from_screencast: rule.block_out_from_screencast,
        default_column_width_proportion: rule.default_column_width_proportion,
        open_on_workspace,
        enabled: rule.enabled,
    })
}
