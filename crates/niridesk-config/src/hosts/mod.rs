//! Shared, pure validation of the single managed block in /etc/hosts.
//!
//! Both sides of a privileged update use the same symmetric comparison.
//! Outside bytes are never reconstructed. Managed rows are parsed strictly,
//! including every alias. Missing files, unclear boundaries and attempts to
//! take over existing system names fail closed. No path or I/O authority.

mod entry;
mod render;
#[cfg(test)]
mod tests;

pub use entry::{Entry, hostname, hostnames, ip};
pub use render::patch;
use std::collections::HashSet;

pub const BEGIN: &str = "# BEGIN NIRIDESK HOSTS";
pub const END: &str = "# END NIRIDESK HOSTS";
pub const MAX_BYTES: usize = 512 * 1024;
pub const MAX_ENTRIES: usize = 4096;
pub const CONFLICT: &str = "a system or external hosts name is protected";
const MARKERS: &str = "ambiguous, unmatched or repeated hosts markers";
const EXTERNAL: &str = "outside hosts bytes must not change";
const NOTICE: &str = "# Managed by NiriDesk Studio · Custom Hosts Entries";

/// Parsed data with protected rows identified for the graphical editor.
pub struct Snapshot {
    pub entries: Vec<Entry>,
    pub external_count: usize,
    pub protected: Vec<bool>,
    external_names: HashSet<String>,
}

impl Snapshot {
    pub fn conflicts(&self, row: &Entry) -> bool {
        conflicts(&self.external_names, row)
    }
}

fn conflicts(external: &HashSet<String>, row: &Entry) -> bool {
    row.hostnames.iter().any(|name| {
        let key = entry::key(name);
        entry::reserved(&key) || external.contains(&key)
    })
}

pub fn inspect(text: &str) -> Result<Snapshot, String> {
    let doc = Document::parse(text)?;
    let external_names = doc.names();
    let entries: Vec<Entry> = doc.lines.into_iter().filter_map(|l| l.entry).collect();
    let protected = entries
        .iter()
        .map(|row| conflicts(&external_names, row))
        .collect();
    Ok(Snapshot {
        entries,
        external_count: doc.external_count,
        protected,
        external_names,
    })
}

struct Line<'a> {
    raw: &'a str,
    entry: Option<Entry>,
}

struct Document<'a> {
    prefix: &'a str,
    start: &'a str,
    lines: Vec<Line<'a>>,
    end: &'a str,
    suffix: &'a str,
    external_count: usize,
}

fn body(line: &str) -> &str {
    line.strip_suffix("\r\n")
        .or_else(|| line.strip_suffix('\n'))
        .unwrap_or(line)
}

fn marker_like(line: &str) -> bool {
    // Do not "repair" lookalikes by trimming or case-folding a marker.
    // This also catches an extra #, trailing text or a marker hidden inside
    // an inline comment. Ordinary comments and other tools' blocks survive.
    let compact: String = line
        .chars()
        .filter_map(|c| {
            let c = match c {
                '\u{ff01}'..='\u{ff5e}' => char::from_u32(c as u32 - 0xfee0)?,
                _ => c,
            };
            c.is_ascii_alphanumeric().then(|| c.to_ascii_uppercase())
        })
        .collect();
    compact.contains("BEGINNIRIDESKHOST")
        || compact.contains("ENDNIRIDESKHOST")
        || (compact.contains("NIRIDESKHOSTS") && line.contains('#'))
}

fn active(line: &str) -> &str {
    entry::trim(line.split_once('#').map_or(line, |(body, _)| body))
}

impl<'a> Document<'a> {
    fn parse(text: &'a str) -> Result<Self, String> {
        if text.len() > MAX_BYTES {
            return Err("hosts file exceeds supported size".into());
        }
        let mut doc = Self {
            prefix: text,
            start: "",
            lines: Vec::new(),
            end: "",
            suffix: "",
            external_count: 0,
        };
        let mut offset = 0;
        let mut count = 0;
        for raw in text.split_inclusive('\n') {
            let line = body(raw);
            if line.chars().any(|c| c != '\t' && entry::control(c)) {
                return Err("control/bidi character in hosts file".into());
            }
            let start = offset;
            offset += raw.len();
            match line {
                BEGIN if doc.start.is_empty() => {
                    doc.prefix = &text[..start];
                    doc.start = raw;
                }
                END if !doc.start.is_empty() && doc.end.is_empty() => {
                    doc.end = raw;
                    doc.suffix = &text[offset..];
                }
                BEGIN | END => return Err(MARKERS.into()),
                _ if marker_like(line) => return Err(MARKERS.into()),
                _ if doc.has_block() && doc.end.is_empty() => {
                    let entry = Entry::parse(line)?;
                    if entry.is_some() {
                        count += 1;
                    }
                    if count > MAX_ENTRIES {
                        return Err("too many managed hosts entries".into());
                    }
                    doc.lines.push(Line { raw, entry });
                }
                _ if !active(line).is_empty() => doc.external_count += 1,
                _ => {}
            }
        }
        if doc.has_block() && doc.end.is_empty() {
            return Err(MARKERS.into());
        }
        Ok(doc)
    }

    fn has_block(&self) -> bool {
        !self.start.is_empty()
    }

    fn names(&self) -> HashSet<String> {
        self.prefix
            .lines()
            .chain(self.suffix.lines())
            .flat_map(|line| active(line).split_ascii_whitespace().skip(1))
            .map(entry::key)
            .collect()
    }

    fn protected<'b>(&'b self, names: &'b HashSet<String>) -> impl Iterator<Item = &'a str> + 'b {
        self.lines
            .iter()
            .filter(move |line| line.entry.as_ref().is_some_and(|row| conflicts(names, row)))
            .map(|line| line.raw)
    }

    fn outside_is(&self, text: &str) -> bool {
        text.strip_prefix(self.prefix) == Some(self.suffix)
    }
}

/// Validate creation or removal of an isolated block, never the whole file.
/// The reverse transition must also be safe. Preserve every byte of existing
/// conflicting rows so an undo can never reintroduce a disallowed hostname.
pub fn validate_change(before: Option<&str>, after: Option<&str>) -> Result<(), String> {
    let (Some(old), Some(new)) = (before, after) else {
        return Err("the hosts file must exist before and after an edit".into());
    };
    let previous = Document::parse(old)?;
    let proposed = Document::parse(new)?;
    let outside_same = match (previous.has_block(), proposed.has_block()) {
        (false, false) => old == new,
        (false, true) => proposed.outside_is(old),
        (true, false) => previous.outside_is(new),
        (true, true) => {
            previous.prefix == proposed.prefix
                && previous.suffix == proposed.suffix
                && previous.start == proposed.start
                && previous.end == proposed.end
        }
    };
    if !outside_same {
        return Err(EXTERNAL.into());
    }
    let names = previous.names();
    if !previous.protected(&names).eq(proposed.protected(&names)) {
        return Err(CONFLICT.into());
    }
    Ok(())
}
