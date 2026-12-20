//! Pure-Rust, zero-dependency bilingual 2FA / OTP verification code extractor.
//!
//! - **Responsibility**: Scans notification `summary` and `body` strings for Chinese and English
//!   verification-code contexts (`验证码`, `校验码`, `动态码`, `安全码`, `OTP`, `2FA`, `PIN`,
//!   `passcode`, `verification`, `code`, etc.) and returns the most likely 4–8 character token.
//! - **Explicitly does NOT do**: Network requests, clipboard writes, regex compilation, or logging
//!   of extracted secret codes (callers must never log the returned value).
//! - **False-positive guards**: Rejects calendar years (`1900`–`2099`), currency prices (`$1999`,
//!   `¥299`), phone numbers, URLs/emails/paths, dates/times, error/exit/zip/promo codes, and long
//!   order IDs or hex hashes.

/// Strong Chinese OTP cues that unambiguously signal a verification / one-time code.
const ZH_STRONG_CUES: &[&str] = &[
    "验证码",
    "校验码",
    "动态码",
    "安全码",
    "认证码",
    "确认码",
    "登录码",
    "短信码",
    "动态口令",
    "动态密码",
    "一次性密码",
    "验证代码",
];

/// Strong English OTP cues (matched case-insensitively on word boundaries).
const EN_STRONG_CUES: &[&str] = &[
    "otp",
    "2fa",
    "mfa",
    "totp",
    "passcode",
    "verification",
    "verify",
    "one-time",
    "onetime",
    "pin",
    "auth code",
    "security code",
    "login code",
    "sign-in code",
    "signin code",
    "access code",
    "confirmation code",
    "verification code",
    "one time",
];

/// Generic word cues rejected when preceded by non-OTP qualifiers (e.g. "error code", "zip code").
const EN_REJECT_CODE_PREFIXES: &[&str] = &[
    "error", "exit", "status", "http", "return", "source", "zip", "postal", "area", "country",
    "promo", "coupon", "discount", "referral", "invite", "qr", "bar", "color", "colour", "hex",
    "swift", "iban", "mcc", "icd", "err",
];

/// Context keywords that denote non-OTP identifiers (order/tracking/invoice/PR/commit numbers).
const NON_OTP_ID_MARKERS: &[&str] = &[
    "order", "tracking", "invoice", "ticket", "issue", "commit", "receipt", "订单", "单号",
    "运单", "流水号", "发票", "工单", "编号", "快递", "订单号", "电话", "手机", "call", "tel",
    "phone", "mobile",
];

/// Currency suffixes that immediately follow prices in Chinese/English copy.
const CURRENCY_SUFFIXES: &[&str] = &["元", "块", "美元", "欧元", "英镑", "usd", "cny", "rmb", "eur", "gbp"];

/// Extract a likely 2FA / OTP verification code from a notification's `summary` and `body`.
///
/// Never logs or persists the returned code. Returns `None` when no confident OTP cue or valid
/// token is present.
pub(crate) fn extract_otp_code(summary: &str, body: &str) -> Option<String> {
    if !summary.trim().is_empty()
        && let Some(code) = scan_single_text(summary)
    {
        return Some(code);
    }
    if !body.trim().is_empty() {
        return scan_single_text(body);
    }
    None
}

/// Bounded scan budget so multi-KiB adversarial notification bodies stay strictly `O(1)` per call
/// while still catching OTP codes located near either the beginning or the end of a long message.
const MAX_OTP_SCAN_BYTES: usize = 2048;
const OTP_HEAD_WINDOW_BYTES: usize = 1536;
const OTP_TAIL_WINDOW_BYTES: usize = 512;

fn has_at_least_two_ascii_digits(bytes: &[u8]) -> bool {
    let mut digits = 0u8;
    for &b in bytes {
        if b.is_ascii_digit() {
            digits += 1;
            if digits >= 2 {
                return true;
            }
        }
    }
    false
}

fn scan_single_text(text: &str) -> Option<String> {
    if text.len() > MAX_OTP_SCAN_BYTES {
        let head_end = floor_char_boundary(text, OTP_HEAD_WINDOW_BYTES);
        if let Some(code) = scan_bounded_window(&text[..head_end]) {
            return Some(code);
        }
        let tail_start = ceil_char_boundary(text, text.len().saturating_sub(OTP_TAIL_WINDOW_BYTES));
        return scan_bounded_window(&text[tail_start..]);
    }
    scan_bounded_window(text)
}

fn scan_bounded_window(text: &str) -> Option<String> {
    // Every accepted OTP format contains at least 2 ASCII digits, so digit-free windows skip
    // lowercasing and all cue scans with zero heap allocation.
    if !has_at_least_two_ascii_digits(text.as_bytes()) {
        return None;
    }
    // All English cues/markers are lowercase ASCII and Chinese cues are caseless, so ASCII folding
    // avoids full Unicode case-mapping tables while preserving exact cue semantics.
    let lower = text.to_ascii_lowercase();
    let has_strong_cue = has_any_strong_cue(&lower);
    let has_generic_code = has_valid_generic_code_cue(&lower);

    if !has_strong_cue && !has_generic_code {
        return None;
    }

    // Collect cue byte positions so we prefer tokens closest to an OTP keyword when multiple
    // numbers appear in the same notification (e.g. "有效时间 5 分钟，验证码 482913").
    let cue_positions = collect_cue_positions(&lower);
    let mut best: Option<(i32, usize, String)> = None;

    for (start, end, raw_tok) in tokenize_candidates(text) {
        let Some((normalized, is_numeric_only)) = normalize_token(text, start, end, raw_tok) else {
            continue;
        };

        if is_rejected_by_neighbors(text, &lower, start, end, &normalized, is_numeric_only) {
            continue;
        }

        // Alphanumeric tokens require a strong cue and at least 2 ASCII digits to avoid picking
        // random words or identifiers like "PASS" or "VER1".
        if !is_numeric_only {
            let digits = normalized.bytes().filter(u8::is_ascii_digit).count();
            if !has_strong_cue || digits < 2 {
                continue;
            }
        }

        // If only generic "code" appeared (no strong cue), demand pure 4-8 digit tokens that
        // aren't followed by obvious non-OTP units.
        if !has_strong_cue && !is_numeric_only {
            continue;
        }

        let min_dist = cue_positions
            .iter()
            .map(|&cp| {
                if start >= cp {
                    start - cp
                } else {
                    cp.saturating_sub(end)
                }
            })
            .min()
            .unwrap_or(usize::MAX);

        // Score higher for 6-digit pure numeric codes and closer proximity to the cue keyword.
        let mut score: i32 = 0;
        if is_numeric_only {
            score += 40;
            match normalized.len() {
                6 => score += 30,
                4 => score += 12,
                5 | 7 | 8 => score += 18,
                _ => {}
            }
        } else {
            score += 20;
        }
        if has_strong_cue {
            score += 20;
        }
        if min_dist <= 24 {
            score += 35;
        } else if min_dist <= 64 {
            score += 18;
        } else if min_dist > 140 {
            // Very distant from any OTP keyword -> likely unrelated number.
            continue;
        }
        // Slight penalty for immediate duration suffixes like "5分钟" (though length>=4 already
        // filters most durations).
        let after = &lower[end..];
        if after.trim_start().starts_with("分钟")
            || after.trim_start().starts_with("min")
            || after.trim_start().starts_with("sec")
            || after.trim_start().starts_with("秒")
        {
            continue;
        }

        let replace = match &best {
            None => true,
            Some((best_score, best_dist, _)) => {
                score > *best_score || (score == *best_score && min_dist < *best_dist)
            }
        };
        if replace {
            best = Some((score, min_dist, normalized));
        }
    }

    best.map(|(_, _, code)| code)
}

fn has_any_strong_cue(lower: &str) -> bool {
    ZH_STRONG_CUES.iter().any(|cue| lower.contains(cue))
        || EN_STRONG_CUES.iter().any(|cue| contains_en_phrase(lower, cue))
}

fn has_valid_generic_code_cue(lower: &str) -> bool {
    let needle = "code";
    let mut from = 0;
    while let Some(rel) = lower[from..].find(needle) {
        let start = from + rel;
        let end = start + needle.len();
        from = end;
        if !is_en_word_boundary(lower, start, end) {
            continue;
        }
        let prev_word = lower[..start]
            .trim_end()
            .rsplit(|c: char| !c.is_ascii_alphanumeric())
            .next()
            .unwrap_or("");
        if EN_REJECT_CODE_PREFIXES.contains(&prev_word) {
            continue;
        }
        return true;
    }
    false
}

fn collect_cue_positions(lower: &str) -> Vec<usize> {
    let mut positions = Vec::new();
    for cue in ZH_STRONG_CUES {
        let mut from = 0;
        while let Some(rel) = lower[from..].find(cue) {
            positions.push(from + rel);
            from += rel + cue.len();
        }
    }
    for cue in EN_STRONG_CUES {
        let mut from = 0;
        while let Some(rel) = lower[from..].find(cue) {
            let start = from + rel;
            let end = start + cue.len();
            if is_en_word_boundary(lower, start, end) {
                positions.push(start);
            }
            from = end;
        }
    }
    let mut from = 0;
    while let Some(rel) = lower[from..].find("code") {
        let start = from + rel;
        let end = start + 4;
        if is_en_word_boundary(lower, start, end) {
            let prev_word = lower[..start]
                .trim_end()
                .rsplit(|c: char| !c.is_ascii_alphanumeric())
                .next()
                .unwrap_or("");
            if !EN_REJECT_CODE_PREFIXES.contains(&prev_word) {
                positions.push(start);
            }
        }
        from = end;
    }
    positions
}

fn contains_en_phrase(lower: &str, phrase: &str) -> bool {
    let mut from = 0;
    while let Some(rel) = lower[from..].find(phrase) {
        let start = from + rel;
        let end = start + phrase.len();
        if is_en_word_boundary(lower, start, end) {
            return true;
        }
        from = end;
    }
    false
}

fn is_en_word_boundary(text: &str, start: usize, end: usize) -> bool {
    let before_ok = text[..start]
        .chars()
        .next_back()
        .is_none_or(|c| !c.is_ascii_alphanumeric());
    let after_ok = text[end..]
        .chars()
        .next()
        .is_none_or(|c| !c.is_ascii_alphanumeric());
    before_ok && after_ok
}

/// Split text into `(start_byte, end_byte, slice)` candidate tokens consisting of ASCII
/// alphanumerics (plus internal `-` for Google `G-482913` or grouped `482-913` forms).
fn tokenize_candidates(text: &str) -> Vec<(usize, usize, &str)> {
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
fn normalize_token(text: &str, start: usize, end: usize, raw: &str) -> Option<(String, bool)> {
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
    if ["px", "rem", "em", "kb", "mb", "gb", "tb", "hz", "ms", "usd", "cny", "rmb", "eur", "gbp"]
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

fn is_rejected_by_neighbors(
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
    if matches!(prev_char, Some('/') | Some('@') | Some('=') | Some('_') | Some('#')) {
        return true;
    }
    if prev_char == Some('.') && before.trim_end_matches(|c: char| c.is_ascii_digit()).ends_with('.') {
        // Decimal price like `19.9999`
        return true;
    }
    if let Some(prev_ch) = prev_char
        && (prev_ch == 'x' || prev_ch == 'X')
        && before[..before.len() - prev_ch.len_utf8()].ends_with('0')
    {
        return true;
    }
    if matches!(next_char, Some('/') | Some('@') | Some('%') | Some('_') | Some(':')) {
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

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn ceil_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}
