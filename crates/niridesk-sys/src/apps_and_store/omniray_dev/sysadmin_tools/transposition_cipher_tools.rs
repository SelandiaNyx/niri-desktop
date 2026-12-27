//! Pure-Rust offline classical transposition & coordinate cipher tools: 5x5 Playfair digraph
//! cipher (`playfair`), zigzag Rail Fence cipher (`railfence`), and 5x5 prisoner Tap Code
//! (`tapcode`) for Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_playfair` (`playfair [enc|encode|dec|decode] <key> <text>`): 5x5 classical Playfair
//!     square with `I=J` merged, uppercase ASCII output as space-separated 2-letter digraphs.
//!     Key strips non-ASCII-alpha chars, uppercases, maps `J->I`, deduplicates, then appends
//!     remaining `A..=Z` without `J` (requiring at least one ASCII letter). Encoding inserts
//!     `'X'` between duplicate pair letters (`'Q'` if the duplicate is `'X'`) and appends `'X'`
//!     for odd lengths (`'Q'` if the final letter is `'X'`). Decoding requires an even letter
//!     count (ASCII spaces ignored). Subtitle reports `Playfair · enc|dec · <n> pair(s)` with
//!     zero raw key or text echo.
//!   - `eval_railfence` (`railfence [enc|encode|dec|decode] <rails> <text>`): Zigzag Rail Fence
//!     transposition over UTF-8 scalar values (`chars`), losslessly reversible across `2..=16`
//!     rails (no leading `'+'`). Subtitle reports `RailFence · enc|dec · <r> rails · <n> char(s)`
//!     with zero raw text echo.
//!   - `eval_tapcode` (`tapcode [enc|encode|dec|decode] <text|pairs>`): 5x5 Tap Code square with
//!     `C=K` (`A=1,1`, `B=1,2`, `C/K=1,3`, ..., `Z=5,5`). Encoding accepts ASCII letters and ASCII
//!     spaces, emitting `r,c` pairs separated by single spaces and words separated by ` / `.
//!     Decoding accepts `r,c` or `rc` tokens (`r,c` in `1..=5`) with optional `/` word separators,
//!     emitting uppercase ASCII letters (`1,3 -> C`). Subtitle reports
//!     `TapCode · enc · <n> tap(s)` or `TapCode · dec · <n> letter(s)` with zero raw-input echo.
//! - **Explicitly does NOT own**: Atbash/Vigenere/Bacon (`classical_cipher_tools.rs`), Polybius/
//!   Braille/Soundex (`cipher_phonetic_tools.rs`), ROT13 (`text_metrics.rs`), network calls, or UI.
//! - **Safety & anti-hijack invariants**:
//!   - Zero `unsafe`, zero `.unwrap()` / `.expect()`, zero panics, zero external crates.
//!   - Caps payload lengths at `512` chars and rejects empty input, control chars (C0/DEL/C1),
//!     non-breaking space (`\u{00A0}`), and canonical 17 Bidi/invisible format chars via
//!     `crate::text_sanitize::is_bidi_or_invisible_format`.
//!   - Callers enforce `<cmd> <non-empty arg>` so bare keywords (`playfair`, `railfence`,
//!     `tapcode`) never hijack desktop app search.

use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::text_sanitize::is_bidi_or_invisible_format;

const MAX_INPUT_CHARS: usize = 512;
const MIN_RAILS: usize = 2;
const MAX_RAILS: usize = 16;
const TAP_CODE_CHARS: &[u8; 25] = b"ABCDEFGHIJLMNOPQRSTUVWXYZ";

#[derive(Clone, Copy)]
enum CipherMode {
    Enc,
    Dec,
}

impl CipherMode {
    fn parse(token: &str) -> Option<Self> {
        if token.eq_ignore_ascii_case("enc") || token.eq_ignore_ascii_case("encode") {
            Some(Self::Enc)
        } else if token.eq_ignore_ascii_case("dec") || token.eq_ignore_ascii_case("decode") {
            Some(Self::Dec)
        } else {
            None
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Enc => "enc",
            Self::Dec => "dec",
        }
    }
}

fn has_forbidden_char(s: &str) -> bool {
    s.chars()
        .any(|c| c == '\u{00A0}' || c.is_control() || is_bidi_or_invisible_format(c))
}

fn split_first_ws(input: &str) -> Option<(&str, &str)> {
    let idx = input.find(char::is_whitespace)?;
    let ch = input[idx..].chars().next()?;
    let (head, tail) = (&input[..idx], &input[idx + ch.len_utf8()..]);
    (!head.is_empty() && !tail.is_empty()).then_some((head, tail))
}

fn pluralize(count: usize, singular: &'static str, plural: &'static str) -> &'static str {
    if count == 1 { singular } else { plural }
}

struct PlayfairSquare {
    grid: [u8; 25],
    pos: [(usize, usize); 26],
}

fn build_playfair_square(key: &str) -> Option<PlayfairSquare> {
    if key.is_empty() || key.chars().count() > MAX_INPUT_CHARS || has_forbidden_char(key) {
        return None;
    }
    let mut seen = [false; 26];
    let mut grid = [0u8; 25];
    let mut pos = [(0usize, 0usize); 26];
    let mut len = 0usize;
    let mut key_alpha = 0usize;

    for &b in key.as_bytes() {
        if !b.is_ascii_alphabetic() {
            continue;
        }
        key_alpha += 1;
        let up = if b.eq_ignore_ascii_case(&b'J') { b'I' } else { b.to_ascii_uppercase() };
        let idx = usize::from(up - b'A');
        if !seen[idx] && len < 25 {
            seen[idx] = true;
            pos[idx] = (len / 5, len % 5);
            grid[len] = up;
            len += 1;
        }
    }
    if key_alpha == 0 {
        return None;
    }
    for b in b'A'..=b'Z' {
        let idx = usize::from(b - b'A');
        if b != b'J' && !seen[idx] && len < 25 {
            seen[idx] = true;
            pos[idx] = (len / 5, len % 5);
            grid[len] = b;
            len += 1;
        }
    }
    if len != 25 {
        return None;
    }
    // Mirror J position onto I so lookup is safe even before explicit normalization.
    pos[usize::from(b'J' - b'A')] = pos[usize::from(b'I' - b'A')];
    Some(PlayfairSquare { grid, pos })
}

fn playfair_transform_pair(
    sq: &PlayfairSquare,
    a: u8,
    b: u8,
    decrypt: bool,
) -> Option<(char, char)> {
    let (r1, c1) = *sq.pos.get(usize::from(a.checked_sub(b'A')?))?;
    let (r2, c2) = *sq.pos.get(usize::from(b.checked_sub(b'A')?))?;
    // Adding 4 mod 5 shifts left/up by 1 without signed underflow.
    let shift = if decrypt { 4usize } else { 1usize };
    let (nr1, nc1, nr2, nc2) = if r1 == r2 {
        (r1, (c1 + shift) % 5, r2, (c2 + shift) % 5)
    } else if c1 == c2 {
        ((r1 + shift) % 5, c1, (r2 + shift) % 5, c2)
    } else {
        (r1, c2, r2, c1)
    };
    let c_out1 = char::from(*sq.grid.get(nr1 * 5 + nc1)?);
    let c_out2 = char::from(*sq.grid.get(nr2 * 5 + nc2)?);
    Some((c_out1, c_out2))
}

fn extract_playfair_letters(text: &str) -> Option<Vec<u8>> {
    if text.is_empty() || text.chars().count() > MAX_INPUT_CHARS || has_forbidden_char(text) {
        return None;
    }
    let mut letters = Vec::with_capacity(text.len());
    for ch in text.chars() {
        if ch == ' ' {
            continue;
        }
        if !ch.is_ascii_alphabetic() {
            return None;
        }
        let up = ch.to_ascii_uppercase() as u8;
        letters.push(if up == b'J' { b'I' } else { up });
    }
    (!letters.is_empty()).then_some(letters)
}

/// Apply classical 5x5 Playfair cipher (`I=J`), returning `(space_separated_digraphs, pair_count)`.
pub(super) fn playfair_transform(key: &str, text: &str, decrypt: bool) -> Option<(String, usize)> {
    let sq = build_playfair_square(key)?;
    let letters = extract_playfair_letters(text)?;
    let mut digraphs = Vec::with_capacity(letters.len());

    if decrypt {
        if !letters.len().is_multiple_of(2) {
            return None;
        }
        let mut i = 0usize;
        while i + 1 < letters.len() {
            digraphs.push((letters[i], letters[i + 1]));
            i += 2;
        }
    } else {
        let mut i = 0usize;
        while i < letters.len() {
            let a = letters[i];
            let next = letters.get(i + 1).copied();
            // Use 'Q' as filler when splitting duplicate 'X' or trailing 'X' to avoid 'XX'.
            let (b, step) = match next {
                Some(n) if n != a => (n, 2usize),
                _ => (if a == b'X' { b'Q' } else { b'X' }, 1usize),
            };
            digraphs.push((a, b));
            i += step;
        }
    }

    let mut out = Vec::with_capacity(digraphs.len());
    for (a, b) in digraphs {
        let (ca, cb) = playfair_transform_pair(&sq, a, b, decrypt)?;
        out.push(format!("{ca}{cb}"));
    }
    let count = out.len();
    (count > 0).then_some((out.join(" "), count))
}

/// Evaluate `playfair [enc|encode|dec|decode] <key> <text>` with zero raw key/text echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_playfair(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || has_forbidden_char(arg) {
        return None;
    }
    let (first, rest) = split_first_ws(arg.trim_start())?;
    let (mode, key, raw_text) = if let Some(explicit) = CipherMode::parse(first) {
        let (k, t) = split_first_ws(rest.trim_start())?;
        (explicit, k, t)
    } else {
        (CipherMode::Enc, first, rest)
    };
    let text = raw_text.trim();
    let (output, pairs) = playfair_transform(key, text, matches!(mode, CipherMode::Dec))?;
    Some(OmniEvalResult {
        primary_output: output,
        subtitle: format!(
            "Playfair · {} · {pairs} {}",
            mode.label(),
            pluralize(pairs, "pair", "pairs")
        ),
        color: None,
    })
}

fn parse_rails(token: &str) -> Option<usize> {
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let rails = token.parse::<usize>().ok()?;
    (MIN_RAILS..=MAX_RAILS).contains(&rails).then_some(rails)
}

fn rail_index(pos: usize, rails: usize) -> usize {
    let period = 2 * (rails - 1);
    let r = pos % period;
    if r >= rails { period - r } else { r }
}

/// Apply lossless UTF-8 zigzag Rail Fence transposition (`rails` in `2..=16`).
pub(super) fn railfence_transform(
    rails: usize,
    text: &str,
    decrypt: bool,
) -> Option<(String, usize)> {
    if !(MIN_RAILS..=MAX_RAILS).contains(&rails) || text.is_empty() || has_forbidden_char(text) {
        return None;
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() || chars.len() > MAX_INPUT_CHARS {
        return None;
    }

    let out = if decrypt {
        let mut counts = vec![0usize; rails];
        let mut pattern = Vec::with_capacity(chars.len());
        for i in 0..chars.len() {
            let r = rail_index(i, rails);
            pattern.push(r);
            if let Some(c) = counts.get_mut(r) {
                *c += 1;
            }
        }
        let mut slices = Vec::with_capacity(rails);
        let mut offset = 0usize;
        for &cnt in &counts {
            let end = offset.checked_add(cnt)?;
            slices.push(chars.get(offset..end)?);
            offset = end;
        }
        let mut cursors = vec![0usize; rails];
        let mut decoded = String::with_capacity(text.len());
        for r in pattern {
            let cursor = cursors.get_mut(r)?;
            let ch = *slices.get(r)?.get(*cursor)?;
            decoded.push(ch);
            *cursor += 1;
        }
        decoded
    } else {
        let mut buckets = vec![String::new(); rails];
        for (i, &ch) in chars.iter().enumerate() {
            let r = rail_index(i, rails);
            if let Some(bucket) = buckets.get_mut(r) {
                bucket.push(ch);
            }
        }
        buckets.concat()
    };

    Some((out, chars.len()))
}

/// Evaluate `railfence [enc|encode|dec|decode] <rails> <text>` with zero raw text echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_railfence(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || has_forbidden_char(arg) {
        return None;
    }
    let (first, rest) = split_first_ws(arg.trim_start())?;
    let (mode, rails_tok, raw_text) = if let Some(explicit) = CipherMode::parse(first) {
        let (r_tok, t) = split_first_ws(rest.trim_start())?;
        (explicit, r_tok, t)
    } else {
        (CipherMode::Enc, first, rest)
    };
    let rails = parse_rails(rails_tok)?;
    let text = raw_text.trim_start();
    let (output, count) = railfence_transform(rails, text, matches!(mode, CipherMode::Dec))?;
    Some(OmniEvalResult {
        primary_output: output,
        subtitle: format!(
            "RailFence · {} · {rails} rails · {count} {}",
            mode.label(),
            pluralize(count, "char", "chars")
        ),
        color: None,
    })
}

/// Encode ASCII letters (`C=K`, spaces separating words) into 5x5 Tap Code `r,c` pairs.
pub(super) fn tapcode_encode(text: &str) -> Option<(String, usize)> {
    if text.is_empty() || text.chars().count() > MAX_INPUT_CHARS || has_forbidden_char(text) {
        return None;
    }
    let mut words_out = Vec::new();
    let mut tap_count = 0usize;

    for word in text.split(' ') {
        if word.is_empty() {
            continue;
        }
        let mut pairs = Vec::with_capacity(word.len());
        for ch in word.chars() {
            if !ch.is_ascii_alphabetic() {
                return None;
            }
            let up = ch.to_ascii_uppercase() as u8;
            let norm = if up == b'K' { b'C' } else { up };
            let idx = if norm > b'K' {
                norm - b'A' - 1
            } else {
                norm - b'A'
            };
            let row = idx / 5 + 1;
            let col = idx % 5 + 1;
            pairs.push(format!("{row},{col}"));
            tap_count += 1;
        }
        words_out.push(pairs.join(" "));
    }

    (tap_count > 0).then_some((words_out.join(" / "), tap_count))
}

fn decode_tap_token(token: &str) -> Option<char> {
    let raw = token.as_bytes();
    let (r, c) = match raw {
        [r, b',', c] => (*r, *c),
        [r, c] => (*r, *c),
        _ => return None,
    };
    if !(b'1'..=b'5').contains(&r) || !(b'1'..=b'5').contains(&c) {
        return None;
    }
    let idx = usize::from((r - b'1') * 5 + (c - b'1'));
    TAP_CODE_CHARS.get(idx).map(|&b| char::from(b))
}

/// Decode 5x5 Tap Code `r,c` or `rc` tokens (optional `/` word separators) into uppercase letters.
pub(super) fn tapcode_decode(input: &str) -> Option<(String, usize)> {
    if input.is_empty() || input.chars().count() > MAX_INPUT_CHARS || has_forbidden_char(input) {
        return None;
    }
    let mut words_out = Vec::new();
    let mut letter_count = 0usize;

    for segment in input.split('/') {
        let mut word = String::new();
        for token in segment.split(' ') {
            if token.is_empty() {
                continue;
            }
            word.push(decode_tap_token(token)?);
            letter_count += 1;
        }
        if !word.is_empty() {
            words_out.push(word);
        }
    }

    (letter_count > 0).then_some((words_out.join(" "), letter_count))
}

/// Evaluate `tapcode [enc|encode|dec|decode] <text|pairs>` with zero raw-input echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_tapcode(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || has_forbidden_char(arg) {
        return None;
    }
    let trimmed = arg.trim_start();
    let (mode, payload) = match split_first_ws(trimmed) {
        Some((first, rest)) => match CipherMode::parse(first) {
            Some(explicit) => (explicit, rest.trim()),
            None => (CipherMode::Enc, trimmed.trim()),
        },
        None => {
            if CipherMode::parse(trimmed.trim()).is_some() {
                return None;
            }
            (CipherMode::Enc, trimmed.trim())
        }
    };
    match mode {
        CipherMode::Enc => {
            let (output, taps) = tapcode_encode(payload)?;
            Some(OmniEvalResult {
                primary_output: output,
                subtitle: format!("TapCode · enc · {taps} {}", pluralize(taps, "tap", "taps")),
                color: None,
            })
        }
        CipherMode::Dec => {
            let (output, letters) = tapcode_decode(payload)?;
            Some(OmniEvalResult {
                primary_output: output,
                subtitle: format!(
                    "TapCode · dec · {letters} {}",
                    pluralize(letters, "letter", "letters")
                ),
                color: None,
            })
        }
    }
}
