//! Pure-Rust offline SHA-512, IEEE CRC-32, and identifier case converter for Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_sha512` (`sha512 <text>`): SHA-512 digest via workspace `ring::digest::SHA512`,
//!     returning a lowercase 128-character hex digest in `primary_output` and byte-length metadata
//!     in `subtitle`.
//!   - `eval_crc32` (`crc32 <text>`): IEEE 802.3 CRC-32 checksum via workspace `flate2::Crc`
//!     (`new` / `update` / `sum`), returning `0x` + 8-digit lowercase hex in `primary_output` and
//!     hex, decimal `u32`, and byte length in `subtitle`.
//!   - `eval_case` (`case <text>`): Identifier case converter splitting `snake_case`, `kebab-case`,
//!     `camelCase`, `PascalCase`, acronym runs (e.g. `HTTPServerError` -> `http`, `server`, `error`),
//!     digit-to-uppercase boundaries (e.g. `xml2Json` -> `xml2`, `json`), whitespace, dots, and
//!     slashes into lowercase alphanumeric words, returning `snake_case` in `primary_output` and
//!     `kebab-case`, `camelCase`, `PascalCase`, and `SCREAMING_SNAKE` in `subtitle`.
//! - **Explicitly does NOT own**: SHA-256/Base64/URL/CIDR (`core_tools.rs`), hex/bitfield/IP tools
//!   (`data_tools.rs`), network calls, subprocess spawns, or launcher UI (`niridesk-shell`).
//! - **Safety & anti-hijack invariants**:
//!   - Zero network calls, zero subprocesses, zero new Cargo crates, zero `unsafe`, zero `.unwrap()`
//!     / `.expect()`, zero panics.
//!   - Bounded inputs (`<= MAX_DEV_INPUT_BYTES = 4096`); empty, whitespace-only, or oversized inputs
//!     return `None`. Callers enforce `<cmd> <non-empty arg>` so bare words (`sha512`, `crc32`,
//!     `case`) never hijack desktop app search.
//!   - `eval_case` strips all control characters (C0/DEL/C1) and the canonical 17 Unicode
//!     Bidi/BOM/ZWSP format characters before tokenizing to prevent visual spoofing.

use flate2::Crc;
use ring::digest::{SHA512, digest};

use crate::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES;
use crate::apps_and_store::omniray_eval::OmniEvalResult;

const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";

/// Canonical 17 Unicode Bidi/BOM/ZWSP format characters stripped from untrusted display strings.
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

fn encode_hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for &b in bytes {
        out.push(char::from(HEX_LOWER[usize::from(b >> 4)]));
        out.push(char::from(HEX_LOWER[usize::from(b & 0x0f)]));
    }
    out
}

/// Evaluate `sha512 <text>` into a 128-character lowercase hex SHA-512 digest.
pub(in crate::apps_and_store::omniray_dev) fn eval_sha512(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.trim().is_empty() || arg.len() > MAX_DEV_INPUT_BYTES {
        return None;
    }
    let bytes = arg.as_bytes();
    let sum = digest(&SHA512, bytes);
    let hex = encode_hex_lower(sum.as_ref());
    Some(OmniEvalResult {
        primary_output: hex,
        subtitle: format!("SHA-512 ({} B · 512-bit)", bytes.len()),
        color: None,
    })
}

/// Evaluate `crc32 <text>` into an IEEE 802.3 CRC-32 checksum (`0x` + 8 hex digits).
pub(in crate::apps_and_store::omniray_dev) fn eval_crc32(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.trim().is_empty() || arg.len() > MAX_DEV_INPUT_BYTES {
        return None;
    }
    let bytes = arg.as_bytes();
    let mut crc = Crc::new();
    crc.update(bytes);
    let sum = crc.sum();
    Some(OmniEvalResult {
        primary_output: format!("0x{sum:08x}"),
        subtitle: format!(
            "CRC-32 IEEE 802.3 · 0x{sum:08x} · dec {sum} · {} B",
            bytes.len()
        ),
        color: None,
    })
}

fn sanitize_case_input(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_control() || is_bidi_or_invisible(ch) {
            continue;
        }
        out.push(ch);
    }
    out
}

fn push_lowercase(buf: &mut String, ch: char) {
    for lower in ch.to_lowercase() {
        buf.push(lower);
    }
}

fn flush_word(words: &mut Vec<String>, current: &mut String) {
    if !current.is_empty() {
        words.push(std::mem::take(current));
    }
}

fn split_alnum_chunk(chunk: &[char], words: &mut Vec<String>) {
    let mut current = String::new();
    for (idx, &ch) in chunk.iter().enumerate() {
        if idx > 0 {
            let prev = chunk[idx - 1];
            let next = chunk.get(idx + 1).copied();
            // Start a new word on:
            // 1. lowercase/digit -> uppercase (e.g. `fooBar`, `xml2Json`)
            // 2. uppercase run followed by uppercase+lowercase (e.g. `HTTPServer` -> `HTTP`, `Server`)
            let prev_lower_or_digit = prev.is_lowercase() || prev.is_ascii_digit();
            let acronym_end =
                prev.is_uppercase() && ch.is_uppercase() && next.is_some_and(char::is_lowercase);
            if (prev_lower_or_digit && ch.is_uppercase()) || acronym_end {
                flush_word(words, &mut current);
            }
        }
        push_lowercase(&mut current, ch);
    }
    flush_word(words, &mut current);
}

fn tokenize_words(sanitized: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut chunk = Vec::new();
    for ch in sanitized.chars() {
        if ch.is_alphanumeric() {
            chunk.push(ch);
        } else if !chunk.is_empty() {
            split_alnum_chunk(&chunk, &mut words);
            chunk.clear();
        }
    }
    if !chunk.is_empty() {
        split_alnum_chunk(&chunk, &mut words);
    }
    words
}

fn capitalize_word(word: &str) -> String {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::with_capacity(word.len());
    for upper in first.to_uppercase() {
        out.push(upper);
    }
    out.push_str(chars.as_str());
    out
}

/// Evaluate `case <text>` into `snake_case` (primary) and `kebab-case`, `camelCase`,
/// `PascalCase`, and `SCREAMING_SNAKE` (subtitle).
pub(in crate::apps_and_store::omniray_dev) fn eval_case(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_DEV_INPUT_BYTES {
        return None;
    }
    let sanitized = sanitize_case_input(arg);
    let words = tokenize_words(&sanitized);
    if words.is_empty() {
        return None;
    }

    let snake = words.join("_");
    let kebab = words.join("-");

    let mut camel = String::with_capacity(snake.len());
    let mut pascal = String::with_capacity(snake.len());
    for (idx, word) in words.iter().enumerate() {
        let cap = capitalize_word(word);
        if idx == 0 {
            camel.push_str(word);
        } else {
            camel.push_str(&cap);
        }
        pascal.push_str(&cap);
    }

    let screaming = words
        .iter()
        .map(|w| w.to_uppercase())
        .collect::<Vec<_>>()
        .join("_");

    Some(OmniEvalResult {
        primary_output: snake,
        subtitle: format!(
            "kebab: {kebab} · camel: {camel} · Pascal: {pascal} · SCREAMING: {screaming}"
        ),
        color: None,
    })
}
