//! A terminal profile contains only literal Alacritty color values. For
//! import, bind the exact quoted bytes to their parsed table and compare the
//! entire expected TOML tree after editing. Never install a command or import
//! directive from the source, or mistake text inside a script for a table.

use super::{Fields, invalid};
use serde_json::Value;
use std::{collections::BTreeMap, io, ops::Range};

fn allowed(key: &str) -> bool {
    let Some((section, name)) = key.rsplit_once('.') else {
        return false;
    };
    match section {
        "normal" | "bright" | "dim" => matches!(
            name,
            "black" | "red" | "green" | "yellow" | "blue" | "magenta" | "cyan" | "white"
        ),
        "primary"
        | "search.matches"
        | "search.focused_match"
        | "hints.start"
        | "hints.end"
        | "line_indicator"
        | "footer_bar" => matches!(name, "foreground" | "background"),
        "cursor" | "vi_mode_cursor" => matches!(name, "cursor" | "text"),
        "selection" => matches!(name, "background" | "text"),
        _ => false,
    }
}
fn color(text: &str) -> bool {
    text.len() == 7
        && text
            .strip_prefix('#')
            .is_some_and(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub(super) fn validate(fields: &Fields) -> io::Result<()> {
    if fields
        .iter()
        .all(|(key, v)| allowed(key) && v.as_str().is_some_and(color))
    {
        Ok(())
    } else {
        Err(invalid())
    }
}

fn parse(text: &str) -> io::Result<toml::Value> {
    // Prevent nested inline-table and dotted-key recursion before entering
    // the parser. Ambiguous multiline syntax remains local and read-only.
    if text.matches(['[', '{']).count() > 96
        || text
            .lines()
            .any(|s| s.len() > 4096 || s.matches('.').count() > 32)
        || text.contains("\"\"\"")
        || text.contains("'''")
    {
        return Err(invalid());
    }
    text.parse().map_err(|_| invalid())
}

fn locate<'a>(tree: &'a mut toml::Value, key: &str) -> Option<&'a mut toml::Value> {
    let mut value = tree.get_mut("colors")?;
    for label in key.split('.') {
        value = value.get_mut(label)?;
    }
    Some(value)
}

struct Profile {
    parsed: toml::Value,
    values: Fields,
    ranges: BTreeMap<String, Range<usize>>,
}
fn scan(text: &str) -> io::Result<Profile> {
    let mut parsed = parse(text)?;
    let mut values = Fields::new();
    let mut ranges = BTreeMap::new();
    let mut section = None;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let left = line.trim_start();
        if left.starts_with('[') {
            section = left
                .strip_prefix("[colors.")
                .and_then(|s| s.split_once(']'))
                .map(|(s, _)| s);
            continue;
        }
        let Some((name, raw)) = left.split_once('=') else {
            continue;
        };
        let Some(group) = section else { continue };
        let key = format!("{}.{}", group, name.trim());
        if !allowed(&key) {
            continue;
        }
        let rhs = raw.trim_start();
        let Some(value) = locate(&mut parsed, &key).and_then(|v| v.as_str()) else {
            continue;
        };
        if !color(value)
            || !['\'', '"']
                .iter()
                .any(|q| rhs.starts_with(&format!("{q}{value}{q}")))
        {
            continue;
        }
        let at = start + line.len() - rhs.len() + 1;
        if ranges.insert(key.clone(), at..at + 7).is_some() {
            return Err(invalid());
        }
        values.insert(key, Value::String(value.to_owned()));
    }
    Ok(Profile {
        parsed,
        values,
        ranges,
    })
}

pub(super) fn project(text: &str) -> io::Result<Fields> {
    Ok(scan(text)?.values)
}

pub(super) fn patch(text: &str, fields: &Fields) -> io::Result<String> {
    validate(fields)?;
    let Profile {
        mut parsed, ranges, ..
    } = scan(text)?;
    let mut out = text.to_owned();
    for (key, color) in fields {
        let value = color.as_str().ok_or_else(invalid)?;
        let range = ranges.get(key).ok_or_else(invalid)?;
        *locate(&mut parsed, key).ok_or_else(invalid)? = toml::Value::String(value.to_owned());
        // Equal-width hex literals leave all other byte offsets intact.
        out.replace_range(range.clone(), value);
    }
    if parse(&out)? != parsed {
        return Err(invalid());
    }
    Ok(out)
}
