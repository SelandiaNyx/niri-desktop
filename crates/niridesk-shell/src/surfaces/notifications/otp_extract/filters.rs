//! Neighbor-context false-positive guards for candidate OTP tokens.
//!
//! - **Responsibility**: Rejects normalized candidate tokens surrounded by URLs, file paths,
//!   emails, query strings, hex literals (`0x...`), times/ports, currency prices/discounts,
//!   space-separated phone numbers, or nearer non-OTP identifier markers (order/tracking/phone).
//! - **Complexity & UTF-8 safety**: Bounds whitespace and prefix lookbacks using
//!   `floor_char_boundary` / `ceil_char_boundary` so adversarial no-whitespace and multibyte
//!   payloads stay linear `O(N)` and never panic on char boundaries.
//! - **Explicitly does NOT do**: Cue discovery, tokenization, or final candidate ranking.

use super::cues::{
    CURRENCY_SUFFIXES, EN_STRONG_CUES, NON_OTP_ID_MARKERS, ZH_STRONG_CUES, ends_with_valid_otp_cue,
    is_bidi_or_invisible, is_ignorable_separator, rfind_in_window_bounded,
};
use super::{ceil_char_boundary, floor_char_boundary};

/// Return `true` when immediate neighbors or the local 28-byte prefix disqualify the token.
pub(super) fn is_rejected_by_neighbors(
    text: &str,
    lower: &str,
    start: usize,
    end: usize,
    normalized: &str,
    is_numeric_only: bool,
) -> bool {
    let before = &text[..start];
    let after = &text[end..];
    // Strip canonical Bidi/invisible format chars when inspecting immediate neighbors so injected
    // zero-width characters cannot bypass currency, punctuation, `0x`, or colon guards.
    let before_no_bidi = before.trim_end_matches(is_bidi_or_invisible);
    let after_no_bidi = after.trim_start_matches(is_bidi_or_invisible);
    let prev_char = before_no_bidi.chars().next_back();
    let next_char = after_no_bidi.chars().next();

    // Reject URLs, file paths, emails, query strings, and hex prefixes (`0x...`).
    if matches!(
        prev_char,
        Some('/') | Some('@') | Some('=') | Some('_') | Some('#')
    ) {
        return true;
    }
    if prev_char == Some('.')
        && before_no_bidi
            .trim_end_matches(|c: char| c.is_ascii_digit())
            .ends_with('.')
    {
        // Decimal price like `19.9999`
        return true;
    }
    if let Some(prev_ch) = prev_char
        && (prev_ch == 'x' || prev_ch == 'X')
        && before_no_bidi[..before_no_bidi.len() - prev_ch.len_utf8()]
            .trim_end_matches(is_bidi_or_invisible)
            .ends_with('0')
    {
        return true;
    }
    if matches!(
        next_char,
        Some('/') | Some('@') | Some('%') | Some('_') | Some(':')
    ) {
        return true;
    }
    if prev_char == Some(':') {
        // Reject time `14:3000`, port `localhost:8080`, and URL scheme `http:482913`, while
        // allowing no-space English cue forms such as `OTP:482913`, `code:482913`, and `PIN:8420`.
        let colon_start = before_no_bidi.len() - 1;
        let before_colon = before_no_bidi[..colon_start]
            .trim_end_matches(is_bidi_or_invisible)
            .chars()
            .next_back();
        if before_colon.is_some_and(|c| c.is_ascii_alphanumeric())
            && !ends_with_valid_otp_cue(lower, colon_start)
        {
            return true;
        }
    }
    if prev_char == Some('+') {
        // International phone prefix `+861380013`
        return true;
    }

    // Reject prices: currency symbol before or decimal cents / currency unit after.
    let before_trim = before.trim_end_matches(is_ignorable_separator);
    if before_trim
        .chars()
        .next_back()
        .is_some_and(|c| matches!(c, '$' | '¥' | '￥' | '€' | '£'))
    {
        return true;
    }
    if after_no_bidi.starts_with('.')
        && after_no_bidi[1..]
            .trim_start_matches(is_bidi_or_invisible)
            .as_bytes()
            .get(..2)
            .is_some_and(|b| b.iter().all(u8::is_ascii_digit))
    {
        return true;
    }
    let after_lower_trim = lower[end..].trim_start_matches(is_ignorable_separator);
    if CURRENCY_SUFFIXES
        .iter()
        .any(|suf| after_lower_trim.starts_with(suf))
        || after_lower_trim.starts_with('折')
        || after_lower_trim.starts_with('%')
    {
        return true;
    }

    // Reject URL host/path segments (`https://example.com/123456`). Bound the whitespace search to
    // ±128 bytes so adversarial no-whitespace payloads remain strictly linear `O(N)`.
    let line_left_bound = floor_char_boundary(before, start.saturating_sub(128));
    let line_right_bound = ceil_char_boundary(text, end.saturating_add(128));
    let token_line_start = before[line_left_bound..]
        .match_indices(char::is_whitespace)
        .next_back()
        .map_or(line_left_bound, |(p, ws)| line_left_bound + p + ws.len());
    let token_line_end = text[end..line_right_bound]
        .find(char::is_whitespace)
        .map_or(line_right_bound, |p| end + p);
    let surrounding_word = &lower[token_line_start..token_line_end];
    if surrounding_word.contains("://") || surrounding_word.contains("www.") {
        return true;
    }

    // Reject space-separated Chinese/international phone numbers (`138 0013 8000`) by walking all
    // adjacent digit groups left and right so trailing groups (`8000`) cannot evade the 10-digit cap.
    if is_numeric_only {
        let needed = 10usize.saturating_sub(normalized.len());
        let prev_digits = count_adjacent_digits_left(before, needed);
        let remaining = needed.saturating_sub(prev_digits);
        if remaining == 0 || count_adjacent_digits_right(after, remaining) >= remaining {
            return true;
        }
    }

    // Reject numbers immediately tagged as order/tracking/phone IDs unless an OTP cue sits even
    // closer right before the token (e.g. "订单已发出，登录验证码 482913"). ASCII markers and cues
    // enforce word boundaries against the full `lower` string (`"tel"` != `"hotel"`, `"pin"` != `"spin"`).
    let window_start = floor_char_boundary(lower, start.saturating_sub(28));
    let local_bad_pos = NON_OTP_ID_MARKERS
        .iter()
        .filter_map(|m| rfind_in_window_bounded(lower, window_start, start, m))
        .max();
    if let Some(bp) = local_bad_pos {
        let local_otp_pos = ZH_STRONG_CUES
            .iter()
            .filter_map(|c| rfind_in_window_bounded(lower, window_start, start, c))
            .chain(
                EN_STRONG_CUES
                    .iter()
                    .filter_map(|c| rfind_in_window_bounded(lower, window_start, start, c)),
            )
            .max();
        if local_otp_pos.is_none_or(|op| op < bp) {
            return true;
        }
    }

    false
}

/// Count consecutive ASCII digits in whitespace/Bidi-separated groups immediately before the end
/// of `s`, stopping early once `total >= limit`.
fn count_adjacent_digits_left(mut s: &str, limit: usize) -> usize {
    let mut total = 0;
    while total < limit {
        s = s.trim_end_matches(is_ignorable_separator);
        let group_len = s.chars().rev().take_while(char::is_ascii_digit).count();
        if group_len == 0 {
            break;
        }
        total += group_len;
        // ASCII digits are 1 byte each, so `s.len() - group_len` is always a UTF-8 char boundary.
        s = &s[..s.len() - group_len];
        if !s.chars().next_back().is_some_and(is_ignorable_separator) {
            break;
        }
    }
    total
}

/// Count consecutive ASCII digits in whitespace/Bidi-separated groups immediately after the start
/// of `s`, stopping early once `total >= limit`.
fn count_adjacent_digits_right(mut s: &str, limit: usize) -> usize {
    let mut total = 0;
    while total < limit {
        s = s.trim_start_matches(is_ignorable_separator);
        let group_len = s.chars().take_while(char::is_ascii_digit).count();
        if group_len == 0 {
            break;
        }
        total += group_len;
        // ASCII digits are 1 byte each, so `group_len` is always a UTF-8 char boundary.
        s = &s[group_len..];
        if !s.chars().next().is_some_and(is_ignorable_separator) {
            break;
        }
    }
    total
}
