//! Bilingual OTP cue keyword tables and word-boundary cue position scanning.
//!
//! - **Responsibility**: Defines strong Chinese/English verification cues, non-OTP qualifiers
//!   (`error code`, `zip code`, `promo code`), order/phone markers, and currency suffixes, and
//!   locates valid cue byte offsets in ASCII-folded notification windows.
//! - **Boundary invariants**: English phrases require ASCII alphanumeric word boundaries so
//!   substrings like `opcode` or `myotp` never trigger cue detection. Callers must pass
//!   ASCII-lowercased text into the matching helpers.
//! - **Explicitly does NOT do**: Tokenizing numeric candidates, normalizing codes, or scoring
//!   distances.

/// Strong Chinese OTP cues that unambiguously signal a verification / one-time code.
pub(super) const ZH_STRONG_CUES: &[&str] = &[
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
pub(super) const EN_STRONG_CUES: &[&str] = &[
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
pub(super) const NON_OTP_ID_MARKERS: &[&str] = &[
    "order", "tracking", "invoice", "ticket", "issue", "commit", "receipt", "订单", "单号",
    "运单", "流水号", "发票", "工单", "编号", "快递", "订单号", "电话", "手机", "call", "tel",
    "phone", "mobile",
];

/// Currency suffixes that immediately follow prices in Chinese/English copy.
pub(super) const CURRENCY_SUFFIXES: &[&str] = &[
    "元", "块", "美元", "欧元", "英镑", "usd", "cny", "rmb", "eur", "gbp",
];

/// Return `true` when `c` is one of the canonical 17 Unicode Bidi / invisible format code points.
pub(super) const fn is_bidi_or_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' // ARABIC LETTER MARK
            | '\u{200B}' // ZERO WIDTH SPACE
            | '\u{200C}' // ZERO WIDTH NON-JOINER
            | '\u{200D}' // ZERO WIDTH JOINER
            | '\u{200E}' // LEFT-TO-RIGHT MARK
            | '\u{200F}' // RIGHT-TO-LEFT MARK
            | '\u{202A}' // LEFT-TO-RIGHT EMBEDDING
            | '\u{202B}' // RIGHT-TO-LEFT EMBEDDING
            | '\u{202C}' // POP DIRECTIONAL FORMATTING
            | '\u{202D}' // LEFT-TO-RIGHT OVERRIDE
            | '\u{202E}' // RIGHT-TO-LEFT OVERRIDE
            | '\u{2060}' // WORD JOINER
            | '\u{2066}' // LEFT-TO-RIGHT ISOLATE
            | '\u{2067}' // RIGHT-TO-LEFT ISOLATE
            | '\u{2068}' // FIRST STRONG ISOLATE
            | '\u{2069}' // POP DIRECTIONAL ISOLATE
            | '\u{FEFF}' // ZERO WIDTH NO-BREAK SPACE / BOM
    )
}

/// Return `true` for Unicode whitespace or canonical Bidi/invisible separators.
pub(super) fn is_ignorable_separator(c: char) -> bool {
    c.is_whitespace() || is_bidi_or_invisible(c)
}

/// Return `true` when `lower` contains at least one strong Chinese or English OTP cue.
pub(super) fn has_any_strong_cue(lower: &str) -> bool {
    ZH_STRONG_CUES.iter().any(|cue| lower.contains(cue))
        || EN_STRONG_CUES.iter().any(|cue| contains_en_phrase(lower, cue))
}

/// Return `true` when `lower` contains a word-bounded `"code"` not preceded by a rejected
/// non-OTP qualifier (e.g. `"error code"`, `"promo-code"`, `"error: code"`, `"error\u{200B}code"`).
pub(super) fn has_valid_generic_code_cue(lower: &str) -> bool {
    let needle = "code";
    let mut from = 0;
    while let Some(rel) = lower[from..].find(needle) {
        let start = from + rel;
        let end = start + needle.len();
        from = end;
        if !is_en_word_boundary(lower, start, end) {
            continue;
        }
        if is_rejected_code_prefix(lower, start) {
            continue;
        }
        return true;
    }
    false
}

/// Collect byte start offsets of every valid strong or generic OTP cue in `lower`.
pub(super) fn collect_cue_positions(lower: &str) -> Vec<usize> {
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
        if is_en_word_boundary(lower, start, end) && !is_rejected_code_prefix(lower, start) {
            positions.push(start);
        }
        from = end;
    }
    positions
}

/// Return `true` when `lower[..end]` (after trimming trailing Bidi/invisible chars) ends
/// immediately with a word-bounded English strong OTP cue or non-rejected `"code"` cue.
/// Rejects hostname-style `.otp:8080` prefixes so `host.otp:port` stays blocked.
pub(super) fn ends_with_valid_otp_cue(lower: &str, end: usize) -> bool {
    let trimmed = lower[..end].trim_end_matches(is_bidi_or_invisible);
    let matches_at_end = |cue: &str| {
        let Some(prefix) = trimmed.strip_suffix(cue) else {
            return false;
        };
        let cue_start = prefix.len();
        let before_ch = prefix.chars().next_back();
        before_ch.is_none_or(|c| !c.is_ascii_alphanumeric() && c != '.')
            && (cue != "code" || !is_rejected_code_prefix(trimmed, cue_start))
    };
    EN_STRONG_CUES.iter().any(|cue| matches_at_end(cue)) || matches_at_end("code")
}

/// Return the rightmost byte offset (relative to `window_start`) of `needle` inside
/// `lower[window_start..window_end]`, enforcing ASCII word boundaries against the full `lower`
/// buffer for ASCII needles so truncated window edges cannot spoof a boundary.
pub(super) fn rfind_in_window_bounded(
    lower: &str,
    window_start: usize,
    window_end: usize,
    needle: &str,
) -> Option<usize> {
    let window = &lower[window_start..window_end];
    if !needle.is_ascii() {
        return window.rfind(needle);
    }
    let mut search_end = window.len();
    while let Some(rel) = window[..search_end].rfind(needle) {
        let abs_start = window_start + rel;
        let abs_end = abs_start + needle.len();
        if is_en_word_boundary(lower, abs_start, abs_end) {
            return Some(rel);
        }
        // `needle` is ASCII so `rel + needle.len() - 1` is always a valid UTF-8 boundary and
        // strictly shrinks `search_end` without skipping overlapping matches.
        search_end = rel + needle.len() - 1;
    }
    None
}

/// Return `true` when `"code"` at `start` is immediately preceded by a rejected qualifier word,
/// stripping trailing whitespace, Bidi/invisible chars, and inline qualifier separators without
/// crossing sentence boundaries (`.`, `!`, `?`, `;`, `,`).
fn is_rejected_code_prefix(lower: &str, start: usize) -> bool {
    let trimmed = lower[..start].trim_end_matches(|c: char| {
        is_ignorable_separator(c)
            || matches!(
                c,
                '-' | '_'
                    | ':'
                    | '/'
                    | '\\'
                    | '('
                    | '['
                    | '{'
                    | '"'
                    | '\''
                    | '–'
                    | '—'
                    | '－'
                    | '：'
            )
    });
    let prev_word = trimmed
        .rsplit(|c: char| !c.is_ascii_alphanumeric())
        .next()
        .unwrap_or("");
    EN_REJECT_CODE_PREFIXES.contains(&prev_word)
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
