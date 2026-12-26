//! Unit tests for the bounded-backtracking notification regex VM.
//!
//! - **What this file owns**: Pure headless Rust tests covering compile-time limit invariants,
//!   `MAX_REGEX_STEPS` ReDoS cutoff, zero-width repetition guards, `NOTEMPTY` semantics, greedy
//!   frontier ordering, anchors/multiline/dotall, scoped and flat inline flags, character classes,
//!   escapes, Unicode/Bidi/control handling, exact boundary caps, and malformed syntax rejection.
//! - **Explicitly does NOT touch**: Rule engine persistence, SwayNC import, or DND schedules
//!   (those live in `notification_rules/tests.rs`).

use super::{
    CompiledPattern, MAX_HAYSTACK_CHARS, MAX_REGEX_AST_NODES, MAX_REGEX_DEPTH,
    MAX_REGEX_PATTERN_CHARS, MAX_REGEX_STEPS, RegexAst, RegexFlags, eval, parser,
    validate_notification_regex,
};

type MatchCase<'a> = (&'a str, &'a str, bool, bool);
type CompileErrCase<'a> = (&'a str, bool);
type EvalFlags = RegexFlags;

const BASE_FLAGS: EvalFlags = EvalFlags {
    ci: false,
    multiline: false,
    dotall: false,
};

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

// Compile-time invariants locking the VM's safety limits into coherent relationships.
const _: () = {
    assert!(MAX_REGEX_STEPS > 0 && MAX_REGEX_STEPS <= 1_000_000);
    assert!(MAX_REGEX_DEPTH > 0 && MAX_REGEX_DEPTH <= 128);
    assert!(MAX_REGEX_PATTERN_CHARS > 0 && MAX_REGEX_AST_NODES > 0);
    assert!(MAX_REGEX_PATTERN_CHARS >= MAX_REGEX_AST_NODES);
    assert!(MAX_HAYSTACK_CHARS >= MAX_REGEX_PATTERN_CHARS);
    assert!(MAX_REGEX_STEPS >= MAX_HAYSTACK_CHARS);
};

#[test]
fn redos_step_limit_terminates_cleanly_without_hanging() {
    let evil = format!("{}!", "a".repeat(500));
    for pat_src in ["(a+)+b", "(a|a)+b", "(a|aa)+b", "((a+)+)+b"] {
        let pat = CompiledPattern::compile(pat_src, false).expect("valid ReDoS test pattern");
        assert!(!pat.is_match_notempty(&evil), "unexpected match for {pat_src}");
    }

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
    let out = eval::eval_regex_node(&repeat_ast, &chars, 0, BASE_FLAGS, &mut steps);
    assert!(out.is_empty());
    assert_eq!(steps, MAX_REGEX_STEPS + 1);
}

#[test]
fn budgeted_search_respects_shared_and_zero_step_limits() {
    let pat = CompiledPattern::compile("abc", false).expect("valid pattern");

    // Pre-exhausted budget must immediately abort without advancing past step_limit + 1.
    let mut pre_exhausted = 10_usize;
    assert!(!pat.is_match_notempty_budgeted("abc", &mut pre_exhausted, 9));
    assert_eq!(pre_exhausted, 10);

    // Zero step budget cannot evaluate even the first AST node.
    let mut zero_steps = 0_usize;
    assert!(!pat.is_match_notempty_budgeted("abc", &mut zero_steps, 0));
    assert!(zero_steps >= 1);

    // Shared budget across calls accumulates deterministically.
    let mut shared = 0_usize;
    assert!(pat.is_match_notempty_budgeted("zzabc", &mut shared, 512));
    assert!(shared > 0 && shared <= 512);
    let after_first = shared;
    assert!(!pat.is_match_notempty_budgeted("nope", &mut shared, 512));
    assert!(shared > after_first);
}

#[test]
fn eval_stops_cleanly_in_seq_alt_and_repeat_on_budget_exhaustion() {
    let chars: Vec<char> = "aaaa".chars().collect();
    let seq = RegexAst::Seq(vec![RegexAst::Literal('a'), RegexAst::Literal('a')]);
    let alt = RegexAst::Alt(vec![RegexAst::Literal('a'), RegexAst::Literal('b')]);
    let rep = RegexAst::Repeat {
        inner: Box::new(RegexAst::Literal('a')),
        min: 0,
        max: None,
    };

    for node in [&seq, &alt, &rep] {
        let mut steps = 0_usize;
        let out = eval::eval_regex_node_bounded(node, &chars, 0, BASE_FLAGS, &mut steps, 0);
        assert!(out.is_empty());
        assert_eq!(steps, 1);
    }

    // Seq/Alt discard partial results once step_limit is crossed mid-evaluation.
    let alt3 = RegexAst::Alt(vec![
        RegexAst::Literal('a'),
        RegexAst::Literal('b'),
        RegexAst::Literal('c'),
    ]);
    let mut seq_steps = 0_usize;
    assert!(
        eval::eval_regex_node_bounded(&seq, &chars, 0, BASE_FLAGS, &mut seq_steps, 2).is_empty()
    );
    let mut alt_steps = 0_usize;
    assert!(
        eval::eval_regex_node_bounded(&alt3, &chars, 0, BASE_FLAGS, &mut alt_steps, 2).is_empty()
    );

    // Direct Repeat bounds with max = Some(0).
    let zero_opt = RegexAst::Repeat {
        inner: Box::new(RegexAst::Literal('a')),
        min: 0,
        max: Some(0),
    };
    let mut s1 = 0_usize;
    assert_eq!(
        eval::eval_regex_node(&zero_opt, &chars, 1, BASE_FLAGS, &mut s1),
        vec![1]
    );
    let impossible = RegexAst::Repeat {
        inner: Box::new(RegexAst::Literal('a')),
        min: 1,
        max: Some(0),
    };
    let mut s2 = 0_usize;
    assert!(eval::eval_regex_node(&impossible, &chars, 1, BASE_FLAGS, &mut s2).is_empty());
}

#[test]
fn zero_width_repetition_greedy_order_and_notempty_semantics() {
    // Zero-width inner patterns must not loop infinitely; NOTEMPTY rejects empty matches.
    for pat_src in ["(a*)*", "(a?)*", "(?:^|$)*", "()*"] {
        let pat = CompiledPattern::compile(pat_src, false).expect("valid pattern");
        assert!(!pat.is_match_notempty(""), "{pat_src} must reject empty haystack");
        assert!(!pat.is_match_notempty("bbb"), "{pat_src} must reject zero-width match");
    }
    let star_star = CompiledPattern::compile("(a*)*", false).expect("valid pattern");
    assert!(star_star.is_match_notempty("ba"));

    // Empty pattern is rejected under NOTEMPTY even if compiled directly.
    let empty = CompiledPattern::compile("", false).expect("empty compiles");
    assert!(!empty.is_match_notempty(""));
    assert!(!empty.is_match_notempty("nonempty"));

    // Greedy longest-first ordering from Repeat evaluation.
    let chars: Vec<char> = "aaa".chars().collect();
    let plus = RegexAst::Repeat {
        inner: Box::new(RegexAst::Literal('a')),
        min: 1,
        max: None,
    };
    let mut steps = 0_usize;
    assert_eq!(
        eval::eval_regex_node(&plus, &chars, 0, BASE_FLAGS, &mut steps),
        vec![3, 2, 1]
    );
    let opt = RegexAst::Repeat {
        inner: Box::new(RegexAst::Literal('a')),
        min: 0,
        max: Some(1),
    };
    assert_eq!(
        eval::eval_regex_node(&opt, &chars, 0, BASE_FLAGS, &mut steps),
        vec![1, 0]
    );
}

#[test]
fn anchors_multiline_dotall_and_scoped_flags() {
    let cases: &[MatchCase<'_>] = &[
        // Single-line vs multiline anchors.
        ("^beta$", "alpha\nbeta\ngamma", false, false),
        ("^beta$", "alpha\nbeta\ngamma", true, true),
        ("^alpha", "alpha\nbeta", false, true),
        ("gamma$", "alpha\ngamma", false, true),
        ("^$", "\n\n", true, false), // NOTEMPTY rejects empty line match
        // Dotall vs default `.` behavior.
        ("a.b", "a\nb", false, false),
        ("a.b", "a\nb", true, false),
        ("a.b", "a\rb", false, true),
        ("a.b", "a🦀b", false, true),
        ("(?s)a.b", "a\nb", false, true),
        ("(?s:a.b)c.d", "a\nbc\nd", false, false),
        ("(?s:a.b)c.d", "a\nbcxd", false, true),
        // Scoped vs flat inline flags.
        ("(?i:ab)c", "ABc", false, true),
        ("(?i:ab)c", "ABC", false, false),
        ("(?m:^b$)x", "a\nb\nc", false, false),
        ("(?m:^b$)", "a\nb\nc", false, true),
        ("(?m:^b$)\n", "a\nb\n", false, true),
        ("(?m:^b$).", "a\nb\n", false, false), // `.` still excludes `\n` without dotall
        ("(?ims)a.b$", "A\nB\nc", false, true),
        ("(?iii)ok", "OK", false, true),
        // Flat inline flags inside `parse_regex_seq` delegate to `parse_regex_alt_counted`,
        // so `(?i)ab|cd` applies case-insensitivity across `|` (matching PCRE2/Rust regex).
        ("(?i)ab|cd", "CD", false, true),
        ("((?i)ab)|cd", "AB", false, true),
        ("((?i)ab)|cd", "CD", false, false),
        // Non-capturing groups and alternation precedence.
        ("(?:foo|bar)+baz", "foobarbaz", false, true),
        ("(?:foo|bar)+baz", "foobaz", false, true),
        ("(?:foo|bar)+baz", "quxbaz", false, false),
    ];

    for &(pattern, haystack, multiline, expected) in cases {
        let pat = CompiledPattern::compile(pattern, multiline)
            .unwrap_or_else(|e| panic!("failed to compile {pattern:?}: {e}"));
        assert_eq!(
            pat.is_match_notempty(haystack),
            expected,
            "pattern={pattern:?} haystack={haystack:?} multiline={multiline}"
        );
    }
}

#[test]
fn char_classes_shorthands_escapes_and_boundary_syntax() {
    let pat = CompiledPattern::compile(r"^[\d\s][^a-z]\]$", false).expect("valid pattern");
    assert!(pat.is_match_notempty("7X]"));
    assert!(pat.is_match_notempty(" Z]"));
    assert!(!pat.is_match_notempty("7x]"));
    assert!(!pat.is_match_notempty("aX]"));

    let ci_range = CompiledPattern::compile("(?i)^[a-c]+$", false).expect("valid pattern");
    assert!(ci_range.is_match_notempty("aBc"));
    assert!(!ci_range.is_match_notempty("aBd"));

    // Leading `]`, negated leading `]`, leading/trailing `-`, escaped range, and `[--0]`.
    let escaped = CompiledPattern::compile(r"[]\t-\r]+", false).expect("valid pattern");
    assert!(escaped.is_match_notempty("]\n"));
    assert!(!escaped.is_match_notempty("abc"));

    let cases: &[MatchCase<'_>] = &[
        (r"^[^]a]+$", "bc", false, true),
        (r"^[^]a]+$", "]", false, false),
        (r"^[-a]+$", "-a-", false, true),
        (r"^[a-]+$", "a-a", false, true),
        (r"^[--0]+$", "-./0", false, true),
        (r"^[--0]+$", "1", false, false),
        (r"^[z-a]$", "m", false, false),
        (r"^[\d-z]$", "5", false, true),
        (r"^[\d-z]$", "-", false, true),
        (r"^[\d-z]$", "z", false, true),
        (r"^[\d-z]$", "m", false, false),
        // Shorthands: `\d` is ASCII-only; `\w` and `\s` follow Unicode `char` predicates.
        (r"^\d+$", "0123456789", false, true),
        (r"^\d$", "７", false, false),
        (r"^\D$", "７", false, true),
        (r"^\w+$", "你好_αβ_9", false, true),
        (r"^\W+$", "-! ", false, true),
        (r"^\s+$", " \t\r\n\u{00A0}\u{3000}", false, true),
        (r"^\S+$", "a🦀中", false, true),
        // Escaped metacharacters and whitespace escapes.
        (r"^\n\r\t\\\[\]\(\)\|\.\+\*\?\^\$$", "\n\r\t\\[]()|.+*?^$", false, true),
        // Escaped backslash inside character class.
        (r"^[\\]$", "\\", false, true),
    ];

    for &(pattern, haystack, multiline, expected) in cases {
        let pat = CompiledPattern::compile(pattern, multiline)
            .unwrap_or_else(|e| panic!("failed to compile {pattern:?}: {e}"));
        assert_eq!(
            pat.is_match_notempty(haystack),
            expected,
            "pattern={pattern:?} haystack={haystack:?}"
        );
    }

    // Shorthand classes cannot be used as range endpoints (neither after literal nor escaped start).
    for bad_range in [
        r"[a-\d]",
        r"[a-\w]",
        r"[a-\s]",
        r"[a-\D]",
        r"[a-\W]",
        r"[a-\S]",
        r"[\t-\d]",
        r"[\n-\s]",
        r"[\x-\w]",
        r"[\t-\D]",
        r"[\t-\W]",
        r"[\t-\S]",
    ] {
        assert!(
            CompiledPattern::compile(bad_range, false).is_err(),
            "expected error for shorthand range endpoint {bad_range:?}"
        );
        assert!(
            validate_notification_regex(bad_range).is_err(),
            "expected validator error for {bad_range:?}"
        );
    }
}

#[test]
fn unicode_bidi_controls_and_case_folding_behavior() {
    // All 17 canonical Bidi/invisible format chars match literally and via `.` without panic.
    for ch in ALL_17_BIDI_CHARS {
        let pat_str = format!("a{ch}b");
        let hay = format!("x{ch}y a{ch}b");
        let pat = CompiledPattern::compile(&pat_str, false).expect("bidi literal compiles");
        assert!(pat.is_match_notempty(&hay), "missed bidi {ch:?}");
        assert!(!pat.is_match_notempty("ab"), "bidi {ch:?} unexpectedly skipped");
    }

    // Control characters (other than NUL in pattern) and Unicode whitespace match reliably.
    let ctrl = CompiledPattern::compile("\x07\x1b\u{0085}\u{3000}", false).expect("valid");
    assert!(ctrl.is_match_notempty("pre\x07\x1b\u{0085}\u{3000}post"));
    assert!(!ctrl.is_match_notempty("pre post"));

    // Unicode case folding on literals via `char::to_lowercase`.
    let cases: &[MatchCase<'_>] = &[
        ("(?i)é", "É", false, true),
        ("(?i)σ", "Σ", false, true),
        ("(?i)σ", "ς", false, false), // Rust `char::to_lowercase` keeps final sigma distinct
        ("(?i)ß", "ẞ", false, true),
        ("(?i)İ", "i", false, false),
        // CharClass uses Unicode-aware `char::to_lowercase()`, aligned with Literal.
        ("(?i)[é]", "É", false, true),
        ("(?i)[é]", "é", false, true),
        ("(?i)[^é]", "É", false, false),
        ("(?i)[^é]", "x", false, true),
        ("(?i)[σ]", "Σ", false, true),
        ("(?i)[σ]", "ς", false, false),
        ("(?i)[ß]", "ẞ", false, true),
        ("(?i)[İ]", "i", false, false),
        ("(?i)[İ]", "İ", false, true),
        ("(?i)[é-ë]", "Ê", false, true),
        ("(?i)[a-z]", "İ", false, false),
        ("(?i)[İ-Ĳ]", "İ", false, true),
        ("(?i)[Z-a]", "a", false, false),
        // Multibyte surrogate-free UTF-8 boundaries.
        ("🦀+", "ab🦀🦀cd", false, true),
        ("^通知.*完成$", "通知：构建已完成", false, true),
    ];
    for &(pattern, haystack, multiline, expected) in cases {
        let pat = CompiledPattern::compile(pattern, multiline).expect("valid unicode pattern");
        assert_eq!(
            pat.is_match_notempty(haystack),
            expected,
            "pattern={pattern:?} haystack={haystack:?}"
        );
    }
}

#[test]
fn parser_rejects_malformed_and_unsupported_syntax() {
    let invalid: &[CompileErrCase<'_>] = &[
        (r"abc\", false),
        (r"[a-\]", false),
        (r"[a-z\", false),
        (r"[a\", false),
        (r"[abc", false),
        (r"[^abc", false),
        (r"[]", false),
        (r"[^]", false),
        (r"(?:unclosed", false),
        (r"(unclosed", false),
        (r"abc)", false),
        (r"(a))", false),
        (r"*abc", false),
        (r"+abc", false),
        (r"?abc", false),
        (r"(*a)", false),
        (r"a|*", false),
        (r"|+a", false),
        (r"(?i)*", false),
        (r"(?)", false),
        (r"(?)a", false),
        (r"((?))", false),
        (r"(?i)(?)", false),
        (r"(?)*", false),
        (r"(?<=a)b", false),
        (r"(?<!a)b", false),
        (r"(?=a)", false),
        (r"(?!a)", false),
        (r"(?P<name>a)", false),
        (r"(?-i)a", false),
        (r"(?i-s:a)", false),
        ("a\0b", false),
        ("\0", false),
        ("a\0", false),
        ("[\0]", false),
    ];
    for &(pattern, multiline) in invalid {
        assert!(
            CompiledPattern::compile(pattern, multiline).is_err(),
            "expected error for malformed pattern {pattern:?}"
        );
        assert!(
            validate_notification_regex(pattern).is_err(),
            "expected validator error for {pattern:?}"
        );
    }

    // `validate_notification_regex` accepts empty string as "unset" and compiles valid patterns.
    assert!(validate_notification_regex("").is_ok());
    assert!(validate_notification_regex(r"(?i)^alert:\s+\d+$").is_ok());

    // Legitimate empty non-capturing and scoped-flag groups still compile as empty AST.
    for empty_group in ["(?:)", "(?i:)"] {
        let pat = CompiledPattern::compile(empty_group, false).expect("valid empty group");
        assert!(!pat.is_match_notempty(""));
        assert!(!pat.is_match_notempty("abc"));
    }
}

#[test]
fn exact_depth_length_ast_node_and_haystack_truncation_boundaries() {
    // Nesting depth boundary: MAX_REGEX_DEPTH (64) succeeds, 65 fails.
    let ok_nested = format!("{}a{}", "(".repeat(MAX_REGEX_DEPTH), ")".repeat(MAX_REGEX_DEPTH));
    let bad_nested = format!(
        "{}a{}",
        "(".repeat(MAX_REGEX_DEPTH + 1),
        ")".repeat(MAX_REGEX_DEPTH + 1)
    );
    assert!(CompiledPattern::compile(&ok_nested, false).is_ok());
    assert!(CompiledPattern::compile(&bad_nested, false).is_err());

    // Repeated flat inline flags `(?i)` share MAX_REGEX_DEPTH and cannot bypass it.
    let ok_flat_flags = format!("{}a", "(?i)".repeat(MAX_REGEX_DEPTH));
    let bad_flat_flags = format!("{}a", "(?i)".repeat(MAX_REGEX_DEPTH + 1));
    assert!(CompiledPattern::compile(&ok_flat_flags, false).is_ok());
    assert!(CompiledPattern::compile(&bad_flat_flags, false).is_err());

    // Pattern length boundary counted in Unicode scalars using a single CharClass AST node.
    let ok_ascii_len = format!("[{}]", "a".repeat(MAX_REGEX_PATTERN_CHARS - 2));
    let bad_ascii_len = format!("[{}]", "a".repeat(MAX_REGEX_PATTERN_CHARS - 1));
    assert_eq!(ok_ascii_len.chars().count(), MAX_REGEX_PATTERN_CHARS);
    assert!(CompiledPattern::compile(&ok_ascii_len, false).is_ok());
    assert!(CompiledPattern::compile(&bad_ascii_len, false).is_err());

    let ok_cjk_len = format!("[{}]", "中".repeat(MAX_REGEX_PATTERN_CHARS - 2));
    let bad_cjk_len = format!("[{}]", "中".repeat(MAX_REGEX_PATTERN_CHARS - 1));
    assert_eq!(ok_cjk_len.chars().count(), MAX_REGEX_PATTERN_CHARS);
    assert!(CompiledPattern::compile(&ok_cjk_len, false).is_ok());
    assert!(CompiledPattern::compile(&bad_cjk_len, false).is_err());

    // AST node boundary: `Seq` adds 1 node, so 511 literals = 512 nodes (OK), 512 = 513 (Err).
    let ok_seq = "a".repeat(MAX_REGEX_AST_NODES - 1);
    let bad_seq = "a".repeat(MAX_REGEX_AST_NODES);
    assert!(CompiledPattern::compile(&ok_seq, false).is_ok());
    assert!(CompiledPattern::compile(&bad_seq, false).is_err());

    // 512 alternations = 1023 chars (<= 1024 length cap) and 513 AST nodes (> 512 node cap).
    let many_alts = vec!["a"; MAX_REGEX_AST_NODES].join("|");
    assert!(many_alts.chars().count() < MAX_REGEX_PATTERN_CHARS);
    assert!(CompiledPattern::compile(&many_alts, false).is_err());

    // Haystack truncation boundary counted in Unicode scalar values (MAX_HAYSTACK_CHARS = 8192).
    let needle = "needle";
    let pat = CompiledPattern::compile(needle, false).expect("valid pattern");
    let at_cap_ascii = format!("{}{needle}", "x".repeat(MAX_HAYSTACK_CHARS - needle.len()));
    let past_cap_ascii = format!("{}{needle}", "x".repeat(MAX_HAYSTACK_CHARS - needle.len() + 1));
    assert!(pat.is_match_notempty(&at_cap_ascii));
    assert!(!pat.is_match_notempty(&past_cap_ascii));

    let at_cap_cjk = format!("{}{needle}", "中".repeat(MAX_HAYSTACK_CHARS - needle.len()));
    let past_cap_cjk = format!("{}{needle}", "中".repeat(MAX_HAYSTACK_CHARS - needle.len() + 1));
    assert!(pat.is_match_notempty(&at_cap_cjk));
    assert!(!pat.is_match_notempty(&past_cap_cjk));
}
