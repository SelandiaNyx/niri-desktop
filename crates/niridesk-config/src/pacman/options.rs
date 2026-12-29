//! Reversible edits to the two local pacman.conf display/download options.
//! The parser never follows an Include. Its caller must verify the sole
//! recognized mirror list through the shared, directory-relative guard.
//! Signature, hook, repository and transfer instructions are never generated.

use std::ops::Range;

use super::{MAX_BYTES, MirrorIssue, checked_line, repositories};

/// Existing Studio safety limits. The documented default without an
/// explicit ParallelDownloads directive is one transfer, not a preset.
pub const DEFAULT_DOWNLOADS: u32 = 1;
pub const MAX_DOWNLOADS: u32 = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Issue {
    Missing,
    UnsafeFile,
    PrivateFields,
    UnsupportedConfig,
    AmbiguousOptions,
    UnsupportedValue,
    UnsafeInclude,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Values {
    pub parallel_downloads: u32,
    pub color: bool,
}

/// No public constructor: line numbers and replacement offsets are tied
/// to one immutable file, not accepted from IPC, argv or the editor.
pub struct Parsed<'a> {
    text: &'a str,
    header: usize,
    number: Option<Range<usize>>,
    color: Option<usize>,
    dormant_color: Option<usize>,
    values: Values,
    uses_mirrors: bool,
}

fn body(raw: &str) -> &str {
    raw.strip_suffix("\r\n")
        .or_else(|| raw.strip_suffix('\n'))
        .unwrap_or(raw)
}

pub fn parse(text: &str) -> Result<Parsed<'_>, Issue> {
    use Issue::{AmbiguousOptions, UnsupportedConfig, UnsupportedValue};
    if text.len() > MAX_BYTES {
        return Err(UnsupportedConfig);
    }
    if super::has_private_fields(text) {
        return Err(Issue::PrivateFields);
    }
    let mut header = None;
    let mut active = false;
    let mut number = None;
    let mut color = None;
    let mut dormant_color = None;
    let mut offset = 0;
    let mut parallel_downloads = DEFAULT_DOWNLOADS;
    for (index, raw) in text.split_inclusive('\n').enumerate() {
        let line = body(raw);
        let start = offset;
        offset += raw.len();
        if index >= 16_384 || !checked_line(line) {
            return Err(UnsupportedConfig);
        }
        let trim = line.trim_matches([' ', '\t']);
        if trim.starts_with('[') {
            active = trim == "[options]";
            if active && header.replace(offset).is_some() {
                return Err(AmbiguousOptions);
            }
            continue;
        }
        if !active {
            continue;
        }
        if trim == "Color" {
            if color.replace(start).is_some() {
                return Err(AmbiguousOptions);
            }
        } else if line
            .strip_prefix('#')
            .is_some_and(|s| s.trim_matches([' ', '\t']) == "Color")
        {
            // Only a dormant flag on a line of its own is eligible. Prose
            // comments, examples with suffixes and all other text are inert.
            dormant_color.get_or_insert(start);
        } else if let Some((key, value)) = line.split_once('=')
            && key.trim_matches([' ', '\t']) == "ParallelDownloads"
        {
            if number.is_some() {
                return Err(AmbiguousOptions);
            }
            let token = value.trim_matches([' ', '\t']);
            // No signs, prefixes, inline comments, leading zeroes or other
            // encodings which could acquire different semantics on undo.
            if token.starts_with('0') || !token.bytes().all(|c| c.is_ascii_digit()) {
                return Err(UnsupportedValue);
            }
            parallel_downloads = token
                .parse::<u32>()
                .ok()
                .filter(|n| (1..=MAX_DOWNLOADS).contains(n))
                .ok_or(UnsupportedValue)?;
            let stop = start + line.trim_end_matches([' ', '\t']).len();
            number = Some(stop - token.len()..stop);
        }
    }
    let header = header.ok_or(UnsupportedConfig)?;
    // Reuse the exact consumer grammar. A complete direct configuration
    // with no Include needs no mirror file and cannot be redirected by one.
    let uses_mirrors = match repositories(text) {
        Ok(_) => true,
        Err(MirrorIssue::NotIncluded) => false,
        Err(_) => return Err(UnsupportedConfig),
    };
    Ok(Parsed {
        text,
        header,
        number,
        color,
        dormant_color,
        values: Values {
            parallel_downloads,
            color: color.is_some(),
        },
        uses_mirrors,
    })
}

impl Parsed<'_> {
    pub fn values(&self) -> Values {
        self.values
    }
    pub fn explicit_downloads(&self) -> bool {
        self.number.is_some()
    }
    pub fn uses_mirrors(&self) -> bool {
        self.uses_mirrors
    }

    pub fn render(&self, next: Values) -> Result<String, Issue> {
        if !(1..=MAX_DOWNLOADS).contains(&next.parallel_downloads) {
            return Err(Issue::UnsupportedValue);
        }
        let mut edits = Vec::<(Range<usize>, String)>::new();
        let mut additions = Vec::new();
        if self.values.color != next.color {
            if let Some(start) = self.color {
                edits.push((start..start, "#".into()));
            } else if let Some(start) = self.dormant_color {
                edits.push((start..start + 1, String::new()));
            } else {
                additions.push("Color".to_owned());
            }
        }
        if self.values.parallel_downloads != next.parallel_downloads {
            if let Some(span) = self.number.clone() {
                edits.push((span, next.parallel_downloads.to_string()));
            } else {
                additions.push(format!("ParallelDownloads = {}", next.parallel_downloads));
            }
        }
        if !additions.is_empty() {
            // One canonical insertion point, the end of the [options]
            // header. Preserve its CRLF/LF convention and a missing final LF.
            let prefix = &self.text[..self.header];
            let newline = if prefix.ends_with("\r\n") {
                "\r\n"
            } else {
                "\n"
            };
            let mut addition = additions.join(newline);
            if prefix.ends_with('\n') {
                addition.push_str(newline)
            } else {
                addition.insert_str(0, newline)
            }
            // Apply the insertion last on tied offsets. Otherwise toggling
            // a Color immediately after the header could comment the new
            // download limit, or remove its 'P' instead of the original '#'.
            edits.push((self.header..self.header, addition));
        }
        edits.sort_by_key(|(span, _)| std::cmp::Reverse(span.start));
        let mut result = self.text.to_owned();
        for (span, value) in edits {
            result.replace_range(span, &value)
        }
        if result.len() > MAX_BYTES {
            return Err(Issue::UnsupportedConfig);
        }
        let checked = parse(&result)?;
        if checked.values != next || checked.uses_mirrors != self.uses_mirrors {
            return Err(Issue::UnsupportedConfig);
        }
        Ok(result)
    }
}

/// Reconstruct the entire new file, not an allowlist of changed lines.
/// The inverse must also be legal: restoring an absent option from a
/// journal can remove a generated line but never any unrelated text.
pub fn validate_change(old: Option<&str>, new: Option<&str>) -> Result<(), String> {
    let denied = || "unsupported pacman.conf options change".to_owned();
    let (Some(old), Some(new)) = (old, new) else {
        return Err(denied());
    };
    let before = parse(old).map_err(|_| denied())?;
    let after = parse(new).map_err(|_| denied())?;
    if before.uses_mirrors != after.uses_mirrors {
        return Err(denied());
    }
    if before.render(after.values).is_ok_and(|s| s == new)
        || after.render(before.values).is_ok_and(|s| s == old)
    {
        Ok(())
    } else {
        Err(denied())
    }
}

#[cfg(test)]
mod tests;
