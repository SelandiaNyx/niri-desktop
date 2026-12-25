//! String escaping/sanitization (stripping raw control & Unicode Bidi chars) and non-destructive
//! managed appearance block helpers for `writers::atomic_io`.

pub(crate) const MANAGED_BEGIN: &str = "# >>> niridesk-design (managed appearance block) >>>";
pub(crate) const MANAGED_END: &str = "# <<< niridesk-design <<<";

fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Escape `raw` for double-quoted TOML, INI, or `mpv.conf` string values while stripping raw
/// control (NUL, BEL, DEL, etc.) and Unicode Bidi formatting chars.
pub(crate) fn escape_quoted_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() || is_bidi_format_char(c) => {}
            c => out.push(c),
        }
    }
    out
}

/// Strip structural INI delimiters (`\n`, `\r`, `,`, `=`), control chars, and Unicode Bidi chars
/// from unquoted INI tokens.
pub(crate) fn sanitize_ini_unquoted(raw: &str) -> String {
    raw.chars()
        .filter(|&c| {
            c != '\n'
                && c != '\r'
                && c != ','
                && c != '='
                && !c.is_control()
                && !is_bidi_format_char(c)
        })
        .collect()
}

/// Strip line breaks, control characters, and Unicode Bidi formatting chars so header comments
/// stay strictly single-line and visually trustworthy.
pub(crate) fn sanitize_comment_token(raw: &str) -> String {
    raw.chars()
        .filter(|&c| c != '\n' && c != '\r' && !c.is_control() && !is_bidi_format_char(c))
        .collect()
}

/// Escape `raw` for double-quoted Lua string literals (`niridesk_palette.lua`).
pub(crate) fn escape_lua_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\{:03}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

/// Remove any existing managed appearance block from `source` while preserving user settings.
pub(crate) fn strip_managed_block(source: &str) -> String {
    let raw_lines: Vec<&str> = source.lines().collect();
    let mut out = Vec::with_capacity(raw_lines.len());
    let mut i = 0;
    while i < raw_lines.len() {
        let line = raw_lines[i];
        if line.trim() == MANAGED_BEGIN {
            if let Some(rel_end) = raw_lines[i + 1..]
                .iter()
                .position(|l| l.trim() == MANAGED_END)
            {
                i += rel_end + 2;
                continue;
            }
            // Unclosed MANAGED_BEGIN marker: drop only the orphaned marker line so user
            // settings that follow it are never lost.
            i += 1;
            continue;
        }
        out.push(line);
        i += 1;
    }
    let joined = out.join("\n").trim_start_matches('\n').to_string();
    if joined.is_empty() {
        String::new()
    } else if joined.ends_with('\n') {
        joined
    } else {
        format!("{joined}\n")
    }
}

/// Prepend or replace the managed appearance block while keeping user-defined lines intact.
pub(crate) fn upsert_managed_block(existing: Option<&str>, managed_block: &str) -> String {
    let Some(src) = existing else {
        return managed_block.to_string();
    };
    let remainder = strip_managed_block(src);
    if remainder.is_empty() {
        managed_block.to_string()
    } else {
        format!("{managed_block}\n{remainder}")
    }
}
