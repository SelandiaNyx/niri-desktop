//! Lossless patches for the mixed files. Generated resources require an exact
//! match or a bound publication receipt. A header alone never grants ownership.
//! No line outside approved keys or the mpv block is normalized or deleted.

use super::{App, Issue, LIMIT, Target, targets::Format};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn safe(s: &str) -> Result<(), Issue> {
    if s.len() > LIMIT
        || s.chars().any(|c| {
            c.is_control() && !matches!(c, '\r' | '\n' | '\t')
                || crate::text_sanitize::is_bidi_or_invisible_format(c)
                || matches!(c, '\u{2028}' | '\u{2029}')
        })
        || s.replace("\r\n", "").contains('\r')
        || s.lines().count() > 8192
    {
        return Err(Issue::Custom);
    }
    Ok(())
}

fn ending(src: &str) -> Result<&'static str, Issue> {
    if src.contains("\r\n") {
        if src.replace("\r\n", "").contains('\n') {
            return Err(Issue::Custom);
        }
        Ok("\r\n")
    } else {
        Ok("\n")
    }
}

fn finish(lines: Vec<String>, src: &str) -> Result<String, Issue> {
    let nl = ending(src)?;
    let mut text = lines.join(nl);
    if src.is_empty() || src.ends_with('\n') {
        text.push_str(nl)
    }
    Ok(text)
}

type Group<'a> = BTreeMap<&'a str, &'a str>;
type Settings<'a> = BTreeMap<&'a str, Group<'a>>;
fn requested(text: &str) -> Result<Settings<'_>, Issue> {
    let mut sections = Settings::new();
    let mut section = "";
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            section = name;
            continue;
        }
        let (key, value) = line.split_once('=').ok_or(Issue::InvalidTheme)?;
        let key = key.trim();
        // Preserve toolkit style engines and desktop integrations. They
        // affect unrelated applications and may be unavailable on this host.
        if matches!(key, "widgetStyle" | "style" | "standard_dialogs") {
            continue;
        }
        if sections
            .entry(section)
            .or_default()
            .insert(key, value)
            .is_some()
        {
            return Err(Issue::InvalidTheme);
        }
    }
    if sections.is_empty() {
        return Err(Issue::InvalidTheme);
    }
    Ok(sections)
}

fn line(key: &str, val: &str, flat: bool) -> String {
    if flat {
        format!("{key} = {}", val.trim())
    } else {
        format!("{key}={val}")
    }
}

fn ini(src: &str, asset: &str, flat: bool) -> Result<String, Issue> {
    let mut plan = requested(asset)?;
    let mut result = Vec::new();
    let mut section = "";
    let mut seen = BTreeSet::new();
    let mut keys = BTreeSet::new();
    let flush = |key: &str, plan: &mut Settings<'_>, lines: &mut Vec<String>| {
        if let Some(missing) = plan.remove(key) {
            for (k, v) in missing {
                lines.push(line(k, v, flat));
            }
        }
    };
    for raw in src.lines() {
        let text = raw.trim();
        if text.is_empty() || text.starts_with(['#', ';']) {
            result.push(raw.to_owned());
            continue;
        }
        if text.starts_with('[') {
            let name = text
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .ok_or(Issue::Custom)?;
            if flat
                || name.is_empty()
                || name.contains(['[', ']'])
                || name.trim() != name
                || !seen.insert(name.to_ascii_lowercase())
                || plan
                    .keys()
                    .any(|s| s.eq_ignore_ascii_case(name) && *s != name)
            {
                return Err(Issue::Custom);
            }
            flush(section, &mut plan, &mut result);
            section = name;
            keys.clear();
            result.push(raw.to_owned());
            continue;
        }
        // Multiline, localized or immutable KConfig keys can alias ordinary
        // ones. Decline ambiguous keys and duplicate directives in a group.
        if text.ends_with('\\') {
            return Err(Issue::Custom);
        }
        let (prefix, old) = raw.split_once('=').ok_or(Issue::Custom)?;
        let key = prefix.trim();
        if key.is_empty() || key.contains(['[', ']']) || !keys.insert(key.to_ascii_lowercase()) {
            return Err(Issue::Custom);
        }
        let Some(group) = plan.get_mut(section) else {
            if !flat && section.is_empty() {
                return Err(Issue::Custom);
            }
            result.push(raw.to_owned());
            continue;
        };
        if let Some(value) = group.remove(key) {
            if old.contains(['#', ';']) && old.trim() != value.trim() {
                return Err(Issue::Custom);
            }
            let leading = &old[..old.len() - old.trim_start().len()];
            let tail = if old.trim().is_empty() {
                ""
            } else {
                &old[old.trim_end().len()..]
            };
            result.push(format!("{prefix}={leading}{}{tail}", value.trim()));
        } else {
            if group.keys().any(|s| s.eq_ignore_ascii_case(key)) {
                return Err(Issue::Custom);
            }
            result.push(raw.to_owned());
        }
    }
    flush(section, &mut plan, &mut result);
    for (section, missing) in plan {
        result.push(format!("[{section}]"));
        for (key, value) in missing {
            result.push(line(key, value, flat));
        }
    }
    finish(result, src)
}

const START: &str = "# >>> niridesk-design (managed appearance block) >>>";
const END: &str = "# <<< niridesk-design <<<";

fn block(src: &str, asset: &str, known: &impl Fn(&str) -> bool) -> Result<String, Issue> {
    if !asset.starts_with(START) || !asset.trim_end().ends_with(END) {
        return Err(Issue::InvalidTheme);
    }
    let ours = requested(asset)?;
    let keys = ours.get("").ok_or(Issue::InvalidTheme)?;
    let mut before = Vec::new();
    let mut prior = Vec::new();
    let mut after = Vec::new();
    let mut inside = false;
    let mut closed = false;
    let mut profile = false;
    for raw in src.lines() {
        let line = raw.trim();
        if raw == START {
            if closed || inside || profile {
                return Err(Issue::Custom);
            }
            inside = true;
        } else if raw == END {
            if !inside {
                return Err(Issue::Custom);
            }
            closed = true;
            inside = false;
            prior.push(raw);
            continue;
        } else if line.contains("niridesk-design") && !line.starts_with("# Generated by ") {
            return Err(Issue::Custom);
        }
        if inside {
            prior.push(raw);
            continue;
        }
        if line.starts_with('[') {
            profile = true;
        }
        if !line.is_empty() && !line.starts_with('#') {
            let key = line
                .split_once('=')
                .map_or(line, |v| v.0)
                .trim()
                .trim_start_matches('-');
            if keys.contains_key(key) || key == "include" || line.ends_with('\\') {
                return Err(Issue::Custom);
            }
        }
        if closed || profile {
            after.push(raw.to_owned());
        } else {
            before.push(raw.to_owned());
        }
    }
    if inside {
        return Err(Issue::Custom);
    }
    if closed {
        let old = prior.join("\n") + "\n";
        if old != asset && !known(&old) {
            return Err(Issue::Custom);
        }
    }
    before.extend(asset.lines().map(str::to_string));
    before.extend(after);
    finish(before, src)
}

pub(super) fn compose(
    target: Target,
    old: Option<&str>,
    asset: &str,
    managed: bool,
    known: impl Fn(&str) -> bool,
) -> Result<String, Issue> {
    safe(asset)?;
    if asset.is_empty() {
        return Err(Issue::InvalidTheme);
    }
    match target.app() {
        App::Alacritty | App::Yazi => {
            toml::from_str::<toml::Table>(asset).map_err(|_| Issue::InvalidTheme)?;
        }
        App::Niri => {
            crate::niri::includes::parse(asset).map_err(|_| Issue::InvalidTheme)?;
        }
        _ => {}
    }
    let old = old.unwrap_or_default();
    safe(old)?;
    let text = match target.format {
        Format::Ini | Format::Btop => ini(old, asset, target.format == Format::Btop)?,
        Format::Block => block(old, asset, &|prior| managed || known(prior))?,
        Format::Whole if old.is_empty() || managed || old == asset || known(old) => {
            asset.to_owned()
        }
        Format::Whole => return Err(Issue::Custom),
    };
    safe(&text)?;
    Ok(text)
}
