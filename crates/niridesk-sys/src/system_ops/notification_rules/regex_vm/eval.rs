//! Bounded-step AST evaluator for the notification-rule regex VM.
//!
//! - **What this file owns**: Evaluating [`RegexAst`] nodes against a `&[char]` slice starting at
//!   a given char index while respecting [`RegexFlags`] and a shared step counter.
//! - **Explicitly does NOT touch**: Pattern parsing (`parser.rs`), public validation entrypoints,
//!   or rule engine orchestration.
//! - **Safety boundaries**:
//!   - Every recursive invocation increments `steps` and immediately returns empty once
//!     `*steps > MAX_REGEX_STEPS`, bounding worst-case ReDoS work.
//!   - Repetition frontiers only advance strictly (`np > p`) to prevent zero-width infinite loops,
//!     and deduplicate frontier positions per iteration to bound memory growth.

use std::cmp::Ordering;

#[cfg(test)]
use super::MAX_REGEX_STEPS;
use super::{RegexAst, RegexFlags};

fn chars_match(a: char, b: char, case_insensitive: bool) -> bool {
    if case_insensitive {
        a.to_lowercase().eq(b.to_lowercase())
    } else {
        a == b
    }
}

/// Returns the sole lowercased scalar when `ch.to_lowercase()` does not expand to multiple chars.
/// Zero-allocation and bounded (Unicode `to_lowercase()` yields at most 3 scalars).
fn fold_single_lower(ch: char) -> Option<char> {
    let mut iter = ch.to_lowercase();
    let first = iter.next()?;
    iter.next().is_none().then_some(first)
}

fn char_in_range(c: char, lo: char, hi: char, case_insensitive: bool) -> bool {
    if !case_insensitive {
        return c >= lo && c <= hi;
    }
    if lo == hi {
        return chars_match(c, lo, true);
    }
    if let (Some(c_lo), Some(lo_lc), Some(hi_lc)) = (
        fold_single_lower(c),
        fold_single_lower(lo),
        fold_single_lower(hi),
    ) {
        return c_lo >= lo_lc && c_lo <= hi_lc;
    }
    // Multi-char lowercase expansion (e.g. U+0130 `'İ'` -> `"i\u{307}"`): fall back to raw scalar
    // bounds only when the folded endpoints themselves are ordered, avoiding bogus matches like
    // `'İ'` inside `(?i)[a-z]`.
    c >= lo && c <= hi && lo.to_lowercase().cmp(hi.to_lowercase()) != Ordering::Greater
}

/// Evaluates `node` at char offset `idx` using the default per-pattern [`MAX_REGEX_STEPS`] budget.
#[cfg(test)]
pub(super) fn eval_regex_node(
    node: &RegexAst,
    chars: &[char],
    idx: usize,
    flags: RegexFlags,
    steps: &mut usize,
) -> Vec<usize> {
    eval_regex_node_bounded(node, chars, idx, flags, steps, MAX_REGEX_STEPS)
}

/// Evaluates `node` at char offset `idx`, returning reachable end offsets (greedy-first for repeats)
/// while strictly stopping once `*steps > step_limit`.
pub(super) fn eval_regex_node_bounded(
    node: &RegexAst,
    chars: &[char],
    idx: usize,
    flags: RegexFlags,
    steps: &mut usize,
    step_limit: usize,
) -> Vec<usize> {
    *steps = steps.saturating_add(1);
    if *steps > step_limit {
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
                if char_in_range(c, lo, hi, flags.ci) {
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
            eval_regex_node_bounded(inner, chars, idx, scoped, steps, step_limit)
        }
        RegexAst::Seq(items) => {
            let mut positions = vec![idx];
            for item in items {
                let mut next = Vec::new();
                for p in positions {
                    if *steps > step_limit {
                        return Vec::new();
                    }
                    for np in eval_regex_node_bounded(item, chars, p, flags, steps, step_limit) {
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
                if *steps > step_limit {
                    return Vec::new();
                }
                for np in eval_regex_node_bounded(br, chars, idx, flags, steps, step_limit) {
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
                if *steps > step_limit {
                    break;
                }
                count += 1;
                let mut next_frontier = Vec::new();
                for p in frontier {
                    if *steps > step_limit {
                        break;
                    }
                    for np in eval_regex_node_bounded(inner, chars, p, flags, steps, step_limit) {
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
