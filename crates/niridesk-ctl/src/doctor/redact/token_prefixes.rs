//! Pure-Rust prefix-scanning secret redaction and fail-closed leak detection for
//! `doctor::redact`.
//!
//! - **Owns**: Common cloud, VCS, AI, and chat token prefix rules (`AKIA`/`ASIA`, `gh[pousr]_`,
//!   `github_pat_`, `glpat-`, `sk-`/`sk-proj-`/`sk-ant-`, `xox[baprs]-`, `AIza`).
//! - **Does NOT own**: Labeled headers/key-value secrets (`text_secrets.rs`), PEM/SSH blobs
//!   (`text_secrets.rs`), or network addresses (`network_addrs.rs`).
//! - **Design invariant**: Both [`redact_known_token_prefixes`] and [`find_leaked_token_prefixes`]
//!   share the exact same [`TOKEN_PREFIX_RULES`] table and boundary matcher so scrubbing and
//!   post-redaction fail-closed auditing cannot drift apart. Zero regex crate, zero `niridesk-sys`,
//!   zero `.unwrap()`/`.expect()`.

const REDACTED_SECRET_MARKER: &str = "<redacted-secret>";

/// Returns `true` for the canonical 17 Unicode Bidi/invisible format characters used in
/// visual-spoofing / smuggling bypasses (`U+061C`, `U+200B..=U+200F`, `U+202A..=U+202E`,
/// `U+2060`, `U+2066..=U+2069`, `U+FEFF`).
pub(super) fn is_bidi_invisible(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Match a non-empty ASCII `prefix` at byte offset 0 of `text`, skipping interior canonical 17
/// Bidi/invisible format characters between characters of `prefix` (never before the first byte).
/// Returns the byte length in `text` consumed through the final character of `prefix`.
pub(super) fn match_ascii_prefix_ignoring_bidi(text: &str, prefix: &str) -> Option<usize> {
    let mut prefix_bytes = prefix.bytes();
    let first = prefix_bytes.next()?;
    if text.as_bytes().first().copied() != Some(first) {
        return None;
    }
    let mut chars = text[1..].char_indices();
    let mut consumed = 1_usize;
    for expected in prefix_bytes {
        let mut matched = false;
        for (rel, ch) in chars.by_ref() {
            if is_bidi_invisible(ch) {
                continue;
            }
            if ch.is_ascii() && ch as u8 == expected {
                consumed = 1 + rel + 1;
                matched = true;
                break;
            }
            return None;
        }
        if !matched {
            return None;
        }
    }
    Some(consumed)
}

#[derive(Clone, Copy)]
enum TailAlphabet {
    /// AWS access key IDs: `[0-9A-Z]`.
    UpperAlnum,
    /// GitHub tokens (`gh[pousr]_`, `github_pat_`): `[A-Za-z0-9_]`.
    AlnumUnderscore,
    /// Slack tokens (`xox[baprs]-`): `[A-Za-z0-9-]`.
    AlnumHyphen,
    /// OpenAI/Anthropic (`sk-`, `sk-proj-`, `sk-ant-`), Google (`AIza`), GitLab (`glpat-`):
    /// `[A-Za-z0-9_-]`.
    AlnumUnderscoreHyphen,
}

impl TailAlphabet {
    fn contains(self, byte: u8) -> bool {
        match self {
            Self::UpperAlnum => byte.is_ascii_digit() || byte.is_ascii_uppercase(),
            Self::AlnumUnderscore => byte.is_ascii_alphanumeric() || byte == b'_',
            Self::AlnumHyphen => byte.is_ascii_alphanumeric() || byte == b'-',
            Self::AlnumUnderscoreHyphen => {
                byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
            }
        }
    }
}

#[derive(Clone, Copy)]
struct TokenPrefixRule {
    prefix: &'static str,
    min_tail: usize,
    alphabet: TailAlphabet,
    /// Whether a preceding `-` is allowed as a word boundary. Disabled only for bare `sk-`
    /// so hyphenated identifiers like `my-sk-configuration-manager-service` stay intact.
    allow_prev_hyphen: bool,
}

/// Ordered secret token prefix rules.
///
/// More specific prefixes (`sk-proj-`, `sk-ant-`) MUST precede shorter overlapping prefixes
/// (`sk-`) so a rejected `sk-proj-` match is not re-evaluated against bare `sk-`.
const TOKEN_PREFIX_RULES: &[TokenPrefixRule] = &[
    // AWS access key IDs (`AKIA`/`ASIA` + 16 uppercase alphanumerics).
    TokenPrefixRule {
        prefix: "AKIA",
        min_tail: 16,
        alphabet: TailAlphabet::UpperAlnum,
        allow_prev_hyphen: true,
    },
    TokenPrefixRule {
        prefix: "ASIA",
        min_tail: 16,
        alphabet: TailAlphabet::UpperAlnum,
        allow_prev_hyphen: true,
    },
    // GitHub classic (`gh[pousr]_`) and fine-grained (`github_pat_`) tokens.
    // Minimum tail 10 catches real 20+ char tokens and legacy compact fixtures while ignoring prose.
    TokenPrefixRule {
        prefix: "github_pat_",
        min_tail: 10,
        alphabet: TailAlphabet::AlnumUnderscore,
        allow_prev_hyphen: true,
    },
    TokenPrefixRule {
        prefix: "ghp_",
        min_tail: 10,
        alphabet: TailAlphabet::AlnumUnderscore,
        allow_prev_hyphen: true,
    },
    TokenPrefixRule {
        prefix: "gho_",
        min_tail: 10,
        alphabet: TailAlphabet::AlnumUnderscore,
        allow_prev_hyphen: true,
    },
    TokenPrefixRule {
        prefix: "ghu_",
        min_tail: 10,
        alphabet: TailAlphabet::AlnumUnderscore,
        allow_prev_hyphen: true,
    },
    TokenPrefixRule {
        prefix: "ghs_",
        min_tail: 10,
        alphabet: TailAlphabet::AlnumUnderscore,
        allow_prev_hyphen: true,
    },
    TokenPrefixRule {
        prefix: "ghr_",
        min_tail: 10,
        alphabet: TailAlphabet::AlnumUnderscore,
        allow_prev_hyphen: true,
    },
    // GitLab personal access tokens (`glpat-`).
    // Minimum tail 12 catches real 20+ char tokens and legacy compact fixtures while ignoring prose.
    TokenPrefixRule {
        prefix: "glpat-",
        min_tail: 12,
        alphabet: TailAlphabet::AlnumUnderscoreHyphen,
        allow_prev_hyphen: true,
    },
    // OpenAI / Anthropic keys (`sk-(?:proj-|ant-)?[A-Za-z0-9_-]{20,}`).
    TokenPrefixRule {
        prefix: "sk-proj-",
        min_tail: 20,
        alphabet: TailAlphabet::AlnumUnderscoreHyphen,
        allow_prev_hyphen: true,
    },
    TokenPrefixRule {
        prefix: "sk-ant-",
        min_tail: 20,
        alphabet: TailAlphabet::AlnumUnderscoreHyphen,
        allow_prev_hyphen: true,
    },
    TokenPrefixRule {
        prefix: "sk-",
        min_tail: 20,
        alphabet: TailAlphabet::AlnumUnderscoreHyphen,
        allow_prev_hyphen: false,
    },
    // Slack tokens (`xox[baprs]-[A-Za-z0-9-]{10,}`).
    TokenPrefixRule {
        prefix: "xoxb-",
        min_tail: 10,
        alphabet: TailAlphabet::AlnumHyphen,
        allow_prev_hyphen: true,
    },
    TokenPrefixRule {
        prefix: "xoxa-",
        min_tail: 10,
        alphabet: TailAlphabet::AlnumHyphen,
        allow_prev_hyphen: true,
    },
    TokenPrefixRule {
        prefix: "xoxp-",
        min_tail: 10,
        alphabet: TailAlphabet::AlnumHyphen,
        allow_prev_hyphen: true,
    },
    TokenPrefixRule {
        prefix: "xoxr-",
        min_tail: 10,
        alphabet: TailAlphabet::AlnumHyphen,
        allow_prev_hyphen: true,
    },
    TokenPrefixRule {
        prefix: "xoxs-",
        min_tail: 10,
        alphabet: TailAlphabet::AlnumHyphen,
        allow_prev_hyphen: true,
    },
    // Google API keys (`AIza[0-9A-Za-z_-]{35}`).
    TokenPrefixRule {
        prefix: "AIza",
        min_tail: 35,
        alphabet: TailAlphabet::AlnumUnderscoreHyphen,
        allow_prev_hyphen: true,
    },
];

struct PrefixMatch {
    rule: TokenPrefixRule,
    tail_start: usize,
    valid_tail: usize,
    end: usize,
}

/// Match the highest-priority token prefix rule at UTF-8 byte boundary `i`, skipping interior
/// canonical 17 Bidi/invisible format characters inside prefixes and in the tail before
/// `rule.min_tail` valid characters have been seen (so trailing Bidi separators after a complete
/// token still terminate the match).
///
/// All prefixes and accepted tail bytes are strictly ASCII, so `tail_start` and the returned
/// `end` offset are always valid UTF-8 character boundaries.
fn match_rule_at(text: &str, bytes: &[u8], i: usize) -> Option<PrefixMatch> {
    let (rule, tail_start) = TOKEN_PREFIX_RULES.iter().copied().find_map(|rule| {
        let prefix_len = match_ascii_prefix_ignoring_bidi(&text[i..], rule.prefix)?;
        if i > 0 {
            let prev = bytes[i - 1];
            if prev.is_ascii_alphanumeric() || prev == b'_' {
                return None;
            }
            if !rule.allow_prev_hyphen && prev == b'-' {
                return None;
            }
        }
        Some((rule, i + prefix_len))
    })?;
    let mut valid_tail = 0_usize;
    let mut end = tail_start;
    for (rel, ch) in text[tail_start..].char_indices() {
        if ch.is_ascii() && rule.alphabet.contains(ch as u8) {
            valid_tail += 1;
            end = tail_start + rel + 1;
        } else if is_bidi_invisible(ch) && valid_tail < rule.min_tail {
            continue;
        } else {
            break;
        }
    }
    Some(PrefixMatch {
        rule,
        tail_start,
        valid_tail,
        end,
    })
}

/// Replace all matching known secret token prefixes and their valid tails with `<redacted-secret>`.
pub(super) fn redact_known_token_prefixes(text: &str) -> (String, usize) {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut count = 0_usize;
    let mut i = 0_usize;
    let mut last = 0_usize;
    while i < bytes.len() {
        if let Some(m) = match_rule_at(text, bytes, i) {
            if m.valid_tail >= m.rule.min_tail {
                out.push_str(&text[last..i]);
                out.push_str(REDACTED_SECRET_MARKER);
                count += 1;
                last = m.end;
                i = m.end;
            } else {
                i = m.tail_start;
            }
        } else {
            let step = text[i..].chars().next().map_or(1, char::len_utf8);
            i += step;
        }
    }
    out.push_str(&text[last..]);
    (out, count)
}

/// Return distinct token prefixes whose full pattern appears unredacted in `text`.
pub(super) fn find_leaked_token_prefixes(text: &str) -> Vec<&'static str> {
    let bytes = text.as_bytes();
    let mut found: Vec<&'static str> = Vec::new();
    let mut i = 0_usize;
    while i < bytes.len() {
        if let Some(m) = match_rule_at(text, bytes, i) {
            if m.valid_tail >= m.rule.min_tail {
                if !found.contains(&m.rule.prefix) {
                    found.push(m.rule.prefix);
                }
                i = m.end;
            } else {
                i = m.tail_start;
            }
        } else {
            let step = text[i..].chars().next().map_or(1, char::len_utf8);
            i += step;
        }
    }
    found
}
