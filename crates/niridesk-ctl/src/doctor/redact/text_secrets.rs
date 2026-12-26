//! Home-path, username/hostname word, PEM private-key block, SSH key blob, and labeled
//! header/secret (tab & quote-safe) redaction passes for `doctor::redact`.

use super::token_prefixes::{is_bidi_invisible, match_ascii_prefix_ignoring_bidi};

pub(super) const SENSITIVE_HEADER_LABELS: &[&str] = &[
    "authorization:",
    "proxy-authorization:",
    "cookie:",
    "set-cookie:",
    "x-api-key:",
    "x-api-key=",
    "x-auth-token:",
    "x-auth-token=",
];

const PEM_BEGIN_PREFIX: &str = "-----BEGIN ";
const PEM_END_PREFIX: &str = "-----END ";
const PEM_SUFFIX: &str = "-----";
const PEM_REDACTED_MARKER: &str = "<redacted-private-key>";
const MAX_PEM_LABEL_BYTES: usize = 80;

const SSH_KEY_ALGORITHMS: &[&str] = &[
    "ssh-rsa",
    "ssh-dss",
    "ssh-ed25519",
    "ecdsa-sha2-nistp256",
    "ecdsa-sha2-nistp384",
    "ecdsa-sha2-nistp521",
    "sk-ssh-ed25519@openssh.com",
    "sk-ecdsa-sha2-nistp256@openssh.com",
];

fn split_line_eol(line: &str) -> (&str, &str) {
    if let Some(body) = line.strip_suffix("\r\n") {
        (body, "\r\n")
    } else if let Some(body) = line.strip_suffix('\n') {
        (body, "\n")
    } else if let Some(body) = line.strip_suffix('\r') {
        (body, "\r")
    } else {
        (line, "")
    }
}

/// Locate a `-----{BEGIN|END} ... PRIVATE KEY...-----` marker in ASCII-uppercased text.
/// Returns `(byte_start, byte_end)` spanning the complete marker including closing `-----`.
fn find_pem_private_key_marker(upper: &str, prefix: &str, from: usize) -> Option<(usize, usize)> {
    let mut cursor = from;
    while let Some(rel) = upper[cursor..].find(prefix) {
        let start = cursor + rel;
        let label_start = start + prefix.len();
        if let Some(end_rel) = upper[label_start..].find(PEM_SUFFIX) {
            let label = &upper[label_start..label_start + end_rel];
            if label.len() <= MAX_PEM_LABEL_BYTES
                && label.contains("PRIVATE KEY")
                && !label.contains('\n')
                && !label.contains('\r')
            {
                return Some((start, label_start + end_rel + PEM_SUFFIX.len()));
            }
        }
        cursor = label_start;
    }
    None
}

pub(super) fn has_pem_private_key_marker(text: &str) -> bool {
    let upper = text.to_ascii_uppercase();
    find_pem_private_key_marker(&upper, PEM_BEGIN_PREFIX, 0).is_some()
        || find_pem_private_key_marker(&upper, PEM_END_PREFIX, 0).is_some()
}

/// Redact PEM private-key headers, footers, and enclosed body lines (fail-closed until `END` or EOF).
pub(super) fn redact_pem_private_keys(text: &str) -> (String, usize) {
    let upper_all = text.to_ascii_uppercase();
    if !upper_all.contains(PEM_BEGIN_PREFIX) && !upper_all.contains(PEM_END_PREFIX) {
        return (text.to_string(), 0);
    }
    let mut out = String::with_capacity(text.len());
    let mut count = 0_usize;
    let mut in_pem_block = false;
    for raw_line in text.split_inclusive('\n') {
        let (line, eol) = split_line_eol(raw_line);
        let upper = line.to_ascii_uppercase();
        let mut cursor = 0_usize;
        if in_pem_block {
            if let Some((_, end_pos)) = find_pem_private_key_marker(&upper, PEM_END_PREFIX, 0) {
                out.push_str(PEM_REDACTED_MARKER);
                count += 1;
                in_pem_block = false;
                cursor = end_pos;
            } else {
                if line.trim().is_empty() {
                    out.push_str(line);
                } else {
                    out.push_str(PEM_REDACTED_MARKER);
                    count += 1;
                }
                out.push_str(eol);
                continue;
            }
        }
        loop {
            let next_begin = find_pem_private_key_marker(&upper, PEM_BEGIN_PREFIX, cursor);
            let next_end = find_pem_private_key_marker(&upper, PEM_END_PREFIX, cursor);
            match (next_begin, next_end) {
                (Some((b_start, _)), Some((e_start, e_end))) if e_start < b_start => {
                    out.push_str(&line[cursor..e_start]);
                    out.push_str(PEM_REDACTED_MARKER);
                    count += 1;
                    cursor = e_end;
                }
                (None, Some((e_start, e_end))) => {
                    out.push_str(&line[cursor..e_start]);
                    out.push_str(PEM_REDACTED_MARKER);
                    count += 1;
                    cursor = e_end;
                }
                (Some((b_start, b_end)), _) => {
                    out.push_str(&line[cursor..b_start]);
                    out.push_str(PEM_REDACTED_MARKER);
                    count += 1;
                    if let Some((_, e_end)) =
                        find_pem_private_key_marker(&upper, PEM_END_PREFIX, b_end)
                    {
                        cursor = e_end;
                    } else {
                        in_pem_block = true;
                        break;
                    }
                }
                (None, None) => {
                    out.push_str(&line[cursor..]);
                    break;
                }
            }
        }
        out.push_str(eol);
    }
    (out, count)
}

fn is_ssh_base64_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=')
}

/// Redact base64 key blobs following SSH key algorithm identifiers (`ssh-rsa`, `ssh-ed25519`,
/// `ecdsa-sha2-nistp256/384/521`). Preserves algorithm labels and ignores short prose words.
pub(super) fn redact_ssh_keys(text: &str) -> (String, usize) {
    let lower = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut count = 0_usize;
    let mut i = 0_usize;
    let mut last = 0_usize;
    while i < bytes.len() {
        let matched = SSH_KEY_ALGORITHMS.iter().copied().find(|alg| {
            lower[i..].starts_with(alg)
                && (i == 0
                    || !(bytes[i - 1].is_ascii_alphanumeric()
                        || matches!(bytes[i - 1], b'_' | b'-')))
        });
        let Some(alg) = matched else {
            let step = text[i..].chars().next().map_or(1, char::len_utf8);
            i += step;
            continue;
        };
        let after_alg = i + alg.len();
        let mut blob_start = after_alg;
        while blob_start < bytes.len() && matches!(bytes[blob_start], b' ' | b'\t') {
            blob_start += 1;
        }
        if blob_start == after_alg {
            i = after_alg;
            continue;
        }
        let blob_len = bytes[blob_start..]
            .iter()
            .take_while(|b| is_ssh_base64_byte(**b))
            .count();
        if blob_len >= 16 {
            out.push_str(&text[last..blob_start]);
            out.push_str("<redacted-ssh-key>");
            count += 1;
            last = blob_start + blob_len;
            i = last;
        } else {
            i = after_alg;
        }
    }
    out.push_str(&text[last..]);
    (out, count)
}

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
                        | b'}'
                        | b'>'
                        | b'|'
                        | b'?'
                        | b'&'
                        | b'='
                        | b'\\'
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

fn scan_quoted_value_end(bytes: &[u8], quote_idx: usize, quote: u8) -> usize {
    let mut j = quote_idx + 1;
    let mut escaped = false;
    while j < bytes.len() {
        let b = bytes[j];
        if b == b'\r' || b == b'\n' {
            break;
        }
        if escaped {
            escaped = false;
        } else if quote == b'"' && b == b'\\' {
            escaped = true;
        } else if b == quote {
            return j + 1;
        }
        j += 1;
    }
    j
}

fn skip_bidi(text: &str, mut cur: usize) -> usize {
    while let Some(ch) = text[cur..].chars().next()
        && is_bidi_invisible(ch)
    {
        cur += ch.len_utf8();
    }
    cur
}

/// Match `lbl` at `i` (including JSON-style `"key":` / `'key':` for colon-terminated labels),
/// ignoring interior Bidi/invisible format characters within label names, schemes, and quotes.
/// Returns `(val_start, is_quoted_key)`.
fn match_label_at(lower: &str, bytes: &[u8], i: usize, labels: &[&str]) -> Option<(usize, bool)> {
    let prev_ok = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
    if !prev_ok {
        return None;
    }
    let open_quote = (i > 0 && matches!(bytes[i - 1], b'"' | b'\'')).then(|| bytes[i - 1]);
    for &lbl in labels {
        if let Some(len) = match_ascii_prefix_ignoring_bidi(&lower[i..], lbl) {
            return Some((i + len, false));
        }
        if let (Some(q), Some(stem)) = (open_quote, lbl.strip_suffix(':'))
            && let Some(stem_len) = match_ascii_prefix_ignoring_bidi(&lower[i..], stem)
        {
            let mut cur = skip_bidi(lower, i + stem_len);
            if cur < bytes.len() && bytes[cur] == q {
                cur += 1;
                while cur < bytes.len() {
                    if matches!(bytes[cur], b' ' | b'\t') {
                        cur += 1;
                    } else {
                        let next = skip_bidi(lower, cur);
                        if next == cur {
                            break;
                        }
                        cur = next;
                    }
                }
                if cur < bytes.len() && bytes[cur] == b':' {
                    return Some((cur + 1, true));
                }
            }
        }
    }
    None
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
        let Some((val_start, quoted_key)) = match_label_at(&lower, bytes, i, labels) else {
            let step = text[i..].chars().next().map_or(1, char::len_utf8);
            i += step;
            continue;
        };
        let mut val_idx = val_start;
        while val_idx < bytes.len() && matches!(bytes[val_idx], b' ' | b'\t') {
            val_idx += 1;
        }
        if val_idx >= bytes.len() || matches!(bytes[val_idx], b'\n' | b'\r') {
            i = val_start;
            continue;
        }
        let val_quote = matches!(bytes[val_idx], b'"' | b'\'').then_some(bytes[val_idx]);
        let already_redacted = text[val_idx..].starts_with("<redacted-")
            || (val_quote.is_some() && text[val_idx + 1..].starts_with("<redacted-"));
        if already_redacted {
            i = val_idx;
            continue;
        }
        let (rep_start, rep_end, val_end) = if quoted_key && let Some(q) = val_quote {
            // Preserve surrounding quotes on JSON-style `"key": "value"` pairs.
            let end = scan_quoted_value_end(bytes, val_idx, q);
            let inner_end = if end > val_idx + 1 && bytes[end - 1] == q {
                end - 1
            } else {
                end
            };
            (val_idx + 1, inner_end, end)
        } else {
            let end = match span {
                // Line-scoped headers scrub through CR/LF even when starting with a quote.
                RedactValueSpan::Line => {
                    val_idx
                        + bytes[val_idx..]
                            .iter()
                            .take_while(|b| !matches!(b, b'\r' | b'\n'))
                            .count()
                }
                RedactValueSpan::Token | RedactValueSpan::Field if val_quote.is_some() => {
                    scan_quoted_value_end(bytes, val_idx, bytes[val_idx])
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
            (val_idx, end, end)
        };
        if rep_end > rep_start || val_end > val_idx {
            out.push_str(&text[last..rep_start]);
            out.push_str(replacement);
            count += 1;
            last = rep_end;
            i = val_end;
        } else {
            i = val_start;
        }
    }
    out.push_str(&text[last..]);
    (out, count)
}
