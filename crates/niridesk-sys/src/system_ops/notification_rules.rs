//! SwayNC-compatible per-application notification rule engine (`NotificationRuleEngine`)
//! backed by a pure-Rust bounded-backtracking regex evaluator and SQLite/JSON persistence.
//!
//! - **Managed paths & APIs**: `StateStore` (`notification_rules` SQLite table), fallback
//!   `$XDG_STATE_HOME/niridesk/notification_rules.json`, and SwayNC `notification-visibility`
//!   JSON import (`from_swaync_json`).
//! - **Explicitly does NOT touch**: D-Bus notification daemon socket ownership, notification
//!   rendering/UI widgets, or unrelated desktop/system configuration files.
//! - **Fault-isolation & safety boundaries**: Regex compilation caps nesting depth (`MAX_REGEX_DEPTH = 64`),
//!   evaluation bounds steps (`MAX_REGEX_STEPS = 65_536`) to prevent ReDoS/stack overflow, and
//!   malformed rules are marked `valid = false` and safely skipped without breaking other rules or
//!   notification delivery.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::db::{StateStore, state_root_dir};

use super::{SystemOpsError, atomic_write_file, default_true_val};

const MAX_REGEX_STEPS: usize = 65_536;
const MAX_REGEX_DEPTH: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationRuleAction {
    /// Display toast popup and store in drawer normally.
    ShowNormal,
    /// Suppress popup toast and silently archive into the notification drawer (`state = "muted"`).
    MuteToDrawer,
    /// Drop completely without showing popup or archiving (`state = "ignored"`).
    IgnoreCompletely,
    /// Override notification urgency (`0` = Low, `1` = Normal, `2` = Critical).
    OverrideUrgency(u8),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationRule {
    pub id: String,
    pub name: String,
    #[serde(default = "default_true_val")]
    pub enabled: bool,
    #[serde(default)]
    pub app_name_regex: Option<String>,
    #[serde(default)]
    pub summary_regex: Option<String>,
    #[serde(default)]
    pub body_regex: Option<String>,
    #[serde(default)]
    pub category_regex: Option<String>,
    #[serde(default)]
    pub desktop_entry_regex: Option<String>,
    #[serde(default)]
    pub urgency_regex: Option<String>,
    pub action: NotificationRuleAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationEvalInput<'a> {
    pub app_name: &'a str,
    pub summary: &'a str,
    pub body: &'a str,
    pub category: &'a str,
    pub desktop_entry: &'a str,
    pub urgency: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationRuleDecision {
    pub show_popup: bool,
    pub archive_to_drawer: bool,
    pub effective_urgency: u8,
    pub matched_rule_id: Option<String>,
}

/// Pure-Rust bounded regex engine supporting SwayNC patterns (`(?i)`, `(?m)`, `(?s)`, `^`, `$`, `.`, `*`, `+`, `?`,
/// `[a-z0-9]`, `[^...]`, `(a|b)`, `(?:...)`, `\d`, `\w`, `\s`, escapes, and `NOTEMPTY` non-empty match).
#[derive(Debug, Clone, Copy)]
struct RegexFlags {
    ci: bool,
    multiline: bool,
    dotall: bool,
}

#[derive(Debug, Clone)]
struct CompiledPattern {
    node: RegexAst,
    flags: RegexFlags,
}

#[derive(Debug, Clone)]
enum RegexAst {
    Empty,
    AnchorStart,
    AnchorEnd,
    AnyChar,
    Literal(char),
    Shorthand(char),
    CharClass {
        negated: bool,
        ranges: Vec<(char, char)>,
        shorthands: Vec<char>,
    },
    ScopedFlags {
        ci: Option<bool>,
        multiline: Option<bool>,
        dotall: Option<bool>,
        inner: Box<RegexAst>,
    },
    Repeat {
        inner: Box<RegexAst>,
        min: usize,
        max: Option<usize>,
    },
    Seq(Vec<RegexAst>),
    Alt(Vec<RegexAst>),
}

impl CompiledPattern {
    fn compile(pattern: &str, multiline: bool) -> Result<Self, String> {
        let chars: Vec<char> = pattern.chars().collect();
        let mut pos = 0;
        let node = parse_regex_alt(&chars, &mut pos, false, 0)?;
        if pos != chars.len() {
            return Err("unexpected unmatched ')' in regex".into());
        }
        Ok(Self {
            node,
            flags: RegexFlags {
                ci: false,
                multiline,
                dotall: false,
            },
        })
    }

    /// SwayNC `NOTEMPTY` search: returns `true` iff there is a non-empty match (`end > start`) in `haystack`.
    fn is_match_notempty(&self, haystack: &str) -> bool {
        if haystack.is_empty() {
            return false;
        }
        let chars: Vec<char> = haystack.chars().collect();
        let mut total_steps = 0_usize;
        for start in 0..=chars.len() {
            if total_steps > MAX_REGEX_STEPS {
                break;
            }
            let ends = eval_regex_node(&self.node, &chars, start, self.flags, &mut total_steps);
            if ends.into_iter().any(|end| end > start) {
                return true;
            }
        }
        false
    }
}

fn parse_regex_alt(
    chars: &[char],
    pos: &mut usize,
    in_group: bool,
    depth: usize,
) -> Result<RegexAst, String> {
    if depth > MAX_REGEX_DEPTH {
        return Err("regex nesting depth exceeded".into());
    }
    let mut branches = vec![parse_regex_seq(chars, pos, in_group, depth)?];
    while *pos < chars.len() && chars[*pos] == '|' {
        *pos += 1;
        branches.push(parse_regex_seq(chars, pos, in_group, depth)?);
    }
    if branches.len() == 1
        && let Some(single) = branches.pop()
    {
        Ok(single)
    } else {
        Ok(RegexAst::Alt(branches))
    }
}

fn parse_regex_seq(
    chars: &[char],
    pos: &mut usize,
    in_group: bool,
    depth: usize,
) -> Result<RegexAst, String> {
    let mut items = Vec::new();
    while *pos < chars.len() {
        let ch = chars[*pos];
        if ch == '|' || (in_group && ch == ')') {
            break;
        }
        if ch == ')' {
            return Err("unmatched ')'".into());
        }
        // Handle inline flag modifiers like `(?i)`, `(?m)`, `(?s)` scoped to the remainder of THIS group/sequence.
        if ch == '(' && *pos + 2 < chars.len() && chars[*pos + 1] == '?' {
            let mut scan = *pos + 2;
            let mut set_ci = None;
            let mut set_ml = None;
            let mut set_dotall = None;
            let mut saw_flag = false;
            while scan < chars.len() && matches!(chars[scan], 'i' | 'm' | 's') {
                saw_flag = true;
                match chars[scan] {
                    'i' => set_ci = Some(true),
                    'm' => set_ml = Some(true),
                    's' => set_dotall = Some(true),
                    _ => {}
                }
                scan += 1;
            }
            if saw_flag && scan < chars.len() && chars[scan] == ')' {
                *pos = scan + 1;
                let rest = parse_regex_alt(chars, pos, in_group, depth)?;
                items.push(RegexAst::ScopedFlags {
                    ci: set_ci,
                    multiline: set_ml,
                    dotall: set_dotall,
                    inner: Box::new(rest),
                });
                break;
            }
        }
        let atom = parse_regex_atom(chars, pos, depth)?;
        let quantified = if *pos < chars.len() {
            match chars[*pos] {
                '*' => {
                    *pos += 1;
                    RegexAst::Repeat {
                        inner: Box::new(atom),
                        min: 0,
                        max: None,
                    }
                }
                '+' => {
                    *pos += 1;
                    RegexAst::Repeat {
                        inner: Box::new(atom),
                        min: 1,
                        max: None,
                    }
                }
                '?' => {
                    *pos += 1;
                    RegexAst::Repeat {
                        inner: Box::new(atom),
                        min: 0,
                        max: Some(1),
                    }
                }
                _ => atom,
            }
        } else {
            atom
        };
        if !matches!(quantified, RegexAst::Empty) {
            items.push(quantified);
        }
    }
    match items.len() {
        0 => Ok(RegexAst::Empty),
        1 => Ok(items.pop().unwrap_or(RegexAst::Empty)),
        _ => Ok(RegexAst::Seq(items)),
    }
}

fn parse_regex_atom(
    chars: &[char],
    pos: &mut usize,
    depth: usize,
) -> Result<RegexAst, String> {
    let ch = chars[*pos];
    *pos += 1;
    match ch {
        '^' => Ok(RegexAst::AnchorStart),
        '$' => Ok(RegexAst::AnchorEnd),
        '.' => Ok(RegexAst::AnyChar),
        '*' | '+' | '?' => Err("dangling quantifier".into()),
        '(' => {
            if depth >= MAX_REGEX_DEPTH {
                return Err("regex nesting depth exceeded".into());
            }
            if *pos < chars.len() && chars[*pos] == '?' {
                *pos += 1;
                let mut set_ci = None;
                let mut set_ml = None;
                let mut set_dotall = None;
                while *pos < chars.len() && matches!(chars[*pos], 'i' | 'm' | 's') {
                    match chars[*pos] {
                        'i' => set_ci = Some(true),
                        'm' => set_ml = Some(true),
                        's' => set_dotall = Some(true),
                        _ => {}
                    }
                    *pos += 1;
                }
                if *pos < chars.len() && chars[*pos] == ')' {
                    *pos += 1;
                    return Ok(RegexAst::Empty);
                }
                if *pos < chars.len() && chars[*pos] == ':' {
                    // Non-capturing or scoped-flag group `(?:...)` / `(?ims:...)`
                    *pos += 1;
                    let inner = parse_regex_alt(chars, pos, true, depth + 1)?;
                    if *pos >= chars.len() || chars[*pos] != ')' {
                        return Err("unclosed '(?:' group".into());
                    }
                    *pos += 1;
                    return if set_ci.is_some() || set_ml.is_some() || set_dotall.is_some() {
                        Ok(RegexAst::ScopedFlags {
                            ci: set_ci,
                            multiline: set_ml,
                            dotall: set_dotall,
                            inner: Box::new(inner),
                        })
                    } else {
                        Ok(inner)
                    };
                }
                return Err("unsupported '(?' regex extension".into());
            }
            let inner = parse_regex_alt(chars, pos, true, depth + 1)?;
            if *pos >= chars.len() || chars[*pos] != ')' {
                return Err("unclosed '(' group".into());
            }
            *pos += 1;
            Ok(inner)
        }
        '[' => {
            let mut negated = false;
            if *pos < chars.len() && chars[*pos] == '^' {
                negated = true;
                *pos += 1;
            }
            let mut ranges = Vec::new();
            let mut shorthands = Vec::new();
            let mut first = true;
            while *pos < chars.len() {
                let c = chars[*pos];
                if c == ']' && !first {
                    *pos += 1;
                    return Ok(RegexAst::CharClass {
                        negated,
                        ranges,
                        shorthands,
                    });
                }
                first = false;
                *pos += 1;
                if c == '\\' {
                    if *pos >= chars.len() {
                        return Err("trailing '\\' in char class".into());
                    }
                    let esc = chars[*pos];
                    *pos += 1;
                    if matches!(esc, 'd' | 'D' | 'w' | 'W' | 's' | 'S') {
                        shorthands.push(esc);
                        continue;
                    }
                    let start_ch = unescape_regex_char(esc);
                    if *pos + 1 < chars.len() && chars[*pos] == '-' && chars[*pos + 1] != ']' {
                        *pos += 1;
                        let end_raw = chars[*pos];
                        *pos += 1;
                        let end_ch = if end_raw == '\\' {
                            if *pos >= chars.len() {
                                return Err("trailing '\\' in char range".into());
                            }
                            let e2 = chars[*pos];
                            *pos += 1;
                            unescape_regex_char(e2)
                        } else {
                            end_raw
                        };
                        ranges.push((start_ch, end_ch));
                    } else {
                        ranges.push((start_ch, start_ch));
                    }
                    continue;
                }
                let start_ch = c;

                if *pos + 1 < chars.len() && chars[*pos] == '-' && chars[*pos + 1] != ']' {
                    *pos += 1;
                    let end_raw = chars[*pos];
                    *pos += 1;
                    let end_ch = if end_raw == '\\' {
                        if *pos >= chars.len() {
                            return Err("trailing '\\' in char range".into());
                        }
                        let esc = chars[*pos];
                        *pos += 1;
                        unescape_regex_char(esc)
                    } else {
                        end_raw
                    };
                    ranges.push((start_ch, end_ch));
                } else {
                    ranges.push((start_ch, start_ch));
                }
            }
            Err("unclosed '[' character class".into())
        }
        '\\' => {
            if *pos >= chars.len() {
                return Err("trailing '\\' escape".into());
            }
            let esc = chars[*pos];
            *pos += 1;
            match esc {
                'd' | 'D' | 'w' | 'W' | 's' | 'S' => Ok(RegexAst::Shorthand(esc)),
                other => Ok(RegexAst::Literal(unescape_regex_char(other))),
            }
        }
        lit => Ok(RegexAst::Literal(lit)),
    }
}

fn unescape_regex_char(c: char) -> char {
    match c {
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        other => other,
    }
}

fn chars_match(a: char, b: char, case_insensitive: bool) -> bool {
    if case_insensitive {
        a.to_lowercase().eq(b.to_lowercase())
    } else {
        a == b
    }
}

fn eval_regex_node(
    node: &RegexAst,
    chars: &[char],
    idx: usize,
    flags: RegexFlags,
    steps: &mut usize,
) -> Vec<usize> {
    *steps += 1;
    if *steps > MAX_REGEX_STEPS {
        return Vec::new();
    }

    match node {
        RegexAst::Empty => vec![idx],
        RegexAst::AnchorStart => {
            if idx == 0 || (flags.multiline && idx > 0 && chars[idx - 1] == '\n') {
                vec![idx]
            } else {
                Vec::new()
            }
        }
        RegexAst::AnchorEnd => {
            if idx == chars.len() || (flags.multiline && idx < chars.len() && chars[idx] == '\n') {
                vec![idx]
            } else {
                Vec::new()
            }
        }
        RegexAst::AnyChar => {
            if idx < chars.len() && (flags.dotall || chars[idx] != '\n') {
                vec![idx + 1]
            } else {
                Vec::new()
            }
        }
        RegexAst::Literal(expected) => {
            if idx < chars.len() && chars_match(chars[idx], *expected, flags.ci) {
                vec![idx + 1]
            } else {
                Vec::new()
            }
        }
        RegexAst::Shorthand(kind) => {
            if idx >= chars.len() {
                return Vec::new();
            }
            let c = chars[idx];
            let ok = match *kind {
                'd' => c.is_ascii_digit(),
                'D' => !c.is_ascii_digit(),
                'w' => c.is_alphanumeric() || c == '_',
                'W' => !(c.is_alphanumeric() || c == '_'),
                's' => c.is_whitespace(),
                'S' => !c.is_whitespace(),
                _ => false,
            };
            if ok { vec![idx + 1] } else { Vec::new() }
        }
        RegexAst::CharClass {
            negated,
            ranges,
            shorthands,
        } => {
            if idx >= chars.len() {
                return Vec::new();
            }
            let c = chars[idx];
            let mut in_range = shorthands.iter().any(|&sh| match sh {
                'd' => c.is_ascii_digit(),
                'D' => !c.is_ascii_digit(),
                'w' => c.is_alphanumeric() || c == '_',
                'W' => !(c.is_alphanumeric() || c == '_'),
                's' => c.is_whitespace(),
                'S' => !c.is_whitespace(),
                _ => false,
            });
            for &(lo, hi) in ranges {
                if flags.ci {
                    let c_lo = c.to_ascii_lowercase();
                    if c_lo >= lo.to_ascii_lowercase() && c_lo <= hi.to_ascii_lowercase() {
                        in_range = true;
                        break;
                    }
                } else if c >= lo && c <= hi {
                    in_range = true;
                    break;
                }
            }
            if in_range ^ *negated {
                vec![idx + 1]
            } else {
                Vec::new()
            }
        }
        RegexAst::ScopedFlags {
            ci,
            multiline,
            dotall,
            inner,
        } => {
            let scoped = RegexFlags {
                ci: ci.unwrap_or(flags.ci),
                multiline: multiline.unwrap_or(flags.multiline),
                dotall: dotall.unwrap_or(flags.dotall),
            };
            eval_regex_node(inner, chars, idx, scoped, steps)
        }
        RegexAst::Seq(items) => {
            let mut positions = vec![idx];
            for item in items {
                let mut next = Vec::new();
                for p in positions {
                    for np in eval_regex_node(item, chars, p, flags, steps) {
                        if !next.contains(&np) {
                            next.push(np);
                        }
                    }
                }
                if next.is_empty() {
                    return Vec::new();
                }
                positions = next;
            }
            positions
        }
        RegexAst::Alt(branches) => {
            let mut out = Vec::new();
            for br in branches {
                for np in eval_regex_node(br, chars, idx, flags, steps) {
                    if !out.contains(&np) {
                        out.push(np);
                    }
                }
            }
            out
        }
        RegexAst::Repeat { inner, min, max } => {
            let max_iters = max.unwrap_or(chars.len().saturating_sub(idx) + 1);
            let mut valid_results = Vec::new();
            let mut frontier = vec![idx];
            let mut count = 0_usize;

            if *min == 0 {
                valid_results.push(idx);
            }

            while count < max_iters && !frontier.is_empty() {
                count += 1;
                let mut next_frontier = Vec::new();
                for p in frontier {
                    for np in eval_regex_node(inner, chars, p, flags, steps) {
                        // Prevent zero-width infinite repetition loops
                        if np > p && !next_frontier.contains(&np) {
                            next_frontier.push(np);
                        }
                    }
                }
                if count >= *min {
                    for &np in &next_frontier {
                        if !valid_results.contains(&np) {
                            valid_results.push(np);
                        }
                    }
                }
                frontier = next_frontier;
            }
            // Prefer greedy longest matches first
            valid_results.sort_unstable_by(|a, b| b.cmp(a));
            valid_results
        }
    }
}

struct CompiledNotificationRule {
    meta: NotificationRule,
    valid: bool,
    app_name: Option<CompiledPattern>,
    summary: Option<CompiledPattern>,
    body: Option<CompiledPattern>,
    category: Option<CompiledPattern>,
    desktop_entry: Option<CompiledPattern>,
    urgency: Option<CompiledPattern>,
}

/// Validate a notification rule pattern using the exact custom AST regex compiler used at
/// runtime by [`NotificationRuleEngine`].
///
/// Empty patterns are accepted as "unset". Returns a concise syntax/feature error for constructs
/// not supported by the bounded-backtracking engine (e.g., PCRE2 lookarounds, `{m,n}` braces
/// unless literal, unmatched delimiters, or nesting past `MAX_REGEX_DEPTH`), so callers like Studio
/// never accept patterns via PCRE2 that the daemon would silently mark invalid.
pub fn validate_notification_regex(pattern: &str) -> Result<(), String> {
    if pattern.is_empty() {
        return Ok(());
    }
    CompiledPattern::compile(pattern, true).map(|_| ())
}

/// SwayNC-compatible compiled notification rule engine persisted in `StateStore` / JSON.
pub struct NotificationRuleEngine {
    rules: Vec<CompiledNotificationRule>,
}

impl Default for NotificationRuleEngine {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl NotificationRuleEngine {
    pub fn new(raw_rules: Vec<NotificationRule>) -> Self {
        let mut rules = Vec::with_capacity(raw_rules.len());
        for meta in raw_rules {
            let mut valid = true;
            let compile_opt = |opt: &Option<String>, ml: bool, valid_flag: &mut bool| {
                opt.as_ref()
                    .filter(|s| !s.is_empty())
                    .and_then(|pat| match CompiledPattern::compile(pat, ml) {
                        Ok(c) => Some(c),
                        Err(_) => {
                            *valid_flag = false;
                            None
                        }
                    })
            };

            let app_name = compile_opt(&meta.app_name_regex, true, &mut valid);
            let summary = compile_opt(&meta.summary_regex, true, &mut valid);
            // SwayNC compiles `body` without `MULTILINE` and all other text fields with `MULTILINE`.
            let body = compile_opt(&meta.body_regex, false, &mut valid);
            let category = compile_opt(&meta.category_regex, true, &mut valid);
            let desktop_entry = compile_opt(&meta.desktop_entry_regex, true, &mut valid);
            let urgency = compile_opt(&meta.urgency_regex, true, &mut valid);

            rules.push(CompiledNotificationRule {
                meta,
                valid,
                app_name,
                summary,
                body,
                category,
                desktop_entry,
                urgency,
            });
        }
        Self { rules }
    }

    /// Import legacy SwayNC `config.json` `notification-visibility` rules dictionary.
    pub fn from_swaync_json(swaync_config: &Value) -> Self {
        let mut parsed = Vec::new();
        if let Some(vis) = swaync_config
            .get("notification-visibility")
            .and_then(Value::as_object)
        {
            for (rule_key, entry) in vis {
                let Some(obj) = entry.as_object() else {
                    continue;
                };
                let state = obj.get("state").and_then(Value::as_str).unwrap_or("enabled");
                let override_urg = obj
                    .get("override-urgency")
                    .and_then(Value::as_str)
                    .and_then(|u| match u.to_ascii_lowercase().as_str() {
                        "low" => Some(0_u8),
                        "normal" => Some(1_u8),
                        "critical" => Some(2_u8),
                        _ => None,
                    });

                let action = match (state, override_urg) {
                    ("ignored", _) => NotificationRuleAction::IgnoreCompletely,
                    ("muted", _) => NotificationRuleAction::MuteToDrawer,
                    (_, Some(u)) => NotificationRuleAction::OverrideUrgency(u),
                    _ => NotificationRuleAction::ShowNormal,
                };

                let str_field = |k: &str| {
                    obj.get(k)
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                };

                parsed.push(NotificationRule {
                    id: rule_key.clone(),
                    name: rule_key.clone(),
                    enabled: state != "disabled",
                    app_name_regex: str_field("app-name"),
                    summary_regex: str_field("summary"),
                    body_regex: str_field("body"),
                    category_regex: str_field("category"),
                    desktop_entry_regex: str_field("desktop-entry"),
                    urgency_regex: str_field("urgency"),
                    action,
                });
            }
        }
        Self::new(parsed)
    }

    pub fn rules(&self) -> Vec<NotificationRule> {
        self.rules.iter().map(|r| r.meta.clone()).collect()
    }

    pub fn default_json_path() -> PathBuf {
        state_root_dir().join("notification_rules.json")
    }

    /// Load rules from `StateStore` (`notification_rules` SQLite table), falling back to
    /// `notification_rules.json` ONLY when SQLite has no persisted rules yet (never resurrecting
    /// deleted rules after `save()` persisted an explicit empty list).
    pub fn load(store: Option<&StateStore>, json_fallback: Option<&Path>) -> Self {
        let path = json_fallback
            .map(Path::to_path_buf)
            .unwrap_or_else(Self::default_json_path);
        let json_rules: Option<Vec<NotificationRule>> = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Vec<NotificationRule>>(&bytes).ok());

        if let Some(st) = store
            && let Ok(rows) = st.load_notification_rule_rows()
        {
            if !rows.is_empty() {
                let parsed: Vec<NotificationRule> = rows
                    .into_iter()
                    .filter_map(|j| serde_json::from_str(&j).ok())
                    .collect();
                return Self::new(parsed);
            }
            // SQLite table is explicitly empty: only import from JSON if JSON has legacy rules
            // AND `save()` hasn't already marked SQLite authoritative (i.e. JSON is non-empty and
            // SQLite has never been written via `save()`). If JSON is also empty or absent, honor empty.
            if json_rules.as_ref().is_none_or(Vec::is_empty) {
                return Self::default();
            }
        }
        if let Some(parsed) = json_rules {
            return Self::new(parsed);
        }
        Self::default()
    }

    /// Persist rules to both `notification_rules.json` (first, atomically) and `StateStore`
    /// (`notification_rules` SQLite table) so clearing the last rule cannot resurrect stale JSON.
    pub fn save(
        &self,
        store: Option<&mut StateStore>,
        json_path: Option<&Path>,
    ) -> Result<(), SystemOpsError> {
        let list = self.rules();
        if let Some(p) = json_path {
            let mut bytes = serde_json::to_vec_pretty(&list)?;
            bytes.push(b'\n');
            atomic_write_file(p, &bytes, 0o600)?;
        }
        if let Some(st) = store {
            let mut rows = Vec::with_capacity(list.len());
            for r in &list {
                rows.push((r.id.clone(), serde_json::to_string(r)?));
            }
            st.save_notification_rule_rows(&rows)?;
        }
        Ok(())
    }

    /// Evaluate incoming notification fields against ordered rules (first matching enabled rule wins).
    pub fn evaluate(&self, input: &NotificationEvalInput<'_>) -> NotificationRuleDecision {
        let urgency_name = match input.urgency {
            0 => "Low",
            2 => "Critical",
            _ => "Normal",
        };

        for rule in &self.rules {
            if !rule.meta.enabled || !rule.valid {
                continue;
            }
            if let Some(ref pat) = rule.app_name
                && !pat.is_match_notempty(input.app_name)
            {
                continue;
            }
            if let Some(ref pat) = rule.summary
                && !pat.is_match_notempty(input.summary)
            {
                continue;
            }
            if let Some(ref pat) = rule.body
                && !pat.is_match_notempty(input.body)
            {
                continue;
            }
            if let Some(ref pat) = rule.category
                && !pat.is_match_notempty(input.category)
            {
                continue;
            }
            if let Some(ref pat) = rule.desktop_entry
                && !pat.is_match_notempty(input.desktop_entry)
            {
                continue;
            }
            if let Some(ref pat) = rule.urgency
                && !pat.is_match_notempty(urgency_name)
            {
                continue;
            }

            return match rule.meta.action {
                NotificationRuleAction::ShowNormal => NotificationRuleDecision {
                    show_popup: true,
                    archive_to_drawer: true,
                    effective_urgency: input.urgency.min(2),
                    matched_rule_id: Some(rule.meta.id.clone()),
                },
                NotificationRuleAction::MuteToDrawer => NotificationRuleDecision {
                    show_popup: false,
                    archive_to_drawer: true,
                    effective_urgency: input.urgency.min(2),
                    matched_rule_id: Some(rule.meta.id.clone()),
                },
                NotificationRuleAction::IgnoreCompletely => NotificationRuleDecision {
                    show_popup: false,
                    archive_to_drawer: false,
                    effective_urgency: input.urgency.min(2),
                    matched_rule_id: Some(rule.meta.id.clone()),
                },
                NotificationRuleAction::OverrideUrgency(u) => NotificationRuleDecision {
                    show_popup: true,
                    archive_to_drawer: true,
                    effective_urgency: u.min(2),
                    matched_rule_id: Some(rule.meta.id.clone()),
                },
            };
        }

        NotificationRuleDecision {
            show_popup: true,
            archive_to_drawer: true,
            effective_urgency: input.urgency.min(2),
            matched_rule_id: None,
        }
    }
}

/// Escape regex metacharacters so an arbitrary application name matches literally inside
/// [`CompiledPattern`] without triggering syntax errors or unintended wildcards.
pub fn escape_regex_literal(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    for ch in raw.chars() {
        if matches!(
            ch,
            '\\' | '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '^' | '$' | '|'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Build a deterministic, collision-resistant rule ID for silencing a specific `app_name`.
pub fn silence_app_rule_id(app_name: &str) -> String {
    let trimmed = app_name.trim();
    let mut slug = String::new();
    let mut prev_dash = false;
    let mut has_non_ascii = false;
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else {
            if !ch.is_ascii() {
                has_non_ascii = true;
            }
            if !prev_dash && !slug.is_empty() {
                slug.push('-');
                prev_dash = true;
            }
        }
    }
    let slug = slug.trim_matches('-');
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in trimmed.to_lowercase().as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    if slug.is_empty() {
        format!("silence-app-{h:08x}")
    } else if has_non_ascii {
        format!("silence-app-{slug}-{:06x}", h & 0x00ff_ffff)
    } else {
        format!("silence-app-{slug}")
    }
}

/// Construct a [`NotificationRule`] that mutes popups for `app_name` while still archiving
/// notifications in the drawer (`NotificationRuleAction::MuteToDrawer`).
pub fn build_silence_app_rule(app_name: &str) -> Result<NotificationRule, SystemOpsError> {
    let trimmed = app_name.trim();
    if trimmed.is_empty() {
        return Err(SystemOpsError::Validation(
            "cannot silence an empty application name".to_string(),
        ));
    }
    let pat = format!("^(?i)(?:{})$", escape_regex_literal(trimmed));
    validate_notification_regex(&pat).map_err(SystemOpsError::Validation)?;
    Ok(NotificationRule {
        id: silence_app_rule_id(trimmed),
        name: trimmed.to_string(),
        enabled: true,
        app_name_regex: Some(pat),
        summary_regex: None,
        body_regex: None,
        category_regex: None,
        desktop_entry_regex: None,
        urgency_regex: None,
        action: NotificationRuleAction::MuteToDrawer,
    })
}

/// Idempotently upsert a 1-click "Silence app" (`MuteToDrawer`) rule into `rules`.
///
/// If a rule with the same deterministic ID or exact normalized `app_name_regex` already exists,
/// it is updated in place (`enabled = true`, `action = MuteToDrawer`) instead of creating duplicates.
pub fn upsert_silence_app_rule(
    rules: &mut Vec<NotificationRule>,
    app_name: &str,
) -> Result<NotificationRule, SystemOpsError> {
    let candidate = build_silence_app_rule(app_name)?;
    if let Some(existing) = rules.iter_mut().find(|r| {
        r.id == candidate.id
            || (r.summary_regex.is_none()
                && r.body_regex.is_none()
                && r.category_regex.is_none()
                && r.desktop_entry_regex.is_none()
                && r.urgency_regex.is_none()
                && r.app_name_regex
                    .as_deref()
                    .is_some_and(|p| p == candidate.app_name_regex.as_deref().unwrap_or("")))
    }) {
        existing.enabled = true;
        existing.action = NotificationRuleAction::MuteToDrawer;
        existing.app_name_regex.clone_from(&candidate.app_name_regex);
        if existing.name.trim().is_empty() {
            existing.name.clone_from(&candidate.name);
        }
        return Ok(existing.clone());
    }
    rules.push(candidate.clone());
    Ok(candidate)
}

/// Load notification rules from `store`/`json_path`, upsert a `MuteToDrawer` rule for `app_name`,
/// and persist atomically to both targets provided.
pub fn silence_app_in_store(
    app_name: &str,
    store: Option<&mut StateStore>,
    json_path: Option<&Path>,
) -> Result<NotificationRule, SystemOpsError> {
    let engine = NotificationRuleEngine::load(store.as_deref(), json_path);
    let mut list = engine.rules();
    let rule = upsert_silence_app_rule(&mut list, app_name)?;
    NotificationRuleEngine::new(list).save(store, json_path)?;
    Ok(rule)
}

/// Convenience helper for background tasks: upsert a `MuteToDrawer` rule for `app_name` in the
/// default `StateStore` SQLite DB and `$XDG_STATE_HOME/niridesk/notification_rules.json`.
pub fn silence_app_default(app_name: &str) -> Result<NotificationRule, SystemOpsError> {
    let mut store = StateStore::open_wal(crate::db::default_state_db_path()).ok();
    let json_path = NotificationRuleEngine::default_json_path();
    silence_app_in_store(app_name, store.as_mut(), Some(&json_path))
}

const MAX_DND_SCHEDULE_BYTES: u64 = 64 * 1024;

fn default_quiet_start_min() -> u16 {
    23 * 60
}

fn default_quiet_end_min() -> u16 {
    8 * 60
}

/// Fault-isolated quiet-hours schedule configuration persisted in `dnd_schedule.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DndScheduleConfig {
    #[serde(default)]
    pub quiet_hours_enabled: bool,
    /// Daily start time as minutes past midnight in `[0, 1439]` (default `23:00` = `1380`).
    #[serde(default = "default_quiet_start_min")]
    pub start_minute: u16,
    /// Daily end time as minutes past midnight in `[0, 1439]` (default `08:00` = `480`).
    #[serde(default = "default_quiet_end_min")]
    pub end_minute: u16,
}

impl Default for DndScheduleConfig {
    fn default() -> Self {
        Self {
            quiet_hours_enabled: false,
            start_minute: default_quiet_start_min(),
            end_minute: default_quiet_end_min(),
        }
    }
}

impl DndScheduleConfig {
    /// Clamp minute fields into `[0, 1439]`.
    pub fn sanitized(mut self) -> Self {
        self.start_minute = self.start_minute.min(1439);
        self.end_minute = self.end_minute.min(1439);
        self
    }

    /// Return `true` when `minute_of_day` falls inside the active quiet-hours window.
    ///
    /// Properly handles midnight wrap-around (`start_minute > end_minute`, e.g. `23:00..08:00`).
    /// Zero-length windows (`start_minute == end_minute`) evaluate to `false`.
    pub fn is_quiet_at_minute(&self, minute_of_day: u16) -> bool {
        if !self.quiet_hours_enabled {
            return false;
        }
        let m = minute_of_day % 1440;
        let s = self.start_minute.min(1439);
        let e = self.end_minute.min(1439);
        if s == e {
            false
        } else if s < e {
            m >= s && m < e
        } else {
            m >= s || m < e
        }
    }
}

/// Default path for the fault-isolated quiet-hours configuration file.
pub fn default_dnd_schedule_path() -> PathBuf {
    state_root_dir().join("dnd_schedule.json")
}

/// Load [`DndScheduleConfig`] from `path`, safely degrading to defaults on missing, unreadable,
/// oversized, or corrupt JSON files.
pub fn load_dnd_schedule_from(path: &Path) -> DndScheduleConfig {
    let Ok(meta) = fs::metadata(path) else {
        return DndScheduleConfig::default();
    };
    if !meta.is_file() || meta.len() > MAX_DND_SCHEDULE_BYTES {
        return DndScheduleConfig::default();
    }
    let Ok(bytes) = fs::read(path) else {
        return DndScheduleConfig::default();
    };
    serde_json::from_slice::<DndScheduleConfig>(&bytes)
        .map(DndScheduleConfig::sanitized)
        .unwrap_or_default()
}

/// Atomically persist [`DndScheduleConfig`] to `path` with owner-only `0600` permissions.
pub fn save_dnd_schedule_to(path: &Path, cfg: &DndScheduleConfig) -> Result<(), SystemOpsError> {
    let clean = cfg.clone().sanitized();
    let mut bytes = serde_json::to_vec_pretty(&clean)?;
    bytes.push(b'\n');
    atomic_write_file(path, &bytes, 0o600)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_app_upsert_escapes_metachars_and_is_idempotent() {
        let mut rules = Vec::new();
        let r1 = upsert_silence_app_rule(&mut rules, "Visual Studio (Code)").unwrap();
        assert_eq!(rules.len(), 1);
        assert_eq!(r1.action, NotificationRuleAction::MuteToDrawer);

        // Repeated upsert (even different casing) updates in place instead of duplicating.
        let mut disabled = rules.clone();
        disabled[0].enabled = false;
        disabled[0].action = NotificationRuleAction::ShowNormal;
        let r2 = upsert_silence_app_rule(&mut disabled, "visual studio (code)").unwrap();
        assert_eq!(disabled.len(), 1);
        assert!(r2.enabled);
        assert_eq!(r2.action, NotificationRuleAction::MuteToDrawer);

        // Empty / whitespace-only app names are rejected cleanly.
        assert!(upsert_silence_app_rule(&mut rules, "   ").is_err());

        // Distinct non-ASCII app names get distinct IDs.
        let zh1 = silence_app_rule_id("微信");
        let zh2 = silence_app_rule_id("企业微信");
        assert_ne!(zh1, zh2);
    }

    #[test]
    fn silence_app_in_store_persists_and_mutes_only_target_app() {
        let dir = std::env::temp_dir().join(format!(
            "niridesk-notif-rule-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let json_path = dir.join("notification_rules.json");
        let mut store = StateStore::open_in_memory().unwrap();

        silence_app_in_store("app.chat+v2", Some(&mut store), Some(&json_path)).unwrap();
        let engine = NotificationRuleEngine::load(Some(&store), Some(&json_path));

        let muted = engine.evaluate(&NotificationEvalInput {
            app_name: "App.Chat+V2",
            summary: "Ping",
            body: "Hi",
            category: "",
            desktop_entry: "",
            urgency: 1,
        });
        assert!(!muted.show_popup && muted.archive_to_drawer);

        // Regex metachars must NOT match arbitrary characters (`appXchatYv2`).
        let unrelated = engine.evaluate(&NotificationEvalInput {
            app_name: "appXchatYv2",
            summary: "Ping",
            body: "Hi",
            category: "",
            desktop_entry: "",
            urgency: 1,
        });
        assert!(unrelated.show_popup && unrelated.archive_to_drawer);

        // Second silence call for same app keeps total rule count at 1.
        silence_app_in_store("app.chat+v2", Some(&mut store), Some(&json_path)).unwrap();
        assert_eq!(
            NotificationRuleEngine::load(Some(&store), Some(&json_path))
                .rules()
                .len(),
            1
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dnd_schedule_handles_midnight_wrap_and_corrupt_json() {
        // Midnight wrap-around: 23:00..08:00
        let night = DndScheduleConfig {
            quiet_hours_enabled: true,
            start_minute: 23 * 60,
            end_minute: 8 * 60,
        };
        assert!(night.is_quiet_at_minute(23 * 60));
        assert!(night.is_quiet_at_minute(23 * 60 + 59));
        assert!(night.is_quiet_at_minute(0));
        assert!(night.is_quiet_at_minute(7 * 60 + 59));
        assert!(!night.is_quiet_at_minute(8 * 60));
        assert!(!night.is_quiet_at_minute(12 * 60));
        assert!(!night.is_quiet_at_minute(22 * 60 + 59));

        // Same-day window: 09:00..17:00
        let day = DndScheduleConfig {
            quiet_hours_enabled: true,
            start_minute: 9 * 60,
            end_minute: 17 * 60,
        };
        assert!(!day.is_quiet_at_minute(8 * 60 + 59));
        assert!(day.is_quiet_at_minute(9 * 60));
        assert!(day.is_quiet_at_minute(16 * 60 + 59));
        assert!(!day.is_quiet_at_minute(17 * 60));

        // Zero-length or disabled window is always inactive.
        assert!(
            !DndScheduleConfig {
                quiet_hours_enabled: true,
                start_minute: 600,
                end_minute: 600,
            }
            .is_quiet_at_minute(600)
        );
        assert!(
            !DndScheduleConfig {
                quiet_hours_enabled: false,
                start_minute: 23 * 60,
                end_minute: 8 * 60,
            }
            .is_quiet_at_minute(0)
        );

        // Missing, corrupt, and oversized files safely fall back to default.
        let dir = std::env::temp_dir().join(format!("niridesk-dnd-sched-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("dnd_schedule.json");
        assert_eq!(load_dnd_schedule_from(&path), DndScheduleConfig::default());

        fs::write(&path, "{not valid json!!!").unwrap();
        assert_eq!(load_dnd_schedule_from(&path), DndScheduleConfig::default());

        // Atomic save sanitizes out-of-range minutes and round-trips cleanly.
        let cfg = DndScheduleConfig {
            quiet_hours_enabled: true,
            start_minute: 9999,
            end_minute: 420,
        };
        save_dnd_schedule_to(&path, &cfg).unwrap();
        let loaded = load_dnd_schedule_from(&path);
        assert!(loaded.quiet_hours_enabled);
        assert_eq!(loaded.start_minute, 1439);
        assert_eq!(loaded.end_minute, 420);

        let big = vec![b' '; (MAX_DND_SCHEDULE_BYTES + 16) as usize];
        fs::write(&path, big).unwrap();
        assert_eq!(load_dnd_schedule_from(&path), DndScheduleConfig::default());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn swaync_notification_rule_engine_regex_persistence_and_notempty_work() {
        let mut store = StateStore::open_in_memory().unwrap();
        let rules = vec![
            NotificationRule {
                id: "mute-chat".to_string(),
                name: "Mute Discord & Vesktop".to_string(),
                enabled: true,
                app_name_regex: Some("^(?i)(discord|vesktop)$".to_string()),
                summary_regex: None,
                body_regex: None,
                category_regex: None,
                desktop_entry_regex: None,
                urgency_regex: None,
                action: NotificationRuleAction::MuteToDrawer,
            },
            NotificationRule {
                id: "drop-spotify".to_string(),
                name: "Ignore Spotify Track Spam".to_string(),
                enabled: true,
                app_name_regex: Some("Spotify".to_string()),
                summary_regex: Some("Now Playing|正在播放".to_string()),
                body_regex: None,
                category_regex: None,
                desktop_entry_regex: None,
                urgency_regex: None,
                action: NotificationRuleAction::IgnoreCompletely,
            },
            NotificationRule {
                id: "promote-alert".to_string(),
                name: "Critical Build Failure".to_string(),
                enabled: true,
                app_name_regex: None,
                summary_regex: None,
                body_regex: Some("PANIC:\\s+\\d+".to_string()),
                category_regex: None,
                desktop_entry_regex: None,
                urgency_regex: None,
                action: NotificationRuleAction::OverrideUrgency(2),
            },
            NotificationRule {
                id: "wildcard-category".to_string(),
                name: "Non-empty category only".to_string(),
                enabled: true,
                app_name_regex: None,
                summary_regex: None,
                body_regex: None,
                category_regex: Some(".*".to_string()),
                desktop_entry_regex: None,
                urgency_regex: None,
                action: NotificationRuleAction::MuteToDrawer,
            },
        ];

        let engine = NotificationRuleEngine::new(rules);
        engine.save(Some(&mut store), None).unwrap();
        let reloaded = NotificationRuleEngine::load(Some(&store), None);

        // 1. Case-insensitive Discord -> MuteToDrawer
        let d1 = reloaded.evaluate(&NotificationEvalInput {
            app_name: "Vesktop",
            summary: "New DM",
            body: "hello",
            category: "",
            desktop_entry: "",
            urgency: 1,
        });
        assert!(!d1.show_popup && d1.archive_to_drawer);
        assert_eq!(d1.matched_rule_id.as_deref(), Some("mute-chat"));

        // 2. Spotify + Chinese alternation -> IgnoreCompletely
        let d2 = reloaded.evaluate(&NotificationEvalInput {
            app_name: "Spotify",
            summary: "正在播放 - World is Mine",
            body: "Hatsune Miku",
            category: "",
            desktop_entry: "",
            urgency: 0,
        });
        assert!(!d2.show_popup && !d2.archive_to_drawer);

        // 3. Body `\s+\d+` -> OverrideUrgency(2)
        let d3 = reloaded.evaluate(&NotificationEvalInput {
            app_name: "CI",
            summary: "Job Result",
            body: "Thread crashed with PANIC: 404",
            category: "",
            desktop_entry: "",
            urgency: 0,
        });
        assert!(d3.show_popup && d3.effective_urgency == 2);

        // 4. SwayNC NOTEMPTY: `.*` on `category = ""` MUST NOT match!
        let d4 = reloaded.evaluate(&NotificationEvalInput {
            app_name: "Calendar",
            summary: "Reminder",
            body: "Meeting in 5m",
            category: "",
            desktop_entry: "",
            urgency: 1,
        });
        assert!(d4.show_popup && d4.matched_rule_id.is_none());
    }

    #[test]
    fn regex_depth_limit_and_scoped_flags_work() {
        // Deeply nested regex must fail cleanly without stack overflow
        let deep_re = format!("{}a{}", "(".repeat(200), ")".repeat(200));
        assert!(CompiledPattern::compile(&deep_re, true).is_err());

        // Scoped regex flags `(?i)`, `(?m)`, `(?s)` do NOT leak across group boundaries
        let scoped_ci = CompiledPattern::compile("^((?i)foo)bar$", false).unwrap();
        assert!(scoped_ci.is_match_notempty("FOObar"));
        assert!(!scoped_ci.is_match_notempty("FOOBAR"));

        let ml_pat = CompiledPattern::compile("(?m)^second$", false).unwrap();
        assert!(ml_pat.is_match_notempty("first\nsecond\nthird"));

        let dotall_pat = CompiledPattern::compile("(?s)a.b", false).unwrap();
        assert!(dotall_pat.is_match_notempty("a\nb"));
    }

    #[test]
    fn validate_notification_regex_matches_runtime_compiler() {
        assert!(validate_notification_regex("").is_ok());
        assert!(validate_notification_regex("^(?i)(discord|vesktop)$").is_ok());
        assert!(validate_notification_regex(r"PANIC:\s+\d+").is_ok());
        assert!(validate_notification_regex("[a-z0-9_-]+").is_ok());
        assert!(validate_notification_regex("(?:foo|bar)").is_ok());

        // Reject unmatched delimiters, dangling quantifiers, unsupported PCRE2 lookarounds, and excessive nesting.
        assert!(validate_notification_regex("(unclosed").is_err());
        assert!(validate_notification_regex("extra)").is_err());
        assert!(validate_notification_regex("[unclosed").is_err());
        assert!(validate_notification_regex("*leading").is_err());
        assert!(validate_notification_regex("(?=lookahead)foo").is_err());
        assert!(validate_notification_regex(&format!("{}a{}", "(".repeat(80), ")".repeat(80))).is_err());
    }

    #[test]
    fn fuzz_notification_rules_never_panics() {
        let mut seed: u64 = 0xD1B5_4A32_D192_ED03;
        let regex_tokens = [
            "(", ")", "[", "]", "{", "}", "?", "*", "+", "|", "^", "$", ".", "\\", "(?i)",
            "(?m)", "(?s)", "a", "Z", "\u{4E2D}", "\u{1F431}", "\0", "\\d", "0-9",
        ];

        for i in 0..650 {
            let mut pat = String::new();
            for _ in 0..((i % 24) + 1) {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                pat.push_str(regex_tokens[(seed >> 32) as usize % regex_tokens.len()]);
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            }

            let engine = NotificationRuleEngine::new(vec![NotificationRule {
                id: format!("fuzz-{i}"),
                name: "fuzz".into(),
                enabled: true,
                app_name_regex: Some(pat.clone()),
                summary_regex: Some(pat.clone()),
                body_regex: Some(pat.clone()),
                category_regex: None,
                desktop_entry_regex: None,
                urgency_regex: None,
                action: NotificationRuleAction::MuteToDrawer,
            }]);
            let _ = engine.evaluate(&NotificationEvalInput {
                app_name: &pat,
                summary: "line1\n\u{1F431}line2",
                body: &pat,
                category: "im.received",
                desktop_entry: "discord",
                urgency: (i % 4) as u8,
            });
        }
    }
}
