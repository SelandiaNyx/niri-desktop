//! Notification rule types, SwayNC JSON import, SQLite/JSON persistence, evaluation engine,
//! and idempotent "Silence app" helpers.
//!
//! - **What this file owns**: [`NotificationRuleAction`], [`NotificationRule`],
//!   [`NotificationEvalInput`], [`NotificationRuleDecision`], [`NotificationRuleEngine`], and
//!   app-silencing rule constructors/upserts.
//! - **Explicitly does NOT touch**: Regex parser internals (`regex_vm.rs`) or quiet-hours DND
//!   scheduling (`dnd_schedule.rs`).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::regex_vm::{CompiledPattern, validate_notification_regex};
use crate::db::{StateStore, state_root_dir};
use crate::system_ops::{SystemOpsError, atomic_write_file, default_true_val};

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
        let json_rules: Option<Vec<NotificationRule>> =
            crate::fs_safe::read_bytes_bounded_strict(&path, 512 * 1024, true)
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
