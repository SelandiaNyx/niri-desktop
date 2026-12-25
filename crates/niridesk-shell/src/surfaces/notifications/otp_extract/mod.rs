//! Pure-Rust, zero-dependency bilingual 2FA / OTP verification code extractor.
//!
//! - **Responsibility**: Scans notification `summary` and `body` strings for Chinese and English
//!   verification-code contexts (`验证码`, `校验码`, `动态码`, `安全码`, `OTP`, `2FA`, `PIN`,
//!   `passcode`, `verification`, `code`, etc.) and returns the most likely 4–8 character token.
//! - **Module layout**:
//!   - `cues`: bilingual cue keyword tables and word-boundary cue position matching.
//!   - `tokenize`: ASCII alphanumeric/hyphen candidate tokenization and normalization.
//!   - `filters`: neighbor, URL, price, phone-number, and non-OTP identifier false-positive guards.
//!   - `scoring`: bounded `O(1)` window slicing, cue-proximity scoring, and best-candidate selection.
//! - **Explicitly does NOT do**: Network requests, clipboard writes, regex compilation, or logging
//!   of extracted secret codes (callers must never log the returned value).
//! - **False-positive guards**: Rejects calendar years (`1900`–`2099`), currency prices (`$1999`,
//!   `¥299`), phone numbers, URLs/emails/paths, dates/times, error/exit/zip/promo codes, and long
//!   order IDs or hex hashes.

mod cues;
mod filters;
mod scoring;
mod tokenize;

#[cfg(test)]
mod tests;

/// Extract a likely 2FA / OTP verification code from a notification's `summary` and `body`.
///
/// Never logs or persists the returned code. Returns `None` when no confident OTP cue or valid
/// token is present.
pub(crate) fn extract_otp_code(summary: &str, body: &str) -> Option<String> {
    if !summary.trim().is_empty()
        && let Some(code) = scoring::scan_single_text(summary)
    {
        return Some(code);
    }
    if !body.trim().is_empty() {
        return scoring::scan_single_text(body);
    }
    None
}

/// Return the largest UTF-8 char boundary index in `s` that is `<= idx`.
pub(super) fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Return the smallest UTF-8 char boundary index in `s` that is `>= idx`.
pub(super) fn ceil_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}
