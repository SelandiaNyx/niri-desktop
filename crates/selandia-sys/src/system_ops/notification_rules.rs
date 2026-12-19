//! SwayNC-compatible per-application notification rule engine (`NotificationRuleEngine`)
//! backed by a pure-Rust bounded-backtracking regex evaluator and SQLite/JSON persistence.
//!
//! - **Managed paths & APIs**: `StateStore` (`notification_rules` SQLite table), fallback
//!   `$XDG_STATE_HOME/selandia-niri/notification_rules.json`, and SwayNC `notification-visibility`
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
                let rest = parse_regex_seq(chars, pos, in_group, depth)?;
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
            let mut first = true;
            while *pos < chars.len() {
                let c = chars[*pos];
                if c == ']' && !first {
                    *pos += 1;
                    return Ok(RegexAst::CharClass { negated, ranges });
                }
                first = false;
                *pos += 1;
                let start_ch = if c == '\\' {
                    if *pos >= chars.len() {
                        return Err("trailing '\\' in char class".into());
                    }
                    let esc = chars[*pos];
                    *pos += 1;
                    unescape_regex_char(esc)
                } else {
                    c
                };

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
        RegexAst::CharClass { negated, ranges } => {
            if idx >= chars.len() {
                return Vec::new();
            }
            let c = chars[idx];
            let mut in_range = false;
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

#[cfg(test)]
mod tests {
    use super::*;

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
