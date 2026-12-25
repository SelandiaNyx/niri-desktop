//! Neighbor-context false-positive guards for candidate OTP tokens.
//!
//! - **Responsibility**: Rejects normalized candidate tokens surrounded by URLs, file paths,
//!   emails, query strings, hex literals (`0x...`), times/ports, currency prices/discounts,
//!   space-separated phone numbers, or nearer non-OTP identifier markers (order/tracking/phone).
//! - **Complexity & UTF-8 safety**: Bounds whitespace and prefix lookbacks using
//!   `floor_char_boundary` / `ceil_char_boundary` so adversarial no-whitespace and multibyte
//!   payloads stay linear `O(N)` and never panic on char boundaries.
//! - **Explicitly does NOT do**: Cue discovery, tokenization, or final candidate ranking.

use super::cues::{CURRENCY_SUFFIXES, EN_STRONG_CUES, NON_OTP_ID_MARKERS, ZH_STRONG_CUES};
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
    let prev_char = before.chars().next_back();
    let next_char = after.chars().next();

    // Reject URLs, file paths, emails, query strings, and hex prefixes (`0x...`).
    if matches!(
        prev_char,
        Some('/') | Some('@') | Some('=') | Some('_') | Some('#')
    ) {
        return true;
    }
    if prev_char == Some('.')
        && before
            .trim_end_matches(|c: char| c.is_ascii_digit())
            .ends_with('.')
    {
        // Decimal price like `19.9999`
        return true;
    }
    if let Some(prev_ch) = prev_char
        && (prev_ch == 'x' || prev_ch == 'X')
        && before[..before.len() - prev_ch.len_utf8()].ends_with('0')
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
        // Time `14:3000` or port `:8080`
        let before_colon = before[..before.len() - 1].chars().next_back();
        if before_colon.is_some_and(|c| c.is_ascii_alphanumeric()) {
            return true;
        }
    }
    if prev_char == Some('+') {
        // International phone prefix `+861380013`
        return true;
    }

    // Reject prices: currency symbol before or decimal cents / currency unit after.
    let before_trim = before.trim_end();
    if before_trim
        .chars()
        .next_back()
        .is_some_and(|c| matches!(c, '$' | '¥' | '￥' | '€' | '£'))
    {
        return true;
    }
    if after.starts_with('.')
        && after
            .get(1..3)
            .is_some_and(|s| s.bytes().all(|b| b.is_ascii_digit()))
    {
        return true;
    }
    let after_lower_trim = lower[end..].trim_start();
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

    // Reject space-separated Chinese/international phone numbers (`138 0013 8000`).
    if is_numeric_only {
        let prev_digits = before
            .trim_end()
            .chars()
            .rev()
            .take_while(char::is_ascii_digit)
            .count();
        let next_digits = after
            .trim_start()
            .chars()
            .take_while(char::is_ascii_digit)
            .count();
        if prev_digits + normalized.len() + next_digits >= 10 {
            return true;
        }
    }

    // Reject numbers immediately tagged as order/tracking/phone IDs unless an OTP cue sits even
    // closer right before the token (e.g. "订单已发出，登录验证码 482913").
    let window_start = floor_char_boundary(lower, start.saturating_sub(28));
    let prefix_window = &lower[window_start..start];
    let has_local_non_otp = NON_OTP_ID_MARKERS.iter().any(|m| prefix_window.contains(m));
    if has_local_non_otp {
        let local_otp_pos = ZH_STRONG_CUES
            .iter()
            .filter_map(|c| prefix_window.rfind(c))
            .chain(EN_STRONG_CUES.iter().filter_map(|c| prefix_window.rfind(c)))
            .max();
        let local_bad_pos = NON_OTP_ID_MARKERS
            .iter()
            .filter_map(|m| prefix_window.rfind(m))
            .max();
        if local_bad_pos.is_some_and(|bp| local_otp_pos.is_none_or(|op| op < bp)) {
            return true;
        }
    }

    false
}
