//! Conservative GKeyFile subset for bluetoothd. Reject duplicate groups,
//! duplicate keys, inline boolean comments, localized keys, credentials
//! and lookalikes. Accepted transitions change one byte range only.
//! See BlueZ src/main.c (parse_config_bool) and GLib GKeyFile syntax.

use super::LIMIT;
use std::{collections::BTreeSet, ops::Range};

const SAMPLE: &str = "#Experimental = false";
const ACTIVE: &str = "Experimental = true";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setting {
    Template,
    Enabled,
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Issue {
    Private,
    Ambiguous,
    Unsupported,
    Missing,
}
impl std::fmt::Display for Issue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Bluetooth configuration is unavailable for editing")
    }
}
impl std::error::Error for Issue {}

struct Span {
    value: Setting,
    range: Range<usize>,
}

fn private_key(line: &str) -> bool {
    let line = line.trim_start_matches(['#', ';', ' ', '\t']);
    let Some((name, value)) = line.split_once(['=', ':']) else {
        return false;
    };
    let name = name.to_ascii_lowercase().replace([' ', '\t', '_', '-'], "");
    // BlueZ's CSIS section may hold a Set Identity Resolving Key. The
    // stock empty comment is harmless, a real or commented-out value is not.
    if name == "sirk" {
        return !value.trim().is_empty();
    }
    matches!(
        name.as_str(),
        "key"
            | "pin"
            | "pincode"
            | "passkey"
            | "passcode"
            | "credential"
            | "irk"
            | "ltk"
            | "csrk"
            | "broadcastcode"
            | "passkeycode"
            | "smpkey"
            | "linkkey"
            | "longtermkey"
            | "identityresolvingkey"
    ) || name.ends_with("password")
        || name.ends_with("secret")
        || name.ends_with("token")
}

fn field(text: &str) -> Result<Span, Issue> {
    use Issue::*;
    // Validate the whole input before trimming, including comments and
    // unknown sections. A hidden separator can change what gets reviewed.
    if text.is_empty()
        || text.len() > LIMIT
        || text.chars().any(|c| {
            (c.is_control() && !matches!(c, '\t' | '\r' | '\n'))
                || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}'
                    | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        })
    {
        return Err(Unsupported);
    }
    if crate::privacy::has_private_fields(text) || text.lines().any(private_key) {
        return Err(Private);
    }
    let mut groups = BTreeSet::new();
    let mut keys = BTreeSet::new();
    let mut selected = None;
    let mut general = false;
    let mut offset = 0;
    for raw in text.split_inclusive('\n') {
        let start = offset;
        offset += raw.len();
        let line = raw
            .strip_suffix("\r\n")
            .or_else(|| raw.strip_suffix('\n'))
            .unwrap_or(raw);
        if line.contains('\r') || line.len() > 4096 {
            return Err(Unsupported);
        }
        let value = line.trim_matches([' ', '\t']);
        if value.is_empty() {
            continue;
        }
        if value.starts_with('#') {
            let comment = value.trim_start_matches(['#', ' ', '\t']);
            if let Some((key, _)) = comment.split_once('=')
                && key.trim().eq_ignore_ascii_case("Experimental")
            {
                if selected.is_some() || !general || line != SAMPLE {
                    return Err(Ambiguous);
                }
                selected = Some(Span {
                    value: Setting::Template,
                    range: start..start + line.len(),
                });
            }
            continue;
        }
        if let Some(name) = value.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            if !identifier(name) || !groups.insert(name.to_ascii_lowercase()) {
                return Err(Ambiguous);
            }
            if name.eq_ignore_ascii_case("General") && name != "General" {
                return Err(Ambiguous);
            }
            general = name == "General";
            keys.clear();
            continue;
        }
        if groups.is_empty() {
            return Err(Unsupported);
        }
        let (key, rhs) = value.split_once('=').ok_or(Unsupported)?;
        let key = key.trim_end_matches([' ', '\t']);
        if !identifier(key) || !keys.insert(key.to_ascii_lowercase()) {
            return Err(Ambiguous);
        }
        if !key.eq_ignore_ascii_case("Experimental") {
            continue;
        }
        if !general || key != "Experimental" || selected.is_some() {
            return Err(Ambiguous);
        }
        let rhs = rhs.trim_start_matches([' ', '\t']);
        let state = match rhs {
            "true" => Setting::Enabled,
            "false" => Setting::Disabled,
            _ => return Err(Unsupported),
        };
        let end = start + line.trim_end_matches([' ', '\t']).len();
        selected = Some(Span {
            value: state,
            range: end - rhs.len()..end,
        });
    }
    selected.ok_or(Missing)
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
}

pub fn inspect(text: &str) -> Result<Setting, Issue> {
    Ok(field(text)?.value)
}

/// Exact field text for the review. Never include neighboring fields,
/// comments or the remainder of this otherwise private document.
pub fn line(text: &str) -> Result<&str, Issue> {
    let start = field(text)?.range.start;
    let row = text[..start].rfind('\n').map_or(0, |n| n + 1);
    text[row..].lines().next().ok_or(Issue::Missing)
}

/// Only enable the exact distribution template or invert the active
/// boolean. No insertion, normalization, section rewrite or new file.
pub fn render(text: &str) -> Result<String, Issue> {
    let span = field(text)?;
    let replacement = match span.value {
        Setting::Template => ACTIVE,
        Setting::Disabled => "true",
        Setting::Enabled => "false",
    };
    let mut out = text.to_owned();
    out.replace_range(span.range, replacement);
    field(&out)?;
    Ok(out)
}

/// Reverse transitions can restore the exact template only from a verified
/// receipt. The privileged Save path separately requires the forward edit.
pub fn validate_change(before: Option<&str>, after: Option<&str>) -> Result<(), String> {
    if let (Some(original), Some(proposed)) = (before, after)
        && (render(original).as_deref() == Ok(proposed)
            || inspect(proposed) == Ok(Setting::Template)
                && render(proposed).as_deref() == Ok(original))
    {
        return Ok(());
    }
    Err("invalid Bluetooth configuration change".into())
}
