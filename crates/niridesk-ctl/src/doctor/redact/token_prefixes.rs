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

/// Match the highest-priority token prefix rule at UTF-8 byte boundary `i`.
///
/// All prefixes and accepted tail bytes are strictly ASCII, so `tail_start` and the returned
/// `end` offset are always valid UTF-8 character boundaries.
fn match_rule_at(text: &str, bytes: &[u8], i: usize) -> Option<(TokenPrefixRule, usize)> {
    let rule = TOKEN_PREFIX_RULES.iter().copied().find(|rule| {
        if !text[i..].starts_with(rule.prefix) {
            return false;
        }
        if i == 0 {
            return true;
        }
        let prev = bytes[i - 1];
        if prev.is_ascii_alphanumeric() || prev == b'_' {
            return false;
        }
        rule.allow_prev_hyphen || prev != b'-'
    })?;
    let tail_start = i + rule.prefix.len();
    let tail_len = bytes[tail_start..]
        .iter()
        .take_while(|b| rule.alphabet.contains(**b))
        .count();
    Some((rule, tail_start + tail_len))
}

/// Replace all matching known secret token prefixes and their valid tails with `<redacted-secret>`.
pub(super) fn redact_known_token_prefixes(text: &str) -> (String, usize) {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut count = 0_usize;
    let mut i = 0_usize;
    let mut last = 0_usize;
    while i < bytes.len() {
        if let Some((rule, end)) = match_rule_at(text, bytes, i) {
            let tail_start = i + rule.prefix.len();
            if end - tail_start >= rule.min_tail {
                out.push_str(&text[last..i]);
                out.push_str(REDACTED_SECRET_MARKER);
                count += 1;
                last = end;
                i = end;
            } else {
                i = tail_start;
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
        if let Some((rule, end)) = match_rule_at(text, bytes, i) {
            let tail_start = i + rule.prefix.len();
            if end - tail_start >= rule.min_tail {
                if !found.contains(&rule.prefix) {
                    found.push(rule.prefix);
                }
                i = end;
            } else {
                i = tail_start;
            }
        } else {
            let step = text[i..].chars().next().map_or(1, char::len_utf8);
            i += step;
        }
    }
    found
}
