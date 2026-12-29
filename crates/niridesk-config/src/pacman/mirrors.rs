//! Byte-preserving edits to literal pacman Server rows. An HTTPS row may
//! be toggled by its leading comment marker and reordered *within the same
//! uninterrupted block*. Comments, blank lines, HTTP rows, hostnames, paths,
//! spacing and line endings remain immutable. Unsupported layouts are inert.

use std::collections::BTreeMap;

use super::{MAX_BYTES, MAX_ROWS, MirrorIssue, checked_line};

#[derive(Clone, PartialEq, Eq)]
pub struct Server {
    pub url: String,
    pub enabled: bool,
    pub block: usize,
    line: usize,
}

impl Server {
    pub fn https(&self) -> bool {
        self.url.starts_with("https://")
    }
}

struct Line {
    body: String,
    end: &'static str,
    server: Option<usize>,
}

/// Strict subset of the pacman URL grammar for the elevated policy.
/// Require literal protocol, DNS name and complete placeholder segments.
/// A path is opaque and case-sensitive, never lowercased or deduplicated.
fn template(url: &str) -> bool {
    if !url.is_ascii() || url.len() > 512 {
        return false;
    }
    let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    else {
        return false;
    };
    let Some((host, path)) = rest.split_once('/') else {
        return false;
    };
    let Some((_, tld)) = host.rsplit_once('.') else {
        return false;
    };
    if host.eq_ignore_ascii_case("metadata.goog")
        || host.len() > 253
        || tld.len() < 2
        || !tld.bytes().all(|b| b.is_ascii_alphabetic())
        || [
            "local",
            "localhost",
            "internal",
            "localdomain",
            "home",
            "lan",
            "arpa",
        ]
        .iter()
        .any(|s| s.eq_ignore_ascii_case(tld))
        || host.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return false;
    }
    let (mut repo, mut arch) = (false, false);
    let path = path.strip_suffix('/').unwrap_or(path);
    for part in path.split('/') {
        match part {
            "$repo" if !repo => repo = true,
            "$arch" if !arch => arch = true,
            "" | "." | ".." => return false,
            token
                if token.bytes().all(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+' | b'~')
                }) => {}
            _ => return false,
        }
    }
    repo && arch
}

fn server(line: &str) -> Option<(&str, bool)> {
    let enabled = !line.starts_with('#');
    let line = line.strip_prefix('#').unwrap_or(line);
    let (key, url) = line.split_once('=')?;
    let url = url.trim_matches([' ', '\t']);
    (key.trim_matches([' ', '\t']) == "Server" && template(url)).then_some((url, enabled))
}

fn split(raw: &str) -> (&str, &'static str) {
    if let Some(body) = raw.strip_suffix("\r\n") {
        (body, "\r\n")
    } else if let Some(body) = raw.strip_suffix('\n') {
        (body, "\n")
    } else {
        (raw, "")
    }
}

pub struct Layout {
    lines: Vec<Line>,
    rows: Vec<Server>,
    issue: Option<MirrorIssue>,
}

impl Layout {
    /// Retain only recognizable rows for the structured preview. No raw
    /// unsupported URL, command, private header or invalid text is exposed.
    pub fn parse(text: &str) -> Self {
        let mut result = Self {
            lines: Vec::new(),
            rows: Vec::new(),
            issue: None,
        };
        if text.len() > MAX_BYTES {
            result.issue = Some(MirrorIssue::UnsupportedList);
            return result;
        }
        let mut block = 0usize;
        for (index, raw) in text.split_inclusive('\n').enumerate() {
            let (body, end) = split(raw);
            if index >= 16_384 || result.rows.len() >= MAX_ROWS || !checked_line(body) {
                result.issue = Some(MirrorIssue::UnsupportedList);
                break;
            }
            let pos = if let Some((url, enabled)) = server(body) {
                let id = result.rows.len();
                if !url.starts_with("https://") {
                    block += 1
                }
                result.rows.push(Server {
                    url: url.to_owned(),
                    enabled,
                    block,
                    line: index,
                });
                if !url.starts_with("https://") {
                    block += 1
                }
                Some(id)
            } else {
                let trimmed = body.trim_matches([' ', '\t']);
                if !trimmed.is_empty() && !trimmed.starts_with('#') {
                    result.issue = Some(MirrorIssue::UnsupportedList);
                }
                block += 1;
                None
            };
            result.lines.push(Line {
                body: body.to_owned(),
                end,
                server: pos,
            });
        }
        if result.issue.is_none() && !result.rows.iter().any(|s| s.enabled && s.https()) {
            result.issue = Some(MirrorIssue::NoActiveHttps);
        }
        result
    }

    pub fn servers(&self) -> &[Server] {
        &self.rows
    }
    pub fn issue(&self) -> Option<MirrorIssue> {
        self.issue
    }

    /// Rows can repeat. Reordering two indistinguishable bodies would create
    /// a dirty draft with no actual file delta. Preserve distinct whitespace.
    pub fn same_body(&self, a: usize, b: usize) -> bool {
        let body = |row: &Server| {
            let raw = &self.lines[row.line].body;
            raw.strip_prefix('#').unwrap_or(raw)
        };
        self.rows
            .get(a)
            .zip(self.rows.get(b))
            .is_some_and(|(a, b)| a.block == b.block && body(a) == body(b))
    }

    /// The controller supplies only row identities and desired states.
    /// URLs, comments and instruction text are never accepted from the UI.
    pub fn render(&self, order: &[(usize, bool)]) -> Result<String, MirrorIssue> {
        use MirrorIssue::UnsupportedList;
        if let Some(issue) = self.issue {
            return Err(issue);
        }
        if order.len() != self.rows.len() {
            return Err(UnsupportedList);
        }
        let mut seen = vec![false; self.rows.len()];
        let mut result = String::new();
        let mut https = false;
        for line in &self.lines {
            if let Some(slot) = line.server {
                let (id, enabled) = order[slot];
                let source = self.rows.get(id).ok_or(UnsupportedList)?;
                if std::mem::replace(&mut seen[id], true)
                    || self.rows[slot].block != source.block
                    || !source.https() && (slot != id || enabled != source.enabled)
                {
                    return Err(UnsupportedList);
                }
                https |= source.https() && enabled;
                if !enabled {
                    result.push('#')
                }
                let raw = &self.lines[source.line].body;
                result.push_str(raw.strip_prefix('#').unwrap_or(raw));
            } else {
                result.push_str(&line.body);
            }
            result.push_str(line.end);
        }
        if !https {
            return Err(MirrorIssue::NoActiveHttps);
        }
        if result.len() > MAX_BYTES {
            return Err(UnsupportedList);
        }
        Ok(result)
    }
}

/// Check the entire delta independently of the controller and order request.
/// Raw editor submissions and undo pass through exactly the same policy.
/// Multiplicity matters. Duplicate URL rows cannot conceal a removal.
pub fn validate_change(old: Option<&str>, new: Option<&str>) -> Result<(), String> {
    let denied = || "unsupported mirror configuration change".to_owned();
    let (Some(old), Some(new)) = (old, new) else {
        return Err(denied());
    };
    let before = Layout::parse(old);
    let after = Layout::parse(new);
    if before.issue.is_some() || after.issue.is_some() || before.lines.len() != after.lines.len() {
        return Err(denied());
    }
    let mut counts = BTreeMap::<(usize, &str), i32>::new();
    for (a, b) in before.lines.iter().zip(&after.lines) {
        if a.end != b.end {
            return Err(denied());
        }
        match (a.server, b.server) {
            (Some(i), Some(j)) if before.rows[i].https() && after.rows[j].https() => {
                let group = before.rows[i].block;
                if after.rows[j].block != group {
                    return Err(denied());
                }
                *counts
                    .entry((group, a.body.strip_prefix('#').unwrap_or(&a.body)))
                    .or_default() += 1;
                *counts
                    .entry((group, b.body.strip_prefix('#').unwrap_or(&b.body)))
                    .or_default() -= 1;
            }
            _ if a.body == b.body => {}
            _ => return Err(denied()),
        }
    }
    if counts.values().any(|count| *count != 0) {
        return Err(denied());
    }
    Ok(())
}
