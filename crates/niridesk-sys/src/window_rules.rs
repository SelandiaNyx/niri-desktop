//! Isolated visual Niri window-rules engine (`conf/custom-window-rules.kdl`), SQLite notification
//! history reader, and live desktop test-notification dispatcher (`D-Bus` + `notify-send` fallback).
//!
//! - **Managed paths & APIs**:
//!   - `niri_dir/conf/custom-window-rules.kdl` inside a deterministic KDL comment marker span
//!     (`// BEGIN NIRIDESK CUSTOM WINDOW RULES` .. `// END NIRIDESK CUSTOM WINDOW RULES`), using
//!     standard KDL `//` line comments so `niri validate -c` accepts markers without syntax errors.
//!   - `StateStore` (`notifications` table in `$XDG_STATE_HOME/niridesk/shell.db`) for bounded
//!     notification history inspection.
//!   - Session D-Bus `org.freedesktop.Notifications.Notify` (`zbus`) with graceful `notify-send`
//!     subprocess fallback for verifying notification rules live.
//! - **Explicitly does NOT touch**: Native desktop rules (`conf/windows.kdl`), game rules
//!   (`conf/window-rules-games.kdl`), GPU render guard (`conf/render-guard.kdl`), custom keybinds
//!   (`conf/custom-binds.kdl`), user overrides (`conf/local.kdl`), or `/etc` configs.
//! - **Fault-isolation & safety boundaries**:
//!   - Regex syntax, numeric bounds (`0.2..=1.0`), control-character guards, and KDL string escaping
//!     prevent KDL injection before rendering.
//!   - Any user comments or hand-authored rules outside the managed markers are preserved verbatim.
//!   - Writes stage the full Niri KDL tree in a `0o700` temp directory and run `niri validate -c`
//!     before atomically replacing `conf/custom-window-rules.kdl`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;
use zbus::Variant as ZbusValue;

use crate::db::{NotificationRow, StateStore, StoreError, default_state_db_path};
use crate::niri::validate_niri_config;
use crate::system_ops::{
    SystemOpsError, TempStageDir, atomic_write_file, command_in_path, copy_kdl_tree,
    create_unique_stage_dir, default_true_val,
};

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

const WINDOW_RULE_META_PREFIX: &str = "// @niridesk-window-rule ";
const MAX_REGEX_DEPTH: usize = 64;
const MAX_REGEX_LEN: usize = 512;
const NIRI_VALIDATE_TIMEOUT: Duration = Duration::from_secs(5);
const DBUS_NOTIFY_TIMEOUT: Duration = Duration::from_secs(2);
const NOTIFY_SEND_TIMEOUT: Duration = Duration::from_secs(3);

/// Clean, valid commented header written when `conf/custom-window-rules.kdl` is initialized.
pub const CUSTOM_WINDOW_RULES_FILE_HEADER: &str = "\
// NiriDesk · Studio-Managed Custom Window Rules\n\
// Responsibility: Exclusively stores per-application window rules created, validated (`niri validate`),\n\
//   and persisted by NiriDesk Studio (`crates/niridesk-sys/src/window_rules.rs`).\n\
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

/// Transport used to dispatch a live test notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestNotificationDeliveryMethod {
    Dbus,
    NotifySendFallback,
}

/// Outcome returned by [`send_test_desktop_notification`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestNotificationOutcome {
    pub method: TestNotificationDeliveryMethod,
    pub assigned_id: Option<u32>,
}

/// Escape an arbitrary string for safe placement inside a double-quoted KDL literal `"..."`.
pub fn escape_kdl_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
    out
}

fn validate_no_control_chars(label: &str, value: &str) -> Result<(), SystemOpsError> {
    if value.chars().any(char::is_control) {
        return Err(SystemOpsError::Validation(format!(
            "{label} must not contain control or newline characters"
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

fn render_single_rule_kdl(rule: &CustomWindowRule) -> Vec<String> {
    let mut lines = Vec::with_capacity(10);
    lines.push("window-rule {".to_string());

    let mut match_line = format!("    match app-id=\"{}\"", escape_kdl_string(&rule.app_id_regex));
    if let Some(ref title) = rule.title_regex {
        match_line.push_str(&format!(" title=\"{}\"", escape_kdl_string(title)));
    }
    lines.push(match_line);

    if rule.open_floating {
        lines.push("    open-floating true".to_string());
    }
    if rule.open_maximized {
        lines.push("    open-maximized true".to_string());
    }
    if rule.open_fullscreen {
        lines.push("    open-fullscreen true".to_string());
    }
    if let Some(opacity) = rule.opacity {
        lines.push(format!("    opacity {opacity:.2}"));
    }
    if rule.block_out_from_screencast {
        lines.push("    block-out-from \"screen-capture\"".to_string());
    }
    if let Some(prop) = rule.default_column_width_proportion {
        lines.push(format!("    default-column-width {{ proportion {prop:.2}; }}"));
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
    let mut begin_byte: Option<usize> = None;
    let mut end_byte: Option<usize> = None;
    let mut offset = 0_usize;

    for segment in raw.split_inclusive('\n') {
        let line_no_nl = segment.trim_end_matches(&['\r', '\n'][..]).trim();
        if line_no_nl == CUSTOM_WINDOW_RULES_BEGIN_MARKER {
            if begin_byte.is_some() {
                return Err(SystemOpsError::Validation(
                    "duplicate BEGIN NIRIDESK CUSTOM WINDOW RULES marker in custom window rules KDL"
                        .into(),
                ));
            }
            begin_byte = Some(offset);
        } else if line_no_nl == CUSTOM_WINDOW_RULES_END_MARKER {
            if begin_byte.is_none() || end_byte.is_some() {
                return Err(SystemOpsError::Validation(
                    "unmatched END NIRIDESK CUSTOM WINDOW RULES marker in custom window rules KDL"
                        .into(),
                ));
            }
            end_byte = Some(offset + segment.len());
        }
        offset += segment.len();
    }

    match (begin_byte, end_byte) {
        (None, None) => Ok(None),
        (Some(b), Some(e)) => Ok(Some((b, e))),
        (Some(_), None) => Err(SystemOpsError::Validation(
            "unclosed BEGIN NIRIDESK CUSTOM WINDOW RULES marker in custom window rules KDL".into(),
        )),
        (None, Some(_)) => Err(SystemOpsError::Validation(
            "unmatched END NIRIDESK CUSTOM WINDOW RULES marker in custom window rules KDL".into(),
        )),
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
    let Ok(Some((begin_idx, end_idx))) = find_marker_line_span(raw) else {
        return Vec::new();
    };
    let section = &raw[begin_idx..end_idx];

    let mut rules = Vec::new();
    let mut skip_next_rule_block = false;
    let mut in_raw_block = false;
    let mut brace_depth = 0_i32;
    let mut raw_buf = String::new();
    let mut fallback_idx = 1_usize;

    for raw_line in section.lines() {
        let trimmed = raw_line.trim();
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
                if brace_depth <= 0 {
                    brace_depth = 0;
                    skip_next_rule_block = false;
                }
                continue;
            }
            if brace_depth > 0 {
                brace_depth += count_kdl_braces_outside_quotes(uncommented);
                if brace_depth <= 0 {
                    brace_depth = 0;
                    skip_next_rule_block = false;
                }
                continue;
            }
            if !trimmed.is_empty() && !trimmed.starts_with("//") {
                skip_next_rule_block = false;
            } else {
                continue;
            }
        }

        if !in_raw_block {
            if trimmed.starts_with("window-rule") && trimmed.contains('{') {
                in_raw_block = true;
                raw_buf.clear();
                raw_buf.push_str(raw_line);
                raw_buf.push('\n');
                brace_depth = count_kdl_braces_outside_quotes(trimmed);
                if brace_depth <= 0 {
                    if let Some(parsed) = parse_raw_window_rule_block(&raw_buf, fallback_idx) {
                        rules.push(parsed);
                        fallback_idx += 1;
                    }
                    in_raw_block = false;
                    brace_depth = 0;
                    raw_buf.clear();
                }
            }
        } else {
            raw_buf.push_str(raw_line);
            raw_buf.push('\n');
            brace_depth += count_kdl_braces_outside_quotes(trimmed);
            if brace_depth <= 0 {
                if let Some(parsed) = parse_raw_window_rule_block(&raw_buf, fallback_idx) {
                    rules.push(parsed);
                    fallback_idx += 1;
                }
                in_raw_block = false;
                brace_depth = 0;
                raw_buf.clear();
            }
        }
    }

    rules
}

fn count_kdl_braces_outside_quotes(line: &str) -> i32 {
    let mut delta = 0_i32;
    let mut in_quote = false;
    let mut escaped = false;
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if in_quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_quote = false;
            }
            i += 1;
            continue;
        }
        if ch == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            break;
        }
        match ch {
            '"' => in_quote = true,
            '{' => delta += 1,
            '}' => delta -= 1,
            _ => {}
        }
        i += 1;
    }
    delta
}

/// Upsert or remove the `// BEGIN NIRIDESK CUSTOM WINDOW RULES` .. `// END NIRIDESK CUSTOM WINDOW RULES`
/// managed block in a KDL buffer, strictly preserving every line outside those markers.
pub fn upsert_custom_window_rules_in_kdl(
    existing: &str,
    rules: &[CustomWindowRule],
) -> Result<String, SystemOpsError> {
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

/// Load Studio-managed custom window rules from `niri_dir/conf/custom-window-rules.kdl`.
pub fn load_custom_window_rules(niri_dir: &Path) -> Vec<CustomWindowRule> {
    let target = niri_dir.join(CUSTOM_WINDOW_RULES_REL_PATH);
    let Ok(raw) = fs::read_to_string(target) else {
        return Vec::new();
    };
    parse_custom_window_rules_from_kdl(&raw)
}

fn read_existing_file_and_mode(path: &Path) -> Result<(bool, String, u32), SystemOpsError> {
    match fs::read_to_string(path) {
        Ok(content) => {
            let mode = fs::metadata(path)
                .map(|m| m.permissions().mode() & 0o777)
                .unwrap_or(0o644);
            Ok((true, content, mode))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Ok((false, String::new(), 0o644))
        }
        Err(err) => Err(SystemOpsError::Io(err)),
    }
}

struct ValidatedWindowRulesPlan {
    write_payload: Option<(String, u32)>,
    stage_guard: Option<TempStageDir>,
    check_target: PathBuf,
}

/// Validate `rules`, stage the complete Niri KDL configuration tree in a `0o700` temporary
/// directory, run `niri validate -c` on `config.kdl` when `niri` is available in `PATH`, and
/// atomically commit `niri_dir/conf/custom-window-rules.kdl` ONLY when validation succeeds.
pub async fn save_custom_window_rules_validated(
    niri_dir: &Path,
    rules: &[CustomWindowRule],
) -> Result<(), SystemOpsError> {
    let niri_dir_owned = niri_dir.to_path_buf();
    let rules_owned = rules.to_vec();
    let target_file = niri_dir_owned.join(CUSTOM_WINDOW_RULES_REL_PATH);

    let plan = tokio::task::spawn_blocking(
        move || -> Result<ValidatedWindowRulesPlan, SystemOpsError> {
            let (existed, existing_raw, mode) = read_existing_file_and_mode(&target_file)?;

            let base_raw = if existing_raw.trim().is_empty() {
                CUSTOM_WINDOW_RULES_FILE_HEADER.to_string()
            } else {
                existing_raw.clone()
            };
            let mut next_raw = upsert_custom_window_rules_in_kdl(&base_raw, &rules_owned)?;
            if next_raw.trim().is_empty() {
                next_raw = CUSTOM_WINDOW_RULES_FILE_HEADER.to_string();
            }

            if (!existed && rules_owned.is_empty()) || (existed && next_raw == existing_raw) {
                return Ok(ValidatedWindowRulesPlan {
                    write_payload: None,
                    stage_guard: None,
                    check_target: target_file,
                });
            }

            let stage = create_unique_stage_dir("niridesk-window-rules-stage")?;
            let stage_root = stage.0.clone();
            copy_kdl_tree(&niri_dir_owned, &stage_root)?;

            let staged_target = stage_root.join(CUSTOM_WINDOW_RULES_REL_PATH);
            if let Some(parent) = staged_target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&staged_target, next_raw.as_bytes())?;

            let staged_root_cfg = stage_root.join("config.kdl");
            let check_target = if staged_root_cfg.is_file() {
                staged_root_cfg
            } else {
                staged_target
            };

            Ok(ValidatedWindowRulesPlan {
                write_payload: Some((next_raw, mode)),
                stage_guard: Some(stage),
                check_target,
            })
        },
    )
    .await
    .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

    let Some((final_content, mode)) = plan.write_payload else {
        return Ok(());
    };

    if command_in_path("niri") {
        let validation_res = tokio::time::timeout(
            NIRI_VALIDATE_TIMEOUT,
            validate_niri_config(&plan.check_target),
        )
        .await
        .map_err(|_| {
            SystemOpsError::CommandFailed("timed out running niri validate".into())
        })?;
        drop(plan.stage_guard);
        validation_res?;
    } else {
        drop(plan.stage_guard);
    }

    let final_target = niri_dir.join(CUSTOM_WINDOW_RULES_REL_PATH);
    tokio::task::spawn_blocking(move || -> Result<(), SystemOpsError> {
        atomic_write_file(&final_target, final_content.as_bytes(), mode)?;
        Ok(())
    })
    .await
    .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

    Ok(())
}

// ============================================================================
// Notification History & Live Test Desktop Notification Helpers
// ============================================================================

/// Read up to `limit` most recent desktop notifications from `db_path` (`notifications` table).
/// Returns an empty list cleanly if the database does not exist yet.
pub fn load_recent_notification_history_from(
    db_path: &Path,
    limit: usize,
) -> Result<Vec<NotificationRow>, StoreError> {
    if !db_path.is_file() {
        return Ok(Vec::new());
    }
    let store = StateStore::open_wal(db_path)?;
    store.list_notifications(limit.max(1), false)
}

/// Read up to `limit` most recent desktop notifications from the default `shell.db` archive.
pub fn load_recent_notification_history(limit: usize) -> Vec<NotificationRow> {
    load_recent_notification_history_from(&default_state_db_path(), limit).unwrap_or_default()
}

/// Clear all stored notification rows from `db_path`.
pub fn clear_notification_history_from(db_path: &Path) -> Result<usize, StoreError> {
    if !db_path.is_file() {
        return Ok(0);
    }
    let store = StateStore::open_wal(db_path)?;
    store.clear_notifications()
}

/// Build validated `notify-send` CLI arguments (zero shell interpolation) for fallback delivery.
pub fn build_notify_send_args(
    app_name: &str,
    summary: &str,
    body: &str,
    urgency: u8,
) -> Result<Vec<String>, SystemOpsError> {
    let clean_app = app_name.trim();
    let clean_summary = summary.trim();
    let clean_body = body.trim();
    if clean_app.is_empty() || clean_summary.is_empty() {
        return Err(SystemOpsError::Validation(
            "test notification app name and summary must not be empty".into(),
        ));
    }
    validate_no_control_chars("notification app name", clean_app)?;
    validate_no_control_chars("notification summary", clean_summary)?;
    if clean_body.contains('\0') {
        return Err(SystemOpsError::Validation(
            "notification body must not contain NUL bytes".into(),
        ));
    }

    let urgency_str = match urgency.min(2) {
        0 => "low",
        2 => "critical",
        _ => "normal",
    };

    let mut args = vec![
        "-a".to_string(),
        clean_app.to_string(),
        "-u".to_string(),
        urgency_str.to_string(),
        "-i".to_string(),
        "dialog-information-symbolic".to_string(),
        clean_summary.to_string(),
    ];
    if !clean_body.is_empty() {
        args.push(clean_body.to_string());
    }
    Ok(args)
}

/// Send a live test desktop notification via session D-Bus `org.freedesktop.Notifications.Notify`
/// to verify notification rules end-to-end, falling back gracefully to `notify-send` if needed.
pub async fn send_test_desktop_notification(
    app_name: &str,
    summary: &str,
    body: &str,
    urgency: u8,
) -> Result<TestNotificationOutcome, SystemOpsError> {
    let clean_args = build_notify_send_args(app_name, summary, body, urgency)?;
    let clean_app = app_name.trim().to_string();
    let clean_summary = summary.trim().to_string();
    let clean_body = body.trim().to_string();
    let clamped_urgency = urgency.min(2);

    // 1. Primary pure-Rust D-Bus `org.freedesktop.Notifications.Notify`
    let dbus_attempt = tokio::time::timeout(DBUS_NOTIFY_TIMEOUT, async {
        let conn = zbus::Connection::session().await?;
        let mut hints: HashMap<&str, ZbusValue<'_>> = HashMap::new();
        hints.insert("urgency", ZbusValue::U8(clamped_urgency));
        let actions: Vec<&str> = Vec::new();
        let reply = conn
            .call_method(
                Some("org.freedesktop.Notifications"),
                "/org/freedesktop/Notifications",
                Some("org.freedesktop.Notifications"),
                "Notify",
                &(
                    clean_app.as_str(),
                    0_u32,
                    "dialog-information-symbolic",
                    clean_summary.as_str(),
                    clean_body.as_str(),
                    actions,
                    hints,
                    5000_i32,
                ),
            )
            .await?;
        let assigned_id = reply.body().deserialize::<u32>().ok();
        Ok::<Option<u32>, zbus::Error>(assigned_id)
    })
    .await;

    if let Ok(Ok(assigned_id)) = dbus_attempt {
        return Ok(TestNotificationOutcome {
            method: TestNotificationDeliveryMethod::Dbus,
            assigned_id,
        });
    }

    // 2. Graceful `notify-send` fallback when available in PATH
    if command_in_path("notify-send") {
        let mut cmd = Command::new("notify-send");
        cmd.args(&clean_args).stdin(Stdio::null());
        let out = tokio::time::timeout(NOTIFY_SEND_TIMEOUT, cmd.output())
            .await
            .map_err(|_| SystemOpsError::CommandFailed("timed out running notify-send".into()))??;
        if out.status.success() {
            return Ok(TestNotificationOutcome {
                method: TestNotificationDeliveryMethod::NotifySendFallback,
                assigned_id: None,
            });
        }
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(SystemOpsError::CommandFailed(if stderr.is_empty() {
            "notify-send exited with error".into()
        } else {
            stderr
        }));
    }

    Err(SystemOpsError::CommandFailed(
        "D-Bus org.freedesktop.Notifications unavailable and notify-send not installed".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::NewNotification;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{ts}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn regex_validation_accepts_complex_niri_patterns_and_rejects_malformed() {
        for good in [
            r"^firefox$",
            r"(?i)^(discord|vesktop)$",
            r"^steam_app_\d{2,7}$",
            r"^(?i)(picture[- ]in[- ]picture|画中画)$",
            r"^com\.obsproject\.Studio$",
            r"[a-zA-Z0-9_-]+",
            r"(?i-s:foo.*?bar)",
            r"[]a]",
            r"[^]a]",
        ] {
            assert!(
                validate_window_rule_regex(good).is_ok(),
                "expected valid regex to pass: {good:?}"
            );
        }

        for bad in [
            "",
            "[unclosed",
            "(unclosed",
            "unmatched)",
            "*leading",
            "+leading",
            "?leading",
            "{2,3}",
            "a{5,2}",
            "a{unclosed",
            "a+*",
            "trailing\\",
            "has\nnewline",
            "has\0nul",
            "(?)",
        ] {
            assert!(
                validate_window_rule_regex(bad).is_err(),
                "expected malformed regex to fail: {bad:?}"
            );
        }
    }

    #[test]
    fn custom_window_rule_validation_rejects_bounds_and_injection() {
        let valid = CustomWindowRule {
            id: "obs-privacy".into(),
            name: "OBS Studio Privacy".into(),
            app_id_regex: r#"^com\.obsproject\.Studio$"#.into(),
            title_regex: Some(r#"Main "Window""#.into()),
            open_floating: true,
            open_maximized: false,
            open_fullscreen: false,
            opacity: Some(0.95),
            block_out_from_screencast: true,
            default_column_width_proportion: Some(0.67),
            open_on_workspace: Some("work".into()),
            enabled: true,
        };
        assert!(validate_custom_window_rule(&valid).is_ok());

        for bad_opacity in [0.19, 1.01, f32::NAN, f32::INFINITY] {
            let mut r = valid.clone();
            r.opacity = Some(bad_opacity);
            assert!(validate_custom_window_rule(&r).is_err());
        }
        for bad_width in [0.19, 1.01, f32::NEG_INFINITY] {
            let mut r = valid.clone();
            r.default_column_width_proportion = Some(bad_width);
            assert!(validate_custom_window_rule(&r).is_err());
        }
        for bad_id in ["", "bad id", "bad/id", "bad\"id"] {
            let mut r = valid.clone();
            r.id = bad_id.into();
            assert!(validate_custom_window_rule(&r).is_err());
        }
        let mut bad_ws = valid.clone();
        bad_ws.open_on_workspace = Some("work\nopen-fullscreen true".into());
        assert!(validate_custom_window_rule(&bad_ws).is_err());

        // KDL string escaping handles quotes, backslashes, and tabs safely
        assert_eq!(escape_kdl_string(r#"foo\bar "baz""#), r#"foo\\bar \"baz\""#);
    }

    #[test]
    fn custom_window_rules_kdl_round_trip_preserves_user_comments_and_disabled_rules() {
        let user_prefix = "\
// User comment outside managed block\n\
window-rule {\n\
    match app-id=\"^user-pinned$\"\n\
    open-maximized true\n\
}\n";

        let rules = vec![
            CustomWindowRule {
                id: "rule-1".into(),
                name: "Bitwarden Privacy".into(),
                app_id_regex: r#"^(?i)bitwarden$"#.into(),
                title_regex: Some("Vault \"Locked\"".into()),
                open_floating: true,
                open_maximized: false,
                open_fullscreen: false,
                opacity: Some(0.92),
                block_out_from_screencast: true,
                default_column_width_proportion: Some(0.5),
                open_on_workspace: Some("2".into()),
                enabled: true,
            },
            CustomWindowRule {
                id: "rule-2".into(),
                name: "Disabled Terminal Rule".into(),
                app_id_regex: "^Alacritty$".into(),
                title_regex: None,
                open_floating: false,
                open_maximized: true,
                open_fullscreen: false,
                opacity: Some(0.85),
                block_out_from_screencast: false,
                default_column_width_proportion: None,
                open_on_workspace: None,
                enabled: false,
            },
        ];

        let updated = upsert_custom_window_rules_in_kdl(user_prefix, &rules).unwrap();
        assert!(updated.contains("match app-id=\"^user-pinned$\""));
        assert!(updated.contains(CUSTOM_WINDOW_RULES_BEGIN_MARKER));
        assert!(updated.contains(CUSTOM_WINDOW_RULES_END_MARKER));
        assert!(updated.contains("block-out-from \"screen-capture\""));
        assert!(updated.contains("default-column-width { proportion 0.50; }"));
        assert!(updated.contains("// window-rule {"));

        let parsed = parse_custom_window_rules_from_kdl(&updated);
        assert_eq!(parsed, rules);

        // Clearing all managed rules strips ONLY the managed block and restores user content intact
        let cleared = upsert_custom_window_rules_in_kdl(&updated, &[]).unwrap();
        assert!(!cleared.contains(CUSTOM_WINDOW_RULES_BEGIN_MARKER));
        assert!(!cleared.contains(CUSTOM_WINDOW_RULES_END_MARKER));
        assert!(parse_custom_window_rules_from_kdl(&cleared).is_empty());
        assert_eq!(cleared, user_prefix);
    }

    #[tokio::test]
    async fn save_custom_window_rules_validated_writes_atomically_and_blocks_invalid_tree() {
        let dir = unique_temp_dir("niridesk-win-rules-io");
        let niri_dir = dir.join("niri");
        let conf_dir = niri_dir.join("conf");
        fs::create_dir_all(&conf_dir).unwrap();

        fs::write(
            niri_dir.join("config.kdl"),
            "include optional=true \"conf/custom-window-rules.kdl\"\n",
        )
        .unwrap();

        let rules = vec![CustomWindowRule {
            id: "zed-layout".into(),
            name: "Zed Wide Column".into(),
            app_id_regex: r#"^dev\.zed\.Zed$"#.into(),
            title_regex: None,
            open_floating: false,
            open_maximized: false,
            open_fullscreen: false,
            opacity: Some(0.95),
            block_out_from_screencast: false,
            default_column_width_proportion: Some(0.67),
            open_on_workspace: Some("code".into()),
            enabled: true,
        }];

        save_custom_window_rules_validated(&niri_dir, &rules)
            .await
            .expect("valid custom window rule passes staged niri validate");

        let loaded = load_custom_window_rules(&niri_dir);
        assert_eq!(loaded, rules);

        let raw_on_disk = fs::read_to_string(conf_dir.join("custom-window-rules.kdl")).unwrap();
        assert!(raw_on_disk.contains("NiriDesk · Studio-Managed Custom Window Rules"));
        assert!(raw_on_disk.contains("default-column-width { proportion 0.67; }"));

        // Clearing back to empty preserves clean header comments and passes niri validate
        save_custom_window_rules_validated(&niri_dir, &[])
            .await
            .expect("clearing custom window rules leaves valid commented KDL");
        assert!(load_custom_window_rules(&niri_dir).is_empty());
        let after_clear = fs::read_to_string(conf_dir.join("custom-window-rules.kdl")).unwrap();
        assert!(after_clear.contains("NiriDesk · Studio-Managed Custom Window Rules"));

        // Broken root config.kdl rejects save before mutating custom-window-rules.kdl
        fs::write(
            niri_dir.join("config.kdl"),
            "unknown-niri-directive-should-fail 123\ninclude optional=true \"conf/custom-window-rules.kdl\"\n",
        )
        .unwrap();
        if command_in_path("niri") {
            let err = save_custom_window_rules_validated(&niri_dir, &rules).await;
            assert!(err.is_err(), "broken config tree must reject save");
            assert_eq!(
                fs::read_to_string(conf_dir.join("custom-window-rules.kdl")).unwrap(),
                after_clear
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn notification_history_sqlite_helpers_and_notify_send_args_work() {
        let dir = unique_temp_dir("niridesk-notif-hist");
        let db_path = dir.join("shell.db");

        // Missing DB returns empty vec gracefully
        assert!(load_recent_notification_history_from(&db_path, 20).unwrap().is_empty());

        let store = StateStore::open_wal(&db_path).unwrap();
        store
            .insert_notification(&NewNotification {
                external_id: Some(1),
                app_name: "Steam".into(),
                app_icon: "steam".into(),
                summary: "Friend online".into(),
                body: "NiriDesk is now playing".into(),
                category: "presence".into(),
                urgency: 1,
                actions: Vec::new(),
                timestamp_ms: 1_700_000_001_000,
                read: false,
            })
            .unwrap();
        store
            .insert_notification(&NewNotification {
                external_id: Some(2),
                app_name: "NiriDesk Studio".into(),
                app_icon: "dialog-information-symbolic".into(),
                summary: "Rule Test".into(),
                body: "Testing notification routing".into(),
                category: "".into(),
                urgency: 2,
                actions: Vec::new(),
                timestamp_ms: 1_700_000_002_000,
                read: true,
            })
            .unwrap();
        drop(store);

        let rows = load_recent_notification_history_from(&db_path, 10).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].app_name, "NiriDesk Studio");
        assert_eq!(rows[0].urgency, 2);
        assert_eq!(rows[1].app_name, "Steam");

        let cleared = clear_notification_history_from(&db_path).unwrap();
        assert_eq!(cleared, 2);
        assert!(load_recent_notification_history_from(&db_path, 10).unwrap().is_empty());

        let args = build_notify_send_args("Discord", "New Ping", "Hello from NiriDesk", 2).unwrap();
        assert_eq!(
            args,
            vec![
                "-a",
                "Discord",
                "-u",
                "critical",
                "-i",
                "dialog-information-symbolic",
                "New Ping",
                "Hello from NiriDesk",
            ]
        );
        assert!(build_notify_send_args("", "Summary", "Body", 1).is_err());
        assert!(build_notify_send_args("App", "", "Body", 1).is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
