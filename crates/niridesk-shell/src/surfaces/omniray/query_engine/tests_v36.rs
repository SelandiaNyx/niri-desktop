//! End-to-end Omni-Ray query, bare-word anti-hijack, Unicode whitespace, locale purity, and
//! safety tests for `omniray_dev` v36 offline utilities (`rot47`, `affine`, `beaufort`).
//! Verifies exact `OmniEvalResult` outputs, zero raw-input/key echo in subtitles, non-ASCII
//! whitespace non-panic behavior, malformed/Bidi/control/`\u{00A0}`/oversized rejection, and
//! `validate_single_language_copy` purity across both locales.
//!
//! ## Integration Alignment Notes (for merge with `aj09` backend)
//! - Exact subtitle prefixes (ASCII-safe `·` separator, zero raw key/text echo):
//!   - `rot47`: `ROT47 · <n> char(s)` (involutive ASCII 33..=126 +47 mod 94, preserves `' '`).
//!   - `affine`: `Affine · enc|dec · a=<a> b=<b> · <n> letter(s)` (`a` coprime to 26, `b` in `0..=25`).
//!   - `beaufort`: `Beaufort · <n> letter(s) · key <k> letter(s)` (reciprocal `C=(K-P) mod 26`).
//! - Caps: `512` chars per text payload (`513` and `4097` rejected); `beaufort` key `1..=64` chars;
//!   `\u{00A0}`, Bidi, and controls rejected.

use niridesk_design::validate_single_language_copy;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

// Matches `niridesk_sys::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES` (4096) + 1.
const OVERSIZED_LEN: usize = 4097;
// Matches v36 spec caps: text payload 512 chars (+1), beaufort key 64 chars (+1).
const MAX_V36_TEXT_CHARS: usize = 512;
const OVERSIZED_V36_CHARS: usize = 513;
const MAX_BEAUFORT_KEY_CHARS: usize = 64;
const OVERSIZED_BEAUFORT_KEY_CHARS: usize = 65;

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
    assert!(eval.color.is_none(), "offline v36 tool '{query}' must not emit a color swatch");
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

fn assert_subtitle_prefix(query: &str, eval: &OmniEvalResult, expected_prefix: &str) {
    let sub = &eval.subtitle;
    assert!(sub.starts_with(expected_prefix), "subtitle '{sub}' must start with '{expected_prefix}' for '{query}'");
    assert!(sub.contains('·'), "subtitle '{sub}' must use '·' separator for '{query}'");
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
fn omniray_v36_rot47_involutive_ascii_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, chars, forbidden) in [
        ("rot47 Hello, World!", "w6==@[ (@C=5P", 13, &["Hello", "World"][..]),
        ("rot47 w6==@[ (@C=5P", "Hello, World!", 13, &["w6==@[", "(@C=5P"][..]),
        ("ROT47 !~", "PO", 2, &["!~"][..]),
        ("rot47 P O", "! ~", 3, &["P O"][..]),
        ("rot47 a", "2", 1, &["rot47"][..]),
        ("rot47 0123456789", "_`abcdefgh", 10, &["01234", "56789"][..]),
        ("rot47 NiriDesk v36!", "}:C:s6D< GbeP", 13, &["NiriDesk", "v36"][..]),
        (
            "rot47 The Quick Brown Fox Jumps Over The Lazy Dog.",
            r#"%96 "F:4< qC@H? u@I yF>AD ~G6C %96 {2KJ s@8]"#,
            44,
            &["Quick", "Brown", "Jumps"][..],
        ),
    ] {
        let noun = if chars == 1 { "char" } else { "chars" };
        let prefix = format!("ROT47 · {chars} {noun}");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong rot47 output for '{q}'");
            assert_subtitle_prefix(q, &eval, &prefix);
            assert_no_echo(q, &eval, forbidden);
        }
    }
    let secret_q = "rot47 SecretToken!";
    for eval in [assert_calc_top(&model, secret_q), assert_eq_mode_calc_top(&model, secret_q)] {
        assert_no_echo(secret_q, &eval, &["SecretToken", "Secret", "Token"]);
    }
    let max_in = "A".repeat(MAX_V36_TEXT_CHARS);
    let max_q = format!("rot47 {max_in}");
    let max_eval = assert_calc_top(&model, &max_q);
    assert_eq!(max_eval.primary_output, "p".repeat(MAX_V36_TEXT_CHARS));
    assert_subtitle_prefix(&max_q, &max_eval, "ROT47 · 512 chars");
}

#[test]
fn omniray_v36_affine_enc_dec_all_coprime_keys_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, mode, a, b, want_out, letters, forbidden) in [
        ("affine 5:8 AFFINE CIPHER", "enc", 5, 8, "IHHWVC SWFRCP", 12, &["AFFINE", "CIPHER"][..]),
        ("affine enc 5:8 Affine, Cipher! 2026", "enc", 5, 8, "Ihhwvc, Swfrcp! 2026", 12, &["Affine,", "Cipher"][..]),
        ("AFFINE ENCODE 1:3 Hello World", "enc", 1, 3, "Khoor Zruog", 10, &["Hello", "World"][..]),
        ("affine dec 5:8 IHHWVC SWFRCP", "dec", 5, 8, "AFFINE CIPHER", 12, &["IHHWVC", "SWFRCP"][..]),
        ("affine decode 5:8 Ihhwvc, Swfrcp! 2026", "dec", 5, 8, "Affine, Cipher! 2026", 12, &["Ihhwvc", "Swfrcp"][..]),
        ("affine 3:5 a", "enc", 3, 5, "f", 1, &["affine"][..]),
        ("affine 7:11 Zebra-99", "enc", 7, 11, "Ensal-99", 5, &["Zebra"][..]),
        ("affine 9:2 Arch Linux!", "enc", 9, 2, "Czun Xwpab!", 9, &["Arch", "Linux"][..]),
        ("affine 11:4 Wayland", "enc", 11, 4, "Meiverl", 7, &["Wayland"][..]),
        ("affine 15:7 Rust", "enc", 15, 7, "Cvrg", 4, &["Rust"][..]),
        ("affine 17:20 Niri", "enc", 17, 20, "Haxa", 4, &["Niri"][..]),
        ("affine 19:13 Desk", "enc", 19, 13, "Slrv", 4, &["Desk"][..]),
        ("affine 21:6 Test", "enc", 21, 6, "Pmup", 4, &["Test"][..]),
        ("affine 23:1 AbC", "enc", 23, 1, "ByV", 3, &["AbC"][..]),
        ("affine 25:25 Atbash!", "enc", 25, 25, "Zgyzhs!", 6, &["Atbash"][..]),
    ] {
        let noun = if letters == 1 { "letter" } else { "letters" };
        let prefix = format!("Affine · {mode} · a={a} b={b} · {letters} {noun}");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong affine output for '{q}'");
            assert_subtitle_prefix(q, &eval, &prefix);
            assert_no_echo(q, &eval, forbidden);
        }
    }
    // Identity key (a=1, b=0): output equals input, so check subtitle-only non-echo.
    let id_q = "affine 1:0 KeepMe";
    for eval in [assert_calc_top(&model, id_q), assert_eq_mode_calc_top(&model, id_q)] {
        assert_eq!(eval.primary_output, "KeepMe");
        assert_subtitle_prefix(id_q, &eval, "Affine · enc · a=1 b=0 · 6 letters");
        assert_subtitle_no_echo(id_q, &eval, &["KeepMe", "Keep"]);
    }
    // Verify decrypt round-trip for every coprime multiplier mod 26.
    for (a, b, plain, cipher, letters) in [
        (1, 3, "Hello World", "Khoor Zruog", 10),
        (3, 5, "a", "f", 1),
        (5, 8, "AFFINE CIPHER", "IHHWVC SWFRCP", 12),
        (7, 11, "Zebra-99", "Ensal-99", 5),
        (9, 2, "Arch Linux!", "Czun Xwpab!", 9),
        (11, 4, "Wayland", "Meiverl", 7),
        (15, 7, "Rust", "Cvrg", 4),
        (17, 20, "Niri", "Haxa", 4),
        (19, 13, "Desk", "Slrv", 4),
        (21, 6, "Test", "Pmup", 4),
        (23, 1, "AbC", "ByV", 3),
        (25, 25, "Atbash!", "Zgyzhs!", 6),
    ] {
        let dec_q = format!("affine dec {a}:{b} {cipher}");
        let noun = if letters == 1 { "letter" } else { "letters" };
        let prefix = format!("Affine · dec · a={a} b={b} · {letters} {noun}");
        let eval = assert_calc_top(&model, &dec_q);
        assert_eq!(eval.primary_output, plain, "affine decrypt mismatch for '{dec_q}'");
        assert_subtitle_prefix(&dec_q, &eval, &prefix);
    }
    let secret_q = "affine 5:8 TopSecretMsg";
    for eval in [assert_calc_top(&model, secret_q), assert_eq_mode_calc_top(&model, secret_q)] {
        assert_no_echo(secret_q, &eval, &["TopSecretMsg", "TopSecret", "Secret"]);
    }
    let max_q = format!("affine 1:1 {}", "A".repeat(MAX_V36_TEXT_CHARS));
    let max_eval = assert_calc_top(&model, &max_q);
    assert_eq!(max_eval.primary_output, "B".repeat(MAX_V36_TEXT_CHARS));
    assert_subtitle_prefix(&max_q, &max_eval, "Affine · enc · a=1 b=1 · 512 letters");
}

#[test]
fn omniray_v36_beaufort_reciprocal_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, letters, key_len, forbidden) in [
        (
            "beaufort FORTIFICATION DEFENDTHEEASTWALLOFTHECASTLE",
            "CKMPVCPVWPIWUJOGIUAPVWRIWUUK",
            28,
            13,
            &["FORTIFICATION", "DEFENDTHEEASTWALLOFTHECASTLE"][..],
        ),
        (
            "beaufort FORTIFICATION CKMPVCPVWPIWUJOGIUAPVWRIWUUK",
            "DEFENDTHEEASTWALLOFTHECASTLE",
            28,
            13,
            &["FORTIFICATION", "CKMPVCPVWPIWUJOGIUAPVWRIWUUK"][..],
        ),
        ("beaufort KEY Hello, World! 2026", "Danzq, Cwnnh! 2026", 10, 3, &["KEY", "Hello", "World"][..]),
        ("BEAUFORT key Klfkco kl vkil!", "Attack at dawn!", 12, 3, &["Klfkco", "vkil"][..]),
        ("beaufort A Atbash", "Ahzait", 6, 1, &["Atbash"][..]),
        ("beaufort Z a", "z", 1, 1, &["beaufort"][..]),
        ("beaufort OmniRay Rust + GTK4", "Xsvp + LHO4", 7, 7, &["OmniRay", "Rust", "GTK4"][..]),
        ("beaufort SecretWord TopSecret", "ZqnZarfky", 9, 10, &["SecretWord", "TopSecret", "Secret"][..]),
    ] {
        let l_noun = if letters == 1 { "letter" } else { "letters" };
        let k_noun = if key_len == 1 { "letter" } else { "letters" };
        let prefix = format!("Beaufort · {letters} {l_noun} · key {key_len} {k_noun}");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong beaufort output for '{q}'");
            assert_subtitle_prefix(q, &eval, &prefix);
            assert_no_echo(q, &eval, forbidden);
        }
    }
    // Exact upper bounds: 64-char key and 512-char text accepted.
    let max_key_q = format!("beaufort {} A", "A".repeat(MAX_BEAUFORT_KEY_CHARS));
    let max_key_eval = assert_calc_top(&model, &max_key_q);
    assert_eq!(max_key_eval.primary_output, "A");
    assert_subtitle_prefix(&max_key_q, &max_key_eval, "Beaufort · 1 letter · key 64 letters");
    let max_text_q = format!("beaufort A {}", "A".repeat(MAX_V36_TEXT_CHARS));
    let max_text_eval = assert_calc_top(&model, &max_text_q);
    assert_eq!(max_text_eval.primary_output, "A".repeat(MAX_V36_TEXT_CHARS));
    assert_subtitle_prefix(&max_text_q, &max_text_eval, "Beaufort · 512 letters · key 1 letter");
}

#[test]
fn omniray_v36_bare_keywords_never_hijack_and_modes_stay_isolated() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("rot47", "rot47", "rotate"),
        mk_test_desktop_app("affine", "affine", "cipher"),
        mk_test_desktop_app("beaufort", "beaufort", "reciprocal"),
    ]);
    for bare in [
        "rot47", "rot47   ", "ROT47",
        "affine", "affine   ", "AFFINE",
        "beaufort", "beaufort   ", "BEAUFORT",
    ] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "bare '{bare}' emitted Calc: {hits:?}");
        let expected_name = bare.trim().to_ascii_lowercase();
        assert!(
            matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected app '{expected_name}' #1 for bare '{bare}', got {hits:?}"
        );
    }
    for palette_q in ["rot47", "affine", "beaufort"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(!cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "palette leaked Calc for '{palette_q}'");
    }
    for (q, want_out) in [
        ("rot47 Hello, World!", "w6==@[ (@C=5P"),
        ("affine 5:8 AFFINE CIPHER", "IHHWVC SWFRCP"),
        ("beaufort FORTIFICATION DEFENDTHEEASTWALLOFTHECASTLE", "CKMPVCPVWPIWUJOGIUAPVWRIWUUK"),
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
fn omniray_v36_unicode_whitespace_never_panics_and_math_stays_intact() {
    let model = mk_test_shell_model(Vec::new());
    for harmless in ["foo\u{3000}bar", "foo\u{00A0}bar", "rot47\u{3000}", "affine\u{00A0}", "beaufort\u{3000}"] {
        assert_no_calc_in_apps_or_eq(&model, harmless, "Unicode whitespace split must not panic");
    }
    let math_eval = assert_eq_mode_calc_top(&model, "1+1");
    assert_eq!(math_eval.primary_output, "2");
    assert_eq!(math_eval.subtitle, "HEX 0x2 · OCT 0o2 · BIN 0b10");
}

#[test]
fn omniray_v36_rejects_malformed_bidi_control_nbsp_and_oversized() {
    let model = mk_test_shell_model(Vec::new());
    let big_v36 = "A".repeat(OVERSIZED_V36_CHARS);
    let big_key = "A".repeat(OVERSIZED_BEAUFORT_KEY_CHARS);
    let big_max = "A".repeat(OVERSIZED_LEN);
    let oversized = [
        format!("rot47 {big_v36}"), format!("rot47 {big_max}"),
        format!("affine 5:8 {big_v36}"), format!("affine 5:8 {big_max}"),
        format!("beaufort {big_key} HELLO"), format!("beaufort KEY {big_v36}"),
        format!("beaufort KEY {big_max}"),
    ];
    for bad_q in [
        // rot47
        "rot47", "rot47   ", "rot47 café", "rot47 你好",
        "rot47 HI\u{00A0}GO", "rot47 HE\u{202E}LLO", "rot47 HE\u{200B}LLO",
        "rot47 \u{FEFF}HELLO", "rot47 \u{061C}HELLO",
        "rot47 HELLO\x1b", "rot47 HELLO\x07", "rot47 HELLO\u{0000}",
        "rot47 \u{009B}HELLO", "rot47 HI\tGO", "rot47 HI\nGO",
        // affine
        "affine", "affine   ", "affine 5:8", "affine enc 5:8", "affine dec 5:8",
        "affine 0:1 A", "affine 2:3 A", "affine 4:5 A", "affine 6:7 A",
        "affine 8:9 A", "affine 10:1 A", "affine 12:1 A", "affine 13:1 A",
        "affine 14:1 A", "affine 16:1 A", "affine 18:1 A", "affine 20:1 A",
        "affine 22:1 A", "affine 24:1 A", "affine 26:1 A",
        "affine 5:26 A", "affine 5:99 A",
        "affine +5:8 A", "affine 5:+8 A", "affine -5:8 A", "affine 5:-8 A",
        "affine 5 A", "affine 5: A", "affine :8 A", "affine 5:8:1 A",
        "affine abc:8 A", "affine 5:xyz A",
        "affine 5:8 12345", "affine 5:8 !!!", "affine 5:8 你好",
        "affine 5:8 HI\u{00A0}GO", "affine 5\u{00A0}:8 HI",
        "affine 5:8 H\u{202E}I", "affine 5:8 H\u{200B}I",
        "affine \u{FEFF}5:8 HI", "affine \u{061C}enc 5:8 HI",
        "affine 5:8 HI\x1b", "affine 5:8 HI\x07",
        "affine 5:8 HI\u{0000}", "affine \u{009B}5:8 HI",
        // beaufort
        "beaufort", "beaufort   ", "beaufort KEY", "beaufort KEY   ",
        "beaufort KEY1 HELLO", "beaufort KEY! HELLO", "beaufort café HELLO", "beaufort 123 HELLO",
        "beaufort KEY 12345", "beaufort KEY !!!", "beaufort KEY 你好",
        "beaufort KEY HI\u{00A0}GO", "beaufort K\u{00A0}EY HI",
        "beaufort K\u{202E}EY HI", "beaufort KEY H\u{200B}I",
        "beaufort \u{FEFF}KEY HI", "beaufort \u{061C}KEY HI",
        "beaufort KEY HI\x1b", "beaufort KEY HI\x07",
        "beaufort KEY HI\u{0000}", "beaufort \u{009B}KEY HI",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed v36 query must not emit Calc");
    }
    for q in &oversized {
        assert_no_calc_in_apps_or_eq(&model, q, "oversized v36 query must not emit Calc");
    }
}

#[test]
fn omniray_v36_outputs_pass_single_language_purity_in_both_locales() {
    let mut model = mk_test_shell_model(Vec::new());
    let queries = [
        "rot47 Hello, World!", "rot47 a",
        "affine 5:8 AFFINE CIPHER", "affine dec 5:8 IHHWVC SWFRCP", "affine 3:5 a",
        "beaufort FORTIFICATION DEFENDTHEEASTWALLOFTHECASTLE",
        "beaufort KEY Hello, World! 2026", "beaufort Z a",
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
