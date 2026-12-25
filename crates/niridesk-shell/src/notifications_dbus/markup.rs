//! HTML/Pango broken-tag stripper and XML entity decoder for untrusted notification text.
//!
//! - **Owns**: `strip_markup_and_normalize` (multi-line whitespace-first markup stripping,
//!   `<br>` -> `\n`, XML entity decoding, unclosed broken-tag recovery, ellipsis truncation).
//! - **Does NOT own**: Single-line metadata normalization or action pairing (`sanitize.rs`).
//! - **Safety**: Collapses `\r`, `\n`, `\t`, and non-control whitespace **before**
//!   `char::is_control()`; strips Bidi/control chars; trims trailing space before `'…'`;
//!   zero `unsafe` and zero panicking paths.

use super::sanitize::{is_forbidden_control_or_bidi, is_horizontal_whitespace};

/// Core multi-line markup stripper that tracks pending whitespace so trailing whitespace never
/// triggers spurious truncation and `'…'` never follows a trailing space.
pub(super) fn strip_markup_and_normalize(raw: &str, max_chars: usize) -> String {
    if raw.is_empty() || max_chars == 0 {
        return String::new();
    }

    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut char_count = 0usize;
    let mut pending_ws: Option<char> = None;
    let mut truncated = false;
    let mut chars = raw.chars().peekable();

    while let Some(ch) = chars.next() {
        // Collapse `\r`, `\n`, `\t`, and non-control whitespace BEFORE checking `is_control()`.
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
                set_ws('\n', &out, &mut pending_ws);
            } else {
                set_ws(' ', &out, &mut pending_ws);
            }
            continue;
        }
        if ch == '\n' {
            set_ws('\n', &out, &mut pending_ws);
            continue;
        }
        if is_horizontal_whitespace(ch) {
            set_ws(' ', &out, &mut pending_ws);
            continue;
        }
        if is_forbidden_control_or_bidi(ch) {
            continue;
        }

        if ch == '<'
            && let Some(&next_ch) = chars.peek()
            && (next_ch.is_ascii_alphabetic()
                || next_ch == '/'
                || next_ch == '!'
                || next_ch == '?')
        {
            handle_tag(
                &mut chars,
                max_chars,
                &mut out,
                &mut char_count,
                &mut pending_ws,
                &mut truncated,
            );
            if truncated {
                break;
            }
            continue;
        }

        if ch == '&' {
            handle_entity(
                &mut chars,
                max_chars,
                &mut out,
                &mut char_count,
                &mut pending_ws,
                &mut truncated,
            );
            if truncated {
                break;
            }
            continue;
        }

        if !push_visible(ch, max_chars, &mut out, &mut char_count, &mut pending_ws) {
            truncated = true;
            break;
        }
    }

    if !truncated {
        return out;
    }

    let keep = max_chars.saturating_sub(1);
    let mut clipped: String = out.chars().take(keep).collect();
    while clipped.ends_with(' ') || clipped.ends_with('\n') {
        clipped.pop();
    }
    clipped.push('…');
    clipped
}

fn push_visible(
    ch: char,
    max_chars: usize,
    out: &mut String,
    count: &mut usize,
    pending: &mut Option<char>,
) -> bool {
    let need = usize::from(pending.is_some()) + 1;
    if *count + need > max_chars {
        return false;
    }
    if let Some(ws) = pending.take() {
        out.push(ws);
        *count += 1;
    }
    out.push(ch);
    *count += 1;
    true
}

fn set_ws(ws: char, out: &str, pending: &mut Option<char>) {
    if out.is_empty() {
        return;
    }
    // Preserve newline priority over spaces so `<br/>` / `\n` is never downgraded to `' '`.
    if ws == '\n' || pending.is_none() {
        *pending = Some(ws);
    }
}

fn handle_tag(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    max_chars: usize,
    out: &mut String,
    char_count: &mut usize,
    pending_ws: &mut Option<char>,
    truncated: &mut bool,
) {
    let mut tag_name = String::with_capacity(12);
    let mut in_tag_name = true;
    let mut closed = false;
    let mut consumed_inside = String::new();

    for inner in chars.by_ref() {
        if inner == '>' {
            closed = true;
            break;
        }
        if in_tag_name {
            if inner.is_ascii_alphanumeric() || inner == '/' {
                if tag_name.len() < 16 {
                    tag_name.push(inner.to_ascii_lowercase());
                }
            } else {
                in_tag_name = false;
            }
        }
        if consumed_inside.len() < 256 {
            consumed_inside.push(inner);
        }
    }

    if closed && (tag_name == "br" || tag_name == "br/") {
        set_ws('\n', out, pending_ws);
    } else if !closed
        && let Some((_broken_head, rest)) = consumed_inside.split_once(char::is_whitespace)
    {
        for rc in sanitize_unclosed_tail(rest).chars() {
            if rc == ' ' {
                set_ws(' ', out, pending_ws);
            } else if !push_visible(rc, max_chars, out, char_count, pending_ws) {
                *truncated = true;
                break;
            }
        }
    }
}

fn handle_entity(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    max_chars: usize,
    out: &mut String,
    char_count: &mut usize,
    pending_ws: &mut Option<char>,
    truncated: &mut bool,
) {
    let mut entity = String::with_capacity(10);
    let mut found_semi = false;
    while let Some(&pk) = chars.peek() {
        if pk == ';' {
            chars.next();
            found_semi = true;
            break;
        }
        if pk.is_whitespace() || pk == '<' || pk == '&' || entity.len() >= 10 {
            break;
        }
        entity.push(pk);
        chars.next();
    }

    if found_semi && let Some(decoded) = decode_xml_entity(&entity) {
        if decoded == '\n' {
            set_ws('\n', out, pending_ws);
        } else if is_horizontal_whitespace(decoded) || decoded == '\r' {
            set_ws(' ', out, pending_ws);
        } else if !is_forbidden_control_or_bidi(decoded)
            && !push_visible(decoded, max_chars, out, char_count, pending_ws)
        {
            *truncated = true;
        }
        return;
    }

    if !push_visible('&', max_chars, out, char_count, pending_ws) {
        *truncated = true;
        return;
    }
    for ec in entity.chars() {
        if is_horizontal_whitespace(ec) || ec == '\r' {
            set_ws(' ', out, pending_ws);
        } else if !is_forbidden_control_or_bidi(ec)
            && !push_visible(ec, max_chars, out, char_count, pending_ws)
        {
            *truncated = true;
            return;
        }
    }
    if found_semi && !push_visible(';', max_chars, out, char_count, pending_ws) {
        *truncated = true;
    }
}

fn sanitize_unclosed_tail(fragment: &str) -> String {
    let mut out = String::with_capacity(fragment.len());
    let mut prev_space = false;
    for ch in fragment.chars() {
        if matches!(ch, '\r' | '\n' | '\t') || (!ch.is_control() && ch.is_whitespace()) {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
            continue;
        }
        if !is_forbidden_control_or_bidi(ch) && ch != '<' && ch != '>' {
            out.push(ch);
            prev_space = false;
        }
    }
    out
}

fn decode_xml_entity(entity: &str) -> Option<char> {
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some(' '),
        _ if entity.starts_with("#x") || entity.starts_with("#X") => {
            u32::from_str_radix(&entity[2..], 16)
                .ok()
                .and_then(char::from_u32)
        }
        _ if entity.starts_with('#') => entity[1..].parse::<u32>().ok().and_then(char::from_u32),
        _ => None,
    }
}
