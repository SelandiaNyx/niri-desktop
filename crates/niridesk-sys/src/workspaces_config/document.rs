//! Source ranges for a single named workspace change. Only a whole line
//! sequence with the exact generated spelling can be removed or replaced.
//! Unmanaged nodes, comments and custom child properties survive verbatim,
//! even when they live between otherwise valid Studio markers.

use super::{
    NAMED_WORKSPACES_BEGIN_MARKER as BEGIN, NAMED_WORKSPACES_END_MARKER as END,
    NAMED_WORKSPACES_FILE_HEADER as HEADER, NamedWorkspaceSpec as Item, SystemOpsError as Error,
    render_named_workspaces_block as render, validate_named_workspaces,
};
use crate::niri::{
    includes::parse,
    managed_leaf::{Block, block},
};
use std::{collections::HashSet, ops::Range};

fn invalid() -> Error {
    Error::Validation("workspace-format".into())
}

fn eol(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

fn generated(item: &Item, eol: &str) -> String {
    let rendered = render(std::slice::from_ref(item));
    rendered[BEGIN.len() + 1..rendered.len() - END.len() - 1].replace('\n', eol)
}

#[derive(Clone)]
pub struct Row {
    pub(super) item: Item,
    span: Option<Range<usize>>,
}

impl Row {
    pub fn item(&self) -> &Item {
        &self.item
    }
    pub fn editable(&self) -> bool {
        self.span.is_some()
    }
}

pub(super) struct Document {
    pub rows: Vec<Row>,
    block: Option<Block>,
}

#[derive(Clone)]
pub(super) struct Diff {
    pub before: Option<Item>,
    pub after: Option<Item>,
}

pub(super) fn declared(text: &str) -> Result<Vec<String>, std::io::Error> {
    let doc = parse(text)?;
    doc.nodes()
        .iter()
        .filter(|node| node.name().value() == "workspace")
        .map(|node| {
            node.get(0)
                .and_then(|entry| entry.value().as_string())
                .map(str::to_owned)
                .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidData))
        })
        .collect()
}

impl Document {
    pub(super) fn parse(text: &str) -> Result<Self, Error> {
        let block = block(text, BEGIN, END).map_err(|_| invalid())?;
        let doc = parse(text).map_err(|_| invalid())?;
        let mut rows = Vec::new();
        let mut seen = HashSet::new();
        for node in doc
            .nodes()
            .iter()
            .filter(|node| node.name().value() == "workspace")
        {
            if rows.len() >= 256 {
                return Err(invalid());
            }
            let name = node
                .get(0)
                .and_then(|entry| entry.value().as_string())
                .ok_or_else(invalid)?;
            if !seen.insert(name.to_ascii_lowercase()) {
                return Err(invalid());
            }
            let output = node
                .children()
                .and_then(|doc| doc.get("open-on-output"))
                .and_then(|entry| entry.get(0))
                .and_then(|entry| entry.value().as_string());
            let item = Item {
                name: name.to_owned(),
                open_on_output: output.map(str::to_owned),
            };
            let at = node.span().offset();
            let span = block.as_ref().and_then(|marker| {
                if !marker.body.contains(&at)
                    || !text.get(..at)?.ends_with('\n')
                    || validate_named_workspaces(std::slice::from_ref(&item)).is_err()
                {
                    return None;
                }
                for separator in ["\n", "\r\n"] {
                    let exact = generated(&item, separator);
                    let range = at..at.checked_add(exact.len())?;
                    if range.end <= marker.body.end && text.get(range.clone()) == Some(&exact) {
                        return Some(range);
                    }
                }
                None
            });
            rows.push(Row { item, span });
        }
        Ok(Self { rows, block })
    }

    /// Preserve even an absent final newline. Start a new block after a
    /// separator outside the original bytes, or insert before the real END.
    pub(super) fn patch(
        &self,
        raw: &str,
        index: Option<usize>,
        incoming: Option<Item>,
        external: &HashSet<String>,
    ) -> Result<(String, Diff), Error> {
        let current = index
            .map(|i| self.rows.get(i).ok_or_else(invalid))
            .transpose()?;
        if incoming.as_ref() == current.map(|row| &row.item) {
            return Err(Error::Validation("workspace-unchanged".into()));
        }
        if let Some(item) = &incoming {
            validate_named_workspaces(std::slice::from_ref(item))?;
            if external.contains(&item.name.to_ascii_lowercase())
                || self.rows.iter().enumerate().any(|(i, row)| {
                    index != Some(i) && row.item.name.eq_ignore_ascii_case(&item.name)
                })
            {
                return Err(Error::Validation("workspace-duplicate".into()));
            }
        }
        let mut next = raw.to_owned();
        let separator = eol(raw);
        if let Some(row) = current {
            let span = row.span.clone().ok_or_else(invalid)?;
            let old = raw.get(span.clone()).ok_or_else(invalid)?;
            let replacement = incoming
                .as_ref()
                .map(|item| generated(item, eol(old)))
                .unwrap_or_default();
            next.replace_range(span, &replacement);
        } else {
            let item = incoming.as_ref().ok_or_else(invalid)?;
            if self.rows.iter().filter(|r| r.editable()).count() >= super::MAX_NAMED_WORKSPACES {
                return Err(Error::Validation("workspace-limit".into()));
            }
            if let Some(marker) = &self.block {
                next.insert_str(marker.body.end, &generated(item, separator));
            } else {
                if raw.is_empty() {
                    next.push_str(HEADER);
                }
                let ended = next.ends_with('\n');
                if !ended {
                    next.push_str(separator);
                }
                let block = render(std::slice::from_ref(item)).replace('\n', separator);
                next.push_str(if ended {
                    &block
                } else {
                    block.trim_end_matches(['\r', '\n'])
                });
            }
        }
        let verified = Self::parse(&next)?;
        if let Some(item) = &incoming
            && !verified
                .rows
                .iter()
                .any(|r| r.item == *item && r.editable())
        {
            return Err(invalid());
        }
        Ok((
            next,
            Diff {
                before: current.map(|row| row.item.clone()),
                after: incoming,
            },
        ))
    }

    /// A raw editor shares the same history. Offer its inverse on this
    /// card only if the entire current file is exactly the result of one
    /// approved row operation on the candidate previous file.
    pub(super) fn inverse(
        &self,
        current: &str,
        old: &str,
        external: &HashSet<String>,
    ) -> Option<Diff> {
        let original = Self::parse(old).ok()?;
        let left = &original.rows;
        let right = &self.rows;
        let boundary = left
            .iter()
            .zip(right)
            .take_while(|(a, b)| a.item == b.item)
            .count();
        let incoming = right.get(boundary).map(|row| row.item.clone());
        let (index, entry) = match right.len().cmp(&left.len()) {
            std::cmp::Ordering::Greater => (None, incoming),
            std::cmp::Ordering::Less => (Some(boundary), None),
            std::cmp::Ordering::Equal => (Some(boundary), incoming),
        };
        let (replay, diff) = original.patch(old, index, entry, external).ok()?;
        if replay != current
            || diff
                .before
                .as_ref()
                .is_some_and(|v| external.contains(&v.name.to_ascii_lowercase()))
        {
            return None;
        }
        Some(Diff {
            before: diff.after,
            after: diff.before,
        })
    }
}

pub(super) fn list(text: &str) -> Result<Vec<Item>, Error> {
    let parsed = Document::parse(text)?;
    Ok(parsed.rows.into_iter().map(|r| r.item).collect())
}

pub(super) fn render_complete(text: &str, items: &[Item]) -> Option<String> {
    validate_named_workspaces(items).ok()?;
    let existing = Document::parse(text).ok()?;
    let managed = existing
        .rows
        .iter()
        .filter(|r| r.editable())
        .map(|r| r.item.clone())
        .collect::<Vec<_>>();
    let separator = eol(text);
    let mut out = text.to_owned();
    let rendered = render(items).replace('\n', separator);
    if let Some(bounds) = existing.block {
        if text.get(bounds.all.clone())? != render(&managed).replace('\n', separator) {
            return None;
        }
        out.replace_range(bounds.all, &rendered);
    } else if !items.is_empty() {
        if out.is_empty() {
            out.push_str(HEADER);
        }
        if !out.ends_with('\n') {
            out.push_str(separator);
        }
        out.push_str(&rendered);
    }
    Document::parse(&out).ok()?;
    Some(out)
}
