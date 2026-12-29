//! Fcitx5 profiles are ordered by GroupOrder, not their physical group index.
//! Renumber only selected item headers, so layouts, comments and extension
//! fields follow the same IM. No interaction with the compositor's XKB file.

use std::collections::{BTreeMap, BTreeSet};

use super::batch::validation::{get, put};
use super::ini_primitives::{strip_bidi_and_control, validate_fcitx5_token, validate_fcitx5_value};
use crate::system_ops::SystemOpsError;

fn invalid() -> SystemOpsError {
    SystemOpsError::Validation("ambiguous Fcitx5 group or item".into())
}

struct Section<'a> {
    name: &'a str,
    raw: &'a str,
}
fn sections(input: &str) -> Vec<Section<'_>> {
    let mut result = Vec::new();
    let mut start = 0;
    let mut offset = 0;
    let mut name = "";
    for line in input.split_inclusive('\n') {
        if let Some(next) = line
            .trim()
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
        {
            result.push(Section {
                name,
                raw: &input[start..offset],
            });
            name = next;
            start = offset;
        }
        offset += line.len();
    }
    result.push(Section {
        name,
        raw: &input[start..],
    });
    result
}

fn is_index(raw: &str) -> bool {
    raw.parse::<u32>().is_ok_and(|n| n.to_string() == raw)
}

fn active<'a>(input: &'a str, parts: &[Section<'a>]) -> Option<&'a str> {
    let first = get(input, "GroupOrder", "0")?;
    parts
        .iter()
        .find(|s| {
            s.name.strip_prefix("Groups/").is_some_and(is_index)
                && get(s.raw, s.name, "Name") == Some(first)
        })
        .map(|s| s.name)
}

pub(super) fn validate(input: &str) -> Result<(), SystemOpsError> {
    let parts = sections(input);
    let mut names = BTreeSet::new();
    let mut indices = BTreeSet::new();
    let mut item_indices: BTreeMap<&str, BTreeSet<usize>> = BTreeMap::new();
    let mut entries = BTreeSet::new();
    for section in &parts {
        let Some(index) = section.name.strip_prefix("Groups/") else {
            continue;
        };
        if let Some((group, item)) = index.split_once("/Items/") {
            if !is_index(group) || !is_index(item) {
                return Err(invalid());
            }
            let name = get(section.raw, section.name, "Name").ok_or_else(invalid)?;
            validate_fcitx5_token(name, "input method")?;
            if !entries.insert((group, name)) {
                return Err(invalid());
            }
            item_indices
                .entry(group)
                .or_default()
                .insert(item.parse().map_err(|_| invalid())?);
        } else if !index.contains('/') {
            if !is_index(index) {
                return Err(invalid());
            }
            let name = get(section.raw, section.name, "Name").ok_or_else(invalid)?;
            validate_fcitx5_value(name, "group name")?;
            let layout = get(section.raw, section.name, "Default Layout").ok_or_else(invalid)?;
            validate_fcitx5_token(layout, "keyboard layout")?;
            if name.is_empty() || !names.insert(name) || !indices.insert(index) {
                return Err(invalid());
            }
        }
    }
    if indices
        .iter()
        .enumerate()
        .any(|(i, _)| !indices.contains(i.to_string().as_str()))
        || item_indices
            .iter()
            .any(|(g, items)| !indices.contains(g) || items.iter().copied().ne(0..items.len()))
    {
        return Err(invalid());
    }
    // Real-world Fcitx5 may omit GroupOrder for a single group. Never
    // guess when its first entry is stale or another group may be active.
    let order = parts.iter().find(|s| s.name == "GroupOrder");
    if let Some(order) = order {
        let mut seen = BTreeSet::new();
        for line in order.raw.lines().map(str::trim) {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            if is_index(k.trim()) && (!names.contains(v.trim()) || !seen.insert(v.trim())) {
                return Err(invalid());
            }
        }
        if !names.is_empty() && active(input, &parts).is_none() {
            return Err(invalid());
        }
    }
    let current = active(input, &parts).unwrap_or("Groups/0");
    if !indices.is_empty() && !item_indices.contains_key(current.trim_start_matches("Groups/")) {
        return Err(invalid());
    }
    Ok(())
}

/// Pure legacy formatting API. Persistence enforces stricter syntax first,
/// including refusal of embedded NUL or ambiguous group selection.
pub fn render_fcitx5_profile_ims(
    existing: &str,
    ims: &[String],
    layout: &str,
) -> Result<String, SystemOpsError> {
    let cleaned;
    let input = if existing.contains('\0') {
        cleaned = existing
            .lines()
            .map(|s| strip_bidi_and_control(s, super::MAX_CONFIG_FILE_BYTES))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        &cleaned
    } else {
        existing
    };
    render(input, ims, layout, None)
}

pub(super) fn render(
    input: &str,
    ims: &[String],
    layout: &str,
    requested: Option<&str>,
) -> Result<String, SystemOpsError> {
    let parts = sections(input);
    let group = active(input, &parts).unwrap_or("Groups/0");
    let prefix = format!("{group}/Items/");
    let name = get(input, group, "Name")
        .filter(|s| !s.is_empty())
        .unwrap_or("Default");
    let layout = if layout.trim().is_empty() {
        get(input, group, "Default Layout").unwrap_or("us")
    } else {
        layout.trim()
    };
    validate_fcitx5_token(layout, "keyboard layout")?;
    let mut seen = BTreeSet::new();
    let mut target = Vec::new();
    for im in ims.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        validate_fcitx5_token(im, "input method")?;
        if seen.insert(im) {
            target.push(im.to_owned());
        }
    }
    if !target
        .iter()
        .any(|s| s.starts_with("keyboard-") && s.len() > 9)
    {
        target.insert(0, format!("keyboard-{layout}"));
    }
    // Upstream InputMethodGroup::setDefaultInputMethod reserves the first
    // entry for inactive input when multiple entries are present.
    let candidates = if target.len() > 1 {
        &target[1..]
    } else {
        &target[..]
    };
    let selectable = |id: &str| candidates.iter().any(|s| s == id);
    if requested.is_some_and(|id| !selectable(id)) {
        return Err(invalid());
    }
    let default = requested
        .or_else(|| get(input, group, "DefaultIM").filter(|s| selectable(s)))
        .or_else(|| candidates.first().map(String::as_str))
        .ok_or_else(invalid)?;
    let mut positions: BTreeMap<_, _> = target
        .iter()
        .enumerate()
        .map(|(i, s)| (s.as_str(), i))
        .collect();
    let eol = if input.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out = String::new();
    for part in &parts {
        if !part.name.starts_with(&prefix) {
            out.push_str(part.raw);
            continue;
        }
        let id = get(part.raw, part.name, "Name").ok_or_else(invalid)?;
        let body = part.raw.split_once('\n').map_or("", |(_, body)| body);
        if let Some(index) = positions.remove(id) {
            let new_name = format!("{prefix}{index}");
            if part.name == new_name {
                out.push_str(part.raw);
            } else {
                out.push_str(&format!("[{new_name}]{eol}{body}"));
            }
        } else {
            // Removing a custom per-entry extension needs a raw review,
            // which the list editor cannot safely infer from a name alone.
            for line in body.split_inclusive('\n') {
                if line.trim().is_empty() || line.trim().starts_with(['#', ';']) {
                    out.push_str(line);
                } else if !line
                    .split_once('=')
                    .is_some_and(|(key, _)| matches!(key.trim(), "Name" | "Layout"))
                {
                    return Err(invalid());
                }
            }
        }
    }
    for (key, value) in [
        ("Name", name),
        ("Default Layout", layout),
        ("DefaultIM", default),
    ] {
        if get(&out, group, key) != Some(value) {
            out = put(&out, group, key, Some(value));
        }
    }
    for (index, id) in target.iter().enumerate() {
        if positions.contains_key(id.as_str()) {
            if !out.ends_with('\n') {
                out.push_str(eol);
            }
            out.push_str(&format!("{eol}[{prefix}{index}]{eol}Name={id}{eol}"));
        }
    }
    if get(&out, "GroupOrder", "0") != Some(name)
        && (get(input, group, "Name").is_none_or(str::is_empty)
            || get(input, "GroupOrder", "0").is_some())
    {
        out = put(&out, "GroupOrder", "0", Some(name));
    }
    Ok(out)
}
