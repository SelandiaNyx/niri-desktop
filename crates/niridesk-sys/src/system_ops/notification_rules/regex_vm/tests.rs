//! Unit tests for the bounded-backtracking notification regex VM.
//!
//! - **What this file owns**: Direct verification of `MAX_REGEX_STEPS` ReDoS cutoff, zero-width
//!   repetition guards, `NOTEMPTY` matching semantics, scoped flags, and character class handling.
//! - **Explicitly does NOT touch**: Higher-level rule engine persistence or SwayNC import tests
//!   (those live in `notification_rules/tests.rs`).

use super::{CompiledPattern, MAX_REGEX_STEPS, RegexAst, RegexFlags, eval, parser};

#[test]
fn redos_step_limit_terminates_cleanly_without_hanging() {
    let pat = CompiledPattern::compile("(a+)+b", false).expect("valid pattern");
    let evil = format!("{}!", "a".repeat(500));
    assert!(!pat.is_match_notempty(&evil));

    // Confirm the evaluator stops advancing once the shared step budget is exhausted.
    let chars: Vec<char> = evil.chars().collect();
    let mut pos = 0;
    let ast = parser::parse_regex_alt(&chars, &mut pos, false, 0);
    assert!(ast.is_ok());

    let repeat_ast = RegexAst::Repeat {
        inner: Box::new(RegexAst::Repeat {
            inner: Box::new(RegexAst::Literal('a')),
            min: 1,
            max: None,
        }),
        min: 1,
        max: None,
    };
    let mut steps = MAX_REGEX_STEPS;
    let flags = RegexFlags {
        ci: false,
        multiline: false,
        dotall: false,
    };
    let out = eval::eval_regex_node(&repeat_ast, &chars, 0, flags, &mut steps);
    assert!(out.is_empty());
    assert_eq!(steps, MAX_REGEX_STEPS + 1);
}

#[test]
fn zero_width_repetition_and_notempty_semantics() {
    // Zero-width inner pattern `(a*)*` must not loop infinitely and NOTEMPTY must reject empty matches.
    let star_star = CompiledPattern::compile("(a*)*", false).expect("valid pattern");
    assert!(!star_star.is_match_notempty(""));
    assert!(!star_star.is_match_notempty("bbb"));
    assert!(star_star.is_match_notempty("ba"));

    // Scoped flags `(?:(?i:ab))` only apply inside the group, not to trailing literals.
    let scoped = CompiledPattern::compile("(?i:ab)c", false).expect("valid pattern");
    assert!(scoped.is_match_notempty("ABc"));
    assert!(!scoped.is_match_notempty("ABC"));
}

#[test]
fn char_classes_shorthands_and_escaped_ranges() {
    let pat = CompiledPattern::compile(r"^[\d\s][^a-z]\]$", false).expect("valid pattern");
    assert!(pat.is_match_notempty("7X]"));
    assert!(pat.is_match_notempty(" Z]"));
    assert!(!pat.is_match_notempty("7x]"));
    assert!(!pat.is_match_notempty("aX]"));

    let ci_range = CompiledPattern::compile("(?i)^[a-c]+$", false).expect("valid pattern");
    assert!(ci_range.is_match_notempty("aBc"));
    assert!(!ci_range.is_match_notempty("aBd"));

    // Escaped range endpoint and leading `]` literal inside a character class.
    let escaped = CompiledPattern::compile(r"[]\t-\r]+", false).expect("valid pattern");
    assert!(escaped.is_match_notempty("]\n"));
    assert!(!escaped.is_match_notempty("abc"));
}

#[test]
fn parser_rejects_malformed_and_unsupported_syntax() {
    assert!(CompiledPattern::compile(r"abc\", false).is_err());
    assert!(CompiledPattern::compile(r"[a-\]", false).is_err());
    assert!(CompiledPattern::compile(r"[a-z\", false).is_err());
    assert!(CompiledPattern::compile(r"(?:unclosed", false).is_err());
    assert!(CompiledPattern::compile(r"(?<=a)b", false).is_err());
    assert!(CompiledPattern::compile("a\0b", false).is_err());
}

#[test]
fn parser_bounds_flat_scoped_flags_length_and_ast_nodes() {
    // Repeated flat inline flags `(?i)(?i)...` must NOT bypass MAX_REGEX_DEPTH.
    let flat_flags = format!("{}a", "(?i)".repeat(80));
    assert!(CompiledPattern::compile(&flat_flags, false).is_err());

    // Oversized patterns and excessive flat alternations must be rejected cleanly.
    let too_long = "a".repeat(2048);
    assert!(CompiledPattern::compile(&too_long, false).is_err());

    // 512 alternations = 1023 chars (<= 1024 length cap) and 513 AST nodes (> 512 node cap).
    let many_alts = vec!["a"; 512].join("|");
    assert!(CompiledPattern::compile(&many_alts, false).is_err());

    // Oversized haystack is truncated safely without panicking or hanging.
    let pat = CompiledPattern::compile("needle", false).expect("valid pattern");
    let huge = format!("{}needle", "x".repeat(16_384));
    assert!(!pat.is_match_notempty(&huge));
}
