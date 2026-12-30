//! Deterministic Studio window-rule blocks for a single included KDL file.
//! Both the metadata and the generated node (including a disabled node) must
//! round-trip exactly. A comment alone never claims a manual rule. Keep all
//! bytes outside the owned span, including CRLF and an absent final newline.

use crate::niri::managed_leaf::{Block, block};
use std::collections::HashSet;

use crate::system_ops::SystemOpsError;

use super::validation::{
    CUSTOM_WINDOW_RULES_BEGIN_MARKER, CUSTOM_WINDOW_RULES_END_MARKER, CustomWindowRule,
    MAX_WINDOW_RULE_COLUMN_PROPORTION, MAX_WINDOW_RULE_OPACITY, MIN_WINDOW_RULE_COLUMN_PROPORTION,
    MIN_WINDOW_RULE_OPACITY, WINDOW_RULE_META_PREFIX, escape_kdl_string,
    validate_custom_window_rule,
};

const MAX_CUSTOM_WINDOW_RULES: usize = 256;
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

    if rule.open_floating {
        lines.push("    open-floating true".to_string());
    }
    if rule.open_maximized {
        lines.push("    open-maximized true".to_string());
    }
    if rule.open_fullscreen {
        lines.push("    open-fullscreen true".to_string());
    }
    if let Some(opacity) = rule.opacity
        && opacity.is_finite()
    {
        let clamped = opacity.clamp(MIN_WINDOW_RULE_OPACITY, MAX_WINDOW_RULE_OPACITY);
        lines.push(format!("    opacity {clamped:.2}"));
    }
    if rule.block_out_from_screencast {
        lines.push("    block-out-from \"screen-capture\"".to_string());
    }
    if let Some(prop) = rule.default_column_width_proportion
        && prop.is_finite()
    {
        let clamped = prop.clamp(
            MIN_WINDOW_RULE_COLUMN_PROPORTION,
            MAX_WINDOW_RULE_COLUMN_PROPORTION,
        );
        lines.push(format!(
            "    default-column-width {{ proportion {clamped:.2}; }}"
        ));
    }
    if let Some(ref ws) = rule.open_on_workspace {
        lines.push(format!(
            "    open-on-workspace \"{}\"",
            escape_kdl_string(ws)
        ));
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
        // The controls and the original on-disk renderer both use whole
        // percentages. Never pair a more precise JSON value with a rounded
        // effective policy, including when reloading a hand-edited block.
        if [clean.opacity, clean.default_column_width_proportion]
            .into_iter()
            .flatten()
            .any(|value| (value * 100.).round() / 100. != value)
        {
            return Err(invalid());
        }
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
pub(super) const MAX_CUSTOM_WINDOW_RULES_BYTES: usize = 512 * 1024;
const BEGIN: &str = CUSTOM_WINDOW_RULES_BEGIN_MARKER;
const END: &str = CUSTOM_WINDOW_RULES_END_MARKER;

fn invalid() -> SystemOpsError {
    SystemOpsError::Validation("unsupported window rule block".into())
}

fn inspect(text: &str) -> Result<(Option<Block>, Vec<CustomWindowRule>), SystemOpsError> {
    if text.len() > MAX_CUSTOM_WINDOW_RULES_BYTES || text.contains('\0') {
        return Err(invalid());
    }
    let Some(span) = block(text, BEGIN, END).map_err(|_| invalid())? else {
        return Ok((None, Vec::new()));
    };
    let raw = &text[span.all.clone()];
    let mut rows = Vec::new();
    for line in text[span.body.clone()].lines() {
        if let Some(data) = line.strip_prefix(WINDOW_RULE_META_PREFIX) {
            if rows.len() >= MAX_CUSTOM_WINDOW_RULES {
                return Err(invalid());
            }
            let rule = serde_json::from_str::<CustomWindowRule>(data).map_err(|_| invalid())?;
            rows.push(validate_custom_window_rule(&rule)?);
        }
    }
    // Re-rendering also proves IDs unique and metadata consistent with
    // enabled, commented-out and privacy settings. Mixed whitespace or an
    // extra hand-authored node belongs to the source editor.
    if render(&rows, raw)? != raw {
        return Err(invalid());
    }
    Ok((Some(span), rows))
}

fn render(rows: &[CustomWindowRule], sample: &str) -> Result<String, SystemOpsError> {
    let mut raw = render_custom_window_rules_block(rows)?;
    if !sample.is_empty() && !sample.ends_with('\n') {
        raw.pop();
    }
    if sample.contains("\r\n") {
        raw = raw.replace('\n', "\r\n")
    }
    Ok(raw)
}

pub fn parse_custom_window_rules_from_kdl(
    text: &str,
) -> Result<Vec<CustomWindowRule>, SystemOpsError> {
    inspect(text).map(|(_, rules)| rules)
}

pub(super) fn upsert_custom_window_rules_in_kdl(
    existing: &str,
    rows: &[CustomWindowRule],
) -> Result<String, SystemOpsError> {
    let (span, _) = inspect(existing)?;
    let mut next = existing.to_owned();
    match span {
        Some(span) => {
            let edited = if rows.is_empty() {
                String::new()
            } else {
                render(rows, &existing[span.all.clone()])?
            };
            next.replace_range(span.all, &edited);
        }
        None if !rows.is_empty() => {
            let end = if existing.contains("\r\n") {
                "\r\n"
            } else {
                "\n"
            };
            if !next.is_empty() && !next.ends_with('\n') {
                next.push_str(end)
            }
            next.push_str(&render(rows, end)?);
        }
        _ => {}
    }
    // A trailing slash-dash or escaped newline in the user's prefix may
    // swallow a newly appended marker. Never rely on mere string placement.
    if parse_custom_window_rules_from_kdl(&next)? != rows {
        return Err(invalid());
    }
    Ok(next)
}
