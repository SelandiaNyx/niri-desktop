//! Reject truncated/ambiguous INI and damaged managed blocks before rendering.
//! A syntactically invalid flag block must never swallow a hand-written option.
//! Section-aware edits preserve original bytes, spacing and CRLF elsewhere.

use super::super::{
    ELECTRON_IME_BEGIN_MARKER as BEGIN, ELECTRON_IME_END_MARKER as END,
    ELECTRON_WAYLAND_IME_FLAGS as FLAGS, ini_primitives::parse_fcitx_bool,
};
use super::*;

pub(super) fn text(input: &str) -> Result<()> {
    if input.len() > LIMIT {
        return Err(Problem::TooLarge);
    }
    if input
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
        || input
            .split_inclusive('\n')
            .any(|s| s.strip_suffix("\r\n").unwrap_or(s).contains('\r'))
    {
        return Err(Problem::InvalidText);
    }
    Ok(())
}

pub(super) fn existing(slot: Slot, input: &str) -> Result<()> {
    if Slot::FLAGS.contains(&slot) {
        return block(input).map(|_| ());
    }
    let mut section = "";
    let mut keys = BTreeSet::new();
    let mut sections = BTreeSet::new();
    for line in input.lines().map(str::trim) {
        if line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        if line.starts_with('[') {
            let name = header(line).ok_or(Problem::InvalidFormat)?;
            if name.trim() != name
                || name.is_empty()
                || name.contains(['[', ']'])
                || !sections.insert(name)
            {
                return Err(Problem::InvalidFormat);
            }
            section = name;
            continue;
        }
        let (key, value) = entry(line).ok_or(Problem::InvalidFormat)?;
        if key.is_empty() || key.contains(['[', ']']) || !keys.insert((section, key)) {
            return Err(Problem::InvalidFormat);
        }
        match (slot, section, key) {
            (Slot::Pinyin, "", "CloudPinyinEnabled" | "Prediction" | "SymbolsEnabled")
            | (Slot::Pinyin, "Fuzzy", "C_CH")
                if parse_fcitx_bool(value).is_none() =>
            {
                return Err(Problem::InvalidFormat);
            }
            // A legacy [Pinyin] key can shadow the real root entry in older
            // clients. Do not choose a recipient or enable cloud by accident.
            (Slot::Pinyin, "Pinyin", "CloudPinyinEnabled") => return Err(Problem::InvalidFormat),
            (Slot::CloudPinyin, "", "Backend") if value.is_empty() => {
                return Err(Problem::InvalidFormat);
            }
            _ => (),
        }
    }
    if slot == Slot::Profile {
        super::super::profile::validate(input).map_err(|_| Problem::InvalidFormat)?;
    }
    Ok(())
}

fn header(line: &str) -> Option<&str> {
    line.strip_prefix('[')?.strip_suffix(']')
}
fn entry(line: &str) -> Option<(&str, &str)> {
    if line.starts_with(['#', ';']) {
        return None;
    }
    line.split_once('=')
        .map(|(key, val)| (key.trim(), val.trim()))
}

pub(in crate::fcitx5_manager) fn get<'a>(
    input: &'a str,
    section: &str,
    key: &str,
) -> Option<&'a str> {
    let mut current = "";
    for line in input.lines().map(str::trim) {
        if let Some(name) = header(line) {
            current = name;
        } else if current == section
            && let Some((k, v)) = entry(line)
            && k == key
        {
            return Some(v);
        }
    }
    None
}

/// Replace exactly one key. Insert into the correct section only when a
/// control was actually changed. Never normalize other keys or line endings.
pub(in crate::fcitx5_manager) fn put(
    input: &str,
    section: &str,
    key: &str,
    value: Option<&str>,
) -> String {
    let eol = if input.contains("\r\n") { "\r\n" } else { "\n" };
    let mut offset = 0;
    let mut current = "";
    let mut insertion = section.is_empty().then_some(0);
    let mut out = input.to_owned();
    for raw in input.split_inclusive('\n') {
        let line = raw.trim();
        if let Some(name) = header(line) {
            current = name;
        } else if current == section && entry(line).is_some_and(|(k, _)| k == key) {
            if let Some(val) = value {
                let body = raw.trim_end_matches(['\r', '\n']);
                // Replace just the value. Even the selected line may
                // have intentional indentation, spacing or a trailing tab.
                if let Some((_, previous)) = body.split_once('=') {
                    let start = offset + body.len() - previous.trim_start().len();
                    out.replace_range(start..start + previous.trim().len(), val);
                }
            } else {
                out.replace_range(offset..offset + raw.len(), "");
            }
            return out;
        }
        offset += raw.len();
        if current == section {
            insertion = Some(offset);
        }
    }
    if let Some(val) = value {
        let at = insertion.unwrap_or(out.len());
        let mut patch = String::new();
        if at > 0 && !out[..at].ends_with('\n') {
            patch.push_str(eol);
        }
        if insertion.is_none() {
            patch.push_str(&format!("[{section}]{eol}"));
        }
        patch.push_str(&format!("{key}={val}{eol}"));
        out.insert_str(at, &patch);
    }
    out
}

fn block(input: &str) -> Result<Option<std::ops::Range<usize>>> {
    let mut begin = None;
    let mut found = None;
    let mut seen = BTreeSet::new();
    let mut offset = 0;
    for raw in input.split_inclusive('\n') {
        match raw.trim() {
            BEGIN if begin.is_none() && found.is_none() => begin = Some(offset),
            END if begin.is_some() && seen.len() == FLAGS.len() => {
                let start = begin.take().ok_or(Problem::InvalidFormat)?;
                found = Some(start..offset + raw.len());
            }
            BEGIN | END => return Err(Problem::InvalidFormat),
            flag if begin.is_some() && (!FLAGS.contains(&flag) || !seen.insert(flag)) => {
                return Err(Problem::InvalidFormat);
            }
            _ => (),
        }
        offset += raw.len();
    }
    if begin.is_some() {
        return Err(Problem::InvalidFormat);
    }
    Ok(found)
}

pub(super) fn managed(input: &str) -> Result<bool> {
    Ok(block(input)?.is_some())
}

pub(super) fn flags(input: &str, enabled: bool) -> Result<String> {
    let mut out = input.to_owned();
    match (block(input)?, enabled) {
        (Some(range), false) => out.replace_range(range, ""),
        (None, true) => {
            // A user setting outside our delimiters is authoritative. Do
            // not silently duplicate or contradict a hand-written flag.
            if input.lines().map(str::trim).any(|line| {
                line.starts_with("--wayland-text-input-version")
                    || line.starts_with("--enable-wayland-ime")
                    || line.starts_with("--disable-wayland-ime")
            }) {
                return Err(Problem::InvalidFormat);
            }
            let eol = if input.contains("\r\n") { "\r\n" } else { "\n" };
            if !out.is_empty() && !out.ends_with('\n') {
                out.push_str(eol);
            }
            for line in std::iter::once(BEGIN)
                .chain(FLAGS.iter().copied())
                .chain(std::iter::once(END))
            {
                out.push_str(line);
                out.push_str(eol);
            }
        }
        _ => (),
    }
    Ok(out)
}
