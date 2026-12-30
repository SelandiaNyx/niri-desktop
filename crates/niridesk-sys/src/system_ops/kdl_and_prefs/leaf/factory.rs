//! Factory defaults for an existing, possibly hand-edited desktop leaf.
//! Only form-owned declarations have an inverse. No surrounding lines,
//! commands, comments or arbitrary KDL go into the recovery record.
//! Callers must prove a complete forward replay before accepting an inverse.

use super::super::desktop_kdl::HEADER;
use super::{Issue, Key, Value, read, spans};
use crate::DesktopSettingsKdl;
use kdl::KdlDocument;
use serde::{Deserialize, Serialize};
use std::ops::Range;

const MAX_PART: usize = 2048;
const MAX_FIELDS: usize = 9;

pub(crate) fn managed(src: &str) -> bool {
    src.lines().next() == Some(HEADER)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Splice {
    at: usize,
    before: String,
    after: String,
}

impl Splice {
    fn new(src: &str, span: Range<usize>, after: String) -> Result<Self, Issue> {
        let before = src.get(span.clone()).ok_or(Issue::Protected)?;
        // Numeric arguments, short color literals, plain flags and the
        // whitespace needed to put them back. Never capture an inline
        // comment, line continuation, slash-dash node or a sibling.
        if before.len() > MAX_PART
            || after.len() > MAX_PART
            || before.contains(['/', '\\'])
            || after.contains(['/', '\\'])
        {
            return Err(Issue::Protected);
        }
        Ok(Self {
            at: span.start,
            before: before.to_owned(),
            after,
        })
    }

    fn apply(&self, text: &mut String, undo: bool) -> Result<(), Issue> {
        let (old, new) = if undo {
            (&self.after, &self.before)
        } else {
            (&self.before, &self.after)
        };
        if old.len() > MAX_PART || new.len() > MAX_PART {
            return Err(Issue::Protected);
        }
        let end = self.at.checked_add(old.len()).ok_or(Issue::Protected)?;
        if text.get(self.at..end) != Some(old.as_str()) {
            return Err(Issue::Protected);
        }
        text.replace_range(self.at..end, new);
        Ok(())
    }
}

pub(crate) struct Reset {
    pub proposal: String,
    pub edits: Vec<Splice>,
    pub fields: Vec<(&'static str, String, String)>,
}

fn literal(value: &Value) -> Result<String, Issue> {
    match value {
        Value::Choice(color) if Key::Backdrop.accepts(value) => Ok(format!("\"{color}\"")),
        Value::Number(n) => Ok(n.to_string()),
        Value::On(v) => Ok(v.to_string()),
        Value::Unset => Ok("null".into()),
        _ => Err(Issue::Protected),
    }
}

fn change(
    src: &str,
    doc: &KdlDocument,
    key: Key,
    previous: &Value,
    default: &Value,
) -> Result<Splice, Issue> {
    if key == Key::Focus {
        // The switch removes this flag when disabled. Only a known
        // desktop leaf with its input group still present can restore it.
        // Do not add an input block to a user's unrelated custom layout.
        let input = spans::group(doc, &["input"])?.ok_or(Issue::Protected)?;
        if !input.nodes().is_empty() {
            return Err(Issue::Protected);
        }
        let at = input.span().offset();
        let next = spans::patch(
            src,
            key.path(),
            Some(spans::Token::Flag(" max-scroll-amount=\"0%\"")),
        )?;
        let extra = next.len().checked_sub(src.len()).ok_or(Issue::Protected)?;
        let inserted = next.get(at..at + extra).ok_or(Issue::Protected)?;
        return Splice::new(src, at..at, inserted.to_owned());
    }
    let mut path = key.path().to_vec();
    if key == Key::Shadow {
        path.push(if previous == &Value::On(true) {
            "on"
        } else {
            "off"
        });
    }
    let node = spans::get(doc, &path)?.ok_or(Issue::Protected)?;
    let name = path.last().ok_or(Issue::Protected)?;
    let number;
    let token = match default {
        Value::Number(n) => {
            number = n.to_string();
            Some(spans::Token::Arg(&number))
        }
        Value::On(true) if key == Key::Motion => None, // remove "off"
        Value::Unset => None,
        _ => return Err(Issue::Protected),
    };
    let (range, replacement) = spans::existing(src, node, name, token)?;
    Splice::new(src, range, replacement)
}

// In addition to the exact byte ranges above, prove the parser still
// sees the same ordered top-level commands, includes, outputs and rules.
// Discard the borrowed spans here, never expose them in a diff or log.
fn others<'a>(src: &'a str, doc: &KdlDocument) -> Result<Vec<&'a str>, Issue> {
    doc.nodes()
        .iter()
        .filter(|n| {
            !matches!(
                n.name().value(),
                "input" | "layout" | "animations" | "overview"
            )
        })
        .map(|n| {
            let span = n.span();
            src.get(span.offset()..span.offset() + span.len())
                .ok_or(Issue::Protected)
        })
        .collect()
}

pub(crate) fn project(src: &str) -> Result<Reset, Issue> {
    // A single explicit form edit may touch an unmarked user's document.
    // A multi-scope factory reset does not have that authority.
    if !managed(src) {
        return Err(Issue::Protected);
    }
    let doc = spans::parse(src)?;
    let d = DesktopSettingsKdl::default();
    let defaults = [
        (
            Key::Column,
            "default_column_width",
            Value::Number(d.default_column_width),
        ),
        (Key::Gaps, "gaps", Value::Number(d.gaps.into())),
        (
            Key::Ring,
            "focus_ring_width",
            Value::Number(d.focus_ring_width.into()),
        ),
        (
            Key::Focus,
            "focus_follows_mouse",
            Value::On(d.focus_follows_mouse),
        ),
        (
            Key::Motion,
            "animations_enabled",
            Value::On(d.animations_enabled),
        ),
        (
            Key::Slowdown,
            "animation_slowdown",
            Value::Number(d.animation_slowdown),
        ),
        (Key::Zoom, "overview.zoom", Value::Unset),
        (Key::Backdrop, "overview.backdrop_color", Value::Unset),
        (
            Key::Shadow,
            "overview.workspace_shadow_enabled",
            Value::Unset,
        ),
    ];
    let mut edits = Vec::new();
    let mut fields = Vec::new();
    let mut expected = Vec::new();
    let mut protected = false;
    for (key, name, default) in defaults {
        let Ok(old) = read::value(&doc, key) else {
            protected = true;
            continue;
        };
        if old == Value::Unset || old == default {
            continue;
        }
        if !key.accepts(&old) {
            protected = true;
            continue;
        }
        let Ok(edit) = change(src, &doc, key, &old, &default) else {
            // Missing focus-follows-mouse in a custom document is an
            // inherited preference, not a reason to block other fields.
            protected |= key != Key::Focus;
            continue;
        };
        edits.push(edit);
        fields.push((name, literal(&old)?, literal(&default)?));
        expected.push((key, default));
    }
    if edits.is_empty() && protected {
        return Err(Issue::Protected);
    }
    edits.sort_by_key(|edit| edit.at);
    let mut proposal = src.to_owned();
    let mut upper = src.len();
    for edit in edits.iter().rev() {
        if edit.at + edit.before.len() > upper {
            return Err(Issue::Protected);
        }
        edit.apply(&mut proposal, false)?;
        upper = edit.at;
    }
    let next = spans::parse(&proposal)?;
    if others(src, &doc)? != others(&proposal, &next)?
        || restore(&proposal, &edits)? != src
        || expected
            .iter()
            .any(|(k, target)| read::value(&next, *k).as_ref() != Ok(target))
    {
        return Err(Issue::Protected);
    }
    Ok(Reset {
        proposal,
        edits,
        fields,
    })
}

/// Offsets refer to the original. Walk left to right so each restored
/// token puts every later offset back in its original position. The
/// resulting text is untrusted until project() reproduces the receipt.
pub(crate) fn restore(current: &str, edits: &[Splice]) -> Result<String, Issue> {
    if edits.len() > MAX_FIELDS {
        return Err(Issue::Protected);
    }
    let mut text = current.to_owned();
    for edit in edits {
        edit.apply(&mut text, true)?;
    }
    Ok(text)
}
