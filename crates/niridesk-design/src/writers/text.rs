//! Shared format escapes and marker constants. Never read or rewrite an
//! existing file here. Parsers for prior content belong to the file owner.

#[cfg(test)]
mod tests;

/// The scale is part of the rendered resource and must be bounded.
#[derive(Debug, thiserror::Error)]
pub enum DesignWriteError {
    #[error("invalid output scale {0} (expected finite 0.5..=4.0)")]
    InvalidScale(f64),
}

use crate::tokens::is_bidi_format_char;

pub(crate) const MANAGED_BEGIN: &str = "# >>> niridesk-design (managed appearance block) >>>";
pub(crate) const MANAGED_END: &str = "# <<< niridesk-design <<<";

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

/// Strip line breaks (`\n`, `\r`, `U+2028`, `U+2029`), control characters, and Unicode Bidi
/// formatting chars so header comments stay strictly single-line and visually trustworthy.
pub(crate) fn sanitize_comment_token(raw: &str) -> String {
    raw.chars()
        .filter(|&c| {
            c != '\n'
                && c != '\r'
                && c != '\u{2028}'
                && c != '\u{2029}'
                && !c.is_control()
                && !is_bidi_format_char(c)
        })
        .collect()
}

/// Escape `raw` for double-quoted Lua string literals (`niridesk_palette.lua`) while stripping
/// Unicode C1 control (`U+0080..=U+009F`) and invisible/Bidi formatting chars.
///
/// C0 controls (`U+0000..=U+001F`) and DEL (`U+007F`) use fixed 3-digit Lua decimal escapes
/// (`\ddd`) so existing callers stay lossless even before ASCII digits; C1 controls are stripped
/// instead of emitted as raw Latin-1 byte escapes that would produce invalid UTF-8.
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
            c if c.is_control() || is_bidi_format_char(c) => {}
            c => out.push(c),
        }
    }
    out
}
