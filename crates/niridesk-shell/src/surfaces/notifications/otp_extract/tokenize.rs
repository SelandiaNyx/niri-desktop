//! OTP candidate tokenization and token-level normalization/validation.
//!
//! - **Responsibility**: Splits a scan window into ASCII alphanumeric tokens (keeping internal
//!   hyphens intact) and normalizes valid Google (`G-482913`), grouped numeric (`482-913`,
//!   `1234-5678`), plain 4–8 digit numeric, and uppercase 6–8 char alphanumeric OTP tokens.
//! - **Rejection invariants**: Rejects calendar years (`1900`–`2099`), phone-like hyphen chains,
//!   tokens shorter than 4 or longer than 8 chars, lowercase alphanumeric words, and unit/currency
//!   suffixes (`px`, `mb`, `usd`, etc.).
//! - **Explicitly does NOT do**: Context cue detection, neighbor/URL/price rejection, or scoring.

/// Split text into `(start_byte, end_byte, slice)` candidate tokens consisting of ASCII
/// alphanumerics (plus internal `-` for Google `G-482913` or grouped `482-913` forms).
pub(super) fn tokenize_candidates(text: &str) -> Vec<(usize, usize, &str)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphanumeric() {
            let start = i;
            i += 1;
            while i < bytes.len() {
                let b = bytes[i];
                if b.is_ascii_alphanumeric() {
                    i += 1;
                } else if b == b'-'
                    && i + 1 < bytes.len()
                    && bytes[i + 1].is_ascii_alphanumeric()
                {
                    // Allow internal hyphen to keep `G-482913` / `482-913` / phone numbers intact
                    // so phone numbers are cleanly rejected as too long instead of split.
                    i += 1;
                } else {
                    break;
                }
            }
            out.push((start, i, &text[start..i]));
        } else {
            i += 1;
        }
    }
    out
}

/// Validate and normalize a raw token candidate. Returns `(normalized_code, is_numeric_only)`.
pub(super) fn normalize_token(
    text: &str,
    start: usize,
    end: usize,
    raw: &str,
) -> Option<(String, bool)> {
    // Handle `G-482913` (Google 2FA format) -> `482913`
    if raw.len() == 8
        && raw.as_bytes()[1] == b'-'
        && matches!(raw.as_bytes()[0], b'G' | b'g')
        && raw[2..].bytes().all(|b| b.is_ascii_digit())
    {
        return Some((raw[2..].to_string(), true));
    }

    // Handle grouped `123-456` or `1234-5678` numeric codes -> digits only.
    if let Some((a, b)) = raw.split_once('-')
        && !b.contains('-')
        && a.bytes().all(|c| c.is_ascii_digit())
        && b.bytes().all(|c| c.is_ascii_digit())
        && ((a.len() == 3 && b.len() == 3) || (a.len() == 4 && b.len() == 4))
    {
        // Reject calendar-like `YYYY-MM` or phone tails attached to another hyphen/plus.
        let before = text[..start].chars().next_back();
        let after = text[end..].chars().next();
        if before == Some('+') || after == Some('-') {
            return None;
        }
        let mut combined = String::with_capacity(a.len() + b.len());
        combined.push_str(a);
        combined.push_str(b);
        return Some((combined, true));
    }

    // Reject any other hyphenated sequence (phone numbers, dates, UUID fragments, order IDs).
    if raw.contains('-') {
        return None;
    }

    if !(4..=8).contains(&raw.len()) {
        return None;
    }

    if raw.bytes().all(|b| b.is_ascii_digit()) {
        // Reject calendar years `1900..=2099`.
        if raw.len() == 4
            && let Ok(num) = raw.parse::<u16>()
            && (1900..=2099).contains(&num)
        {
            return None;
        }
        return Some((raw.to_string(), true));
    }

    // Alphanumeric OTP candidate: must contain at least one digit and not be lowercase English prose.
    if !raw.bytes().any(|b| b.is_ascii_digit()) {
        return None;
    }
    if !(6..=8).contains(&raw.len()) {
        return None;
    }
    // Reject tokens that look like `123px`, `100mb`, `2026q1`, `1999usd`, `50fps`, `v2026` etc.
    let lower = raw.to_ascii_lowercase();
    if [
        "px", "rem", "em", "kb", "mb", "gb", "tb", "hz", "ms", "usd", "cny", "rmb", "eur", "gbp",
    ]
    .iter()
    .any(|suf| lower.ends_with(suf))
    {
        return None;
    }
    // Require uppercase letters for alphanumeric OTPs so lowercase order/unit tokens stay out.
    if raw.bytes().any(|b| b.is_ascii_lowercase()) {
        return None;
    }
    Some((raw.to_string(), false))
}
