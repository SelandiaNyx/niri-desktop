//! Pure-Rust bounded-backtracking regex compiler & evaluator for notification rules.
//!
//! - **What this file owns**: Parsing, AST representation, scoped flags (`(?i)`, `(?m)`, `(?s)`),
//!   `NOTEMPTY` evaluation, and [`validate_notification_regex`].
//! - **Explicitly does NOT touch**: Rule persistence, SwayNC import, or DND schedules.
//! - **Safety boundaries**: Caps nesting depth (`MAX_REGEX_DEPTH = 64`) and evaluation steps
//!   (`MAX_REGEX_STEPS = 65_536`) to eliminate ReDoS and stack-overflow risk on untrusted rules.

const MAX_REGEX_STEPS: usize = 65_536;
const MAX_REGEX_DEPTH: usize = 64;

/// Pure-Rust bounded regex engine supporting SwayNC patterns (`(?i)`, `(?m)`, `(?s)`, `^`, `$`, `.`, `*`, `+`, `?`,
/// `[a-z0-9]`, `[^...]`, `(a|b)`, `(?:...)`, `\d`, `\w`, `\s`, escapes, and `NOTEMPTY` non-empty match).
#[derive(Debug, Clone, Copy)]
struct RegexFlags {
    ci: bool,
    multiline: bool,
    dotall: bool,
}

#[derive(Debug, Clone)]
pub(super) struct CompiledPattern {
    node: RegexAst,
    flags: RegexFlags,
}

#[derive(Debug, Clone)]
enum RegexAst {
    Empty,
    AnchorStart,
    AnchorEnd,
    AnyChar,
    Literal(char),
    Shorthand(char),
    CharClass {
        negated: bool,
        ranges: Vec<(char, char)>,
        shorthands: Vec<char>,
    },
    ScopedFlags {
        ci: Option<bool>,
        multiline: Option<bool>,
        dotall: Option<bool>,
        inner: Box<RegexAst>,
    },
    Repeat {
        inner: Box<RegexAst>,
        min: usize,
        max: Option<usize>,
    },
    Seq(Vec<RegexAst>),
    Alt(Vec<RegexAst>),
}

impl CompiledPattern {
    pub(super) fn compile(pattern: &str, multiline: bool) -> Result<Self, String> {
        let chars: Vec<char> = pattern.chars().collect();
        let mut pos = 0;
        let node = parse_regex_alt(&chars, &mut pos, false, 0)?;
        if pos != chars.len() {
            return Err("unexpected unmatched ')' in regex".into());
        }
        Ok(Self {
            node,
            flags: RegexFlags {
                ci: false,
                multiline,
                dotall: false,
            },
        })
    }

    /// SwayNC `NOTEMPTY` search: returns `true` iff there is a non-empty match (`end > start`) in `haystack`.
    pub(super) fn is_match_notempty(&self, haystack: &str) -> bool {
        if haystack.is_empty() {
            return false;
        }
        let chars: Vec<char> = haystack.chars().collect();
        let mut total_steps = 0_usize;
        for start in 0..=chars.len() {
            if total_steps > MAX_REGEX_STEPS {
                break;
            }
            let ends = eval_regex_node(&self.node, &chars, start, self.flags, &mut total_steps);
            if ends.into_iter().any(|end| end > start) {
                return true;
            }
        }
        false
    }
}

fn parse_regex_alt(
    chars: &[char],
    pos: &mut usize,
    in_group: bool,
    depth: usize,
) -> Result<RegexAst, String> {
    if depth > MAX_REGEX_DEPTH {
        return Err("regex nesting depth exceeded".into());
    }
    let mut branches = vec![parse_regex_seq(chars, pos, in_group, depth)?];
    while *pos < chars.len() && chars[*pos] == '|' {
        *pos += 1;
        branches.push(parse_regex_seq(chars, pos, in_group, depth)?);
    }
    if branches.len() == 1
        && let Some(single) = branches.pop()
    {
        Ok(single)
    } else {
        Ok(RegexAst::Alt(branches))
    }
}

fn parse_regex_seq(
    chars: &[char],
    pos: &mut usize,
    in_group: bool,
    depth: usize,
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
                *pos = scan + 1;
                let rest = parse_regex_alt(chars, pos, in_group, depth)?;
                items.push(RegexAst::ScopedFlags {
                    ci: set_ci,
                    multiline: set_ml,
                    dotall: set_dotall,
                    inner: Box::new(rest),
                });
                break;
            }
        }
        let atom = parse_regex_atom(chars, pos, depth)?;
        let quantified = if *pos < chars.len() {
            match chars[*pos] {
                '*' => {
                    *pos += 1;
                    RegexAst::Repeat {
                        inner: Box::new(atom),
                        min: 0,
                        max: None,
                    }
                }
                '+' => {
                    *pos += 1;
                    RegexAst::Repeat {
                        inner: Box::new(atom),
                        min: 1,
                        max: None,
                    }
                }
                '?' => {
                    *pos += 1;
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
        _ => Ok(RegexAst::Seq(items)),
    }
}

fn parse_regex_atom(
    chars: &[char],
    pos: &mut usize,
    depth: usize,
) -> Result<RegexAst, String> {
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
                    let inner = parse_regex_alt(chars, pos, true, depth + 1)?;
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
            let inner = parse_regex_alt(chars, pos, true, depth + 1)?;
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

fn chars_match(a: char, b: char, case_insensitive: bool) -> bool {
    if case_insensitive {
        a.to_lowercase().eq(b.to_lowercase())
    } else {
        a == b
    }
}

fn eval_regex_node(
    node: &RegexAst,
    chars: &[char],
    idx: usize,
    flags: RegexFlags,
    steps: &mut usize,
) -> Vec<usize> {
    *steps += 1;
    if *steps > MAX_REGEX_STEPS {
        return Vec::new();
    }

    match node {
        RegexAst::Empty => vec![idx],
        RegexAst::AnchorStart => {
            if idx == 0 || (flags.multiline && idx > 0 && chars[idx - 1] == '\n') {
                vec![idx]
            } else {
                Vec::new()
            }
        }
        RegexAst::AnchorEnd => {
            if idx == chars.len() || (flags.multiline && idx < chars.len() && chars[idx] == '\n') {
                vec![idx]
            } else {
                Vec::new()
            }
        }
        RegexAst::AnyChar => {
            if idx < chars.len() && (flags.dotall || chars[idx] != '\n') {
                vec![idx + 1]
            } else {
                Vec::new()
            }
        }
        RegexAst::Literal(expected) => {
            if idx < chars.len() && chars_match(chars[idx], *expected, flags.ci) {
                vec![idx + 1]
            } else {
                Vec::new()
            }
        }
        RegexAst::Shorthand(kind) => {
            if idx >= chars.len() {
                return Vec::new();
            }
            let c = chars[idx];
            let ok = match *kind {
                'd' => c.is_ascii_digit(),
                'D' => !c.is_ascii_digit(),
                'w' => c.is_alphanumeric() || c == '_',
                'W' => !(c.is_alphanumeric() || c == '_'),
                's' => c.is_whitespace(),
                'S' => !c.is_whitespace(),
                _ => false,
            };
            if ok { vec![idx + 1] } else { Vec::new() }
        }
        RegexAst::CharClass {
            negated,
            ranges,
            shorthands,
        } => {
            if idx >= chars.len() {
                return Vec::new();
            }
            let c = chars[idx];
            let mut in_range = shorthands.iter().any(|&sh| match sh {
                'd' => c.is_ascii_digit(),
                'D' => !c.is_ascii_digit(),
                'w' => c.is_alphanumeric() || c == '_',
                'W' => !(c.is_alphanumeric() || c == '_'),
                's' => c.is_whitespace(),
                'S' => !c.is_whitespace(),
                _ => false,
            });
            for &(lo, hi) in ranges {
                if flags.ci {
                    let c_lo = c.to_ascii_lowercase();
                    if c_lo >= lo.to_ascii_lowercase() && c_lo <= hi.to_ascii_lowercase() {
                        in_range = true;
                        break;
                    }
                } else if c >= lo && c <= hi {
                    in_range = true;
                    break;
                }
            }
            if in_range ^ *negated {
                vec![idx + 1]
            } else {
                Vec::new()
            }
        }
        RegexAst::ScopedFlags {
            ci,
            multiline,
            dotall,
            inner,
        } => {
            let scoped = RegexFlags {
                ci: ci.unwrap_or(flags.ci),
                multiline: multiline.unwrap_or(flags.multiline),
                dotall: dotall.unwrap_or(flags.dotall),
            };
            eval_regex_node(inner, chars, idx, scoped, steps)
        }
        RegexAst::Seq(items) => {
            let mut positions = vec![idx];
            for item in items {
                let mut next = Vec::new();
                for p in positions {
                    for np in eval_regex_node(item, chars, p, flags, steps) {
                        if !next.contains(&np) {
                            next.push(np);
                        }
                    }
                }
                if next.is_empty() {
                    return Vec::new();
                }
                positions = next;
            }
            positions
        }
        RegexAst::Alt(branches) => {
            let mut out = Vec::new();
            for br in branches {
                for np in eval_regex_node(br, chars, idx, flags, steps) {
                    if !out.contains(&np) {
                        out.push(np);
                    }
                }
            }
            out
        }
        RegexAst::Repeat { inner, min, max } => {
            let max_iters = max.unwrap_or(chars.len().saturating_sub(idx) + 1);
            let mut valid_results = Vec::new();
            let mut frontier = vec![idx];
            let mut count = 0_usize;

            if *min == 0 {
                valid_results.push(idx);
            }

            while count < max_iters && !frontier.is_empty() {
                count += 1;
                let mut next_frontier = Vec::new();
                for p in frontier {
                    for np in eval_regex_node(inner, chars, p, flags, steps) {
                        // Prevent zero-width infinite repetition loops
                        if np > p && !next_frontier.contains(&np) {
                            next_frontier.push(np);
                        }
                    }
                }
                if count >= *min {
                    for &np in &next_frontier {
                        if !valid_results.contains(&np) {
                            valid_results.push(np);
                        }
                    }
                }
                frontier = next_frontier;
            }
            // Prefer greedy longest matches first
            valid_results.sort_unstable_by(|a, b| b.cmp(a));
            valid_results
        }
    }
}

/// Validate a notification rule pattern using the exact custom AST regex compiler used at
/// runtime by [`super::NotificationRuleEngine`].
///
/// Empty patterns are accepted as "unset". Returns a concise syntax/feature error for constructs
/// not supported by the bounded-backtracking engine (e.g., PCRE2 lookarounds, `{m,n}` braces
/// unless literal, unmatched delimiters, or nesting past `MAX_REGEX_DEPTH`), so callers like Studio
/// never accept patterns via PCRE2 that the daemon would silently mark invalid.
pub fn validate_notification_regex(pattern: &str) -> Result<(), String> {
    if pattern.is_empty() {
        return Ok(());
    }
    CompiledPattern::compile(pattern, true).map(|_| ())
}
