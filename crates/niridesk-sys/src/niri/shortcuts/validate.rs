//! Validation and text sanitization for Studio-managed custom Niri keybinds.
//!
//! Responsibility:
//! - Strictly validate keybind chords against KDL metacharacters, whitespace, and oversized inputs.
//! - Split shell-like command lines into bounded argv vectors without invoking a shell.
//! - Reject NUL, CR/LF, Unicode Bidi format controls, and non-whitespace control characters in
//!   command arguments; sanitize `hotkey-overlay-title` by collapsing whitespace BEFORE checking
//!   `is_control()` so tabs normalize to spaces instead of gluing words together.
//!
//! Does NOT touch: KDL parsing, marker manipulation, or filesystem I/O.
//! Fault-isolation boundary: Every invalid or oversized input returns
//! [`SystemOpsError::Validation`] without panicking or allocating unbounded memory.

use crate::system_ops::SystemOpsError;

use super::{
    CustomKeybindEntry, MAX_CHORD_LEN, MAX_CHORD_TOKEN_LEN, MAX_CHORD_TOKENS,
    MAX_COMMAND_ARG_BYTES, MAX_COMMAND_ARGS, MAX_COMMAND_RAW_BYTES, MAX_TITLE_CHARS,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActiveQuote {
    Single,
    Double,
}

/// Canonical 17 Unicode Bidi override/isolate marks and invisible zero-width format chars.
pub(super) use crate::text_sanitize::is_bidi_or_invisible_format as is_bidi_format_char;

/// Return `true` for characters forbidden inside argv strings (NUL, newlines, Bidi, and
/// non-tab control characters).
pub(super) fn is_forbidden_arg_char(c: char) -> bool {
    matches!(c, '\0' | '\n' | '\r') || is_bidi_format_char(c) || (c.is_control() && c != '\t')
}

/// Sanitize a `hotkey-overlay-title` for safe KDL rendering and UI display.
///
/// Whitespace collapsing intentionally runs **before** `is_control()` because ASCII `\t`, `\x0b`,
/// and `\x0c` satisfy both predicates in Rust; stripping controls first would glue adjacent words
/// together instead of normalizing them to a single space.
pub(in crate::niri) fn sanitize_overlay_title(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_ws = true;
    let mut count = 0_usize;

    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !prev_ws && count < MAX_TITLE_CHARS {
                out.push(' ');
                count += 1;
                prev_ws = true;
            }
            continue;
        }
        if ch.is_control() || is_bidi_format_char(ch) {
            continue;
        }
        if count >= MAX_TITLE_CHARS {
            break;
        }
        out.push(ch);
        count += 1;
        prev_ws = false;
    }

    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// A quoted KDL name may contain spaces around modifiers. Keep those
/// readable, but never let pasted prose, hidden characters or a command
/// masquerade as a hotkey in search or a shortcut label.
pub(in crate::niri) fn indexable_chord(raw: &str) -> bool {
    raw.len() <= MAX_CHORD_LEN
        && raw.split('+').count() <= MAX_CHORD_TOKENS
        && raw.split('+').all(|part| {
            let token = part.trim_matches(' ');
            !token.is_empty()
                && token.len() <= MAX_CHORD_TOKEN_LEN
                && token
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_')
        })
}

/// Strictly validate a Niri keybind chord (rejects whitespace, quotes, `{`, `}`, `;`, newlines,
/// NUL, and other KDL metacharacters; requires non-empty `[a-zA-Z0-9_]` key tokens joined by `+`).
pub fn validate_custom_keybind_chord(chord: &str) -> Result<String, SystemOpsError> {
    if chord.is_empty() || chord.len() > MAX_CHORD_LEN {
        return Err(SystemOpsError::Validation(format!(
            "keybind chord must be between 1 and {MAX_CHORD_LEN} characters"
        )));
    }
    if chord.chars().any(|c| {
        c.is_whitespace()
            || c.is_control()
            || is_bidi_format_char(c)
            || matches!(
                c,
                '"' | '\'' | '{' | '}' | ';' | '/' | '\\' | '=' | '#' | '(' | ')' | '[' | ']'
            )
    }) {
        return Err(SystemOpsError::Validation(
            "keybind chord contains forbidden whitespace or KDL characters".into(),
        ));
    }

    let tokens: Vec<&str> = chord.split('+').collect();
    if tokens.is_empty() {
        return Err(SystemOpsError::Validation(
            "keybind chord must contain at least one key token".into(),
        ));
    }
    if tokens.len() > MAX_CHORD_TOKENS {
        return Err(SystemOpsError::Validation(format!(
            "keybind chord must contain at most {MAX_CHORD_TOKENS} tokens"
        )));
    }
    for tok in &tokens {
        if tok.is_empty() || tok.len() > MAX_CHORD_TOKEN_LEN {
            return Err(SystemOpsError::Validation(
                "keybind chord has an empty or oversized token".into(),
            ));
        }
        if !tok.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(SystemOpsError::Validation(format!(
                "invalid key token '{tok}' in chord '{chord}'"
            )));
        }
    }

    Ok(chord.to_string())
}

fn push_bounded_arg(args: &mut Vec<String>, arg: String) -> Result<(), SystemOpsError> {
    if arg.len() > MAX_COMMAND_ARG_BYTES {
        return Err(SystemOpsError::Validation(format!(
            "command argument exceeds maximum length of {MAX_COMMAND_ARG_BYTES} bytes"
        )));
    }
    if args.len() >= MAX_COMMAND_ARGS {
        return Err(SystemOpsError::Validation(format!(
            "command exceeds maximum of {MAX_COMMAND_ARGS} arguments"
        )));
    }
    args.push(arg);
    Ok(())
}

/// Split a shell-like command line string into argv tokens (`"..."` / `'...'` / `\` escaping).
pub fn split_command_args(raw: &str) -> Result<Vec<String>, SystemOpsError> {
    if raw.len() > MAX_COMMAND_RAW_BYTES || raw.chars().any(is_forbidden_arg_char) {
        return Err(SystemOpsError::Validation("shortcut-command".into()));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SystemOpsError::Validation(
            "command must not be empty".into(),
        ));
    }

    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote: Option<ActiveQuote> = None;
    let mut chars = trimmed.chars();

    while let Some(ch) = chars.next() {
        match quote {
            Some(ActiveQuote::Single) => {
                if ch == '\'' {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            Some(ActiveQuote::Double) => {
                if ch == '"' {
                    quote = None;
                } else if ch == '\\' {
                    let Some(next) = chars.next() else {
                        return Err(SystemOpsError::Validation(
                            "dangling escape inside double-quoted command argument".into(),
                        ));
                    };
                    current.push(next);
                } else {
                    current.push(ch);
                }
            }
            None => {
                if ch.is_whitespace() {
                    if in_token {
                        push_bounded_arg(&mut args, std::mem::take(&mut current))?;
                        in_token = false;
                    }
                } else if ch == '\'' {
                    quote = Some(ActiveQuote::Single);
                    in_token = true;
                } else if ch == '"' {
                    quote = Some(ActiveQuote::Double);
                    in_token = true;
                } else if ch == '\\' {
                    let Some(next) = chars.next() else {
                        return Err(SystemOpsError::Validation(
                            "dangling trailing backslash in command".into(),
                        ));
                    };
                    current.push(next);
                    in_token = true;
                } else {
                    current.push(ch);
                    in_token = true;
                }
            }
        }
        if current.len() > MAX_COMMAND_ARG_BYTES {
            return Err(SystemOpsError::Validation(format!(
                "command argument exceeds maximum length of {MAX_COMMAND_ARG_BYTES} bytes"
            )));
        }
    }

    if quote.is_some() {
        return Err(SystemOpsError::Validation(
            "unclosed quote in command string".into(),
        ));
    }
    if in_token {
        push_bounded_arg(&mut args, current)?;
    }
    if args.is_empty() || args[0].trim().is_empty() {
        return Err(SystemOpsError::Validation(
            "command executable must not be empty".into(),
        ));
    }
    Ok(args)
}

/// Validate a [`CustomKeybindEntry`] before rendering it into KDL.
pub(super) fn validate_custom_entry(entry: &CustomKeybindEntry) -> Result<(), SystemOpsError> {
    validate_custom_keybind_chord(&entry.chord)?;
    if entry.command.is_empty() || entry.command[0].trim().is_empty() {
        return Err(SystemOpsError::Validation(format!(
            "command for keybind '{}' must not be empty",
            entry.chord
        )));
    }
    if entry.command.len() > MAX_COMMAND_ARGS {
        return Err(SystemOpsError::Validation(format!(
            "command for keybind '{}' exceeds maximum of {MAX_COMMAND_ARGS} arguments",
            entry.chord
        )));
    }
    for arg in &entry.command {
        if arg.len() > MAX_COMMAND_ARG_BYTES {
            return Err(SystemOpsError::Validation(format!(
                "command argument for keybind '{}' exceeds {MAX_COMMAND_ARG_BYTES} bytes",
                entry.chord
            )));
        }
        // Outside quotes, Unicode separators split tokens. Within an
        // argument they would create a second visual line in review.
        if arg.contains(['\u{2028}', '\u{2029}']) || arg.chars().any(is_forbidden_arg_char) {
            return Err(SystemOpsError::Validation(
                "keybind command arguments must not contain NUL, newlines, Bidi, or control characters"
                    .into(),
            ));
        }
    }
    if entry.title.chars().any(|c| matches!(c, '\0' | '\n' | '\r')) {
        return Err(SystemOpsError::Validation(
            "keybind title must not contain NUL or newlines".into(),
        ));
    }
    if entry.title.chars().count() > MAX_TITLE_CHARS * 4 {
        return Err(SystemOpsError::Validation(format!(
            "keybind title exceeds maximum input length of {} characters",
            MAX_TITLE_CHARS * 4
        )));
    }
    Ok(())
}
