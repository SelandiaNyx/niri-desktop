//! Strictly scoped editor for /etc/systemd/zram-generator.conf.d/50-niridesk.conf.
//!
//! Shared by the unprivileged preview and privileged transaction validator.
//! Operates on text only. The caller owns path checks, reading, conflict
//! detection, backups, atomic installation and undo. This is one fragment,
//! not a claim about the effective configuration or live swap state.

mod size;
#[cfg(test)]
mod tests;

pub use size::validate_size;
use std::ops::Range;

/// Protect both sides of a transaction from accidentally editing a large file.
pub const MAX_DROPIN_BYTES: usize = 64 * 1024;
pub const DROPIN_PATH: &str = "/etc/systemd/zram-generator.conf.d/50-niridesk.conf";

/// A missing field is inherited from another fragment or the generator default.
/// Do not silently substitute a preset when changing only the other field.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Dropin<'a> {
    pub size: Option<&'a str>,
    pub algorithm: Option<&'a str>,
}

#[derive(Default)]
struct Layout {
    section: bool,
    size: Option<Range<usize>>,
    algorithm: Option<Range<usize>>,
}

fn trim(value: &str) -> &str {
    value.trim_matches([' ', '\t'])
}

/// Supported single compression algorithms for Studio's swap device.
/// Kernel availability is separate from syntactic validity.
pub fn validate_algorithm(algorithm: &str) -> Result<(), String> {
    if matches!(trim(algorithm), "zstd" | "lz4" | "lzo-rle") {
        Ok(())
    } else {
        Err("unsupported ZRAM compression algorithm".into())
    }
}

fn unsafe_char(c: char) -> bool {
    (c.is_control() && c != '\t')
        || matches!(c, '\u{200b}' | '\u{2060}' | '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

fn parse(text: &str) -> Result<Layout, String> {
    if text.len() > MAX_DROPIN_BYTES {
        return Err("ZRAM drop-in exceeds size limit".into());
    }
    let mut layout = Layout::default();
    let mut priority = false;
    let mut fs_type = false;
    let mut offset = 0;
    for raw in text.split_inclusive('\n') {
        let start = offset;
        offset += raw.len();
        let body = raw
            .strip_suffix("\r\n")
            .or_else(|| raw.strip_suffix('\n'))
            .unwrap_or(raw);
        if body.chars().any(unsafe_char) {
            return Err("control/bidi character in ZRAM drop-in".into());
        }

        // zram-generator 1.2.1 uses rust-ini 0.18 with inline comments
        // disabled. Only markers in column one are unambiguous comments.
        // Escapes, continuations, quoted values and alternate separators
        // outside comments fail the whitelist below.
        if body.starts_with(['#', ';']) || trim(body).is_empty() {
            continue;
        }
        let line = trim(body);
        if line == "[zram0]" && !layout.section {
            layout.section = true;
            continue;
        }
        // A global set! directive can run a command. Never accept any
        // preamble directives, additional sections or unrecognized keys.
        if !layout.section || line.starts_with('[') {
            return Err("only a single [zram0] swap section is supported".into());
        }
        let (key, raw_value) = line.split_once('=').ok_or("invalid ZRAM assignment")?;
        let value = trim(raw_value);
        // Byte offsets point into the source even when comments contain UTF-8.
        // Keep indentation, spacing around '=', line endings and key order.
        let end = start + body.trim_end_matches([' ', '\t']).len();
        let span = end - value.len()..end;
        match trim(key) {
            "zram-size" if layout.size.is_none() => {
                validate_size(value)?;
                layout.size = Some(span);
            }
            "compression-algorithm" if layout.algorithm.is_none() => {
                validate_algorithm(value)?;
                layout.algorithm = Some(span);
            }
            "swap-priority" if !priority => {
                if !matches!(value.parse::<i32>(), Ok(-1..=32_767)) {
                    return Err("swap priority must be -1..=32767".into());
                }
                priority = true;
            }
            "fs-type" if !fs_type && value == "swap" => fs_type = true,
            _ => return Err("unsupported or duplicate ZRAM option".into()),
        }
    }
    Ok(layout)
}

/// Accept an empty or comments-only fragment as a possible original snapshot.
/// Any other content must belong to one validated [zram0] section.
pub fn validate_dropin(text: &str) -> Result<(), String> {
    parse(text).map(|_| ())
}

/// Read only explicit values in the supported drop-in. Unknown settings are
/// reported, allowing Studio to protect them rather than using a default.
pub fn read_dropin(text: &str) -> Result<Dropin<'_>, String> {
    let layout = parse(text)?;
    Ok(Dropin {
        size: layout.size.map(|span| &text[span]),
        algorithm: layout.algorithm.map(|span| &text[span]),
    })
}

/// Replace size and compression, retaining all other supported source bytes.
/// Missing fields are appended. A new file uses Studio's original template.
pub fn patch_dropin(current: &str, size: &str, algorithm: &str) -> Result<String, String> {
    patch_fields(current, Some(size), Some(algorithm))
}

/// Edit one or both explicit fields. None keeps the original spelling or
/// inheritance, even on first creation. It never resets a value to a preset.
pub fn patch_fields(
    current: &str,
    size: Option<&str>,
    algorithm: Option<&str>,
) -> Result<String, String> {
    let layout = parse(current)?;
    if let Some(size) = size {
        validate_size(size)?;
    }
    if let Some(algorithm) = algorithm {
        validate_algorithm(algorithm)?;
    }
    if size.is_none() && algorithm.is_none() {
        return Ok(current.to_owned());
    }
    let size = size.map(trim);
    let algorithm = algorithm.map(trim);
    if current.is_empty()
        && let (Some(size), Some(algorithm)) = (size, algorithm)
    {
        return Ok(format!(
            "# Managed by NiriDesk Studio · ZRAM Compressed Swap Generator\n\
             [zram0]\n\
             zram-size = {size}\n\
             compression-algorithm = {algorithm}\n\
             swap-priority = 100\n\
             fs-type = swap\n"
        ));
    }

    let mut result = current.to_owned();
    let mut append = Vec::new();
    if current.is_empty() {
        append.push("# Managed by NiriDesk Studio · ZRAM Compressed Swap Generator".to_owned());
    }
    if !layout.section {
        append.push("[zram0]".to_owned());
    }
    let mut edits = Vec::new();
    for (key, span, value) in [
        ("zram-size", layout.size, size),
        ("compression-algorithm", layout.algorithm, algorithm),
    ] {
        let Some(value) = value else {
            continue;
        };
        if let Some(span) = span {
            edits.push((span, value));
        } else {
            append.push(format!("{key} = {value}"));
        }
    }
    // Apply edits in reverse byte order so earlier offsets stay valid.
    edits.sort_by_key(|(span, _)| std::cmp::Reverse(span.start));
    for (span, value) in edits {
        result.replace_range(span, value);
    }
    if !append.is_empty() {
        let newline = if current.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        if !current.is_empty() && !current.ends_with('\n') {
            result.push_str(newline);
        }
        result.push_str(&append.join(newline));
        if current.is_empty() || current.ends_with('\n') {
            result.push_str(newline);
        }
    }
    validate_dropin(&result)?;
    Ok(result)
}
