//! Recursive-descent parser for the notification-rule bounded regex VM.
//!
//! - **What this file owns**: Parsing alternation (`|`), concatenation sequences, inline scoped
//!   flags (`(?i)`, `(?m)`, `(?s)`, `(?ims:...)`), quantifiers (`*`, `+`, `?`), character classes
//!   (`[...]`, `[^...]`, ranges, shorthands), and backslash escapes into [`RegexAst`].
//! - **Explicitly does NOT touch**: Runtime evaluation (`eval.rs`), pattern validation API, or
//!   notification rule persistence.
//! - **Safety boundaries**: Enforces [`MAX_REGEX_DEPTH`] on every group/alternation descent so
//!   deeply nested untrusted input cannot trigger a stack overflow during compilation.

use super::{MAX_REGEX_AST_NODES, MAX_REGEX_DEPTH, RegexAst};

fn bump_node_count(node_count: &mut usize) -> Result<(), String> {
    *node_count = node_count.saturating_add(1);
    if *node_count > MAX_REGEX_AST_NODES {
        return Err("regex complexity limit exceeded".into());
    }
    Ok(())
}

/// Parses a `|`-separated alternation up to the enclosing group delimiter (if `in_group`).
#[cfg(test)]
pub(super) fn parse_regex_alt(
    chars: &[char],
    pos: &mut usize,
    in_group: bool,
    depth: usize,
) -> Result<RegexAst, String> {
    let mut node_count = 0_usize;
    parse_regex_alt_counted(chars, pos, in_group, depth, &mut node_count)
}

/// Parses a `|`-separated alternation while enforcing both [`MAX_REGEX_DEPTH`] and
/// [`MAX_REGEX_AST_NODES`].
pub(super) fn parse_regex_alt_counted(
    chars: &[char],
    pos: &mut usize,
    in_group: bool,
    depth: usize,
    node_count: &mut usize,
) -> Result<RegexAst, String> {
    if depth > MAX_REGEX_DEPTH {
        return Err("regex nesting depth exceeded".into());
    }
    let mut branches = vec![parse_regex_seq(chars, pos, in_group, depth, node_count)?];
    while *pos < chars.len() && chars[*pos] == '|' {
        *pos += 1;
        branches.push(parse_regex_seq(chars, pos, in_group, depth, node_count)?);
    }
    if branches.len() == 1
        && let Some(single) = branches.pop()
    {
        Ok(single)
    } else {
        bump_node_count(node_count)?;
        Ok(RegexAst::Alt(branches))
    }
}

fn parse_regex_seq(
    chars: &[char],
    pos: &mut usize,
    in_group: bool,
    depth: usize,
    node_count: &mut usize,
) -> Result<RegexAst, String> {
    let mut items = Vec::new();
    while *pos < chars.len() {
        let ch = chars[*pos];
        if ch == '|' || (in_group && ch == ')') {
            break;
        }
        if ch == ')' {
            return Err("unmatched ')'".into());
        }
        // Handle inline flag modifiers like `(?i)`, `(?m)`, `(?s)` scoped to the remainder of THIS group/sequence.
        if ch == '(' && *pos + 2 < chars.len() && chars[*pos + 1] == '?' {
            let mut scan = *pos + 2;
            let mut set_ci = None;
            let mut set_ml = None;
            let mut set_dotall = None;
            let mut saw_flag = false;
            while scan < chars.len() && matches!(chars[scan], 'i' | 'm' | 's') {
                saw_flag = true;
                match chars[scan] {
                    'i' => set_ci = Some(true),
                    'm' => set_ml = Some(true),
                    's' => set_dotall = Some(true),
                    _ => {}
                }
                scan += 1;
            }
            if saw_flag && scan < chars.len() && chars[scan] == ')' {
                if depth >= MAX_REGEX_DEPTH {
                    return Err("regex nesting depth exceeded".into());
                }
                *pos = scan + 1;
                // Increment `depth` so repeated flat `(?i)(?i)...` flags cannot bypass MAX_REGEX_DEPTH.
                let rest = parse_regex_alt_counted(chars, pos, in_group, depth + 1, node_count)?;
                bump_node_count(node_count)?;
                items.push(RegexAst::ScopedFlags {
                    ci: set_ci,
                    multiline: set_ml,
                    dotall: set_dotall,
                    inner: Box::new(rest),
                });
                break;
            }
        }
        let atom = parse_regex_atom(chars, pos, depth, node_count)?;
        let quantified = if *pos < chars.len() {
            match chars[*pos] {
                '*' => {
                    *pos += 1;
                    bump_node_count(node_count)?;
                    RegexAst::Repeat {
                        inner: Box::new(atom),
                        min: 0,
                        max: None,
                    }
                }
                '+' => {
                    *pos += 1;
                    bump_node_count(node_count)?;
                    RegexAst::Repeat {
                        inner: Box::new(atom),
                        min: 1,
                        max: None,
                    }
                }
                '?' => {
                    *pos += 1;
                    bump_node_count(node_count)?;
                    RegexAst::Repeat {
                        inner: Box::new(atom),
                        min: 0,
                        max: Some(1),
                    }
                }
                _ => atom,
            }
        } else {
            atom
        };
        if !matches!(quantified, RegexAst::Empty) {
            items.push(quantified);
        }
    }
    match items.len() {
        0 => Ok(RegexAst::Empty),
        1 => Ok(items.pop().unwrap_or(RegexAst::Empty)),
        _ => {
            bump_node_count(node_count)?;
            Ok(RegexAst::Seq(items))
        }
    }
}

fn parse_regex_atom(
    chars: &[char],
    pos: &mut usize,
    depth: usize,
    node_count: &mut usize,
) -> Result<RegexAst, String> {
    bump_node_count(node_count)?;
    let ch = chars[*pos];
    *pos += 1;
    match ch {
        '^' => Ok(RegexAst::AnchorStart),
        '$' => Ok(RegexAst::AnchorEnd),
        '.' => Ok(RegexAst::AnyChar),
        '*' | '+' | '?' => Err("dangling quantifier".into()),
        '(' => {
            if depth >= MAX_REGEX_DEPTH {
                return Err("regex nesting depth exceeded".into());
            }
            if *pos < chars.len() && chars[*pos] == '?' {
                *pos += 1;
                let mut set_ci = None;
                let mut set_ml = None;
                let mut set_dotall = None;
                while *pos < chars.len() && matches!(chars[*pos], 'i' | 'm' | 's') {
                    match chars[*pos] {
                        'i' => set_ci = Some(true),
                        'm' => set_ml = Some(true),
                        's' => set_dotall = Some(true),
                        _ => {}
                    }
                    *pos += 1;
                }
                if *pos < chars.len() && chars[*pos] == ')' {
                    *pos += 1;
                    return Ok(RegexAst::Empty);
                }
                if *pos < chars.len() && chars[*pos] == ':' {
                    // Non-capturing or scoped-flag group `(?:...)` / `(?ims:...)`
                    *pos += 1;
                    let inner = parse_regex_alt_counted(chars, pos, true, depth + 1, node_count)?;
                    if *pos >= chars.len() || chars[*pos] != ')' {
                        return Err("unclosed '(?:' group".into());
                    }
                    *pos += 1;
                    return if set_ci.is_some() || set_ml.is_some() || set_dotall.is_some() {
                        Ok(RegexAst::ScopedFlags {
                            ci: set_ci,
                            multiline: set_ml,
                            dotall: set_dotall,
                            inner: Box::new(inner),
                        })
                    } else {
                        Ok(inner)
                    };
                }
                return Err("unsupported '(?' regex extension".into());
            }
            let inner = parse_regex_alt_counted(chars, pos, true, depth + 1, node_count)?;
            if *pos >= chars.len() || chars[*pos] != ')' {
                return Err("unclosed '(' group".into());
            }
            *pos += 1;
            Ok(inner)
        }
        '[' => {
            let mut negated = false;
            if *pos < chars.len() && chars[*pos] == '^' {
                negated = true;
                *pos += 1;
            }
            let mut ranges = Vec::new();
            let mut shorthands = Vec::new();
            let mut first = true;
            while *pos < chars.len() {
                let c = chars[*pos];
                if c == ']' && !first {
                    *pos += 1;
                    return Ok(RegexAst::CharClass {
                        negated,
                        ranges,
                        shorthands,
                    });
                }
                first = false;
                *pos += 1;
                if c == '\\' {
                    if *pos >= chars.len() {
                        return Err("trailing '\\' in char class".into());
                    }
                    let esc = chars[*pos];
                    *pos += 1;
                    if matches!(esc, 'd' | 'D' | 'w' | 'W' | 's' | 'S') {
                        shorthands.push(esc);
                        continue;
                    }
                    let start_ch = unescape_regex_char(esc);
                    if *pos + 1 < chars.len() && chars[*pos] == '-' && chars[*pos + 1] != ']' {
                        *pos += 1;
                        let end_raw = chars[*pos];
                        *pos += 1;
                        let end_ch = if end_raw == '\\' {
                            if *pos >= chars.len() {
                                return Err("trailing '\\' in char range".into());
                            }
                            let e2 = chars[*pos];
                            *pos += 1;
                            unescape_regex_char(e2)
                        } else {
                            end_raw
                        };
                        ranges.push((start_ch, end_ch));
                    } else {
                        ranges.push((start_ch, start_ch));
                    }
                    continue;
                }
                let start_ch = c;

                if *pos + 1 < chars.len() && chars[*pos] == '-' && chars[*pos + 1] != ']' {
                    *pos += 1;
                    let end_raw = chars[*pos];
                    *pos += 1;
                    let end_ch = if end_raw == '\\' {
                        if *pos >= chars.len() {
                            return Err("trailing '\\' in char range".into());
                        }
                        let esc = chars[*pos];
                        *pos += 1;
                        unescape_regex_char(esc)
                    } else {
                        end_raw
                    };
                    ranges.push((start_ch, end_ch));
                } else {
                    ranges.push((start_ch, start_ch));
                }
            }
            Err("unclosed '[' character class".into())
        }
        '\\' => {
            if *pos >= chars.len() {
                return Err("trailing '\\' escape".into());
            }
            let esc = chars[*pos];
            *pos += 1;
            match esc {
                'd' | 'D' | 'w' | 'W' | 's' | 'S' => Ok(RegexAst::Shorthand(esc)),
                other => Ok(RegexAst::Literal(unescape_regex_char(other))),
            }
        }
        lit => Ok(RegexAst::Literal(lit)),
    }
}

fn unescape_regex_char(c: char) -> char {
    match c {
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        other => other,
    }
}
