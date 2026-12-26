//! Pure-Rust unit, security, and parser-hardening tests for `system_identity::keybinds_codec`.
//!
//! Responsibility:
//! - Verify compile-time limit invariants, canonical 17-code-point Bidi/invisible-format handling,
//!   and whitespace-before-`is_control()` title normalization without touching host files or env.
//! - Verify low-level KDL lexing (`kdl_lex`), strict chord/argv/entry validation (`validate`),
//!   marker span checks and comment/raw-string/spoofing resilience (`kdl_parse`), and
//!   marker-preserving upsert/removal plus `load_custom_keybinds` fallback (`kdl_upsert`).
//!
//! Does NOT touch: Production code, host Niri configuration, `niri validate`, or process env vars.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use super::kdl_lex::{
    find_matching_brace, parse_kdl_string_at, raw_string_prefix, skip_kdl_comment_at,
    skip_kdl_string_at,
};
use super::validate::{is_forbidden_arg_char, sanitize_overlay_title, validate_custom_entry};
use super::*;

type TitleSanitizeCase = (&'static str, &'static str);
type RawPrefixCase = (&'static [u8], usize, Option<(usize, usize)>);
type StringDecodeCase = (&'static str, Option<(&'static str, usize)>);
type ChordCase<'a> = (&'a str, bool);
type SplitArgCase = (&'static str, Option<&'static [&'static str]>);
type MarkerSpanCase<'a> = (&'a str, Result<Option<(usize, usize)>, ()>);

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible zero-width format characters.
const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory under `std::env::temp_dir()` for testing `load_custom_keybinds`.
struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn entry(chord: &str, cmd: &[&str], allow_when_locked: bool, title: &str) -> CustomKeybindEntry {
    CustomKeybindEntry {
        chord: chord.to_string(),
        command: cmd.iter().map(|s| (*s).to_string()).collect(),
        allow_when_locked,
        title: title.to_string(),
    }
}

fn wrap_managed(body: &str) -> String {
    format!("{CUSTOM_BINDS_BEGIN_MARKER}\n{body}\n{CUSTOM_BINDS_END_MARKER}\n")
}

#[test]
fn codec_constants_and_bidi_or_forbidden_char_predicates() {
    const {
        assert!(MAX_CUSTOM_BINDS_BYTES == 512 * 1024);
        assert!(MAX_CUSTOM_BIND_ENTRIES == 256);
        assert!(MAX_COMMAND_RAW_BYTES == 16 * 1024);
        assert!(MAX_COMMAND_ARGS == 128);
        assert!(MAX_COMMAND_ARG_BYTES == 4096);
        assert!(MAX_TITLE_CHARS == 256);
        assert!(MAX_CHORD_LEN == 128);
        assert!(MAX_CHORD_TOKEN_LEN == 64);
        assert!(MAX_CHORD_TOKENS == 12);
        assert!(MAX_KDL_RAW_HASHES == 16);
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
        assert!(is_forbidden_arg_char(ch), "expected forbidden arg for {ch:?}");
    }
    for safe in ['a', ' ', '\t', '中', '🦀', '…', '\u{061B}', '\u{200A}', '\u{2010}'] {
        assert!(!is_bidi_format_char(safe), "unexpected Bidi match for {safe:?}");
        assert!(!is_forbidden_arg_char(safe), "unexpected forbidden arg for {safe:?}");
    }
    for bad in ['\0', '\n', '\r', '\x07', '\x0b', '\x0c', '\x1b', '\x7f', '\u{0085}', '\u{009F}'] {
        assert!(is_forbidden_arg_char(bad), "expected forbidden arg for {bad:?}");
    }
}

#[test]
fn sanitize_overlay_title_collapses_whitespace_before_controls_and_bounds_scalars() {
    let cases: [TitleSanitizeCase; 7] = [
        ("", ""),
        ("   \t\r\n\x0b\x0c\u{0085}\u{00A0}\u{3000}\u{202E}\x1b\x07  ", ""),
        // Tabs, VT, FF, and NEL are both whitespace and control chars; collapsing whitespace first
        // keeps adjacent words separated instead of gluing them together.
        ("  Launch\t\tYazi\u{202E}\x1b[31m\x07  ", "Launch Yazi[31m"),
        ("a\x0bb\x0cc\u{0085}d\u{00A0}e\u{3000}f\u{2028}g\u{2029}h", "a b c d e f g h"),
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
    assert_eq!(sanitize_overlay_title(&space_at_cap), "a".repeat(MAX_TITLE_CHARS - 1));

    // Multi-byte UTF-8 scalar truncation never splits a code point or panics.
    let cjk = "字".repeat(MAX_TITLE_CHARS + 10);
    let cleaned_cjk = sanitize_overlay_title(&cjk);
    assert_eq!(cleaned_cjk.chars().count(), MAX_TITLE_CHARS);
    assert_eq!(cleaned_cjk, "字".repeat(MAX_TITLE_CHARS));
}

#[test]
fn kdl_lex_handles_raw_hashes_comments_utf8_braces_and_malformed_inputs() {
    let prefix_cases: [RawPrefixCase; 7] = [
        (b"#\"hi\"#", 0, Some((1, 1))),
        (b"x##\"hi\"##", 1, Some((2, 3))),
        (b"################\"ok\"################", 0, Some((MAX_KDL_RAW_HASHES, 16))),
        // Exceeding MAX_KDL_RAW_HASHES (17 '#') is intentionally rejected.
        (b"#################\"ok\"#################", 0, None),
        (b"#notquote", 0, None),
        (b"\"plain\"", 0, None),
        (b"abc", 99, None),
    ];
    for (bytes, start, expected) in prefix_cases {
        assert_eq!(raw_string_prefix(bytes, start), expected);
    }

    // Comment skipping: line comments (with/without LF), nested block comments, UTF-8, unclosed.
    assert_eq!(skip_kdl_comment_at("// hi\nnext", 0), Some(6));
    assert_eq!(skip_kdl_comment_at("// eof", 0), Some(6));
    assert_eq!(skip_kdl_comment_at("/**/", 0), Some(4));
    assert_eq!(skip_kdl_comment_at("/* outer /* {inner} */ 中 */!", 0), Some("/* outer /* {inner} */ 中 */".len()));
    let unclosed_block = "/* /* never closed";
    assert_eq!(skip_kdl_comment_at(unclosed_block, 0), Some(unclosed_block.len()));
    assert_eq!(skip_kdl_comment_at("/*/", 0), Some(3));
    assert_eq!(skip_kdl_comment_at("plain", 0), None);
    // Non-UTF-8 char boundary returns None without panicking.
    assert_eq!(skip_kdl_comment_at("中//x", 1), None);

    // String skipping: standard escapes, UTF-8 escape, raw strings, unclosed, dangling backslash.
    assert_eq!(skip_kdl_string_at(r#""a\"b\\c\é""#, 0), Some(r#""a\"b\\c\é""#.len()));
    let two_hash_raw = "##\"a \"# b\"##";
    let two_hash_input = format!("{two_hash_raw}!");
    assert_eq!(skip_kdl_string_at(&two_hash_input, 0), Some(two_hash_raw.len()));
    assert_eq!(skip_kdl_string_at(r#""unclosed"#, 0), Some(9));
    assert_eq!(skip_kdl_string_at(r#""dangling\"#, 0), Some(10));
    assert_eq!(skip_kdl_string_at("#\"unclosed", 0), Some(10));
    assert_eq!(skip_kdl_string_at("中\"x\"", 1), None);
    assert_eq!(skip_kdl_string_at("plain", 0), None);

    // Brace matching ignores `{`/`}` inside line/block comments and std/raw strings.
    let braced = "{ // }\n        /* } { */\n        \"}\" ##\"}{\"## { nested }\n    } tail";
    let close = find_matching_brace(braced, 0).unwrap();
    assert_eq!(&braced[close..], "} tail");
    assert_eq!(find_matching_brace("{ unclosed", 0), None);
    assert_eq!(find_matching_brace("x { }", 0), None);

    let decode_cases: [StringDecodeCase; 9] = [
        (r#""hello\n\r\t\"\\""#, Some(("hello\n\r\t\"\\", 17))),
        (r#""\é""#, Some(("é", 5))),
        ("##\"raw \"# inner\"## rest", Some(("raw \"# inner", 18))),
        (
            "################\"16\"################",
            Some(("16", 36)),
        ),
        ("#################\"17\"#################", None),
        (r#""unclosed"#, None),
        (r#""dangling\"#, None),
        ("#\"unclosed", None),
        ("bare", None),
    ];
    for (input, expected) in decode_cases {
        let got = parse_kdl_string_at(input);
        assert_eq!(
            got.as_ref().map(|(s, n)| (s.as_str(), *n)),
            expected,
            "input={input:?}"
        );
    }
}

#[test]
fn validate_chord_enforces_charset_token_caps_length_caps_and_bidi() {
    let twelve_tokens = ["Mod"; MAX_CHORD_TOKENS].join("+");
    let thirteen_tokens = ["Mod"; MAX_CHORD_TOKENS + 1].join("+");
    let tok_64 = "a".repeat(MAX_CHORD_TOKEN_LEN);
    let tok_65 = "a".repeat(MAX_CHORD_TOKEN_LEN + 1);
    let exact_128 = format!("{tok_64}+{}", "b".repeat(MAX_CHORD_LEN - MAX_CHORD_TOKEN_LEN - 1));
    let over_128 = format!("{tok_64}+{}", "b".repeat(MAX_CHORD_LEN - MAX_CHORD_TOKEN_LEN));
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
    for meta in ['"', '\'', '{', '}', ';', '/', '\\', '=', '#', '(', ')', '[', ']', '\0', '\n', '\r', '\x1b'] {
        let bad = format!("Mod+{meta}");
        assert!(validate_custom_keybind_chord(&bad).is_err(), "meta={meta:?}");
    }
    for bidi in ALL_17_BIDI {
        let bad = format!("Mod+A{bidi}");
        assert!(validate_custom_keybind_chord(&bad).is_err(), "bidi={bidi:?}");
    }
}

#[test]
fn split_command_args_handles_quoting_escaping_controls_and_bounds() {
    let cases: [SplitArgCase; 17] = [
        ("alacritty --title \"My Term\"", Some(&["alacritty", "--title", "My Term"])),
        (r#"echo "a\"b\\c" 'd\"e'"#, Some(&["echo", r#"a"b\c"#, r#"d\"e"#])),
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
    for bad in ["echo\0a", "echo\na", "echo\ra", "echo\x0bhi", "echo\x0chi", "echo\x1b[31m", "echo\x7f"] {
        assert!(split_command_args(bad).is_err(), "bad={bad:?}");
    }
    for bidi in ALL_17_BIDI {
        let bad = format!("echo hi{bidi}");
        assert!(split_command_args(&bad).is_err(), "bidi={bidi:?}");
    }

    // Exact arg count, arg byte length (including multi-byte UTF-8), and raw byte caps.
    let exact_args = ["a"; MAX_COMMAND_ARGS].join(" ");
    let over_args = ["a"; MAX_COMMAND_ARGS + 1].join(" ");
    assert_eq!(split_command_args(&exact_args).unwrap().len(), MAX_COMMAND_ARGS);
    assert!(split_command_args(&over_args).is_err());

    let exact_arg = "a".repeat(MAX_COMMAND_ARG_BYTES);
    let over_arg = "a".repeat(MAX_COMMAND_ARG_BYTES + 1);
    assert_eq!(split_command_args(&format!("e {exact_arg}")).unwrap()[1].len(), MAX_COMMAND_ARG_BYTES);
    assert!(split_command_args(&format!("e {over_arg}")).is_err());
    // 1024 × 4-byte emoji = 4096 bytes exact; 1025 × 4 = 4100 bytes over cap.
    let exact_utf8_arg = "🦀".repeat(MAX_COMMAND_ARG_BYTES / 4);
    let over_utf8_arg = "🦀".repeat(MAX_COMMAND_ARG_BYTES / 4 + 1);
    assert_eq!(split_command_args(&exact_utf8_arg).unwrap()[0].len(), MAX_COMMAND_ARG_BYTES);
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

#[test]
fn marker_span_handles_crlf_padding_and_rejects_malformed_markers() {
    let lf = format!("// h\n{CUSTOM_BINDS_BEGIN_MARKER}\nbinds {{}}\n{CUSTOM_BINDS_END_MARKER}\n// t\n");
    let lf_begin = lf.find(CUSTOM_BINDS_BEGIN_MARKER).unwrap();
    let lf_end = lf.find("// t\n").unwrap();

    let crlf = format!("// h\r\n  {CUSTOM_BINDS_BEGIN_MARKER}  \r\nbinds {{}}\r\n\t{CUSTOM_BINDS_END_MARKER}\t\r\n");
    let crlf_begin = crlf.find("  // BEGIN").unwrap();

    let no_final_nl = format!("{CUSTOM_BINDS_BEGIN_MARKER}\n{CUSTOM_BINDS_END_MARKER}");
    let extra_text = format!("{CUSTOM_BINDS_BEGIN_MARKER} extra\n{CUSTOM_BINDS_END_MARKER} extra\n");
    let dup_begin = format!("{CUSTOM_BINDS_BEGIN_MARKER}\n{CUSTOM_BINDS_BEGIN_MARKER}\n{CUSTOM_BINDS_END_MARKER}\n");
    let dup_end = format!("{CUSTOM_BINDS_BEGIN_MARKER}\n{CUSTOM_BINDS_END_MARKER}\n{CUSTOM_BINDS_END_MARKER}\n");
    let reversed = format!("{CUSTOM_BINDS_END_MARKER}\n{CUSTOM_BINDS_BEGIN_MARKER}\n");
    let unclosed = format!("{CUSTOM_BINDS_BEGIN_MARKER}\nbinds {{}}\n");
    let lone_end = format!("// h\n{CUSTOM_BINDS_END_MARKER}\n");

    let cases: [MarkerSpanCase<'_>; 10] = [
        ("// no markers\nbinds {}\n", Ok(None)),
        (&lf, Ok(Some((lf_begin, lf_end)))),
        (&crlf, Ok(Some((crlf_begin, crlf.len())))),
        (&no_final_nl, Ok(Some((0, no_final_nl.len())))),
        (&extra_text, Ok(None)),
        (&dup_begin, Err(())),
        (&dup_end, Err(())),
        (&reversed, Err(())),
        (&unclosed, Err(())),
        (&lone_end, Err(())),
    ];
    for (input, expected) in cases {
        let got = find_marker_line_span(input).map_err(|_| ());
        assert_eq!(got, expected, "input={input:?}");
    }
}

#[test]
fn kdl_parser_resists_comments_raw_strings_spoofing_and_bounds() {
    let tricky = format!(
        "// outer header comment\n\
         {CUSTOM_BINDS_BEGIN_MARKER}\n\
         // binds {{ fake outer comment should be ignored\n\
         /* {{ nested /* brace */ comment }} */\n\
         \"binds {{\" {{ }}\n\
         binds_other {{ Mod+Q {{ spawn \"bad\"; }} }}\n\
         binds\n\
         // comment between keyword and brace\n\
         {{\n\
             Mod+U hotkey-overlay-title=\"allow-when-locked=true \\é\" {{ spawn \"echo\" ##\"raw \"# inner\"##; }}\n\
             Mod+W x-note=\"hotkey-overlay-title=\\\"fake\\\"\" y-raw=##\"hotkey-overlay-title=\"fake2\"\"## x-hotkey-overlay-title=\"fake3\" {{ spawn \"true\"; // trailing comment\n }}\n\
             Mod+N hotkey-overlay-title=\"Old\" hotkey-overlay-title=null {{ spawn \"echo\" /* mid */ \"hi\"; }}\n\
             Mod+X {{ spawn-sh \"whoami\"; }}\n\
             Mod+S {{ spawn\"no-space\"; }}\n\
             Bad!Chord {{ spawn \"skip\"; }}\n\
             Mod+A {{ spawn \"true\"; quit; }}\n\
             Mod+B {{ spawn \"\"; }}\n\
             Mod+C {{ spawn \"   \"; }}\n\
             Mod+D {{ spawn \"echo\" \"bad\u{202E}\"; }}\n\
             Mod+Z allow-when-locked=true hotkey-overlay-title=\"Real\\tTitle\u{202E}\" {{ spawn \"notify-send\" \"ok\"; }}\n\
         }}\n\
         {CUSTOM_BINDS_END_MARKER}\n\
         // trailing user comment\n",
    );

    let parsed = parse_custom_keybinds_from_local_kdl(&tricky);
    assert_eq!(parsed.len(), 4);
    assert_eq!(parsed[0], entry("Mod+U", &["echo", "raw \"# inner"], false, "allow-when-locked=true é"));
    assert_eq!(parsed[1], entry("Mod+W", &["true"], false, ""));
    assert_eq!(parsed[2], entry("Mod+N", &["echo", "hi"], false, ""));
    assert_eq!(parsed[3], entry("Mod+Z", &["notify-send", "ok"], true, "Real Title"));

    // Unclosed quote inside spawn args must not panic or return bogus arguments.
    let unclosed = wrap_managed("binds { Mod+Y { spawn \"unclosed; } }");
    assert!(parse_custom_keybinds_from_local_kdl(&unclosed).is_empty());

    // Exact MAX_COMMAND_ARGS parses; MAX_COMMAND_ARGS + 1 is dropped.
    let ok_args = ["\"a\""; MAX_COMMAND_ARGS].join(" ");
    let over_args = ["\"a\""; MAX_COMMAND_ARGS + 1].join(" ");
    let ok_kdl = wrap_managed(&format!("binds {{ Mod+A {{ spawn {ok_args}; }} }}"));
    let over_kdl = wrap_managed(&format!("binds {{ Mod+A {{ spawn {over_args}; }} }}"));
    assert_eq!(parse_custom_keybinds_from_local_kdl(&ok_kdl)[0].command.len(), MAX_COMMAND_ARGS);
    assert!(parse_custom_keybinds_from_local_kdl(&over_kdl).is_empty());

    // Parser caps output at MAX_CUSTOM_BIND_ENTRIES and ignores oversized/malformed buffers.
    let mut many_body = String::from("binds {\n");
    for i in 0..(MAX_CUSTOM_BIND_ENTRIES + 5) {
        many_body.push_str(&format!("    Mod+K{i} {{ spawn \"true\"; }}\n"));
    }
    many_body.push('}');
    let parsed_many = parse_custom_keybinds_from_local_kdl(&wrap_managed(&many_body));
    assert_eq!(parsed_many.len(), MAX_CUSTOM_BIND_ENTRIES);

    let oversized = "a".repeat(MAX_CUSTOM_BINDS_BYTES + 1);
    assert!(parse_custom_keybinds_from_local_kdl(&oversized).is_empty());
    assert!(parse_custom_keybinds_from_local_kdl(&format!("{CUSTOM_BINDS_BEGIN_MARKER}\nbinds {{}}\n")).is_empty());
}

#[test]
fn kdl_parser_handles_inline_block_comment_before_brace_and_allow_when_locked_reset() {
    let inline = wrap_managed(
        "binds/* inline /* nested */ comment */{\n\
             Mod+A allow-when-locked=true allow-when-locked=false { spawn \"true\"; }\n\
             Mod+B allow-when-locked=false allow-when-locked=true { spawn \"true\"; }\n\
             Mod+C allow-when-locked=true allow-when-locked=false/*c*/ { spawn \"true\"; }\n\
             Mod+D allow-when-locked=true hotkey-overlay-title=\"allow-when-locked=false\" { spawn \"true\"; }\n\
         }",
    );
    let parsed = parse_custom_keybinds_from_local_kdl(&inline);
    assert_eq!(parsed.len(), 4);
    assert_eq!(parsed[0], entry("Mod+A", &["true"], false, ""));
    assert_eq!(parsed[1], entry("Mod+B", &["true"], true, ""));
    assert_eq!(parsed[2], entry("Mod+C", &["true"], false, ""));
    assert_eq!(parsed[3], entry("Mod+D", &["true"], true, "allow-when-locked=false"));

    // Line comment directly adjacent to `binds` keyword also parses cleanly.
    let line_comment = wrap_managed("binds// adjacent\n{ Mod+E { spawn \"true\"; } }");
    assert_eq!(
        parse_custom_keybinds_from_local_kdl(&line_comment),
        vec![entry("Mod+E", &["true"], false, "")]
    );

    // Unclosed block comment between `binds` and `{` yields empty without panicking.
    let unclosed = wrap_managed("binds/* unclosed { Mod+F { spawn \"true\"; } }");
    assert!(parse_custom_keybinds_from_local_kdl(&unclosed).is_empty());
}

#[test]
fn upsert_round_trips_escapes_preserves_comments_collapses_blanks_and_enforces_caps() {
    let entries = vec![
        entry("Mod+Shift+B", &["alacritty", "--title", "a\"b\\c\td"], false, "Open\tTerm\u{2066}\x1b"),
        entry("Mod+L", &["notify-send", "中文🦀"], true, "锁屏通知"),
    ];
    let rendered = upsert_custom_keybinds_in_local_kdl("// user header", &entries).unwrap();
    assert!(rendered.starts_with("// user header\n\n"));
    let parsed = parse_custom_keybinds_from_local_kdl(&rendered);
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0], entry("Mod+Shift+B", &["alacritty", "--title", "a\"b\\c\td"], false, "Open Term"));
    assert_eq!(parsed[1], entry("Mod+L", &["notify-send", "中文🦀"], true, "锁屏通知"));

    // Replacing existing managed block preserves prefix and suffix verbatim.
    let with_tail = format!("{rendered}\n// user tail\n");
    let replaced = upsert_custom_keybinds_in_local_kdl(&with_tail, &entries[..1]).unwrap();
    assert!(replaced.starts_with("// user header\n\n"));
    assert!(replaced.ends_with("\n// user tail\n"));
    assert_eq!(parse_custom_keybinds_from_local_kdl(&replaced).len(), 1);

    // Whitespace-only prefix gets single newline before managed block.
    let ws_pref = upsert_custom_keybinds_in_local_kdl("   ", &entries[..1]).unwrap();
    assert!(ws_pref.starts_with("   \n// BEGIN"));

    // Empty entries: no markers returns input verbatim; with markers removes cleanly in all layouts.
    let raw_no_marker = "// untouched\nbinds {}\n";
    assert_eq!(upsert_custom_keybinds_in_local_kdl(raw_no_marker, &[]).unwrap(), raw_no_marker);
    assert_eq!(upsert_custom_keybinds_in_local_kdl(&rendered, &[]).unwrap(), "// user header\n");
    assert_eq!(upsert_custom_keybinds_in_local_kdl(&replaced, &[]).unwrap(), "// user header\n\n// user tail\n");
    let head_only = format!("{CUSTOM_BINDS_BEGIN_MARKER}\nbinds {{}}\n{CUSTOM_BINDS_END_MARKER}\n\n// tail\n");
    assert_eq!(upsert_custom_keybinds_in_local_kdl(&head_only, &[]).unwrap(), "// tail\n");

    // Validation errors: duplicate chord, whitespace-only exe, title NUL/CR/LF/length, caps.
    let dup = [entry("Mod+A", &["true"], false, ""), entry("Mod+A", &["false"], false, "")];
    assert!(upsert_custom_keybinds_in_local_kdl("", &dup).is_err());
    assert!(validate_custom_entry(&entry("Mod+A", &["   "], false, "")).is_err());
    assert!(validate_custom_entry(&entry("Mod+A", &["echo", "bad\u{202E}"], false, "")).is_err());
    assert!(validate_custom_entry(&entry("Mod+A", &["true"], false, "a\nb")).is_err());
    assert!(validate_custom_entry(&entry("Mod+A", &["true"], false, "a\rb")).is_err());
    assert!(validate_custom_entry(&entry("Mod+A", &["true"], false, "a\0b")).is_err());
    assert!(validate_custom_entry(&entry("Mod+A", &["true"], false, &"t".repeat(MAX_TITLE_CHARS * 4))).is_ok());
    assert!(validate_custom_entry(&entry("Mod+A", &["true"], false, &"t".repeat(MAX_TITLE_CHARS * 4 + 1))).is_err());

    let max_entries: Vec<CustomKeybindEntry> =
        (0..MAX_CUSTOM_BIND_ENTRIES).map(|i| entry(&format!("Mod+K{i}"), &["true"], false, "")).collect();
    let max_rendered = upsert_custom_keybinds_in_local_kdl("", &max_entries).unwrap();
    assert_eq!(parse_custom_keybinds_from_local_kdl(&max_rendered).len(), MAX_CUSTOM_BIND_ENTRIES);

    let too_many: Vec<CustomKeybindEntry> =
        (0..=MAX_CUSTOM_BIND_ENTRIES).map(|i| entry(&format!("Mod+K{i}"), &["true"], false, "")).collect();
    assert!(upsert_custom_keybinds_in_local_kdl("", &too_many).is_err());

    let oversized = "a".repeat(MAX_CUSTOM_BINDS_BYTES + 1);
    assert!(upsert_custom_keybinds_in_local_kdl(&oversized, &[]).is_err());
    let exact_buf = "a".repeat(MAX_CUSTOM_BINDS_BYTES);
    assert_eq!(upsert_custom_keybinds_in_local_kdl(&exact_buf, &[]).unwrap().len(), MAX_CUSTOM_BINDS_BYTES);
}

#[test]
fn load_custom_keybinds_prefers_primary_and_falls_back_to_legacy_local_kdl() {
    let dir = TempDirGuard::new("niridesk-keybinds-codec-test");
    let conf_dir = dir.path().join("conf");
    fs::create_dir_all(&conf_dir).unwrap();
    assert!(load_custom_keybinds(dir.path()).is_empty());

    let legacy_kdl = upsert_custom_keybinds_in_local_kdl("", &[entry("Mod+L", &["true"], false, "Legacy")]).unwrap();
    fs::write(conf_dir.join("local.kdl"), &legacy_kdl).unwrap();
    assert_eq!(load_custom_keybinds(dir.path()), vec![entry("Mod+L", &["true"], false, "Legacy")]);

    // Empty primary file falls back to legacy local.kdl.
    fs::write(conf_dir.join("custom-binds.kdl"), "// empty\n").unwrap();
    assert_eq!(load_custom_keybinds(dir.path())[0].chord, "Mod+L");

    // Non-empty primary file takes precedence over legacy local.kdl.
    let primary_kdl = upsert_custom_keybinds_in_local_kdl("", &[entry("Mod+P", &["true"], true, "Primary")]).unwrap();
    fs::write(conf_dir.join("custom-binds.kdl"), &primary_kdl).unwrap();
    assert_eq!(load_custom_keybinds(dir.path()), vec![entry("Mod+P", &["true"], true, "Primary")]);
}
