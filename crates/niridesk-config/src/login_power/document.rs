//! Parse a strict, bounded subset of logind.conf. The reviewed token is the
//! only mutable range. Comments, unknown assignments, spacing and line endings
//! survive edits byte for byte. Inverse edits must reproduce the exact input.

use super::{Action, Issue, Key, LIMIT, Settings};
use crate::{privacy::has_private_fields, proof::Operation};
use std::ops::Range;

const HEADER: &str = "# NiriDesk Studio\n[Login]\n";

#[derive(Default)]
struct Document {
    settings: Settings,
    ranges: [Option<Range<usize>>; 5],
    login: bool,
}

fn trim(s: &str) -> &str {
    s.trim_matches([' ', '\t'])
}

fn parse(text: &str) -> Result<Document, Issue> {
    if text.len() > LIMIT || text.contains('\0') {
        return Err(Issue::Unsupported);
    }
    if has_private_fields(text) {
        return Err(Issue::Private);
    }
    let mut doc = Document::default();
    let mut offset = 0;
    for raw in text.split_inclusive('\n') {
        let pos = offset;
        offset += raw.len();
        let line = raw
            .strip_suffix("\r\n")
            .or_else(|| raw.strip_suffix('\n'))
            .unwrap_or(raw);
        let plain = trim(line);
        // A continuation can turn the appended field into part of the
        // previous assignment, even across blank lines or comments.
        if line.chars().any(|c| c.is_control() && c != '\t') || plain.ends_with('\\') {
            return Err(Issue::Unsupported);
        }
        if plain.is_empty() || plain.starts_with(['#', ';']) {
            continue;
        }
        if plain == "[Login]" {
            if doc.login {
                return Err(Issue::Ambiguous);
            }
            doc.login = true;
            continue;
        }
        let (name, rhs) = line.split_once('=').ok_or(Issue::Unsupported)?;
        let name = trim(name);
        if !doc.login
            || name.is_empty()
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(Issue::Unsupported);
        }
        let Some(key) = Key::ALL
            .into_iter()
            .find(|k| k.name().eq_ignore_ascii_case(name))
        else {
            continue;
        };
        if name != key.name() || doc.settings.get(key).is_some() {
            return Err(Issue::Ambiguous);
        }
        let value = trim(rhs);
        let action = Action::parse(value).ok_or(Issue::Unsupported)?;
        let start = pos + line.len() - rhs.trim_start_matches([' ', '\t']).len();
        doc.ranges[key as usize] = Some(start..start + value.len());
        doc.settings.0[key as usize] = Some(action);
    }
    Ok(doc)
}

pub fn inspect(text: Option<&str>) -> Result<Settings, Issue> {
    parse(text.unwrap_or_default()).map(|doc| doc.settings)
}

pub fn render(text: Option<&str>, key: Key, action: Action) -> Result<String, Issue> {
    let doc = parse(text.unwrap_or_default())?;
    if !Key::EDITABLE.contains(&key)
        || !Action::EDITABLE.contains(&action)
        || doc
            .settings
            .get(key)
            .is_some_and(|old| old == action || !Action::EDITABLE.contains(&old))
    {
        return Err(Issue::InvalidChange);
    }
    let mut out = text.unwrap_or(HEADER).to_owned();
    if let Some(range) = doc.ranges[key as usize].clone() {
        out.replace_range(range, action.value());
    } else {
        let nl = if out.ends_with("\r\n") { "\r\n" } else { "\n" };
        if !out.is_empty() && !out.ends_with('\n') {
            out.push_str(nl);
        }
        if text.is_some() && !doc.login {
            out.push_str("[Login]");
            out.push_str(nl);
        }
        out.push_str(key.name());
        out.push('=');
        out.push_str(action.value());
        out.push_str(nl);
    }
    if out.len() > LIMIT || inspect(Some(&out))?.get(key) != Some(action) {
        return Err(Issue::InvalidChange);
    }
    Ok(out)
}

pub(super) fn changed_key(
    before: Option<&str>,
    after: Option<&str>,
    op: Operation,
) -> Result<Key, Issue> {
    let (old, new) = match op {
        Operation::Save => (before, after),
        Operation::Undo => (after, before),
    };
    let new = new.ok_or(Issue::InvalidChange)?;
    let candidate = inspect(Some(new))?;
    let source = inspect(old)?;
    for key in Key::EDITABLE {
        if let Some(action) = candidate.get(key)
            && source.get(key) != Some(action)
            && render(old, key, action)?.as_str() == new
        {
            return Ok(key);
        }
    }
    Err(Issue::InvalidChange)
}

pub fn validate_change(before: Option<&str>, after: Option<&str>) -> Result<(), String> {
    changed_key(before, after, Operation::Save)
        .or_else(|_| changed_key(before, after, Operation::Undo))
        .map(|_| ())
        .map_err(|e| e.to_string())
}
