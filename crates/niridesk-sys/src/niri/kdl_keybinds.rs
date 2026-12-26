//! Recursive Niri KDL keybind tree parser and fuzzy/text keybind search.
//!
//! Walks `include` directives safely, strips KDL comments while preserving strings, and extracts
//! `NiriKeybind` entries with file/line metadata for Studio keybind governance.
//! Does NOT write KDL files or invoke `niri validate`.

use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use super::models::NiriKeybind;
use super::{NiriError, is_bidi_or_format_char};

const MAX_INCLUDE_DEPTH: usize = 32;

/// Recursively parse all keybindings starting from `root_config` (following `include` directives).
pub fn parse_niri_keybinds(root_config: impl AsRef<Path>) -> Result<Vec<NiriKeybind>, NiriError> {
    let root = root_config.as_ref();
    let root_dir = root.parent().unwrap_or_else(|| Path::new("."));
    let mut visited = HashSet::new();
    let mut out = Vec::new();
    parse_kdl_file_recursive(root, root_dir, false, 0, &mut visited, &mut out)?;
    Ok(out)
}

/// Filter `binds` by bilingual case-insensitive search query across chord, title, category, and action.
pub fn search_keybinds<'a>(binds: &'a [NiriKeybind], query: &str) -> Vec<&'a NiriKeybind> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return binds.iter().collect();
    }
    binds
        .iter()
        .filter(|b| {
            b.chord.to_lowercase().contains(&q)
                || b.category.to_lowercase().contains(&q)
                || b.action.to_lowercase().contains(&q)
                || b.title
                    .as_deref()
                    .is_some_and(|t| t.to_lowercase().contains(&q))
        })
        .collect()
}

fn parse_kdl_file_recursive(
    file_path: &Path,
    root_dir: &Path,
    optional: bool,
    depth: usize,
    visited: &mut HashSet<PathBuf>,
    out: &mut Vec<NiriKeybind>,
) -> Result<(), NiriError> {
    if depth > MAX_INCLUDE_DEPTH {
        return Ok(());
    }
    if !file_path.exists() {
        if optional {
            return Ok(());
        }
        return Err(NiriError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("missing included KDL file: {}", file_path.display()),
        )));
    }

    let canonical = fs::canonicalize(file_path).unwrap_or_else(|_| file_path.to_path_buf());
    if !visited.insert(canonical) {
        return Ok(());
    }

    let content = crate::fs_safe::read_string_bounded_strict(file_path, 512 * 1024, false)?;
    let current_dir = file_path.parent().unwrap_or(root_dir);
    let file_stem_category = file_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("general")
        .to_string();

    let stripped = strip_kdl_comments(&content);

    // 1. Follow top-level `include [optional=true] "path.kdl"` directives in exact declaration order.
    for line in stripped.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("include")
            && rest.starts_with(char::is_whitespace)
        {
            let is_opt = rest.contains("optional=true");
            if let Some(inc_rel) = extract_first_kdl_string(rest) {
                let inc_path = Path::new(&inc_rel);
                if inc_rel.is_empty()
                    || inc_rel.chars().any(|c| c.is_control() || is_bidi_or_format_char(c))
                    || inc_path.is_absolute()
                    || inc_path.components().any(|c| matches!(c, Component::ParentDir))
                {
                    continue;
                }
                let candidate_local = current_dir.join(inc_path);
                let resolved = if candidate_local.exists() {
                    candidate_local
                } else {
                    root_dir.join(inc_path)
                };
                parse_kdl_file_recursive(&resolved, root_dir, is_opt, depth + 1, visited, out)?;
            }
        }
    }

    // 2. Extract all `binds { ... }` blocks (including nested `recent-windows { binds { ... } }`).
    extract_binds_from_kdl(&stripped, file_path, &file_stem_category, out);
    Ok(())
}

/// Strip `//` line comments and `/* ... */` block comments while preserving line numbers (`\n`)
/// and ignoring comment sequences inside `"..."` or `#"..."#` KDL string literals.
pub(super) fn strip_kdl_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;

    while i < bytes.len() {
        // Raw string `#"..."#`
        if bytes[i] == b'#' && i + 1 < bytes.len() && bytes[i + 1] == b'"' {
            out.push('#');
            out.push('"');
            i += 2;
            while i < bytes.len() {
                if bytes[i] == b'"' && i + 1 < bytes.len() && bytes[i + 1] == b'#' {
                    out.push('"');
                    out.push('#');
                    i += 2;
                    break;
                }
                let ch = src[i..].chars().next().unwrap_or(' ');
                out.push(ch);
                i += ch.len_utf8();
            }
            continue;
        }

        // Standard quoted string `"..."`
        if bytes[i] == b'"' {
            out.push('"');
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    let c1 = src[i..].chars().next().unwrap_or('\\');
                    out.push(c1);
                    i += c1.len_utf8();
                    if i < bytes.len() {
                        let c2 = src[i..].chars().next().unwrap_or(' ');
                        out.push(c2);
                        i += c2.len_utf8();
                    }
                    continue;
                }
                let ch = src[i..].chars().next().unwrap_or('"');
                out.push(ch);
                i += ch.len_utf8();
                if ch == '"' {
                    break;
                }
            }
            continue;
        }

        // Line comment `//`
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }

        // Nestable KDL block comment `/* ... */`
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            let mut depth = 1_usize;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    if bytes[i] == b'\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
            }
            continue;
        }

        let ch = src[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

pub(super) fn extract_first_kdl_string(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'#' && i + 1 < bytes.len() && bytes[i + 1] == b'"' {
            let start = i + 2;
            let mut end = start;
            while end + 1 < bytes.len() {
                if bytes[end] == b'"' && bytes[end + 1] == b'#' {
                    return Some(s[start..end].to_string());
                }
                end += 1;
            }
            return None;
        }
        if bytes[i] == b'"' {
            i += 1;
            let mut val = String::new();
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 1;
                    let ch = s[i..].chars().next()?;
                    val.push(ch);
                    i += ch.len_utf8();
                    continue;
                }
                let ch = s[i..].chars().next()?;
                if ch == '"' {
                    return Some(val);
                }
                val.push(ch);
                i += ch.len_utf8();
            }
            return None;
        }
        let step = s[i..].chars().next().map_or(1, char::len_utf8);
        i += step;
    }
    None
}

fn skip_kdl_string_at(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) == Some(&b'#') && bytes.get(start + 1) == Some(&b'"') {
        let mut i = start + 2;
        while i + 1 < bytes.len() {
            if bytes[i] == b'"' && bytes[i + 1] == b'#' {
                return Some(i + 2);
            }
            i += 1;
        }
        return Some(bytes.len());
    }
    if bytes.get(start) == Some(&b'"') {
        let mut i = start + 1;
        while i < bytes.len() {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                return Some(i + 1);
            }
            i += 1;
        }
        return Some(bytes.len());
    }
    None
}

fn find_matching_brace(s: &str, open_idx: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.get(open_idx) != Some(&b'{') {
        return None;
    }
    let mut depth = 0_usize;
    let mut i = open_idx;
    while i < bytes.len() {
        if let Some(next_i) = skip_kdl_string_at(bytes, i) {
            i = next_i;
            continue;
        }
        if bytes[i] == b'{' {
            depth += 1;
        } else if bytes[i] == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        let step = s[i..].chars().next().map_or(1, char::len_utf8);
        i += step;
    }
    None
}

pub(super) fn line_number_at(s: &str, byte_offset: usize) -> usize {
    let mut end = byte_offset.min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end]
        .bytes()
        .filter(|&b| b == b'\n')
        .count()
        + 1
}

pub(super) fn extract_binds_from_kdl(
    stripped: &str,
    source_file: &Path,
    default_category: &str,
    out: &mut Vec<NiriKeybind>,
) {
    let bytes = stripped.as_bytes();
    let mut idx = 0;

    while idx < bytes.len() {
        if let Some(next_idx) = skip_kdl_string_at(bytes, idx) {
            idx = next_idx;
            continue;
        }

        if stripped[idx..].starts_with("recent-windows")
            && (idx == 0 || bytes[idx - 1].is_ascii_whitespace() || bytes[idx - 1] == b'{')
        {
            let after = idx + "recent-windows".len();
            if let Some(rel_open) = stripped[after..].find('{') {
                let open_pos = after + rel_open;
                if strips_to_empty(&stripped[after..open_pos])
                    && let Some(close_pos) = find_matching_brace(stripped, open_pos)
                {
                    extract_binds_from_kdl(
                        &stripped[open_pos + 1..close_pos],
                        source_file,
                        "recent-windows",
                        out,
                    );
                    idx = close_pos + 1;
                    continue;
                }
            }
        }

        if stripped[idx..].starts_with("binds")
            && (idx == 0 || bytes[idx - 1].is_ascii_whitespace() || bytes[idx - 1] == b'{')
        {
            let after = idx + "binds".len();
            if let Some(rel_open) = stripped[after..].find('{') {
                let open_pos = after + rel_open;
                if strips_to_empty(&stripped[after..open_pos])
                    && let Some(close_pos) = find_matching_brace(stripped, open_pos)
                {
                    let base_line = line_number_at(stripped, open_pos) - 1;
                    parse_binds_block_inner(
                        &stripped[open_pos + 1..close_pos],
                        source_file,
                        default_category,
                        base_line,
                        out,
                    );
                    idx = close_pos + 1;
                    continue;
                }
            }
        }

        let ch = stripped[idx..].chars().next().unwrap_or(' ');
        idx += ch.len_utf8();
    }
}

fn strips_to_empty(s: &str) -> bool {
    s.trim().is_empty()
}

fn parse_binds_block_inner(
    block: &str,
    source_file: &Path,
    category: &str,
    base_line: usize,
    out: &mut Vec<NiriKeybind>,
) {
    let bytes = block.as_bytes();
    let mut pos = 0;

    while pos < bytes.len() {
        while pos < bytes.len() && (bytes[pos].is_ascii_whitespace() || bytes[pos] == b';') {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }

        let entry_start = pos;
        // Find `{` opening the keybind action block
        let mut scan = pos;
        let mut open_brace = None;
        while scan < bytes.len() {
            if let Some(next_scan) = skip_kdl_string_at(bytes, scan) {
                scan = next_scan;
                continue;
            }
            if bytes[scan] == b'{' {
                open_brace = Some(scan);
                break;
            }
            scan += 1;
        }

        let Some(open_idx) = open_brace else {
            break;
        };
        let Some(close_idx) = find_matching_brace(block, open_idx) else {
            break;
        };

        let header = block[entry_start..open_idx].trim();
        let raw_action = block[open_idx + 1..close_idx].trim();
        let action = raw_action
            .trim_end_matches(';')
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");

        if let Some(chord) = header.split_whitespace().next()
            && !chord.is_empty()
        {
            let rest = header[chord.len()..].trim();
            let title = parse_hotkey_title_prop(rest);
            let allow_when_locked = rest.contains("allow-when-locked=true");
            let repeat = if rest.contains("repeat=false") {
                Some(false)
            } else if rest.contains("repeat=true") {
                Some(true)
            } else {
                None
            };
            let cooldown_ms = parse_u32_prop(rest, "cooldown-ms=");

            out.push(NiriKeybind {
                chord: chord.to_string(),
                title,
                action,
                category: category.to_string(),
                allow_when_locked,
                repeat,
                cooldown_ms,
                source_file: source_file.to_path_buf(),
                line: base_line + line_number_at(block, entry_start),
            });
        }

        pos = close_idx + 1;
    }
}

fn parse_hotkey_title_prop(props: &str) -> Option<String> {
    let key = "hotkey-overlay-title=";
    let idx = props.find(key)?;
    let after = props[idx + key.len()..].trim_start();
    if after.starts_with("null") {
        return None;
    }
    extract_first_kdl_string(after)
}

fn parse_u32_prop(props: &str, key: &str) -> Option<u32> {
    let idx = props.find(key)?;
    let after = &props[idx + key.len()..];
    let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}
