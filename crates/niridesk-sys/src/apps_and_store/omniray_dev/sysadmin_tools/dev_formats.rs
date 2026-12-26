//! Pure-Rust offline slug generator, iterative glob matcher, and IEEE-754 `f32` inspector
//! for Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_slug` (`slug <text>`): URL/filename-safe ASCII lowercase slug generator that strips
//!     control characters (C0/DEL/C1) and the canonical 17 Unicode Bidi/BOM/ZWSP characters,
//!     lowercases ASCII alphanumerics, collapses non-ASCII-alphanumeric separator runs to a single
//!     `-`, and trims leading/trailing `-`.
//!   - `eval_glob` (`glob <pattern> <text>`): Non-backtracking iterative `O(n*m)` glob matcher
//!     supporting `*`, `?`, `[a-z]`, `[!a-z]`/`[^a-z]`, and backslash escapes (`\*`, `\?`, `\[`,
//!     `\]`, `\\`). Splits on the first whitespace run so `<text>` may contain spaces, enforces
//!     `pattern <= 256` chars and `text <= 1024` chars, and sanitizes control/Bidi chars in the
//!     subtitle preview.
//!   - `eval_ieee` (`ieee <float|0xHEX>`): Bidirectional IEEE-754 single-precision (`f32`) bit
//!     inspector accepting either a decimal/special float (`3.14`, `-0.0`, `inf`, `-inf`, `nan`)
//!     or an exact `0x`/`0X` 8-hex-digit bit pattern (`0x3f800000` -> `1.0`), reporting sign bit,
//!     raw & unbiased exponent, 23-bit mantissa hex, class, and raw `0xXXXXXXXX`.
//! - **Explicitly does NOT own**: Core crypto/encoding/CIDR (`core_tools.rs`), identifier case
//!   conversion (`crypto_text_tools.rs`), network calls, subprocesses, or launcher UI.
//! - **Safety & anti-hijack invariants**:
//!   - Stdlib-only, zero network calls, zero subprocesses, zero `unsafe`, zero `.unwrap()` /
//!     `.expect()`, zero recursion, zero panics.
//!   - Bounded inputs (`<= MAX_DEV_INPUT_BYTES = 4096`); callers enforce `<cmd> <non-empty arg>`
//!     so bare words (`slug`, `glob`, `ieee`) never hijack desktop app search.
//!   - Iterative two-pointer glob matching prevents exponential ReDoS backtracking on patterns
//!     with repeated `*` wildcards.

use crate::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES;
use crate::apps_and_store::omniray_eval::OmniEvalResult;

const MAX_GLOB_PATTERN_CHARS: usize = 256;
const MAX_GLOB_TEXT_CHARS: usize = 1024;
const MAX_GLOB_DISPLAY_CHARS: usize = 64;
const MAX_IEEE_INPUT_BYTES: usize = 128;

/// Canonical 17 Unicode Bidi/BOM/ZWSP format characters stripped from untrusted strings.
fn is_bidi_or_invisible(c: char) -> bool {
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

/// Strip control and canonical 17 Bidi/invisible characters, truncating at `max_chars`.
fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    for ch in raw.chars() {
        if ch.is_control() || is_bidi_or_invisible(ch) {
            continue;
        }
        if count >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
        count += 1;
    }
    out
}

/// Evaluate `slug <text>` into a URL/filename-safe ASCII lowercase slug.
pub(in crate::apps_and_store::omniray_dev) fn eval_slug(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_DEV_INPUT_BYTES {
        return None;
    }

    let mut out = String::with_capacity(arg.len());
    let mut pending_dash = false;

    for ch in arg.chars() {
        if ch.is_control() || is_bidi_or_invisible(ch) {
            continue;
        }
        if ch.is_ascii_alphanumeric() {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            pending_dash = false;
            out.push(ch.to_ascii_lowercase());
        } else if !out.is_empty() {
            pending_dash = true;
        }
    }

    if out.is_empty() {
        return None;
    }

    let len = out.len();
    Some(OmniEvalResult {
        primary_output: out,
        subtitle: format!("Slug · {len} chars · ASCII [a-z0-9-]"),
        color: None,
    })
}

enum GlobToken {
    Literal(char),
    AnyChar,
    AnySeq,
    CharClass {
        negated: bool,
        ranges: Vec<(char, char)>,
    },
}

fn parse_char_class(chars: &[char], start_idx: usize) -> Option<(GlobToken, usize)> {
    let mut i = start_idx + 1;
    if i >= chars.len() {
        return None;
    }

    let negated = if chars[i] == '!' || chars[i] == '^' {
        i += 1;
        true
    } else {
        false
    };

    let mut ranges = Vec::new();
    let mut first = true;

    while i < chars.len() {
        // Per POSIX glob rules, `]` directly after `[` (or `[!`/`[^`) is literal.
        if !first && chars[i] == ']' {
            return Some((GlobToken::CharClass { negated, ranges }, i + 1));
        }
        first = false;

        let lo = if chars[i] == '\\' && i + 1 < chars.len() {
            i += 2;
            chars[i - 1]
        } else {
            let c = chars[i];
            i += 1;
            c
        };

        if i + 1 < chars.len() && chars[i] == '-' && chars[i + 1] != ']' {
            i += 1;
            let hi = if chars[i] == '\\' && i + 1 < chars.len() {
                i += 2;
                chars[i - 1]
            } else {
                let c = chars[i];
                i += 1;
                c
            };
            if lo <= hi {
                ranges.push((lo, hi));
            }
        } else {
            ranges.push((lo, lo));
        }
    }

    None
}

fn parse_glob_pattern(pattern: &str) -> Vec<GlobToken> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut tokens = Vec::with_capacity(chars.len());
    let mut i = 0usize;

    while i < chars.len() {
        match chars[i] {
            '\\' => {
                if i + 1 < chars.len() {
                    tokens.push(GlobToken::Literal(chars[i + 1]));
                    i += 2;
                } else {
                    tokens.push(GlobToken::Literal('\\'));
                    i += 1;
                }
            }
            '*' => {
                // Collapse adjacent `*` runs so the matcher tracks fewer states.
                if !matches!(tokens.last(), Some(GlobToken::AnySeq)) {
                    tokens.push(GlobToken::AnySeq);
                }
                i += 1;
            }
            '?' => {
                tokens.push(GlobToken::AnyChar);
                i += 1;
            }
            '[' => {
                if let Some((tok, next_idx)) = parse_char_class(&chars, i) {
                    tokens.push(tok);
                    i = next_idx;
                } else {
                    tokens.push(GlobToken::Literal('['));
                    i += 1;
                }
            }
            ch => {
                tokens.push(GlobToken::Literal(ch));
                i += 1;
            }
        }
    }

    tokens
}

fn token_matches(token: &GlobToken, ch: char) -> bool {
    match token {
        GlobToken::Literal(expected) => *expected == ch,
        GlobToken::AnyChar => true,
        GlobToken::AnySeq => false,
        GlobToken::CharClass { negated, ranges } => {
            let hit = ranges.iter().any(|&(lo, hi)| (lo..=hi).contains(&ch));
            if *negated { !hit } else { hit }
        }
    }
}

/// Iterative two-pointer glob matcher with strict `O(n * m)` worst-case time (zero recursion,
/// zero exponential backtracking on repeated `*` wildcards).
fn match_glob(tokens: &[GlobToken], text: &[char]) -> bool {
    let mut ti = 0usize;
    let mut pi = 0usize;
    let mut star_idx: Option<usize> = None;
    let mut star_match_idx = 0usize;

    while ti < text.len() {
        if pi < tokens.len() && matches!(tokens[pi], GlobToken::AnySeq) {
            star_idx = Some(pi);
            star_match_idx = ti;
            pi += 1;
        } else if pi < tokens.len() && token_matches(&tokens[pi], text[ti]) {
            pi += 1;
            ti += 1;
        } else if let Some(si) = star_idx {
            // Only the most recent `*` ever needs to expand; earlier `*` positions are dominated.
            star_match_idx += 1;
            ti = star_match_idx;
            pi = si + 1;
        } else {
            return false;
        }
    }

    while pi < tokens.len() && matches!(tokens[pi], GlobToken::AnySeq) {
        pi += 1;
    }

    pi == tokens.len()
}

/// Evaluate `glob <pattern> <text>` using an iterative non-backtracking `O(n*m)` glob matcher.
pub(in crate::apps_and_store::omniray_dev) fn eval_glob(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_DEV_INPUT_BYTES {
        return None;
    }
    let trimmed = arg.trim_start();
    let ws_idx = trimmed.find(char::is_whitespace)?;
    let pattern = &trimmed[..ws_idx];
    let text = trimmed[ws_idx..].trim_start();
    if pattern.is_empty() || text.is_empty() {
        return None;
    }

    let pattern_len = pattern.chars().count();
    let text_len = text.chars().count();
    if pattern_len > MAX_GLOB_PATTERN_CHARS || text_len > MAX_GLOB_TEXT_CHARS {
        return None;
    }

    let tokens = parse_glob_pattern(pattern);
    let text_chars: Vec<char> = text.chars().collect();
    let matched = match_glob(&tokens, &text_chars);
    let safe_pattern = sanitize_display_text(pattern, MAX_GLOB_DISPLAY_CHARS);
    let safe_text = sanitize_display_text(text, MAX_GLOB_DISPLAY_CHARS);

    Some(OmniEvalResult {
        primary_output: if matched { "match" } else { "no match" }.to_string(),
        subtitle: format!(
            "Glob \"{safe_pattern}\" vs \"{safe_text}\" · {pattern_len} / {text_len} chars"
        ),
        color: None,
    })
}

/// Evaluate `ieee <float|0xHEX>` as a bidirectional IEEE-754 single-precision (`f32`) inspector.
pub(in crate::apps_and_store::omniray_dev) fn eval_ieee(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_DEV_INPUT_BYTES {
        return None;
    }
    let trimmed = arg.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_IEEE_INPUT_BYTES {
        return None;
    }

    let (bits, is_hex_input) =
        if let Some(hex) = trimmed.strip_prefix("0x").or_else(|| trimmed.strip_prefix("0X")) {
            // Require strictly 8 ASCII hex digits so signs (`0x+...`) and short/long words fail.
            if hex.len() != 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            (u32::from_str_radix(hex, 16).ok()?, true)
        } else {
            let val = trimmed.parse::<f32>().ok()?;
            (val.to_bits(), false)
        };

    let sign = (bits >> 31) & 1;
    let exp_raw = (bits >> 23) & 0xff;
    let mantissa = bits & 0x007f_ffff;

    let (class, unbiased_str) = if exp_raw == 0xff {
        if mantissa == 0 {
            ("infinity", "n/a".to_string())
        } else {
            ("NaN", "n/a".to_string())
        }
    } else if exp_raw == 0 {
        if mantissa == 0 {
            ("zero", "n/a".to_string())
        } else {
            ("subnormal", "-126".to_string())
        }
    } else {
        let unbiased = (exp_raw & 0xff) as i32 - 127;
        ("normal", unbiased.to_string())
    };

    let raw_hex = format!("0x{bits:08x}");
    let primary_output = if is_hex_input {
        format!("{:?}", f32::from_bits(bits))
    } else {
        raw_hex.clone()
    };

    Some(OmniEvalResult {
        primary_output,
        subtitle: format!(
            "IEEE-754 f32 · {class} · sign {sign} · exp {exp_raw} (unbiased {unbiased_str}) · mant 0x{mantissa:06x} · {raw_hex}"
        ),
        color: None,
    })
}
