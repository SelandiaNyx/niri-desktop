//! Lossless edits within the single hosts block. Keep unchanged rows verbatim,
//! retain standalone comments and never consume a neighboring blank line.
//! Caller-owned original strings and output undergo identical validation.

use super::{BEGIN, Document, END, Entry, MAX_BYTES, MAX_ENTRIES, NOTICE, body, validate_change};
use std::collections::{HashMap, VecDeque};

fn newline(text: &str) -> &'static str {
    if text
        .split_inclusive('\n')
        .next()
        .is_some_and(|s| s.ends_with("\r\n"))
    {
        "\r\n"
    } else {
        "\n"
    }
}

pub fn patch(current: &str, entries: &[Entry]) -> Result<String, String> {
    if entries.len() > MAX_ENTRIES {
        return Err("too many managed hosts entries".into());
    }
    let doc = Document::parse(current)?;
    let entries = entries
        .iter()
        .map(Entry::validated)
        .collect::<Result<Vec<_>, _>>()?;
    if doc
        .lines
        .iter()
        .filter_map(|l| l.entry.as_ref())
        .eq(entries.iter())
    {
        // This includes the no-op case of a deliberately empty block.
        return Ok(current.to_owned());
    }
    let mut result = String::with_capacity(current.len());
    if doc.has_block() {
        result.push_str(doc.prefix);
        // Delete the whole block only if that loses no manually added notes.
        let keep = doc
            .lines
            .iter()
            .any(|line| line.entry.is_none() && body(line.raw) != NOTICE);
        if !entries.is_empty() || keep {
            result.push_str(doc.start);
            replace_rows(&doc, &entries, &mut result)?;
            result.push_str(doc.end);
        }
        result.push_str(doc.suffix);
    } else {
        let eol = newline(current);
        // Appending to an unterminated last line would require inserting
        // a separator outside the block. Prepend instead. The comparison
        // below protects unrelated aliases from any precedence change.
        let append = current.ends_with('\n');
        if append {
            result.push_str(current);
        }
        for line in [BEGIN, NOTICE] {
            result.push_str(line);
            result.push_str(eol);
        }
        for row in &entries {
            row.append_to(&mut result, eol);
            if result.len() > MAX_BYTES {
                return Err("hosts file exceeds supported size".into());
            }
        }
        result.push_str(END);
        if !current.is_empty() {
            result.push_str(eol);
        }
        if !append {
            result.push_str(current);
        }
    }
    validate_change(Some(current), Some(&result))?;
    Ok(result)
}

fn replace_rows(doc: &Document<'_>, entries: &[Entry], result: &mut String) -> Result<(), String> {
    // A queue per exact entry preserves duplicates, noncanonical but valid
    // IPv6 spelling, original tab alignment and each row's own line ending.
    let mut original = HashMap::<&Entry, VecDeque<&str>>::new();
    for line in &doc.lines {
        if let Some(row) = line.entry.as_ref() {
            original.entry(row).or_default().push_back(line.raw);
        }
    }
    let mut next = entries.iter();
    let eol = newline(doc.start);
    for line in &doc.lines {
        if line.entry.is_none() {
            result.push_str(line.raw);
        } else if let Some(row) = next.next() {
            if let Some(raw) = original.get_mut(row).and_then(VecDeque::pop_front) {
                result.push_str(raw);
            } else {
                row.append_to(result, newline(line.raw));
            }
        }
        if result.len() > MAX_BYTES {
            return Err("hosts file exceeds supported size".into());
        }
    }
    for row in next {
        if let Some(raw) = original.get_mut(row).and_then(VecDeque::pop_front) {
            result.push_str(raw);
        } else {
            row.append_to(result, eol);
        }
        if result.len() > MAX_BYTES {
            return Err("hosts file exceeds supported size".into());
        }
    }
    Ok(())
}
