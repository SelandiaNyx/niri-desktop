//! Pure-Rust offline Levenshtein edit distance, ITU-R M.1677 Morse code, and RFC 3986 URL
//! decomposer tools for Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_lev` (`lev <a | b>` or `lev <a> <b>`): Exact Unicode-scalar Levenshtein edit distance
//!     and normalized similarity percentage (`<= 256` scalars per side, two-row `Vec<usize>` DP).
//!   - `eval_morse` (`morse <text | enc <text> | dec <code...>>`): Bidirectional ITU-R M.1677
//!     International Morse Code converter (A-Z, 0-9, standard punctuation, word break `" / "`),
//!     auto-detecting Morse vs text with explicit `enc`/`dec` overrides.
//!   - `eval_url` (`url <scheme://...>`): Offline RFC 3986 URL decomposer that validates the ASCII
//!     scheme, splits authority/path/query/fragment, redacts passwords in `user:pass@`, and reports
//!     query parameter count instead of echoing raw query values.
//! - **Explicitly does NOT own**: Core crypto/encoding/CIDR (`core_tools.rs`), math/bit tools
//!   (`math_bit_tools.rs`), network calls, subprocess spawns, or GTK4 launcher UI
//!   (`niridesk-shell`).
//! - **Safety & anti-hijack invariants**:
//!   - Stdlib-only, zero network calls, zero subprocesses, zero `unsafe`, zero `.unwrap()` /
//!     `.expect()`, zero panics, and zero new Cargo dependencies.
//!   - Bounded inputs (`<= MAX_DEV_INPUT_BYTES = 4096`); callers enforce `<cmd> <non-empty arg>` so
//!     bare words (`lev`, `morse`, `url`) never hijack desktop app search.
//!   - `eval_morse` and `eval_url` strip control characters (C0/DEL/C1) and the canonical 17
//!     Unicode Bidi/BOM/ZWSP characters before processing; `eval_url` always redacts `user:pass@`
//!     passwords and uses `rsplit_once('@')` to prevent multi-`@` authority spoofing.

use crate::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES;
use crate::apps_and_store::omniray_eval::OmniEvalResult;

const MAX_LEV_CHARS: usize = 256;
const MAX_URL_PART_DISPLAY_CHARS: usize = 64;

/// Canonical 17 Unicode Bidi/BOM/ZWSP format characters stripped from untrusted text.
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

/// Strip control characters and the canonical 17 Bidi/BOM/ZWSP format characters.
fn strip_controls_and_bidi(input: &str) -> (String, usize) {
    let mut out = String::with_capacity(input.len());
    let mut stripped = 0usize;
    for ch in input.chars() {
        if ch.is_control() || is_bidi_or_invisible(ch) {
            stripped += 1;
            continue;
        }
        out.push(ch);
    }
    (out, stripped)
}

fn collect_bounded_chars(s: &str, max_chars: usize) -> Option<Vec<char>> {
    let mut chars = Vec::new();
    for ch in s.chars() {
        if chars.len() >= max_chars {
            return None;
        }
        chars.push(ch);
    }
    Some(chars)
}

/// Two-row `Vec<usize>` Levenshtein DP over Unicode scalar slices (`O(min(n, m))` space).
fn levenshtein_distance(a: &[char], b: &[char]) -> usize {
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let (outer, inner) = if a.len() >= b.len() { (a, b) } else { (b, a) };
    let m = inner.len();
    let mut prev: Vec<usize> = (0..=m).collect();
    let mut curr: Vec<usize> = vec![0; m + 1];

    for (i, &ca) in outer.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in inner.iter().enumerate() {
            let cost = usize::from(ca != cb);
            let del = prev[j + 1] + 1;
            let ins = curr[j] + 1;
            let sub = prev[j] + cost;
            curr[j + 1] = del.min(ins).min(sub);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[m]
}

/// Evaluate `lev <a | b>` (or `lev <a> <b>`) with exact Unicode-scalar Levenshtein distance.
pub(in crate::apps_and_store::omniray_dev) fn eval_lev(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_DEV_INPUT_BYTES {
        return None;
    }
    let trimmed = arg.trim();
    if trimmed.is_empty()
        || trimmed == "|"
        || trimmed.starts_with("| ")
        || trimmed.ends_with(" |")
    {
        return None;
    }

    let (a, b) = if let Some((left, right)) = trimmed.split_once(" | ") {
        if right.contains(" | ") {
            return None;
        }
        (left, right)
    } else {
        let mut it = trimmed.split_whitespace();
        let left = it.next()?;
        let right = it.next()?;
        if it.next().is_some() {
            return None;
        }
        (left, right)
    };

    let a_chars = collect_bounded_chars(a, MAX_LEV_CHARS)?;
    let b_chars = collect_bounded_chars(b, MAX_LEV_CHARS)?;
    let len_a = a_chars.len();
    let len_b = b_chars.len();
    let dist = levenshtein_distance(&a_chars, &b_chars);
    let max_len = len_a.max(len_b);

    let sim = if max_len == 0 {
        100.0
    } else {
        // Bounded by `MAX_LEV_CHARS = 256`, so `u32 -> f64` conversion is exact.
        let dist_f = f64::from(u32::try_from(dist).ok()?);
        let max_f = f64::from(u32::try_from(max_len).ok()?);
        let pct = (1.0 - dist_f / max_f) * 100.0;
        if !pct.is_finite() {
            return None;
        }
        pct.clamp(0.0, 100.0)
    };

    Some(OmniEvalResult {
        primary_output: dist.to_string(),
        subtitle: format!(
            "Levenshtein distance {dist} · {sim:.1}% similar ({len_a} vs {len_b} chars)"
        ),
        color: None,
    })
}

/// Single source of truth for bidirectional ITU-R M.1677 International Morse Code (54 symbols).
#[rustfmt::skip]
const MORSE_TABLE: &[(char, &str)] = &[
    ('A', ".-"),   ('B', "-..."), ('C', "-.-."), ('D', "-.."),  ('E', "."),    ('F', "..-."),
    ('G', "--."),  ('H', "...."), ('I', ".."),   ('J', ".---"), ('K', "-.-"),  ('L', ".-.."),
    ('M', "--"),   ('N', "-."),   ('O', "---"),  ('P', ".--."), ('Q', "--.-"), ('R', ".-."),
    ('S', "..."),  ('T', "-"),    ('U', "..-"),  ('V', "...-"), ('W', ".--"),  ('X', "-..-"),
    ('Y', "-.--"), ('Z', "--.."),
    ('0', "-----"), ('1', ".----"), ('2', "..---"), ('3', "...--"), ('4', "....-"),
    ('5', "....."), ('6', "-...."), ('7', "--..."), ('8', "---.."), ('9', "----."),
    ('.', ".-.-.-"), (',', "--..--"), ('?', "..--.."), ('\'', ".----."), ('!', "-.-.--"), ('/', "-..-."),
    ('(', "-.--."),  (')', "-.--.-"), ('&', ".-..."),  (':', "---..."),  (';', "-.-.-."), ('=', "-...-"),
    ('+', ".-.-."),  ('-', "-....-"), ('_', "..--.-"), ('"', ".-..-."),  ('$', "...-..-"), ('@', ".--.-."),
];

fn char_to_morse(ch: char) -> Option<&'static str> {
    let upper = ch.to_ascii_uppercase();
    MORSE_TABLE
        .iter()
        .find_map(|&(c, code)| (c == upper).then_some(code))
}

fn morse_to_char(code: &str) -> Option<char> {
    MORSE_TABLE
        .iter()
        .find_map(|&(c, m)| (m == code).then_some(c))
}

fn looks_like_morse(s: &str) -> bool {
    s.bytes().any(|b| b == b'.' || b == b'-')
        && s.bytes()
            .all(|b| matches!(b, b'.' | b'-' | b'/' | b' '))
}

fn encode_morse(payload: &str, stripped: usize) -> Option<OmniEvalResult> {
    let mut encoded_words: Vec<String> = Vec::new();
    let mut symbols = 0usize;
    let mut skipped = 0usize;

    for word in payload.split_whitespace() {
        let mut codes: Vec<&'static str> = Vec::new();
        for ch in word.chars() {
            if let Some(code) = char_to_morse(ch) {
                codes.push(code);
                symbols += 1;
            } else {
                skipped += 1;
            }
        }
        if !codes.is_empty() {
            encoded_words.push(codes.join(" "));
        }
    }

    if symbols == 0 {
        return None;
    }

    let word_count = encoded_words.len();
    let mut subtitle = format!("Morse encoded · {symbols} char(s) · {word_count} word(s)");
    if skipped > 0 {
        subtitle.push_str(&format!(" · skipped {skipped} unsupported"));
    }
    if stripped > 0 {
        subtitle.push_str(&format!(" · stripped {stripped} control/bidi char(s)"));
    }

    Some(OmniEvalResult {
        primary_output: encoded_words.join(" / "),
        subtitle,
        color: None,
    })
}

fn decode_morse(payload: &str, stripped: usize) -> Option<OmniEvalResult> {
    if !looks_like_morse(payload) {
        return None;
    }

    let mut decoded_words: Vec<String> = Vec::new();
    let mut symbols = 0usize;

    for word_part in payload.split('/') {
        let mut word = String::new();
        for token in word_part.split_whitespace() {
            let ch = morse_to_char(token)?;
            word.push(ch);
            symbols += 1;
        }
        if !word.is_empty() {
            decoded_words.push(word);
        }
    }

    if symbols == 0 {
        return None;
    }

    let word_count = decoded_words.len();
    let mut subtitle = format!("Morse decoded · {symbols} char(s) · {word_count} word(s)");
    if stripped > 0 {
        subtitle.push_str(&format!(" · stripped {stripped} control/bidi char(s)"));
    }

    Some(OmniEvalResult {
        primary_output: decoded_words.join(" "),
        subtitle,
        color: None,
    })
}

/// Evaluate `morse <text | enc <text> | dec <code...>>` bidirectionally.
pub(in crate::apps_and_store::omniray_dev) fn eval_morse(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_DEV_INPUT_BYTES {
        return None;
    }
    let (clean, stripped) = strip_controls_and_bidi(arg);
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some((mode, rest)) = trimmed.split_once(char::is_whitespace) {
        let payload = rest.trim();
        if !payload.is_empty() {
            if mode.eq_ignore_ascii_case("enc") {
                return encode_morse(payload, stripped);
            }
            if mode.eq_ignore_ascii_case("dec") {
                return decode_morse(payload, stripped);
            }
        }
    }

    if looks_like_morse(trimmed) {
        decode_morse(trimmed, stripped)
    } else {
        encode_morse(trimmed, stripped)
    }
}

fn is_valid_url_scheme(scheme: &str) -> bool {
    let mut bytes = scheme.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

fn is_valid_ipv6_literal(inner: &str) -> bool {
    !inner.is_empty()
        && inner
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || matches!(b, b':' | b'.' | b'-' | b'_' | b'%'))
}

fn is_valid_reg_host(host: &str) -> bool {
    !host.is_empty()
        && host
            .bytes()
            .all(|b| !matches!(b, b'/' | b'\\' | b'?' | b'#' | b'[' | b']' | b'@' | b':'))
}

fn parse_port(port_str: &str) -> Option<Option<u16>> {
    if port_str.is_empty() {
        return Some(None);
    }
    if !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port = port_str.parse::<u16>().ok()?;
    Some(Some(port))
}

fn parse_host_and_port(hostport: &str) -> Option<(String, Option<u16>)> {
    if let Some(after_open) = hostport.strip_prefix('[') {
        let (inner, after_close) = after_open.split_once(']')?;
        if !is_valid_ipv6_literal(inner) {
            return None;
        }
        let port = if after_close.is_empty() {
            None
        } else {
            let port_str = after_close.strip_prefix(':')?;
            parse_port(port_str)?
        };
        return Some((format!("[{}]", inner.to_ascii_lowercase()), port));
    }

    if let Some((host_part, port_str)) = hostport.rsplit_once(':') {
        // Reject unbracketed IPv6 literals or multiple colons (RFC 3986 §3.2.2).
        if !is_valid_reg_host(host_part) {
            return None;
        }
        let port = parse_port(port_str)?;
        Some((host_part.to_ascii_lowercase(), port))
    } else {
        if !is_valid_reg_host(hostport) {
            return None;
        }
        Some((hostport.to_ascii_lowercase(), None))
    }
}

fn truncate_display(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut truncated = false;
    for (count, ch) in s.chars().enumerate() {
        if count >= max_chars {
            truncated = true;
            break;
        }
        out.push(ch);
    }
    if truncated {
        out.push_str("...");
    }
    out
}

/// Evaluate `url <scheme://...>` offline, redacting passwords and sanitizing Bidi/controls.
pub(in crate::apps_and_store::omniray_dev) fn eval_url(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_DEV_INPUT_BYTES {
        return None;
    }
    let (clean, stripped) = strip_controls_and_bidi(arg);
    let trimmed = clean.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b.is_ascii_whitespace()) {
        return None;
    }

    let (raw_scheme, rest) = trimmed.split_once("://")?;
    if !is_valid_url_scheme(raw_scheme) || rest.is_empty() {
        return None;
    }
    let scheme = raw_scheme.to_ascii_lowercase();

    let (before_fragment, fragment) = match rest.split_once('#') {
        Some((b, f)) => (b, Some(f)),
        None => (rest, None),
    };
    let (before_query, query) = match before_fragment.split_once('?') {
        Some((b, q)) => (b, Some(q)),
        None => (before_fragment, None),
    };
    let (authority, path) = match before_query.split_once('/') {
        Some((auth, p)) => (auth, format!("/{p}")),
        None => (before_query, "/".to_string()),
    };

    let (primary_output, userinfo_label) = if authority.is_empty() {
        // Allow authority-less `file:///path` URLs while rejecting `https://` / `https:///path`.
        if scheme != "file" || path.len() <= 1 {
            return None;
        }
        (path.clone(), None)
    } else {
        // Use `rsplit_once('@')` so passwords containing `@` cannot spoof the target host.
        let (userinfo, hostport) = match authority.rsplit_once('@') {
            Some((u, hp)) => (Some(u), hp),
            None => (None, authority),
        };
        let (host, port) = parse_host_and_port(hostport)?;
        let redacted_auth = userinfo.map(|u| match u.split_once(':') {
            Some((user, _secret)) => {
                if user.is_empty() {
                    ":***@".to_string()
                } else {
                    format!("{user}:***@")
                }
            }
            None => format!("{u}@"),
        });
        let primary = match port {
            Some(p) => format!("{host}:{p}"),
            None => host,
        };
        (primary, redacted_auth)
    };

    let query_count = match query {
        Some(q) if !q.is_empty() => q.split('&').filter(|seg| !seg.is_empty()).count(),
        _ => 0,
    };
    let param_label = if query_count == 1 { "param" } else { "params" };
    let display_path = truncate_display(&path, MAX_URL_PART_DISPLAY_CHARS);

    let mut parts = vec![format!("scheme {scheme}")];
    if let Some(auth_label) = userinfo_label {
        parts.push(format!("auth {auth_label}"));
    }
    parts.push(format!("path {display_path}"));
    parts.push(format!("query {query_count} {param_label}"));
    if let Some(frag) = fragment {
        let display_frag = truncate_display(frag, MAX_URL_PART_DISPLAY_CHARS);
        parts.push(format!("fragment #{display_frag}"));
    }
    if stripped > 0 {
        parts.push(format!("stripped {stripped} control/bidi char(s)"));
    }

    Some(OmniEvalResult {
        primary_output,
        subtitle: parts.join(" · "),
        color: None,
    })
}
