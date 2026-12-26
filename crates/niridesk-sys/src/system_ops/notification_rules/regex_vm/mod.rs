//! Pure-Rust bounded-backtracking regex compiler & evaluator for notification rules.
//!
//! - **Submodule layout**:
//!   - `mod.rs` — Limits, AST/flags types, [`CompiledPattern`], and [`validate_notification_regex`].
//!   - `parser.rs` — Recursive-descent parser for patterns, scoped flags, groups, and char classes.
//!   - `eval.rs` — Step-bounded NFA-style frontier evaluator with greedy repetition ordering.
//!   - `tests.rs` — Unit tests covering ReDoS step limits, zero-width guards, and matching semantics.
//! - **Explicitly does NOT touch**: Rule persistence, SwayNC import, or DND schedules.
//! - **Safety boundaries**: Caps nesting depth (`MAX_REGEX_DEPTH = 64`) and evaluation steps
//!   (`MAX_REGEX_STEPS = 65_536`) to eliminate ReDoS and stack-overflow risk on untrusted rules.

mod eval;
mod parser;

#[cfg(test)]
mod tests;

/// Maximum recursive-descent AST evaluation steps allowed across a single `is_match_notempty` call.
#[cfg(test)]
const MAX_REGEX_STEPS: usize = 65_536;
/// Maximum parenthesized group / scoped-flag nesting depth accepted during pattern compilation.
const MAX_REGEX_DEPTH: usize = 64;
/// Maximum regex pattern length in Unicode scalar values.
const MAX_REGEX_PATTERN_CHARS: usize = 1024;
/// Maximum AST nodes produced by compiling a single regex pattern.
const MAX_REGEX_AST_NODES: usize = 512;
/// Maximum notification field length inspected per regex match (aligned with DB body limit).
const MAX_HAYSTACK_CHARS: usize = 8_192;

/// Active matching flags, overridable lexically via `(?i)`, `(?m)`, `(?s)` scoped groups.
#[derive(Debug, Clone, Copy)]
struct RegexFlags {
    ci: bool,
    multiline: bool,
    dotall: bool,
}

/// Compiled pure-Rust regex pattern for SwayNC-compatible notification matching.
#[derive(Debug, Clone)]
pub(in crate::system_ops::notification_rules) struct CompiledPattern {
    node: RegexAst,
    flags: RegexFlags,
}

/// AST node produced by [`parser::parse_regex_alt`] and evaluated by [`eval::eval_regex_node`].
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
    /// Compiles `pattern` with the given initial `multiline` flag.
    pub(in crate::system_ops::notification_rules) fn compile(
        pattern: &str,
        multiline: bool,
    ) -> Result<Self, String> {
        if pattern.contains('\0') {
            return Err("regex pattern must not contain NUL bytes".into());
        }
        let chars: Vec<char> = pattern.chars().take(MAX_REGEX_PATTERN_CHARS + 1).collect();
        if chars.len() > MAX_REGEX_PATTERN_CHARS {
            return Err("regex pattern exceeds maximum length".into());
        }
        let mut pos = 0;
        let mut node_count = 0_usize;
        let node = parser::parse_regex_alt_counted(&chars, &mut pos, false, 0, &mut node_count)?;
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

    /// SwayNC `NOTEMPTY` search bounded by a shared `total_steps` budget and `step_limit`.
    pub(in crate::system_ops::notification_rules) fn is_match_notempty_budgeted(
        &self,
        haystack: &str,
        total_steps: &mut usize,
        step_limit: usize,
    ) -> bool {
        if haystack.is_empty() {
            return false;
        }
        let chars: Vec<char> = haystack.chars().take(MAX_HAYSTACK_CHARS).collect();
        for start in 0..=chars.len() {
            if *total_steps > step_limit {
                break;
            }
            let ends = eval::eval_regex_node_bounded(
                &self.node,
                &chars,
                start,
                self.flags,
                total_steps,
                step_limit,
            );
            if ends.into_iter().any(|end| end > start) {
                return true;
            }
        }
        false
    }

    /// SwayNC `NOTEMPTY` search: returns `true` iff there is a non-empty match (`end > start`) in `haystack`.
    #[cfg(test)]
    pub(in crate::system_ops::notification_rules) fn is_match_notempty(&self, haystack: &str) -> bool {
        let mut total_steps = 0_usize;
        self.is_match_notempty_budgeted(haystack, &mut total_steps, MAX_REGEX_STEPS)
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
