//! End-to-end Omni-Ray query, bare-word anti-hijack, Unicode whitespace, locale purity, and
//! safety tests for `omniray_dev` v40 offline utilities (`caesar`, `four_square`, `straddling`).
//! Verifies exact `OmniEvalResult` outputs, zero raw-input/key echo in subtitles, non-ASCII
//! whitespace non-panic behavior, malformed/Bidi/control/`\u{00A0}`/oversized rejection, and
//! `validate_single_language_copy` purity across both locales.
//!
//! ## Integration Alignment Notes (for merge with `an09` backend)
//! - Exact subtitles (ASCII-safe `·` separator, zero raw key/text echo):
//!   - `caesar`: `Caesar · {enc|dec} · shift={shift} · {n} {char|chars}` (`-25..=25`, 1..=2 digits).
//!   - `four_square`: `Four-Square · {enc|dec} · {out_len} letters` (5×5 `I=J`, TR=`key1`, BL=`key2`).
//!   - `straddling`: `Straddling · enc · {c1},{c2} · {digits_len} {digit|digits}` /
//!     `Straddling · dec · {c1},{c2} · {out_len} {char|chars}` (28 symbols `A..=Z` + `.` + `/`).
//! - Caps: `512` chars per text payload (`513` and `4097` rejected); `four_square`/`straddling`
//!   keys `1..=64` ASCII alpha; `straddling dec` `<= 512` ASCII digits; `\u{00A0}`, 17 Bidi, and
//!   controls rejected before trimming.

use niridesk_design::validate_single_language_copy;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

// Matches `niridesk_sys::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES` (4096) + 1.
const OVERSIZED_LEN: usize = 4097;
// Matches v40 spec caps: text payload 512 chars (+1) and keys 64 chars (+1).
const MAX_V40_TEXT_CHARS: usize = 512;
const OVERSIZED_V40_CHARS: usize = 513;
const MAX_V40_KEY_CHARS: usize = 64;
const OVERSIZED_V40_KEY_CHARS: usize = 65;

const BIDI_17: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

fn mk_test_desktop_app(id: &str, name: &str, keyword: &str) -> DesktopAppEntry {
    DesktopAppEntry {
        desktop_id: format!("{id}.desktop"),
        desktop_path: std::path::PathBuf::from(format!("/usr/share/applications/{id}.desktop")),
        name_en: name.to_string(), name_zh: None, generic_name: None, comment_en: None,
        comment_zh: None, icon: Some("utilities-terminal-symbolic".to_string()),
        exec_raw: id.to_string(), exec_argv: vec![id.to_string()], working_dir: None,
        terminal: false, categories: vec!["System".to_string()],
        keywords: vec![keyword.to_string()], startup_wm_class: None, prefers_dgpu: false,
    }
}

fn mk_test_shell_model(apps: Vec<DesktopAppEntry>) -> ShellModel {
    let store = match StateStore::open_in_memory() {
        Ok(store) => store,
        Err(err) => panic!("failed to open in-memory StateStore: {err}"),
    };
    let mut model = ShellModel::new(true, store, UserDesktopState::default());
    model.desktop_apps = apps;
    model
}

fn assert_eval_valid(query: &str, eval: &OmniEvalResult) {
    assert!(!eval.primary_output.is_empty() && !eval.subtitle.is_empty(), "empty output for '{query}'");
    assert!(eval.color.is_none(), "offline v40 tool '{query}' must not emit a color swatch");
    for (field, text) in [("primary_output", &eval.primary_output), ("subtitle", &eval.subtitle)] {
        assert!(!text.chars().any(char::is_control), "{field} leaked control char for '{query}'");
        assert!(!text.chars().any(is_bidi_or_invisible_format), "{field} leaked Bidi char for '{query}'");
    }
}

fn assert_no_echo(query: &str, eval: &OmniEvalResult, forbidden: &[&str]) {
    for needle in forbidden {
        assert!(!eval.primary_output.contains(needle), "output echoed '{needle}' for '{query}'");
        assert!(!eval.subtitle.contains(needle), "subtitle echoed '{needle}' for '{query}'");
    }
}

fn assert_subtitle_no_echo(query: &str, eval: &OmniEvalResult, forbidden: &[&str]) {
    for needle in forbidden {
        assert!(!eval.subtitle.contains(needle), "subtitle echoed '{needle}' for '{query}'");
    }
}

fn assert_subtitle_exact(query: &str, eval: &OmniEvalResult, expected: &str) {
    assert_eq!(eval.subtitle, expected, "wrong subtitle for '{query}'");
    assert!(eval.subtitle.contains('·'), "subtitle '{}' must use '·' separator for '{query}'", eval.subtitle);
}

fn assert_calc_top(model: &ShellModel, query: &str) -> OmniEvalResult {
    let hits = build_omni_items(model, OmniMode::Apps, query);
    let Some(OmniItem::Calc(eval)) = hits.first() else { panic!("expected Calc for '{query}', got {hits:?}"); };
    assert_eval_valid(query, eval);
    eval.clone()
}

fn assert_eq_mode_calc_top(model: &ShellModel, query: &str) -> OmniEvalResult {
    let eq_q = format!("={query}");
    assert_eq!(effective_omni_mode(OmniMode::Apps, &eq_q), OmniMode::Calc);
    let eq_hits = build_omni_items(model, OmniMode::Calc, &eq_q);
    let Some(OmniItem::Calc(eval)) = eq_hits.first() else { panic!("expected Calc for '{eq_q}', got {eq_hits:?}"); };
    assert_eval_valid(&eq_q, eval);
    eval.clone()
}

fn assert_no_calc_in_apps_or_eq(model: &ShellModel, query: &str, reason: &str) {
    let app_hits = build_omni_items(model, OmniMode::Apps, query);
    assert!(!app_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "{reason} (Apps) for '{query:?}': {app_hits:?}");
    let eq_q = format!("={query}");
    let calc_hits = build_omni_items(model, OmniMode::Calc, &eq_q);
    assert!(!calc_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "{reason} (Calc) for '{eq_q:?}': {calc_hits:?}");
}

#[test]
fn omniray_v40_caesar_enc_dec_signed_shift_and_unicode_verbatim() {
    let model = mk_test_shell_model(Vec::new());
    for (q, mode, shift, want_out, count, forbidden) in [
        ("caesar 3 Hello, World!", "enc", 3, "Khoor, Zruog!", 13, &["Hello", "World"][..]),
        ("CAESAR ENCODE 3 Hello, World!", "enc", 3, "Khoor, Zruog!", 13, &["Hello", "World"][..]),
        ("caesar dec 3 Khoor, Zruog!", "dec", 3, "Hello, World!", 13, &["Khoor", "Zruog"][..]),
        ("caesar decode +3 Khoor, Zruog!", "dec", 3, "Hello, World!", 13, &["Khoor", "Zruog"][..]),
        ("caesar +3 ABCxyz", "enc", 3, "DEFabc", 6, &["ABCxyz"][..]),
        ("caesar -3 ABCxyz", "enc", -3, "XYZuvw", 6, &["ABCxyz"][..]),
        ("caesar dec -3 XYZuvw", "dec", -3, "ABCxyz", 6, &["XYZuvw"][..]),
        ("caesar 13 NiriDesk 2026!", "enc", 13, "AvevQrfx 2026!", 14, &["NiriDesk"][..]),
        ("caesar dec 13 AvevQrfx 2026!", "dec", 13, "NiriDesk 2026!", 14, &["AvevQrfx"][..]),
        ("caesar 25 AbCdEf", "enc", 25, "ZaBcDe", 6, &["AbCdEf"][..]),
        ("caesar -25 AbCdEf", "enc", -25, "BcDeFg", 6, &["AbCdEf"][..]),
        ("caesar 3 café☕2026 你好", "enc", 3, "fdié☕2026 你好", 12, &["café"][..]),
        ("caesar 03 Abc", "enc", 3, "Def", 3, &["Abc"][..]),
        ("caesar -05 Abc", "enc", -5, "Vwx", 3, &["Abc"][..]),
    ] {
        let noun = if count == 1 { "char" } else { "chars" };
        let sub = format!("Caesar · {mode} · shift={shift} · {count} {noun}");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong caesar output for '{q}'");
            assert_subtitle_exact(q, &eval, &sub);
            assert_no_echo(q, &eval, forbidden);
        }
    }
    // Identity / single-letter cases preserve text verbatim or emit letter present in subtitle.
    for (q, mode, shift, want_out, count, forbidden) in [
        ("caesar 0 Café☕Rust!", "enc", 0, "Café☕Rust!", 10, &["Café", "Rust"][..]),
        ("caesar -0 Q", "enc", 0, "Q", 1, &["Q"][..]),
        ("caesar 1 z", "enc", 1, "a", 1, &["z"][..]),
        ("caesar dec 1 b", "dec", 1, "a", 1, &["b"][..]),
        ("caesar 7 12345!@#$%", "enc", 7, "12345!@#$%", 10, &["12345"][..]),
    ] {
        let noun = if count == 1 { "char" } else { "chars" };
        let sub = format!("Caesar · {mode} · shift={shift} · {count} {noun}");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong caesar output for '{q}'");
            assert_subtitle_exact(q, &eval, &sub);
            assert_subtitle_no_echo(q, &eval, forbidden);
        }
    }
    let max_text_q = format!("caesar 1 {}", "A".repeat(MAX_V40_TEXT_CHARS));
    let max_text_eval = assert_calc_top(&model, &max_text_q);
    assert_eq!(max_text_eval.primary_output, "B".repeat(MAX_V40_TEXT_CHARS));
    assert_subtitle_exact(&max_text_q, &max_text_eval, "Caesar · enc · shift=1 · 512 chars");
}

#[test]
fn omniray_v40_four_square_enc_dec_ij_and_odd_padding_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, mode, want_out, out_len, forbidden) in [
        ("four_square EXAMPLE:KEYWORD HELPMEOBIWANKENOBI", "enc", "FYNFNEHWBXAFFOKHMD", 18, &["EXAMPLE", "KEYWORD", "HELPMEOBIWANKENOBI"][..]),
        ("FOUR_SQUARE ENCODE EXAMPLE:KEYWORD help me, obi-wan kenobi!", "enc", "FYNFNEHWBXAFFOKHMD", 18, &["EXAMPLE", "KEYWORD", "help", "obi-wan", "kenobi"][..]),
        ("four_square dec EXAMPLE:KEYWORD FYNFNEHWBXAFFOKHMD", "dec", "HELPMEOBIWANKENOBI", 18, &["EXAMPLE", "KEYWORD", "FYNFNEHWBXAFFOKHMD"][..]),
        ("four_square decode EXAMPLE:KEYWORD   fynfnehwbxaffokhmd  ", "dec", "HELPMEOBIWANKENOBI", 18, &["EXAMPLE", "KEYWORD", "fynfnehwbxaffokhmd"][..]),
        ("four_square EXAMPLE:KEYWORD ATTACKATDAWN!", "enc", "MMOWPAMMEWWG", 12, &["EXAMPLE", "KEYWORD", "ATTACKATDAWN"][..]),
        ("four_square dec EXAMPLE:KEYWORD MMOWPAMMEWWG", "dec", "ATTACKATDAWN", 12, &["EXAMPLE", "KEYWORD", "MMOWPAMMEWWG"][..]),
        ("four_square NiriDesk:OmniRay Rust + GTK4", "enc", "UPTQBPAZ", 8, &["NiriDesk", "OmniRay", "Rust", "GTK4"][..]),
        ("four_square dec NiriDesk:OmniRay UPTQBPAZ", "dec", "RUSTGTKX", 8, &["NiriDesk", "OmniRay", "UPTQBPAZ"][..]),
        ("four_square JACK:JUMPER J", "enc", "FY", 2, &["JACK", "JUMPER"][..]),
        ("four_square dec JACK:JUMPER FY", "dec", "IX", 2, &["JACK", "JUMPER", "FY"][..]),
        ("four_square ALPHA:OMEGA Hello café☕", "enc", "GEIIMGAB", 8, &["ALPHA", "OMEGA", "Hello", "caf"][..]),
        ("four_square SECRET:CIPHER ODD", "enc", "LHCY", 4, &["SECRET", "CIPHER", "ODD"][..]),
        ("four_square dec SECRET:CIPHER LHCY", "dec", "ODDX", 4, &["SECRET", "CIPHER", "LHCY"][..]),
        ("four_square Z:Z Q", "enc", "RU", 2, &[][..]),
        ("four_square dec Z:Z RU", "dec", "QX", 2, &[][..]),
    ] {
        let sub = format!("Four-Square · {mode} · {out_len} letters");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong four_square output for '{q}'");
            assert_subtitle_exact(q, &eval, &sub);
            assert_no_echo(q, &eval, forbidden);
        }
    }
    let max_key_q = format!("four_square {}:{} AB", "A".repeat(MAX_V40_KEY_CHARS), "Z".repeat(MAX_V40_KEY_CHARS));
    let max_key_eval = assert_calc_top(&model, &max_key_q);
    assert_eq!(max_key_eval.primary_output, "BZ");
    assert_subtitle_exact(&max_key_q, &max_key_eval, "Four-Square · enc · 2 letters");
    let max_text_q = format!("four_square A:A {}", "A".repeat(MAX_V40_TEXT_CHARS));
    let max_text_eval = assert_calc_top(&model, &max_text_q);
    assert_eq!(max_text_eval.primary_output, "A".repeat(MAX_V40_TEXT_CHARS));
    assert_subtitle_exact(&max_text_q, &max_text_eval, "Four-Square · enc · 512 letters");
}

#[test]
fn omniray_v40_straddling_enc_dec_user_order_and_escape_digits() {
    let model = mk_test_shell_model(Vec::new());
    for (q, mode, cols, want_out, count, unit_sg, unit_pl, forbidden) in [
        ("straddling ESTONIAR:2,6 ATTACK.AT/DAWN", "enc", "2,6", "83382127688369228645", 20, "digit", "digits", &["ESTONIAR", "ATTACK", "DAWN"][..]),
        ("STRADDLING ENCODE ESTONIAR:2,6 attack . at / dawn!", "enc", "2,6", "83382127688369228645", 20, "digit", "digits", &["ESTONIAR", "attack", "dawn"][..]),
        ("straddling dec ESTONIAR:2,6 83382127688369228645", "dec", "2,6", "ATTACK.AT/DAWN", 14, "char", "chars", &["ESTONIAR", "83382127688369228645"][..]),
        ("straddling decode ESTONIAR:2,6   83382127688369228645  ", "dec", "2,6", "ATTACK.AT/DAWN", 14, "char", "chars", &["ESTONIAR", "83382127688369228645"][..]),
        // Swapped (c1, c2) = (6, 2) preserves user row order rather than sorting ascending.
        ("straddling ESTONIAR:6,2 ATTACK.AT/DAWN", "enc", "6,2", "83386167288329628245", 20, "digit", "digits", &["ESTONIAR", "ATTACK", "DAWN"][..]),
        ("straddling dec ESTONIAR:6,2 83386167288329628245", "dec", "6,2", "ATTACK.AT/DAWN", 14, "char", "chars", &["ESTONIAR", "83386167288329628245"][..]),
        ("straddling NiriDesk:3,7 Hello, World! / 2026.", "enc", "3,7", "345363638743823647978", 21, "digit", "digits", &["NiriDesk", "Hello", "World"][..]),
        ("straddling dec NiriDesk:3,7 345363638743823647978", "dec", "3,7", "HELLOWORLD/.", 12, "char", "chars", &["NiriDesk", "345363638743823647978"][..]),
        ("straddling SECRET:0,9 a/b.z", "enc", "0,9", "69979897", 8, "digit", "digits", &["SECRET"][..]),
        ("straddling dec SECRET:0,9 69979897", "dec", "0,9", "A/B.Z", 5, "char", "chars", &["SECRET", "69979897"][..]),
        ("straddling ALPHA:1,4 café☕+rust.", "enc", "1,4", "70101942404148", 14, "digit", "digits", &["ALPHA", "caf", "rust"][..]),
        ("straddling dec ALPHA:1,4 70101942404148", "dec", "1,4", "CAFRUST.", 8, "char", "chars", &["ALPHA", "70101942404148"][..]),
        ("straddling Z:8,9 ./", "enc", "8,9", "9899", 4, "digit", "digits", &["Z"][..]),
        ("straddling dec Z:8,9 9899", "dec", "8,9", "./", 2, "char", "chars", &["Z", "9899"][..]),
        ("straddling KEY:3,7 E", "enc", "3,7", "1", 1, "digit", "digits", &["KEY"][..]),
        ("straddling dec KEY:3,7 1", "dec", "3,7", "E", 1, "char", "chars", &["KEY"][..]),
        ("straddling ESTONIAR:2,6 R", "enc", "2,6", "9", 1, "digit", "digits", &["ESTONIAR"][..]),
        ("straddling dec ESTONIAR:2,6 9", "dec", "2,6", "R", 1, "char", "chars", &["ESTONIAR", "9"][..]),
        ("straddling A:0,1 A", "enc", "0,1", "2", 1, "digit", "digits", &[][..]),
        ("straddling dec A:0,1 2", "dec", "0,1", "A", 1, "char", "chars", &[][..]),
    ] {
        let noun = if count == 1 { unit_sg } else { unit_pl };
        let sub = format!("Straddling · {mode} · {cols} · {count} {noun}");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong straddling output for '{q}'");
            assert_subtitle_exact(q, &eval, &sub);
            assert_no_echo(q, &eval, forbidden);
        }
    }
    let max_key_q = format!("straddling {}:3,7 A", "A".repeat(MAX_V40_KEY_CHARS));
    let max_key_eval = assert_calc_top(&model, &max_key_q);
    assert_eq!(max_key_eval.primary_output, "0");
    assert_subtitle_exact(&max_key_q, &max_key_eval, "Straddling · enc · 3,7 · 1 digit");
    let max_enc_q = format!("straddling A:3,7 {}", "A".repeat(MAX_V40_TEXT_CHARS));
    let max_enc_eval = assert_calc_top(&model, &max_enc_q);
    assert_eq!(max_enc_eval.primary_output, "0".repeat(MAX_V40_TEXT_CHARS));
    assert_subtitle_exact(&max_enc_q, &max_enc_eval, "Straddling · enc · 3,7 · 512 digits");
    let max_dec_q = format!("straddling dec A:3,7 {}", "0".repeat(MAX_V40_TEXT_CHARS));
    let max_dec_eval = assert_calc_top(&model, &max_dec_q);
    assert_eq!(max_dec_eval.primary_output, "A".repeat(MAX_V40_TEXT_CHARS));
    assert_subtitle_exact(&max_dec_q, &max_dec_eval, "Straddling · dec · 3,7 · 512 chars");
}

#[test]
fn omniray_v40_bare_keywords_never_hijack_and_modes_stay_isolated() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("caesar", "caesar", "shift"),
        mk_test_desktop_app("four_square", "four_square", "digraph"),
        mk_test_desktop_app("straddling", "straddling", "checkerboard"),
    ]);
    for bare in [
        "caesar", "caesar   ", "CAESAR",
        "four_square", "four_square   ", "FOUR_SQUARE",
        "straddling", "straddling   ", "STRADDLING",
    ] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "bare '{bare}' emitted Calc: {hits:?}");
        let expected_name = bare.trim().to_ascii_lowercase();
        assert!(
            matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected app '{expected_name}' #1 for bare '{bare}', got {hits:?}"
        );
    }
    for palette_q in ["caesar", "four_square", "straddling"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(!cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "palette leaked Calc for '{palette_q}'");
    }
    for (q, want_out) in [
        ("caesar 3 Hello, World!", "Khoor, Zruog!"),
        ("four_square EXAMPLE:KEYWORD HELPMEOBIWANKENOBI", "FYNFNEHWBXAFFOKHMD"),
        ("straddling ESTONIAR:2,6 ATTACK.AT/DAWN", "83382127688369228645"),
    ] {
        assert_eq!(assert_eq_mode_calc_top(&model, q).primary_output, want_out);
        let clip_hits = build_omni_items(&model, OmniMode::Clipboard, q);
        assert!(!clip_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "clipboard leaked Calc for '{q}'");
        for prefix in [">", ":", ";", ".", "!"] {
            let prefixed = format!("{prefix}{q}");
            let hits = build_omni_items(&model, OmniMode::Apps, &prefixed);
            assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "prefix '{prefix}' leaked Calc for '{prefixed}'");
        }
    }
}

#[test]
fn omniray_v40_unicode_whitespace_never_panics_and_math_stays_intact() {
    let model = mk_test_shell_model(Vec::new());
    for harmless in [
        "foo\u{3000}bar", "foo\u{00A0}bar",
        "caesar\u{3000}", "caesar\u{00A0}",
        "four_square\u{3000}", "four_square\u{00A0}",
        "straddling\u{3000}", "straddling\u{00A0}",
        "four_square dec EXAMPLE:KEYWORD FY\u{3000}NF",
        "straddling dec ESTONIAR:2,6 83\u{3000}38",
    ] {
        assert_no_calc_in_apps_or_eq(&model, harmless, "Unicode whitespace split must not panic");
    }
    let math_eval = assert_eq_mode_calc_top(&model, "1+1");
    assert_eq!(math_eval.primary_output, "2");
    assert_eq!(math_eval.subtitle, "HEX 0x2 · OCT 0o2 · BIN 0b10");
}

#[test]
fn omniray_v40_rejects_malformed_bidi_control_nbsp_and_oversized() {
    let model = mk_test_shell_model(Vec::new());
    let big_v40 = "A".repeat(OVERSIZED_V40_CHARS);
    let big_key = "A".repeat(OVERSIZED_V40_KEY_CHARS);
    let big_digits = "0".repeat(OVERSIZED_V40_CHARS);
    let big_max = "A".repeat(OVERSIZED_LEN);
    let oversized = [
        format!("caesar 3 {big_v40}"), format!("caesar 3 {big_max}"),
        format!("four_square {big_key}:AB HI"), format!("four_square AB:{big_key} HI"),
        format!("four_square AB:CD {big_v40}"), format!("four_square AB:CD {big_max}"),
        format!("straddling {big_key}:3,7 A"), format!("straddling A:3,7 {big_v40}"),
        format!("straddling A:3,7 {big_max}"), format!("straddling dec A:3,7 {big_digits}"),
    ];
    for bad_q in [
        // caesar
        "caesar", "caesar   ", "caesar 3", "caesar enc 3", "caesar dec 3",
        "caesar 26 ABC", "caesar -26 ABC", "caesar 99 ABC", "caesar 100 ABC", "caesar 003 ABC",
        "caesar ++3 ABC", "caesar +-3 ABC", "caesar + ABC", "caesar - ABC",
        "caesar 3a ABC", "caesar café ABC",
        "caesar 3 HI\u{00A0}GO", "caesar \u{00A0}3 HI", "caesar 3 HI\x1b", "caesar 3 HI\x07",
        "caesar 3 HI\u{0000}", "caesar \u{009B}3 HI", "caesar 3 HI\tGO", "caesar 3 HI\nGO",
        // four_square
        "four_square", "four_square   ", "four_square K1:K2", "four_square enc K1:K2",
        "four_square dec A:B", "four_square AB HELLO", "four_square :KEY HELLO",
        "four_square KEY: HELLO", "four_square A:B:C HELLO", "four_square A1:B HELLO",
        "four_square A:B1 HELLO", "four_square A!:B HELLO", "four_square café:B HELLO",
        "four_square A:B 12345", "four_square A:B !!!", "four_square A:B 你好",
        "four_square dec A:B C", "four_square dec A:B CDE", "four_square dec A:B CD EF",
        "four_square dec A:B IJ", "four_square dec A:B ij", "four_square dec A:B AB12",
        "four_square dec A:B ABÉF", "four_square A:B HI\u{00A0}GO", "four_square A\u{00A0}B:C HI",
        "four_square A:B HI\x1b", "four_square A:B HI\x07", "four_square A:B HI\u{0000}",
        "four_square \u{009B}A:B HI", "four_square A:B HI\tGO", "four_square A:B HI\nGO",
        // straddling
        "straddling", "straddling   ", "straddling KEY:2,6", "straddling enc KEY:2,6",
        "straddling dec KEY:2,6", "straddling KEY26 A", "straddling :2,6 A", "straddling KEY: A",
        "straddling A:B:2,6 A", "straddling KEY:26 A", "straddling KEY:2,6,8 A",
        "straddling KEY:2,2 A", "straddling KEY:12,3 A", "straddling KEY:a,b A",
        "straddling KEY:+1,2 A", "straddling KEY:-1,2 A", "straddling KEY1:2,6 A",
        "straddling KEY!:2,6 A", "straddling café:2,6 A",
        "straddling KEY:2,6 12345", "straddling KEY:2,6 !!!", "straddling KEY:2,6 你好",
        "straddling dec KEY:2,6 abc", "straddling dec KEY:2,6 +12", "straddling dec KEY:2,6 1 2",
        "straddling dec ESTONIAR:2,6 2", "straddling dec ESTONIAR:2,6 6",
        "straddling dec ESTONIAR:2,6 82", "straddling dec ESTONIAR:2,6 86",
        "straddling KEY:2,6 A\u{00A0}B", "straddling K\u{00A0}EY:2,6 A",
        "straddling KEY:2,6 A\x1b", "straddling KEY:2,6 A\x07", "straddling KEY:2,6 A\u{0000}",
        "straddling \u{009B}KEY:2,6 A", "straddling KEY:2,6 A\tB", "straddling KEY:2,6 A\nB",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed v40 query must not emit Calc");
    }
    for bidi in BIDI_17 {
        for q in [
            format!("caesar 3 A{bidi}B"),
            format!("four_square A{bidi}B:CD HI"),
            format!("straddling KEY:2,6 A{bidi}B"),
        ] {
            assert_no_calc_in_apps_or_eq(&model, &q, "Bidi/invisible scalar must be rejected");
        }
    }
    for q in &oversized {
        assert_no_calc_in_apps_or_eq(&model, q, "oversized v40 query must not emit Calc");
    }
}

#[test]
fn omniray_v40_outputs_pass_single_language_purity_in_both_locales() {
    let mut model = mk_test_shell_model(Vec::new());
    let queries = [
        "caesar 3 Hello, World!",
        "caesar dec 3 Khoor, Zruog!",
        "caesar 1 z",
        "four_square EXAMPLE:KEYWORD HELPMEOBIWANKENOBI",
        "four_square dec EXAMPLE:KEYWORD FYNFNEHWBXAFFOKHMD",
        "four_square Z:Z Q",
        "straddling ESTONIAR:2,6 ATTACK.AT/DAWN",
        "straddling dec ESTONIAR:2,6 83382127688369228645",
        "straddling KEY:3,7 E",
        "straddling dec KEY:3,7 1",
    ];
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        model.snapshot.locale = loc;
        for q in queries {
            let eval = assert_calc_top(&model, q);
            assert_eq!(validate_single_language_copy(UiLocale::EnUs, &eval.primary_output), Ok(()),
                "primary_output failed EnUs purity under {loc:?} for '{q}': {:?}", eval.primary_output);
            assert_eq!(validate_single_language_copy(UiLocale::EnUs, &eval.subtitle), Ok(()),
                "subtitle failed EnUs purity under {loc:?} for '{q}': {:?}", eval.subtitle);
        }
    }
}
