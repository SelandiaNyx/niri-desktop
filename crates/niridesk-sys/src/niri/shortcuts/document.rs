//! Edit one exact, generated spawn line, including in a legacy local file.
//! The AST proves that the node is active and the spelling proves ownership.
//! Unknown options, slash-dashed nodes, comments and native hand-written
//! actions have no editable range. Raw-editor history must replay byte for byte.

use super::{
    CUSTOM_BINDS_BEGIN_MARKER as BEGIN, CUSTOM_BINDS_END_MARKER as END, CustomKeybindEntry as Item,
    Issue, sanitize_overlay_title, validate::validate_custom_entry,
};
use crate::niri::{
    includes::parse,
    kdl_keybinds::Lines,
    managed_leaf::{self, Block},
};
use kdl::KdlNode;
use std::ops::Range;

const HEADER: &str = "// NiriDesk Studio custom shortcuts. Only generated spawn lines inside the markers are managed.\n";

pub(super) fn markers(text: &str) -> Result<Option<Block>, Issue> {
    managed_leaf::block(text, BEGIN, END).map_err(|_| Issue::Format)
}

fn eol(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

fn quoted(value: &str) -> String {
    format!(
        "\"{}\"",
        value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\t', "\\t")
    )
}

fn render(item: &Item, separator: &str) -> String {
    let mut line = format!("    {}", item.chord);
    if item.allow_when_locked {
        line.push_str(" allow-when-locked=true")
    }
    if !item.title.is_empty() {
        line.push_str(" hotkey-overlay-title=");
        line.push_str(&quoted(&item.title));
    }
    line.push_str(" { spawn");
    for arg in &item.command {
        line.push(' ');
        line.push_str(&quoted(arg))
    }
    line.push_str("; }");
    line.push_str(separator);
    line
}

struct Owned {
    item: Item,
    span: Range<usize>,
    line: usize,
}

impl Owned {
    fn read(text: &str, node: &KdlNode, block: &Block, lines: &mut Lines<'_>) -> Option<Self> {
        let at = node.span().offset();
        let start = at.checked_sub(4)?;
        if !block.body.contains(&start) || !text.get(..start)?.ends_with('\n') {
            return None;
        }
        let [action] = node.children()?.nodes() else {
            return None;
        };
        if action.name().value() != "spawn" || action.entries().len() > super::MAX_COMMAND_ARGS {
            return None;
        }
        let command = action
            .entries()
            .iter()
            .map(|arg| arg.value().as_string().map(str::to_owned))
            .collect::<Option<Vec<_>>>()?;
        let item = Item {
            chord: node.name().value().to_owned(),
            title: node
                .get("hotkey-overlay-title")
                .and_then(|e| e.value().as_string())
                .unwrap_or_default()
                .to_owned(),
            allow_when_locked: node
                .get("allow-when-locked")
                .and_then(|e| e.value().as_bool())
                .unwrap_or(false),
            command,
        };
        validate_custom_entry(&item).ok()?;
        if item.title != sanitize_overlay_title(&item.title)
            || item.command_for_editor().len() > super::MAX_COMMAND_RAW_BYTES
        {
            return None;
        }
        for sep in ["\n", "\r\n"] {
            let expected = render(&item, sep);
            let span = start..start.checked_add(expected.len())?;
            if span.end <= block.body.end && text.get(span.clone()) == Some(expected.as_str()) {
                return Some(Self {
                    item,
                    span,
                    line: lines.at(at),
                });
            }
        }
        None
    }
}

#[derive(Clone)]
pub(super) struct Diff {
    pub before: Option<Item>,
    pub after: Option<Item>,
    pub index: Option<usize>,
}

pub(super) struct Document {
    rows: Vec<Owned>,
    insertion: Option<usize>,
}

impl Document {
    pub fn parse(text: &str) -> Result<Self, Issue> {
        let doc = parse(text).map_err(|_| Issue::Format)?;
        let mut binds = doc
            .nodes()
            .iter()
            .filter(|node| node.name().value() == "binds");
        let Some(block) = markers(text)? else {
            // Niri rejects a second top-level binds section in one file.
            // A manual section does not confer permission to insert into it.
            if binds.next().is_some() {
                return Err(Issue::Manual);
            }
            return Ok(Self {
                rows: Vec::new(),
                insertion: None,
            });
        };
        let group = binds.next().ok_or(Issue::Format)?;
        let inside = doc
            .nodes()
            .iter()
            .filter(|n| block.body.contains(&n.span().offset()))
            .count();
        let body = text.get(block.body.clone()).ok_or(Issue::Format)?;
        if binds.next().is_some()
            || inside != 1
            || group.span().offset() != block.body.start
            || !(body.starts_with("binds {\n") || body.starts_with("binds {\r\n"))
        {
            return Err(Issue::Format);
        }
        let closing = body
            .strip_suffix("}\r\n")
            .or_else(|| body.strip_suffix("}\n"))
            .filter(|s| s.ends_with('\n'))
            .ok_or(Issue::Format)?;
        let insertion = block.body.start + closing.len();
        // Require the final brace of this exact group. A closing brace in
        // trailing commentary cannot be used as an insertion point.
        if group.span().offset() + group.span().len() != insertion + 1 {
            return Err(Issue::Format);
        }
        let entries = group.children().ok_or(Issue::Format)?;
        let mut lines = Lines::new(text);
        let rows = entries
            .nodes()
            .iter()
            .filter_map(|node| Owned::read(text, node, &block, &mut lines))
            .collect();
        Ok(Self {
            rows,
            insertion: Some(insertion),
        })
    }

    pub fn items(&self) -> impl ExactSizeIterator<Item = &Item> {
        self.rows.iter().map(|row| &row.item)
    }
    pub fn owner(&self, line: usize, chord: &str) -> Option<usize> {
        let at = self.rows.binary_search_by_key(&line, |row| row.line).ok()?;
        (self.rows[at].item.chord == chord).then_some(at)
    }

    pub fn patch(
        &self,
        raw: &str,
        index: Option<usize>,
        replacement: Option<Item>,
    ) -> Result<(String, Diff), Issue> {
        let current = index
            .map(|i| self.rows.get(i).ok_or(Issue::Changed))
            .transpose()?;
        let before = current.map(|row| row.item.clone());
        if before == replacement {
            return Err(Issue::Unchanged);
        }
        if let Some(item) = &replacement {
            validate_custom_entry(item).map_err(|_| Issue::Command)?;
            if item.title != sanitize_overlay_title(&item.title) {
                return Err(Issue::Title);
            }
        }
        let mut text = raw.to_owned();
        let separator = eol(raw);
        if let Some(row) = current {
            let old = raw.get(row.span.clone()).ok_or(Issue::Changed)?;
            let line = replacement
                .as_ref()
                .map(|v| render(v, eol(old)))
                .unwrap_or_default();
            text.replace_range(row.span.clone(), &line);
        } else {
            let item = replacement.as_ref().ok_or(Issue::Unchanged)?;
            let line = render(item, separator);
            if let Some(at) = self.insertion {
                text.insert_str(at, &line)
            } else {
                if text.is_empty() {
                    text.push_str(HEADER)
                }
                let ended = text.ends_with('\n');
                if !ended {
                    text.push_str(separator)
                }
                text.push_str(BEGIN);
                text.push_str(separator);
                text.push_str("binds {");
                text.push_str(separator);
                text.push_str(&line);
                text.push('}');
                text.push_str(separator);
                text.push_str(END);
                if ended {
                    text.push_str(separator)
                }
            }
        }
        // Anonymous parser losses must never be saved. In particular, a
        // multiline literal or slash-dash cannot swallow a proposed edit.
        let next = Self::parse(&text)?;
        let mut expected = self.items().collect::<Vec<_>>();
        match (index, replacement.as_ref()) {
            (Some(i), Some(new)) => expected[i] = new,
            (Some(i), None) => {
                expected.remove(i);
            }
            (None, Some(new)) => expected.push(new),
            (None, None) => return Err(Issue::Unchanged),
        }
        if !next.items().eq(expected) {
            return Err(Issue::Format);
        }
        Ok((
            text,
            Diff {
                before,
                after: replacement,
                index,
            },
        ))
    }

    pub fn inverse(&self, current: &str, old: &str) -> Option<Diff> {
        let original = Self::parse(old).ok()?;
        let boundary = original
            .items()
            .zip(self.items())
            .take_while(|(old, new)| old == new)
            .count();
        let incoming = self.rows.get(boundary).map(|r| r.item.clone());
        let (index, replacement) = match self.rows.len().cmp(&original.rows.len()) {
            std::cmp::Ordering::Greater => (None, incoming),
            std::cmp::Ordering::Less => (Some(boundary), None),
            std::cmp::Ordering::Equal => (Some(boundary), incoming),
        };
        let (replayed, diff) = original.patch(old, index, replacement).ok()?;
        if replayed != current {
            return None;
        }
        Some(Diff {
            index: diff.after.as_ref().map(|_| boundary),
            before: diff.after,
            after: diff.before,
        })
    }
}
