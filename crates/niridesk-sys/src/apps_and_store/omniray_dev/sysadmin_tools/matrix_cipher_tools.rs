//! Pure-Rust offline matrix & columnar classical cipher tools: 6x6 fractionating ADFGVX
//! cipher (`adfgvx`), 5x5 additive Polybius Nihilist cipher (`nihilist`), and bijective UTF-8
//! ragged Columnar Transposition cipher (`columnar`) for Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `MAX_V39_TEXT_CHARS` (`512`): shared input character ceiling across all three ciphers.
//!   - `eval_adfgvx` (`adfgvx [enc|encode|dec|decode] <sqkey:tkey> <text>`): 6x6 square over
//!     `ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789` (headers `A, D, F, G, V, X`) seeded by deduplicated
//!     uppercase `sqkey` (`1..=64` ASCII alnum), followed by stable ragged columnar transposition
//!     keyed by `tkey` (`2..=32` ASCII letters, sorted by `(tkey_upper[c], c)`). `enc` extracts
//!     ASCII alphanumerics (`>= 1`); `dec` trims outer ASCII spaces and strictly requires even-len
//!     (`>= 2`) case-insensitive `A/D/F/G/V/X` bytes. Subtitle reports
//!     `ADFGVX · enc|dec · key=<tlen> · <n> char(s)` with zero raw key or text echo.
//!   - `eval_nihilist` (`nihilist [enc|encode|dec|decode] <sqkey:nkey> <text>`): 5x5 Polybius
//!     square (`I=J`, coords `11..=55`) seeded by `sqkey` (`1..=64` ASCII letters) with repeating
//!     numeric key derived from `nkey` (`1..=64` ASCII letters, `J->I`). `enc` extracts ASCII
//!     letters (`>= 1`, `J->I`, uppercase) and emits space-separated sums (`22..=110`). `dec`
//!     splits on ASCII whitespace into strict unsigned integers (`>= 1`), subtracts repeating
//!     `nkey` coords, and validates `r, c in 1..=5`. Subtitle reports
//!     `Nihilist · enc|dec · key=<nlen> · <n> letter(s)` with zero raw key or text echo.
//!   - `eval_columnar` (`columnar [enc|encode|dec|decode] <key> <text>`): Bijective ragged
//!     columnar transposition over UTF-8 scalar values (`Vec<char>`) keyed by `key` (`2..=64`
//!     ASCII alnum, stable sort `(key_upper[c], c)`). Preserves all non-forbidden Unicode chars
//!     verbatim. Subtitle reports `Columnar · enc|dec · cols=<klen> · <n> char(s)` with zero raw
//!     key or text echo.
//! - **Explicitly does NOT own**: Gronsfeld/Porta/Trifid (`polycube_cipher_tools.rs`),
//!   Scytale/Bifid/Autokey (`polygraphic_cipher_tools.rs`), network calls, or launcher UI.
//! - **Safety & anti-hijack invariants**:
//!   - Zero `unsafe`, zero `.unwrap()` / `.expect()`, zero panics, zero external crates.
//!   - Checks forbidden chars (control, `\u{00A0}`, canonical 17 Bidi/invisible format chars via
//!     `crate::text_sanitize::is_bidi_or_invisible_format`) before trimming outer whitespace so
//!     trailing forbidden characters are never silently stripped.
//!   - Callers enforce `<cmd> <non-empty arg>` so bare keywords (`adfgvx`, `nihilist`, `columnar`)
//!     never hijack desktop app search.

use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::text_sanitize::is_bidi_or_invisible_format;

/// Shared maximum character length accepted by v39 cipher commands (`adfgvx`, `nihilist`,
/// `columnar`).
pub const MAX_V39_TEXT_CHARS: usize = 512;

const MAX_SQ_KEY_LEN: usize = 64;
const MIN_ADFGVX_TKEY_LEN: usize = 2;
const MAX_ADFGVX_TKEY_LEN: usize = 32;
const MIN_COLUMNAR_KEY_LEN: usize = 2;
const MAX_COLUMNAR_KEY_LEN: usize = 64;

const ADFGVX_SIZE: usize = 36;
const ADFGVX_HEADERS: &[u8; 6] = b"ADFGVX";
const ADFGVX_ALPHABET: &[u8; ADFGVX_SIZE] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

const POLYBIUS_SIZE: usize = 25;
const POLYBIUS_ALPHABET: &[u8; POLYBIUS_SIZE] = b"ABCDEFGHIKLMNOPQRSTUVWXYZ";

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

fn is_valid_alpha_key(key: &str, min_len: usize, max_len: usize) -> bool {
    (min_len..=max_len).contains(&key.len())
        && !has_forbidden_char(key)
        && key.bytes().all(|b| b.is_ascii_alphabetic())
}

fn is_valid_alnum_key(key: &str, min_len: usize, max_len: usize) -> bool {
    (min_len..=max_len).contains(&key.len())
        && !has_forbidden_char(key)
        && key.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn parse_mode_param_text(arg: &str) -> Option<(CipherMode, &str, &str)> {
    if arg.is_empty() || has_forbidden_char(arg) {
        return None;
    }
    let (first, rest) = split_first_ws(arg.trim_start())?;
    if let Some(explicit) = CipherMode::parse(first) {
        let (param, text) = split_first_ws(rest.trim_start())?;
        Some((explicit, param, text))
    } else {
        Some((CipherMode::Enc, first, rest))
    }
}

/// Compute stable column read order sorted by `(key_upper[c], c)`.
fn columnar_key_order(key: &str) -> Vec<usize> {
    let upper: Vec<u8> = key.bytes().map(|b| b.to_ascii_uppercase()).collect();
    let mut order: Vec<usize> = (0..upper.len()).collect();
    order.sort_by_key(|&c| (upper[c], c));
    order
}

/// Apply bijective ragged columnar transposition using exact column lengths:
/// `rows = len.div_ceil(cols)`, `rem = len % cols`, col `c` has length `rows` if
/// `rem == 0 || c < rem`, else `rows - 1`.
fn ragged_columnar_transpose<T: Copy + Default>(
    data: &[T],
    order: &[usize],
    decrypt: bool,
) -> Option<Vec<T>> {
    let len = data.len();
    let cols = order.len();
    if len == 0 || cols < 2 {
        return None;
    }
    let rows = len.div_ceil(cols);
    let rem = len % cols;
    let mut out = vec![T::default(); len];

    if decrypt {
        let mut idx = 0usize;
        for &c in order {
            let col_len = if rem == 0 || c < rem { rows } else { rows - 1 };
            for r in 0..col_len {
                let target = r.checked_mul(cols)?.checked_add(c)?;
                let item = *data.get(idx)?;
                let slot = out.get_mut(target)?;
                *slot = item;
                idx += 1;
            }
        }
    } else {
        let mut idx = 0usize;
        for &c in order {
            let col_len = if rem == 0 || c < rem { rows } else { rows - 1 };
            for r in 0..col_len {
                let pos = r.checked_mul(cols)?.checked_add(c)?;
                let item = *data.get(pos)?;
                let slot = out.get_mut(idx)?;
                *slot = item;
                idx += 1;
            }
        }
    }
    Some(out)
}

fn adfgvx_alnum_index(b: u8) -> Option<usize> {
    let up = b.to_ascii_uppercase();
    if up.is_ascii_uppercase() {
        Some(usize::from(up - b'A'))
    } else if up.is_ascii_digit() {
        Some(26 + usize::from(up - b'0'))
    } else {
        None
    }
}

fn adfgvx_header_index(b: u8) -> Option<usize> {
    match b.to_ascii_uppercase() {
        b'A' => Some(0),
        b'D' => Some(1),
        b'F' => Some(2),
        b'G' => Some(3),
        b'V' => Some(4),
        b'X' => Some(5),
        _ => None,
    }
}

struct AdfgvxSquare {
    grid: [u8; ADFGVX_SIZE],
    pos: [(usize, usize); ADFGVX_SIZE],
}

fn build_adfgvx_square(sqkey: &str) -> Option<AdfgvxSquare> {
    if !is_valid_alnum_key(sqkey, 1, MAX_SQ_KEY_LEN) {
        return None;
    }
    let mut seen = [false; ADFGVX_SIZE];
    let mut grid = [0u8; ADFGVX_SIZE];
    let mut pos = [(0usize, 0usize); ADFGVX_SIZE];
    let mut len = 0usize;

    for &b in sqkey.as_bytes().iter().chain(ADFGVX_ALPHABET.iter()) {
        let up = b.to_ascii_uppercase();
        let idx = adfgvx_alnum_index(up)?;
        if !seen[idx] && len < ADFGVX_SIZE {
            seen[idx] = true;
            pos[idx] = (len / 6, len % 6);
            grid[len] = up;
            len += 1;
        }
    }
    (len == ADFGVX_SIZE).then_some(AdfgvxSquare { grid, pos })
}

/// Apply 6x6 ADFGVX cipher with stable ragged columnar transposition.
/// Returns `(uppercase_output, char_count)` where `char_count` is the extracted alphanumeric
/// count on encrypt or the decoded character count on decrypt.
pub(super) fn adfgvx_transform(
    sqkey: &str,
    tkey: &str,
    text: &str,
    decrypt: bool,
) -> Option<(String, usize)> {
    if !is_valid_alpha_key(tkey, MIN_ADFGVX_TKEY_LEN, MAX_ADFGVX_TKEY_LEN)
        || text.is_empty()
        || has_forbidden_char(text)
        || text.chars().count() > MAX_V39_TEXT_CHARS
    {
        return None;
    }
    let square = build_adfgvx_square(sqkey)?;
    let order = columnar_key_order(tkey);

    if decrypt {
        let trimmed = text.trim_matches(' ');
        if trimmed.is_empty() || !trimmed.len().is_multiple_of(2) {
            return None;
        }
        let mut ct = Vec::with_capacity(trimmed.len());
        for b in trimmed.bytes() {
            adfgvx_header_index(b)?;
            ct.push(b.to_ascii_uppercase());
        }
        let pairs = ragged_columnar_transpose(&ct, &order, true)?;
        let (chunks, rem) = pairs.as_chunks::<2>();
        if !rem.is_empty() {
            return None;
        }
        let mut out = String::with_capacity(chunks.len());
        for &[rh, ch] in chunks {
            let r = adfgvx_header_index(rh)?;
            let c = adfgvx_header_index(ch)?;
            out.push(char::from(*square.grid.get(r * 6 + c)?));
        }
        let count = out.len();
        Some((out, count))
    } else {
        let mut frac = Vec::with_capacity(text.len().min(MAX_V39_TEXT_CHARS) * 2);
        let mut count = 0usize;
        for ch in text.chars() {
            if let Ok(byte) = u8::try_from(u32::from(ch))
                && let Some(idx) = adfgvx_alnum_index(byte)
            {
                let (r, c) = *square.pos.get(idx)?;
                frac.push(*ADFGVX_HEADERS.get(r)?);
                frac.push(*ADFGVX_HEADERS.get(c)?);
                count += 1;
            }
        }
        if count == 0 {
            return None;
        }
        let transposed = ragged_columnar_transpose(&frac, &order, false)?;
        let out = String::from_utf8(transposed).ok()?;
        Some((out, count))
    }
}

/// Evaluate `adfgvx [enc|encode|dec|decode] <sqkey:tkey> <text>` with zero raw key/text echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_adfgvx(arg: &str) -> Option<OmniEvalResult> {
    let (mode, spec, raw_text) = parse_mode_param_text(arg)?;
    let (sqkey, tkey) = spec.split_once(':')?;
    let decrypt = matches!(mode, CipherMode::Dec);
    // Preserve non-ASCII spaces inside `dec` so only outer ASCII spaces are stripped.
    let text = if decrypt {
        raw_text.trim_matches(' ')
    } else {
        raw_text.trim()
    };
    let (output, count) = adfgvx_transform(sqkey, tkey, text, decrypt)?;
    Some(OmniEvalResult {
        primary_output: output,
        subtitle: format!(
            "ADFGVX · {} · key={} · {count} {}",
            mode.label(),
            tkey.len(),
            pluralize(count, "char", "chars")
        ),
        color: None,
    })
}

fn polybius5_index(b: u8) -> Option<usize> {
    let mut up = b.to_ascii_uppercase();
    if !up.is_ascii_uppercase() {
        return None;
    }
    if up == b'J' {
        up = b'I';
    }
    let idx = if up > b'J' { up - b'A' - 1 } else { up - b'A' };
    Some(usize::from(idx))
}

struct Polybius5Square {
    grid: [u8; POLYBIUS_SIZE],
    coord: [u8; POLYBIUS_SIZE],
}

fn build_polybius5_square(sqkey: &str) -> Option<Polybius5Square> {
    if !is_valid_alpha_key(sqkey, 1, MAX_SQ_KEY_LEN) {
        return None;
    }
    let mut seen = [false; POLYBIUS_SIZE];
    let mut grid = [0u8; POLYBIUS_SIZE];
    let mut coord = [0u8; POLYBIUS_SIZE];
    let mut len = 0usize;

    for &b in sqkey.as_bytes().iter().chain(POLYBIUS_ALPHABET.iter()) {
        let mut up = b.to_ascii_uppercase();
        if up == b'J' {
            up = b'I';
        }
        let idx = polybius5_index(up)?;
        if !seen[idx] && len < POLYBIUS_SIZE {
            seen[idx] = true;
            let row = u8::try_from(len / 5 + 1).ok()?;
            let col = u8::try_from(len % 5 + 1).ok()?;
            coord[idx] = row * 10 + col;
            grid[len] = up;
            len += 1;
        }
    }
    (len == POLYBIUS_SIZE).then_some(Polybius5Square { grid, coord })
}

/// Apply 5x5 additive Polybius Nihilist cipher (`I=J`, coords `11..=55`).
/// Returns `(output, letter_count)`.
pub(super) fn nihilist_transform(
    sqkey: &str,
    nkey: &str,
    text: &str,
    decrypt: bool,
) -> Option<(String, usize)> {
    if !is_valid_alpha_key(nkey, 1, MAX_SQ_KEY_LEN)
        || text.is_empty()
        || has_forbidden_char(text)
        || text.chars().count() > MAX_V39_TEXT_CHARS
    {
        return None;
    }
    let square = build_polybius5_square(sqkey)?;
    let mut key_coords = Vec::with_capacity(nkey.len());
    for &b in nkey.as_bytes() {
        key_coords.push(*square.coord.get(polybius5_index(b)?)?);
    }
    if key_coords.is_empty() {
        return None;
    }

    if decrypt {
        let mut out = String::new();
        for (i, tok) in text.split_ascii_whitespace().enumerate() {
            if tok.is_empty() || !tok.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let sum = tok.parse::<u16>().ok()?;
            let k_coord = u16::from(*key_coords.get(i % key_coords.len())?);
            let plain = sum.checked_sub(k_coord)?;
            let r = plain / 10;
            let c = plain % 10;
            if !(1..=5).contains(&r) || !(1..=5).contains(&c) {
                return None;
            }
            let idx = usize::from((r - 1) * 5 + (c - 1));
            out.push(char::from(*square.grid.get(idx)?));
        }
        let count = out.len();
        (count > 0).then_some((out, count))
    } else {
        let mut nums = Vec::new();
        let mut count = 0usize;
        for ch in text.chars() {
            if let Ok(byte) = u8::try_from(u32::from(ch))
                && let Some(idx) = polybius5_index(byte)
            {
                let p_coord = u16::from(*square.coord.get(idx)?);
                let k_coord = u16::from(*key_coords.get(count % key_coords.len())?);
                nums.push((p_coord + k_coord).to_string());
                count += 1;
            }
        }
        (count > 0).then_some((nums.join(" "), count))
    }
}

/// Evaluate `nihilist [enc|encode|dec|decode] <sqkey:nkey> <text>` with zero raw key/text echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_nihilist(arg: &str) -> Option<OmniEvalResult> {
    let (mode, spec, raw_text) = parse_mode_param_text(arg)?;
    let (sqkey, nkey) = spec.split_once(':')?;
    let decrypt = matches!(mode, CipherMode::Dec);
    let text = raw_text.trim();
    let (output, count) = nihilist_transform(sqkey, nkey, text, decrypt)?;
    Some(OmniEvalResult {
        primary_output: output,
        subtitle: format!(
            "Nihilist · {} · key={} · {count} {}",
            mode.label(),
            nkey.len(),
            pluralize(count, "letter", "letters")
        ),
        color: None,
    })
}

/// Apply bijective ragged Columnar Transposition over UTF-8 scalar values (`Vec<char>`).
pub(super) fn columnar_transform(key: &str, text: &str, decrypt: bool) -> Option<(String, usize)> {
    if !is_valid_alnum_key(key, MIN_COLUMNAR_KEY_LEN, MAX_COLUMNAR_KEY_LEN)
        || text.is_empty()
        || text.trim().is_empty()
        || has_forbidden_char(text)
    {
        return None;
    }
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    if len == 0 || len > MAX_V39_TEXT_CHARS {
        return None;
    }
    let order = columnar_key_order(key);
    let out_chars = ragged_columnar_transpose(&chars, &order, decrypt)?;
    let out: String = out_chars.into_iter().collect();
    Some((out, len))
}

/// Evaluate `columnar [enc|encode|dec|decode] <key> <text>` with zero raw key/text echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_columnar(arg: &str) -> Option<OmniEvalResult> {
    let (mode, key, raw_text) = parse_mode_param_text(arg)?;
    // Preserve trailing spaces that encryption may place at the end of ciphertext.
    let text = raw_text.trim_start();
    let (output, count) = columnar_transform(key, text, matches!(mode, CipherMode::Dec))?;
    Some(OmniEvalResult {
        primary_output: output,
        subtitle: format!(
            "Columnar · {} · cols={} · {count} {}",
            mode.label(),
            key.len(),
            pluralize(count, "char", "chars")
        ),
        color: None,
    })
}
