//! Verify bounded form input, escaped argv, Unicode and title normalization.
//! Chord shape is validated here. Symbol lookup and collisions run on a worker.
use super::validate::{is_bidi_format_char, is_forbidden_arg_char, sanitize_overlay_title};
use super::*;
type TitleSanitizeCase = (&'static str, &'static str);
type ChordCase<'a> = (&'a str, bool);
type SplitArgCase = (&'static str, Option<&'static [&'static str]>);
/// Canonical 17 Unicode Bidi override/isolate/mark and invisible zero-width format characters.
const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];
#[test]
fn codec_constants_and_bidi_or_forbidden_char_predicates() {
    const {
        assert!(MAX_COMMAND_RAW_BYTES == 16 * 1024);
        assert!(MAX_COMMAND_ARGS == 128);
        assert!(MAX_COMMAND_ARG_BYTES == 4096);
        assert!(MAX_TITLE_CHARS == 256);
        assert!(MAX_CHORD_LEN == 128);
        assert!(MAX_CHORD_TOKEN_LEN == 64);
        assert!(MAX_CHORD_TOKENS == 12);
        assert!(ALL_17_BIDI.len() == 17);
        assert!(!CUSTOM_BINDS_BEGIN_MARKER.is_empty());
        assert!(!CUSTOM_BINDS_END_MARKER.is_empty());
        assert!(CUSTOM_BINDS_BEGIN_MARKER.len() != CUSTOM_BINDS_END_MARKER.len());
    }
    assert!(CUSTOM_BINDS_BEGIN_MARKER.starts_with("// "));
    assert!(CUSTOM_BINDS_END_MARKER.starts_with("// "));
    assert_ne!(CUSTOM_BINDS_BEGIN_MARKER, CUSTOM_BINDS_END_MARKER);

    for ch in ALL_17_BIDI {
        assert!(is_bidi_format_char(ch), "expected Bidi match for {ch:?}");
        assert!(
            is_forbidden_arg_char(ch),
            "expected forbidden arg for {ch:?}"
        );
    }
    for safe in [
        'a', ' ', '\t', '中', '🦀', '…', '\u{061B}', '\u{200A}', '\u{2010}',
    ] {
        assert!(
            !is_bidi_format_char(safe),
            "unexpected Bidi match for {safe:?}"
        );
        assert!(
            !is_forbidden_arg_char(safe),
            "unexpected forbidden arg for {safe:?}"
        );
    }
    for bad in [
        '\0', '\n', '\r', '\x07', '\x0b', '\x0c', '\x1b', '\x7f', '\u{0085}', '\u{009F}',
    ] {
        assert!(
            is_forbidden_arg_char(bad),
            "expected forbidden arg for {bad:?}"
        );
    }
}

#[test]
fn sanitize_overlay_title_collapses_whitespace_before_controls_and_bounds_scalars() {
    let cases: [TitleSanitizeCase; 7] = [
        ("", ""),
        (
            "   \t\r\n\x0b\x0c\u{0085}\u{00A0}\u{3000}\u{202E}\x1b\x07  ",
            "",
        ),
        // Tabs, VT, FF, and NEL are both whitespace and control chars; collapsing whitespace first
        // keeps adjacent words separated instead of gluing them together.
        ("  Launch\t\tYazi\u{202E}\x1b[31m\x07  ", "Launch Yazi[31m"),
        (
            "a\x0bb\x0cc\u{0085}d\u{00A0}e\u{3000}f\u{2028}g\u{2029}h",
            "a b c d e f g h",
        ),
        ("title\r\nnext\tline", "title next line"),
        ("clean\x00\x7f\u{009B}end", "cleanend"),
        ("终端\t\t打开🦀", "终端 打开🦀"),
    ];
    for (raw, expected) in cases {
        assert_eq!(sanitize_overlay_title(raw), expected, "input={raw:?}");
    }

    let mut all_bidi = String::from("left");
    all_bidi.extend(ALL_17_BIDI);
    all_bidi.push_str("right");
    assert_eq!(sanitize_overlay_title(&all_bidi), "leftright");

    // Exact MAX_TITLE_CHARS fit, over-cap truncation, and trailing-space trim at cap boundary.
    let exact = "x".repeat(MAX_TITLE_CHARS);
    assert_eq!(sanitize_overlay_title(&exact), exact);
    let over = "x".repeat(MAX_TITLE_CHARS + 20);
    assert_eq!(sanitize_overlay_title(&over), exact);
    let space_at_cap = format!("{} b", "a".repeat(MAX_TITLE_CHARS - 1));
    assert_eq!(
        sanitize_overlay_title(&space_at_cap),
        "a".repeat(MAX_TITLE_CHARS - 1)
    );

    // Multi-byte UTF-8 scalar truncation never splits a code point or panics.
    let cjk = "字".repeat(MAX_TITLE_CHARS + 10);
    let cleaned_cjk = sanitize_overlay_title(&cjk);
    assert_eq!(cleaned_cjk.chars().count(), MAX_TITLE_CHARS);
    assert_eq!(cleaned_cjk, "字".repeat(MAX_TITLE_CHARS));
}

#[test]
fn validate_chord_enforces_charset_token_caps_length_caps_and_bidi() {
    let twelve_tokens = ["Mod"; MAX_CHORD_TOKENS].join("+");
    let thirteen_tokens = ["Mod"; MAX_CHORD_TOKENS + 1].join("+");
    let tok_64 = "a".repeat(MAX_CHORD_TOKEN_LEN);
    let tok_65 = "a".repeat(MAX_CHORD_TOKEN_LEN + 1);
    let exact_128 = format!(
        "{tok_64}+{}",
        "b".repeat(MAX_CHORD_LEN - MAX_CHORD_TOKEN_LEN - 1)
    );
    let over_128 = format!(
        "{tok_64}+{}",
        "b".repeat(MAX_CHORD_LEN - MAX_CHORD_TOKEN_LEN)
    );
    let single_128 = "a".repeat(MAX_CHORD_LEN);

    let cases: [ChordCase<'_>; 20] = [
        ("F12", true),
        ("Mod+Shift+Return", true),
        ("XF86_AudioRaiseVolume", true),
        (&twelve_tokens, true),
        (&tok_64, true),
        (&exact_128, true),
        ("", false),
        ("+", false),
        ("+Mod", false),
        ("Mod+", false),
        ("Mod++A", false),
        ("Mod + A", false),
        ("Mod+A\t", false),
        ("Mod+é", false),
        ("XF86-Audio", false),
        ("Mod+A\u{202E}", false),
        (&thirteen_tokens, false),
        (&tok_65, false),
        (&over_128, false),
        (&single_128, false),
    ];
    for (chord, should_pass) in cases {
        let got = validate_custom_keybind_chord(chord);
        assert_eq!(got.is_ok(), should_pass, "chord={chord:?} got={got:?}");
        if should_pass {
            assert_eq!(got.unwrap(), chord);
        }
    }
    for meta in [
        '"', '\'', '{', '}', ';', '/', '\\', '=', '#', '(', ')', '[', ']', '\0', '\n', '\r', '\x1b',
    ] {
        let bad = format!("Mod+{meta}");
        assert!(
            validate_custom_keybind_chord(&bad).is_err(),
            "meta={meta:?}"
        );
    }
    for bidi in ALL_17_BIDI {
        let bad = format!("Mod+A{bidi}");
        assert!(
            validate_custom_keybind_chord(&bad).is_err(),
            "bidi={bidi:?}"
        );
    }
}

#[test]
fn split_command_args_handles_quoting_escaping_controls_and_bounds() {
    let cases: [SplitArgCase; 17] = [
        (
            "alacritty --title \"My Term\"",
            Some(&["alacritty", "--title", "My Term"]),
        ),
        (
            r#"echo "a\"b\\c" 'd\"e'"#,
            Some(&["echo", r#"a"b\c"#, r#"d\"e"#]),
        ),
        (r#"echo "a"'b'c"#, Some(&["echo", "abc"])),
        (r#"echo "" ''"#, Some(&["echo", "", ""])),
        ("echo\t'a\tb'", Some(&["echo", "a\tb"])),
        (r#"echo '\'"#, Some(&["echo", r#"\"#])),
        (r#"echo a\ b\t"#, Some(&["echo", "a bt"])),
        // Quoted whitespace-only executables must be rejected just like `validate_custom_entry`
        // and `parse_spawn_args`.
        (r#""   ""#, None),
        ("'\t  '", None),
        ("", None),
        ("   \t  ", None),
        (r#""""#, None),
        ("''", None),
        (r#"echo "unclosed"#, None),
        ("echo 'unclosed", None),
        (r#"echo \"#, None),
        (r#"echo "dangling\"#, None),
    ];
    for (raw, expected) in cases {
        let got = split_command_args(raw);
        match expected {
            Some(want) => assert_eq!(got.unwrap(), want, "raw={raw:?}"),
            None => assert!(got.is_err(), "expected err for raw={raw:?}, got={got:?}"),
        }
    }

    // Forbidden characters: NUL, CR/LF, VT/FF/ESC/BEL/DEL, and all 17 Bidi/invisible chars.
    for bad in [
        "echo\0a",
        "echo\na",
        "echo\ra",
        "echo\x0bhi",
        "echo\x0chi",
        "echo\x1b[31m",
        "echo\x7f",
    ] {
        assert!(split_command_args(bad).is_err(), "bad={bad:?}");
    }
    for bidi in ALL_17_BIDI {
        let bad = format!("echo hi{bidi}");
        assert!(split_command_args(&bad).is_err(), "bidi={bidi:?}");
    }

    // Exact arg count, arg byte length (including multi-byte UTF-8), and raw byte caps.
    let exact_args = ["a"; MAX_COMMAND_ARGS].join(" ");
    let over_args = ["a"; MAX_COMMAND_ARGS + 1].join(" ");
    assert_eq!(
        split_command_args(&exact_args).unwrap().len(),
        MAX_COMMAND_ARGS
    );
    assert!(split_command_args(&over_args).is_err());

    let exact_arg = "a".repeat(MAX_COMMAND_ARG_BYTES);
    let over_arg = "a".repeat(MAX_COMMAND_ARG_BYTES + 1);
    assert_eq!(
        split_command_args(&format!("e {exact_arg}")).unwrap()[1].len(),
        MAX_COMMAND_ARG_BYTES
    );
    assert!(split_command_args(&format!("e {over_arg}")).is_err());
    // 1024 × 4-byte emoji = 4096 bytes exact; 1025 × 4 = 4100 bytes over cap.
    let exact_utf8_arg = "🦀".repeat(MAX_COMMAND_ARG_BYTES / 4);
    let over_utf8_arg = "🦀".repeat(MAX_COMMAND_ARG_BYTES / 4 + 1);
    assert_eq!(
        split_command_args(&exact_utf8_arg).unwrap()[0].len(),
        MAX_COMMAND_ARG_BYTES
    );
    assert!(split_command_args(&over_utf8_arg).is_err());

    let full = "a".repeat(MAX_COMMAND_ARG_BYTES);
    let tail_len = MAX_COMMAND_RAW_BYTES - (MAX_COMMAND_ARG_BYTES * 3 + 3);
    let exact_raw = format!("{full} {full} {full} {}", "b".repeat(tail_len));
    assert_eq!(exact_raw.len(), MAX_COMMAND_RAW_BYTES);
    assert_eq!(split_command_args(&exact_raw).unwrap().len(), 4);
    let over_raw = format!("{full} {full} {full} {}", "b".repeat(tail_len + 1));
    assert_eq!(over_raw.len(), MAX_COMMAND_RAW_BYTES + 1);
    assert!(split_command_args(&over_raw).is_err());
}
