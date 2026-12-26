//! XDG `Exec=` field-code tokenizer with embedded NUL byte rejection.

/// Tokenize an XDG `Exec=` string respecting quotes/escapes and stripping `%f/%F/%u/%U/%i/%c/%k`
/// placeholders. Rejects inputs containing embedded NUL bytes by returning an empty `Vec`.
pub fn parse_xdg_exec_argv(exec_line: &str) -> Vec<String> {
    if exec_line.contains('\0') {
        return Vec::new();
    }

    let mut raw_tokens = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut token_started = false;
    let mut chars = exec_line.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '\\' {
                if let Some(next) = chars.next() {
                    cur.push(next);
                }
            } else if ch == '"' {
                in_quotes = false;
            } else {
                cur.push(ch);
            }
            token_started = true;
        } else if ch == '"' {
            in_quotes = true;
            token_started = true;
        } else if ch == '\\' {
            if let Some(next) = chars.next() {
                cur.push(next);
                token_started = true;
            }
        } else if ch.is_whitespace() {
            if token_started {
                raw_tokens.push(std::mem::take(&mut cur));
                token_started = false;
            }
        } else {
            cur.push(ch);
            token_started = true;
        }
    }
    if token_started {
        raw_tokens.push(cur);
    }

    let mut clean = Vec::with_capacity(raw_tokens.len());
    for tok in raw_tokens {
        // Pure ASCII field-code token (`%U`, `%F`, `%f`, `%u`, etc.) is dropped when launching
        // without file args; non-alpha tokens like `%1`/`%$` pass through like `replace_exec_field_codes`.
        if tok.len() == 2 && tok.starts_with('%') && tok.as_bytes()[1].is_ascii_alphabetic() {
            continue;
        }
        let expanded = replace_exec_field_codes(&tok);
        if !expanded.is_empty() {
            clean.push(expanded);
        }
    }
    clean
}

fn replace_exec_field_codes(token: &str) -> String {
    let mut out = String::with_capacity(token.len());
    let mut chars = token.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '%' {
            match chars.peek().copied() {
                Some('%') => {
                    chars.next();
                    out.push('%');
                }
                Some(code) if code.is_ascii_alphabetic() => {
                    chars.next();
                }
                _ => out.push('%'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}
