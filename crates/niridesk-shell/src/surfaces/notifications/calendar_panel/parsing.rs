//! Pure date/time parsing and Bidi/control-char sanitization for inline calendar reminders.
//!
//! # Responsibilities
//! - Formats Gregorian `(year, month, day)` as canonical `YYYY-MM-DD` ([`format_ymd`]).
//! - Parses optional leading `H:MM` / `HH:MM` (ASCII `:` or full-width `：`) in `00:00..=23:59`
//!   separating time from reminder title ([`parse_reminder_input`]).
//! - Strips ASCII control characters and Unicode Bidi override/isolate code points from titles so
//!   malicious reminder text cannot spoof rendered line direction or inject newlines.
//!
//! # Non-Responsibilities
//! - Does NOT touch GTK widgets or SQLite storage.

/// Format Gregorian `(year, month, day)` as canonical `YYYY-MM-DD`.
pub(crate) fn format_ymd(year: i32, month: i32, day: u8) -> String {
    format!("{year:04}-{month:02}-{day:02}")
}

/// Return `true` for Unicode Bidi override/isolate/mark controls (`U+061C`, `U+200E..=U+200F`,
/// `U+202A..=U+202E`, `U+2066..=U+2069`), zero-width format chars (`U+200B..=U+200D`, `U+2060`),
/// and BOM/ZWNBSP (`U+FEFF`).
const fn is_bidi_control(c: char) -> bool {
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

/// Strip control and Unicode Bidi override/isolate characters, mapping whitespace controls to
/// spaces and trimming leading/trailing whitespace.
pub(super) fn sanitize_reminder_title(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = true;
    for c in raw.chars() {
        if is_bidi_control(c) {
            continue;
        }
        if matches!(c, '\r' | '\n' | '\t') || c.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
            continue;
        }
        if c.is_control() {
            continue;
        }
        out.push(c);
        prev_space = false;
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Parse inline reminder input such as `"14:30 开会"`, `"9：05 取快递"`, or `"妈妈生日"`.
///
/// Recognizes an optional leading `H:MM` or `HH:MM` (ASCII `:` or full-width `：`) in `00:00..=23:59`,
/// normalizes it to `Some("HH:MM")`, sanitizes control/Bidi characters from the title, and returns
/// `None` if nothing remains after sanitization.
pub(crate) fn parse_reminder_input(raw: &str) -> Option<(Option<String>, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Check if the first whitespace-delimited token looks like `HH:MM` or `HH：MM`.
    let mut parts = trimmed.splitn(2, |c: char| c.is_whitespace());
    if let (Some(first), Some(rest)) = (parts.next(), parts.next())
        && let Some(norm_time) = normalize_hhmm_token(first)
    {
        let title = sanitize_reminder_title(rest);
        if title.is_empty() {
            return None;
        }
        return Some((Some(norm_time), title));
    }

    let title = sanitize_reminder_title(trimmed);
    if title.is_empty() {
        return None;
    }
    Some((None, title))
}

fn normalize_hhmm_token(tok: &str) -> Option<String> {
    let normalized = tok.replace('：', ":");
    let (h_str, m_str) = normalized.split_once(':')?;
    if !(1..=2).contains(&h_str.len()) || m_str.len() != 2 {
        return None;
    }
    let h: u8 = h_str.parse().ok()?;
    let m: u8 = m_str.parse().ok()?;
    if h <= 23 && m <= 59 {
        Some(format!("{h:02}:{m:02}"))
    } else {
        None
    }
}
