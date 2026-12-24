//! Home-path, username/hostname word, labeled header/secret (tab & quote-safe), and known
//! token-prefix redaction passes for `doctor::redact`.

fn is_word_boundary(text: &str, start: usize, len: usize) -> bool {
    let before_ok = if start == 0 {
        true
    } else {
        text[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
    };
    let end = start + len;
    let after_ok = if end >= text.len() {
        true
    } else {
        text[end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
    };
    before_ok && after_ok
}

pub(super) fn replace_word_exact(text: &str, needle: &str, replacement: &str) -> (String, usize) {
    if needle.is_empty() {
        return (text.to_string(), 0);
    }
    let mut out = String::with_capacity(text.len());
    let mut count = 0_usize;
    let mut cursor = 0_usize;
    while let Some(rel) = text[cursor..].find(needle) {
        let abs = cursor + rel;
        out.push_str(&text[cursor..abs]);
        if is_word_boundary(text, abs, needle.len()) {
            out.push_str(replacement);
            count += 1;
        } else {
            out.push_str(needle);
        }
        cursor = abs + needle.len();
    }
    out.push_str(&text[cursor..]);
    (out, count)
}

pub(super) fn redact_home_paths(text: &str, home_dir: Option<&str>) -> (String, usize) {
    let mut count = 0_usize;
    let mut s = if let Some(home) = home_dir
        .map(|h| h.trim_end_matches('/'))
        .filter(|h| h.len() > 1)
    {
        let mut out = String::with_capacity(text.len());
        let mut cursor = 0_usize;
        while let Some(rel) = text[cursor..].find(home) {
            let abs = cursor + rel;
            let after = abs + home.len();
            let valid_end = after >= text.len()
                || matches!(
                    text.as_bytes()[after],
                    b'/' | b' '
                        | b'\t'
                        | b'\r'
                        | b'\n'
                        | b'"'
                        | b'\''
                        | b')'
                        | b']'
                        | b':'
                        | b','
                        | b';'
                );
            out.push_str(&text[cursor..abs]);
            if valid_end {
                out.push('~');
                count += 1;
            } else {
                out.push_str(home);
            }
            cursor = after;
        }
        out.push_str(&text[cursor..]);
        out
    } else {
        text.to_string()
    };

    // Also scrub arbitrary `/home/<name>` paths regardless of whether they match the current user.
    let marker = "/home/";
    let mut out = String::with_capacity(s.len());
    let mut cursor = 0_usize;
    while let Some(rel) = s[cursor..].find(marker) {
        let abs = cursor + rel;
        out.push_str(&s[cursor..abs]);
        let name_start = abs + marker.len();
        let name_len = s[name_start..]
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
            .count();
        let seg = &s[name_start..name_start + name_len];
        if name_len > 0 && seg != "<user>" {
            out.push_str("/home/<user>");
            count += 1;
            cursor = name_start + name_len;
        } else {
            out.push_str(marker);
            cursor = name_start;
        }
    }
    out.push_str(&s[cursor..]);
    s = out;
    (s, count)
}

#[derive(Clone, Copy)]
pub(super) enum RedactValueSpan {
    /// Stops at whitespace or structural punctuation (tokens, passwords, serials).
    Token,
    /// Allows spaces but stops at field separators `,`, `;`, `)`, `]`, `}`, CR/LF (SSIDs).
    Field,
    /// Always scrubs through CR/LF end-of-line (Authorization, Cookie, Set-Cookie, API headers).
    Line,
}

fn scan_quoted_value_end(bytes: &[u8], quote_idx: usize) -> usize {
    let mut j = quote_idx + 1;
    let mut escaped = false;
    while j < bytes.len() {
        let b = bytes[j];
        if b == b'\r' || b == b'\n' {
            break;
        }
        if escaped {
            escaped = false;
        } else if b == b'\\' {
            escaped = true;
        } else if b == b'"' {
            return j + 1;
        }
        j += 1;
    }
    j
}

pub(super) fn redact_labeled_values(
    text: &str,
    labels: &[&str],
    replacement: &str,
    span: RedactValueSpan,
) -> (String, usize) {
    let lower = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut count = 0_usize;
    let mut i = 0_usize;
    let mut last = 0_usize;
    while i < bytes.len() {
        let mut matched: Option<&str> = None;
        for &lbl in labels {
            if lower[i..].starts_with(lbl) {
                let prev_ok = i == 0
                    || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
                if prev_ok {
                    matched = Some(lbl);
                    break;
                }
            }
        }
        let Some(lbl) = matched else {
            let step = text[i..].chars().next().map_or(1, char::len_utf8);
            i += step;
            continue;
        };
        let val_start = i + lbl.len();
        let mut val_idx = val_start;
        while val_idx < bytes.len() && matches!(bytes[val_idx], b' ' | b'\t') {
            val_idx += 1;
        }
        if val_idx >= bytes.len() || bytes[val_idx] == b'\n' || bytes[val_idx] == b'\r' {
            i = val_start;
            continue;
        }
        if text[val_idx..].starts_with("<redacted-") {
            i = val_idx;
            continue;
        }
        let val_end = match span {
            // Line-scoped headers must scrub through CR/LF even when starting with a quote
            // (e.g., `Cookie: "a=1"; session=SECRET`).
            RedactValueSpan::Line => {
                val_idx
                    + bytes[val_idx..]
                        .iter()
                        .take_while(|b| !matches!(b, b'\r' | b'\n'))
                        .count()
            }
            RedactValueSpan::Token if bytes[val_idx] == b'"' => {
                scan_quoted_value_end(bytes, val_idx)
            }
            RedactValueSpan::Field if bytes[val_idx] == b'"' => {
                scan_quoted_value_end(bytes, val_idx)
            }
            RedactValueSpan::Token => {
                val_idx
                    + bytes[val_idx..]
                        .iter()
                        .take_while(|b| {
                            !matches!(
                                b,
                                b' ' | b'\t'
                                    | b'\r'
                                    | b'\n'
                                    | b','
                                    | b';'
                                    | b')'
                                    | b']'
                                    | b'}'
                                    | b'"'
                                    | b'\''
                            )
                        })
                        .count()
            }
            RedactValueSpan::Field => {
                val_idx
                    + bytes[val_idx..]
                        .iter()
                        .take_while(|b| {
                            !matches!(b, b'\r' | b'\n' | b',' | b';' | b')' | b']' | b'}')
                        })
                        .count()
            }
        };
        if val_end > val_idx {
            out.push_str(&text[last..val_idx]);
            out.push_str(replacement);
            count += 1;
            last = val_end;
            i = val_end;
        } else {
            i = val_start;
        }
    }
    out.push_str(&text[last..]);
    (out, count)
}

const KNOWN_SECRET_PREFIXES: &[&str] = &[
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "AKIA",
    "sk-",
    "AIza",
    "xoxb-",
    "xoxp-",
];

pub(super) fn redact_known_token_prefixes(text: &str) -> (String, usize) {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut count = 0_usize;
    let mut i = 0_usize;
    let mut last = 0_usize;
    while i < bytes.len() {
        let matched = KNOWN_SECRET_PREFIXES.iter().copied().find(|pfx| {
            text[i..].starts_with(pfx)
                && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
        });
        let Some(pfx) = matched else {
            let step = text[i..].chars().next().map_or(1, char::len_utf8);
            i += step;
            continue;
        };
        let tail_start = i + pfx.len();
        let tail_len = bytes[tail_start..]
            .iter()
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
            .count();
        // Require a realistic token tail so ordinary words like `sk-x` don't trigger noise.
        if tail_len >= 8 {
            out.push_str(&text[last..i]);
            out.push_str("<redacted-secret>");
            count += 1;
            last = tail_start + tail_len;
            i = last;
        } else {
            i = tail_start;
        }
    }
    out.push_str(&text[last..]);
    (out, count)
}
