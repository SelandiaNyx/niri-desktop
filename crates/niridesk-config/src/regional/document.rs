//! Narrow subset of locale.conf(5) and vconsole.conf(5). Keep byte spans
//! instead of serializing an environment map: ordering, LC_* overrides, XKB
//! hints, UTF-8 comments, quoting and final-newline style belong to the user.

use super::{Field, Issue, LIMIT, SystemTarget};
use std::{collections::BTreeSet, ops::Range};

#[derive(Clone, Debug, Eq, PartialEq)]
struct Record {
    value: String,
    content: Range<usize>,
    line: Range<usize>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Settings([Option<Record>; 3]);

impl Settings {
    pub fn get(&self, field: Field) -> Option<&str> {
        self.0[field as usize].as_ref().map(|r| r.value.as_str())
    }
}

// Filenames supplied to programs by vconsole-setup must never be options,
// paths or include expressions. Token validity alone grants no permission:
// the installed inventory must independently contain both choices.
pub(super) fn token(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 96
        && text.as_bytes()[0].is_ascii_alphanumeric()
        && !text.contains("..")
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'@' | b'+'))
}

fn assignment(line: &str) -> Result<(&str, &str, usize), Issue> {
    let (key, quoted) = line.split_once('=').ok_or(Issue::Unsupported)?;
    if key.is_empty()
        || key.len() > 64
        || !key.as_bytes()[0].is_ascii_alphabetic() && !key.starts_with('_')
        || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(Issue::Unsupported);
    }
    let (value, quote) = match quoted.as_bytes().first() {
        Some(b'"' | b'\'')
            if quoted.len() >= 2 && quoted.as_bytes().first() == quoted.as_bytes().last() =>
        {
            (&quoted[1..quoted.len() - 1], 1)
        }
        _ => (quoted, 0),
    };
    // Even ignored assignments must be single, literal values. A trailing
    // backslash or a multiline quote would change which key we are editing.
    if value.chars().any(|c| {
        c.is_control()
            || matches!(c, '\\' | '"' | '\'' | '$' | '`')
            || (quote == 0 && (c.is_whitespace() || ";&|<>()#".contains(c)))
    }) {
        return Err(Issue::Unsupported);
    }
    Ok((key, value, key.len() + 1 + quote))
}

pub fn inspect(target: SystemTarget, text: &str) -> Result<Settings, Issue> {
    if !matches!(target, SystemTarget::Locale | SystemTarget::Console)
        || text.len() > LIMIT
        // These formatting controls can move part of an assignment across
        // the visible boundary of a comment in a plain-text review.
        || text.contains(|c| matches!(c, '\0' | '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'))
    {
        return Err(Issue::Unsupported);
    }
    let mut settings = Settings::default();
    let mut seen = BTreeSet::new();
    let mut offset = 0;
    for raw in text.split_inclusive('\n') {
        let start = offset;
        offset += raw.len();
        let body = raw
            .strip_suffix("\r\n")
            .or_else(|| raw.strip_suffix('\n'))
            .unwrap_or(raw);
        if body.contains('\r') || body.trim_end().ends_with('\\') {
            return Err(Issue::Unsupported);
        }
        let line = body.trim_matches([' ', '\t']);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value, local) = assignment(line)?;
        if !seen.insert(key) {
            return Err(Issue::Duplicate);
        }
        if target == SystemTarget::Locale && key == "LC_ALL" {
            return Err(Issue::Unsupported);
        }
        let Some(field) = Field::ALL
            .into_iter()
            .find(|f| f.target() == target && f.name() == key)
        else {
            continue;
        };
        if !(value.is_empty() || token(value) || (field == Field::Keymap && value == "@kernel")) {
            return Err(Issue::Unsupported);
        }
        let edge = start + body.len() - body.trim_start_matches([' ', '\t']).len() + local;
        settings.0[field as usize] = Some(Record {
            value: value.to_owned(),
            content: edge..edge + value.len(),
            line: start..offset,
        });
    }
    Ok(settings)
}

/// None removes just this assignment. Do not delete the file or reformat a
/// neighbouring line, even when this leaves an intentionally empty file.
pub fn render(text: &str, field: Field, choice: Option<&str>) -> Result<String, Issue> {
    if choice.is_some_and(|s| !token(s)) {
        return Err(Issue::Unsupported);
    }
    let parsed = inspect(field.target(), text)?;
    if match choice {
        Some(value) => field.is_choice(parsed.get(field), value),
        None => parsed.get(field).is_none(),
    } {
        return Err(Issue::Unchanged);
    }
    let mut out = text.to_owned();
    match (&parsed.0[field as usize], choice) {
        (Some(r), Some(value)) => out.replace_range(r.content.clone(), value),
        (Some(r), None) => out.replace_range(r.line.clone(), ""),
        (None, Some(value)) => {
            let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
            if !text.is_empty() && !text.ends_with('\n') {
                out.push_str(newline);
            }
            out.push_str(field.name());
            out.push('=');
            out.push_str(value);
            out.push_str(newline);
        }
        (None, None) => return Err(Issue::Unchanged),
    }
    if out.len() > LIMIT || inspect(field.target(), &out)?.get(field) != choice {
        return Err(Issue::Unsupported);
    }
    Ok(out)
}

pub(super) fn delta(target: SystemTarget, before: &str, after: &str) -> Result<Field, Issue> {
    let old = inspect(target, before)?;
    let new = inspect(target, after)?;
    let mut keys = Field::ALL.into_iter().filter(|&f| old.get(f) != new.get(f));
    let key = keys.next().ok_or(Issue::Unchanged)?;
    if keys.next().is_some() {
        return Err(Issue::Unrelated);
    }
    // Undo must be able to put back an original quoted line, indentation,
    // empty assignment or absence of a trailing newline. A normal save is
    // always rechecked in the forward direction by Context::check.
    if !render(before, key, new.get(key)).is_ok_and(|v| v == after)
        && !render(after, key, old.get(key)).is_ok_and(|v| v == before)
    {
        return Err(Issue::Unrelated);
    }
    Ok(key)
}

pub fn validate_change(
    target: SystemTarget,
    before: Option<&str>,
    after: Option<&str>,
) -> Result<(), String> {
    delta(
        target,
        before.unwrap_or_default(),
        after.unwrap_or_default(),
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}
