//! Pure-Rust offline classical cipher tools: ASCII Caesar shift (`caesar`), 5x5 Four-Square
//! digraph cipher (`four_square`), and 28-symbol Straddling Checkerboard (`straddling`).
//!
//! - **Owns**: `MAX_V40_TEXT_CHARS` (`512`), `eval_caesar`, `eval_four_square`, `eval_straddling`.
//!   - `caesar [enc|encode|dec|decode] <shift> <text>`: signed ASCII shift `-25..=25` (1..=2 digits,
//!     optional `+`/`-`), non-letters verbatim; subtitle `Caesar · {enc|dec} · shift={s} · {n} char(s)`.
//!   - `four_square [enc|encode|dec|decode] <k1>:<k2> <text>`: exact `:`, keys `1..=64` ASCII alpha
//!     (`I=J`), TL/BR std `A..Z\{J}`, TR=`k1`, BL=`k2`. `enc` extracts alpha (`J->I`, odd pad `'X'`);
//!     `dec` trims outer `' '` only, rejects non-alpha/`'J'`, even len `>= 2`. Subtitle
//!     `Four-Square · {enc|dec} · {out_len} letters`.
//!   - `straddling [enc|encode|dec|decode] <key>:<c1>,<c2> <text>`: `key` `1..=64` ASCII alpha
//!     (deduped + `A..=Z` + `./` = 28 symbols), distinct single digits `c1 != c2` (user order: row 0
//!     at ascending `col != c1,c2`, row 1 `"{c1}{0..9}"`, row 2 `"{c2}{0..9}"`). `enc` keeps letters
//!     and `./`; `dec` trims outer `' '` only, `<= 512` digits, rejects truncated trailing escape.
//!     Subtitles `Straddling · enc · {c1},{c2} · {n} digit(s)` / `... · dec · {c1},{c2} · {n} char(s)`.
//! - **Does NOT own**: `classical_cipher_tools.rs`, `matrix_cipher_tools.rs`, network, or UI.
//! - **Safety**: Zero `unsafe`/`.unwrap()`/`.expect()`/panics. Checks controls, `\u{00A0}`, and
//!   17 Bidi/invisible format chars BEFORE trimming. Zero raw key/text echo in subtitles.
//!   Callers enforce `<cmd> <non-empty arg>` so bare words never hijack app search.

use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::text_sanitize::is_bidi_or_invisible_format;

/// Shared maximum character length accepted by v40 cipher commands (`caesar`, `four_square`,
/// `straddling`).
pub const MAX_V40_TEXT_CHARS: usize = 512;

const MAX_KEY_LEN: usize = 64;
const POLYBIUS_SIZE: usize = 25;
const POLYBIUS_ALPHABET: &[u8; POLYBIUS_SIZE] = b"ABCDEFGHIKLMNOPQRSTUVWXYZ";
const STRADDLING_SIZE: usize = 28;
const STRADDLING_ALPHABET: &[u8; STRADDLING_SIZE] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ./";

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

fn parse_caesar_shift(token: &str) -> Option<i8> {
    if token.is_empty() || has_forbidden_char(token) {
        return None;
    }
    let (neg, digits) = if let Some(d) = token.strip_prefix('-') {
        (true, d)
    } else if let Some(d) = token.strip_prefix('+') {
        (false, d)
    } else {
        (false, token)
    };
    // Require strictly 1..=2 ASCII digits so forms like "003", "+", or "--3" are rejected.
    if !(1..=2).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mag = digits.parse::<i8>().ok()?;
    let shift = if neg { -mag } else { mag };
    (-25..=25).contains(&shift).then_some(shift)
}

/// Apply ASCII Caesar shift (`-25..=25`), preserving all non-ASCII-letter chars verbatim.
/// Returns `(output, char_count)`.
pub(super) fn caesar_transform(shift: i8, text: &str, decrypt: bool) -> Option<(String, usize)> {
    if !(-25..=25).contains(&shift)
        || text.is_empty()
        || text.trim().is_empty()
        || has_forbidden_char(text)
    {
        return None;
    }
    let count = text.chars().count();
    if count == 0 || count > MAX_V40_TEXT_CHARS {
        return None;
    }
    let delta = (if decrypt { -shift } else { shift }).rem_euclid(26);
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_ascii_alphabetic() {
            let byte = u8::try_from(u32::from(ch)).ok()?;
            let base = if byte.is_ascii_uppercase() { b'A' } else { b'a' };
            let offset = i8::try_from(byte - base).ok()?;
            let shifted = u8::try_from((offset + delta).rem_euclid(26)).ok()?;
            out.push(char::from(base + shifted));
        } else {
            out.push(ch);
        }
    }
    Some((out, count))
}

/// Evaluate `caesar [enc|encode|dec|decode] <shift> <text>` with zero raw text echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_caesar(arg: &str) -> Option<OmniEvalResult> {
    let (mode, shift_tok, raw_text) = parse_mode_param_text(arg)?;
    let shift = parse_caesar_shift(shift_tok)?;
    // Preserve trailing spaces verbatim while stripping separator whitespace after `<shift>`.
    let text = raw_text.trim_start();
    let (output, count) = caesar_transform(shift, text, matches!(mode, CipherMode::Dec))?;
    Some(OmniEvalResult {
        primary_output: output,
        subtitle: format!(
            "Caesar · {} · shift={shift} · {count} {}",
            mode.label(),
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
    Some(usize::from(if up > b'J' { up - b'A' - 1 } else { up - b'A' }))
}

struct Polybius5Square {
    grid: [u8; POLYBIUS_SIZE],
    pos: [(usize, usize); POLYBIUS_SIZE],
}

fn build_polybius5_square(key: &str, allow_empty: bool) -> Option<Polybius5Square> {
    let min_len = usize::from(!allow_empty);
    if !is_valid_alpha_key(key, min_len, MAX_KEY_LEN) {
        return None;
    }
    let mut seen = [false; POLYBIUS_SIZE];
    let mut grid = [0u8; POLYBIUS_SIZE];
    let mut pos = [(0usize, 0usize); POLYBIUS_SIZE];
    let mut len = 0usize;

    for &b in key.as_bytes().iter().chain(POLYBIUS_ALPHABET.iter()) {
        let mut up = b.to_ascii_uppercase();
        if up == b'J' {
            up = b'I';
        }
        let idx = polybius5_index(up)?;
        if !seen[idx] && len < POLYBIUS_SIZE {
            seen[idx] = true;
            pos[idx] = (len / 5, len % 5);
            grid[len] = up;
            len += 1;
        }
    }
    (len == POLYBIUS_SIZE).then_some(Polybius5Square { grid, pos })
}

/// Apply 5x5 Four-Square digraph cipher (`I=J` merged into `I`, TL/BR standard `A..Z\{J}`).
/// Returns `(uppercase_output, out_len)`.
pub(super) fn four_square_transform(
    key1: &str,
    key2: &str,
    text: &str,
    decrypt: bool,
) -> Option<(String, usize)> {
    if text.is_empty() || has_forbidden_char(text) || text.chars().count() > MAX_V40_TEXT_CHARS {
        return None;
    }
    let std_sq = build_polybius5_square("", true)?;
    let tr = build_polybius5_square(key1, false)?;
    let bl = build_polybius5_square(key2, false)?;

    if decrypt {
        let trimmed = text.trim_matches(' ');
        if trimmed.is_empty() || !trimmed.len().is_multiple_of(2) {
            return None;
        }
        let mut letters = Vec::with_capacity(trimmed.len());
        for b in trimmed.bytes() {
            if !b.is_ascii_alphabetic() {
                return None;
            }
            let up = b.to_ascii_uppercase();
            // Merged 5x5 squares never emit 'J', so reject 'J'/'j' strictly on decrypt.
            if up == b'J' {
                return None;
            }
            letters.push(up);
        }
        let (chunks, rem) = letters.as_chunks::<2>();
        if !rem.is_empty() { return None; }
        let mut out = String::with_capacity(letters.len());
        for &[c_tr, c_bl] in chunks {
            let (r1, c2) = *tr.pos.get(polybius5_index(c_tr)?)?;
            let (r2, c1) = *bl.pos.get(polybius5_index(c_bl)?)?;
            out.push(char::from(*std_sq.grid.get(r1 * 5 + c1)?));
            out.push(char::from(*std_sq.grid.get(r2 * 5 + c2)?));
        }
        let out_len = out.len();
        Some((out, out_len))
    } else {
        let mut letters = Vec::with_capacity(text.len().min(MAX_V40_TEXT_CHARS) + 1);
        for ch in text.chars().filter(char::is_ascii_alphabetic) {
            let mut up = u8::try_from(u32::from(ch)).ok()?.to_ascii_uppercase();
            if up == b'J' { up = b'I'; }
            letters.push(up);
        }
        if letters.is_empty() { return None; }
        if !letters.len().is_multiple_of(2) { letters.push(b'X'); }
        let (chunks, rem) = letters.as_chunks::<2>();
        if !rem.is_empty() { return None; }
        let mut out = String::with_capacity(letters.len());
        for &[p1, p2] in chunks {
            let (r1, c1) = *std_sq.pos.get(polybius5_index(p1)?)?;
            let (r2, c2) = *std_sq.pos.get(polybius5_index(p2)?)?;
            out.push(char::from(*tr.grid.get(r1 * 5 + c2)?));
            out.push(char::from(*bl.grid.get(r2 * 5 + c1)?));
        }
        let out_len = out.len();
        Some((out, out_len))
    }
}

/// Evaluate `four_square [enc|encode|dec|decode] <key1>:<key2> <text>` with zero raw echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_four_square(arg: &str) -> Option<OmniEvalResult> {
    let (mode, spec, raw_text) = parse_mode_param_text(arg)?;
    let (key1, key2) = spec.split_once(':')?;
    if key2.contains(':') {
        return None;
    }
    let decrypt = matches!(mode, CipherMode::Dec);
    // Preserve non-ASCII spaces on `dec` so only outer ASCII `' '` is stripped.
    let text = if decrypt {
        raw_text.trim_matches(' ')
    } else {
        raw_text.trim()
    };
    let (output, out_len) = four_square_transform(key1, key2, text, decrypt)?;
    Some(OmniEvalResult {
        primary_output: output,
        subtitle: format!("Four-Square · {} · {out_len} letters", mode.label()),
        color: None,
    })
}

fn straddling_symbol_index(b: u8) -> Option<usize> {
    match b.to_ascii_uppercase() {
        up if up.is_ascii_uppercase() => Some(usize::from(up - b'A')),
        b'.' => Some(26),
        b'/' => Some(27),
        _ => None,
    }
}

struct StraddlingBoard {
    c1: u8,
    c2: u8,
    codes: [([u8; 2], usize); STRADDLING_SIZE],
    row0: [Option<u8>; 10],
    row1: [u8; 10],
    row2: [u8; 10],
}

fn parse_escape_digits(cols: &str) -> Option<(u8, u8)> {
    let (s1, s2) = cols.split_once(',')?;
    if s1.len() != 1 || s2.len() != 1 {
        return None;
    }
    let b1 = *s1.as_bytes().first()?;
    let b2 = *s2.as_bytes().first()?;
    if !b1.is_ascii_digit() || !b2.is_ascii_digit() || b1 == b2 {
        return None;
    }
    Some((b1 - b'0', b2 - b'0'))
}

fn build_straddling_board(key: &str, c1: u8, c2: u8) -> Option<StraddlingBoard> {
    if !is_valid_alpha_key(key, 1, MAX_KEY_LEN) || c1 > 9 || c2 > 9 || c1 == c2 {
        return None;
    }
    let mut seen = [false; STRADDLING_SIZE];
    let mut symbols = [0u8; STRADDLING_SIZE];
    let mut len = 0usize;

    for &b in key.as_bytes().iter().chain(STRADDLING_ALPHABET.iter()) {
        let up = b.to_ascii_uppercase();
        let idx = straddling_symbol_index(up)?;
        if !seen[idx] && len < STRADDLING_SIZE {
            seen[idx] = true;
            symbols[len] = up;
            len += 1;
        }
    }
    if len != STRADDLING_SIZE {
        return None;
    }

    let mut codes = [([0u8; 2], 0usize); STRADDLING_SIZE];
    let mut row0 = [None; 10];
    let mut row1 = [0u8; 10];
    let mut row2 = [0u8; 10];
    let mut sym_i = 0usize;

    // Row 0: 8 single-digit slots at ascending columns excluding escape digits `c1` and `c2`.
    for col in 0u8..10 {
        if col == c1 || col == c2 {
            continue;
        }
        let sym = *symbols.get(sym_i)?;
        row0[usize::from(col)] = Some(sym);
        codes[straddling_symbol_index(sym)?] = ([b'0' + col, 0], 1);
        sym_i += 1;
    }
    // Rows 1 & 2 preserve user escape-digit order (`c1` first, `c2` second).
    for d in 0u8..10 {
        let sym = *symbols.get(sym_i)?;
        row1[usize::from(d)] = sym;
        codes[straddling_symbol_index(sym)?] = ([b'0' + c1, b'0' + d], 2);
        sym_i += 1;
    }
    for d in 0u8..10 {
        let sym = *symbols.get(sym_i)?;
        row2[usize::from(d)] = sym;
        codes[straddling_symbol_index(sym)?] = ([b'0' + c2, b'0' + d], 2);
        sym_i += 1;
    }
    (sym_i == STRADDLING_SIZE).then_some(StraddlingBoard {
        c1,
        c2,
        codes,
        row0,
        row1,
        row2,
    })
}

/// Apply 28-symbol Straddling Checkerboard cipher (`A..=Z`, `.`, `/`) with escape digits `c1,c2`.
/// Returns `(output, out_len)` where `out_len` is digit count on enc or char count on dec.
pub(super) fn straddling_transform(
    key: &str,
    c1: u8,
    c2: u8,
    text: &str,
    decrypt: bool,
) -> Option<(String, usize)> {
    if text.is_empty() || has_forbidden_char(text) || text.chars().count() > MAX_V40_TEXT_CHARS {
        return None;
    }
    let board = build_straddling_board(key, c1, c2)?;

    if decrypt {
        let trimmed = text.trim_matches(' ');
        if trimmed.is_empty()
            || trimmed.len() > MAX_V40_TEXT_CHARS
            || !trimmed.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let mut iter = trimmed.bytes();
        let mut out = String::with_capacity(trimmed.len());
        while let Some(b) = iter.next() {
            let d = b - b'0';
            if d == board.c1 {
                let d2 = iter.next()? - b'0';
                out.push(char::from(*board.row1.get(usize::from(d2))?));
            } else if d == board.c2 {
                let d2 = iter.next()? - b'0';
                out.push(char::from(*board.row2.get(usize::from(d2))?));
            } else {
                let sym = (*board.row0.get(usize::from(d))?)?;
                out.push(char::from(sym));
            }
        }
        let out_len = out.len();
        (out_len > 0).then_some((out, out_len))
    } else {
        let mut out = String::with_capacity(text.len().min(MAX_V40_TEXT_CHARS) * 2);
        let mut symbols_encoded = 0usize;
        for ch in text.chars() {
            if let Ok(byte) = u8::try_from(u32::from(ch))
                && let Some(idx) = straddling_symbol_index(byte)
            {
                let (buf, code_len) = *board.codes.get(idx)?;
                for &digit_byte in buf.get(..code_len)? {
                    out.push(char::from(digit_byte));
                }
                symbols_encoded += 1;
            }
        }
        let digits_len = out.len();
        (symbols_encoded > 0).then_some((out, digits_len))
    }
}

/// Evaluate `straddling [enc|encode|dec|decode] <key>:<c1>,<c2> <text>` with zero raw echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_straddling(arg: &str) -> Option<OmniEvalResult> {
    let (mode, spec, raw_text) = parse_mode_param_text(arg)?;
    let (key, cols) = spec.split_once(':')?;
    if cols.contains(':') {
        return None;
    }
    let (c1, c2) = parse_escape_digits(cols)?;
    let decrypt = matches!(mode, CipherMode::Dec);
    // Preserve non-ASCII spaces on `dec` so only outer ASCII `' '` is stripped.
    let text = if decrypt { raw_text.trim_matches(' ') } else { raw_text.trim() };
    let (output, out_len) = straddling_transform(key, c1, c2, text, decrypt)?;
    let (lbl, unit) = if decrypt { ("dec", pluralize(out_len, "char", "chars")) } else { ("enc", pluralize(out_len, "digit", "digits")) };
    Some(OmniEvalResult {
        primary_output: output,
        subtitle: format!("Straddling · {lbl} · {c1},{c2} · {out_len} {unit}"),
        color: None,
    })
}
