//! End-to-end Omni-Ray query, bare-word anti-hijack, Unicode whitespace, locale purity,
//! forbidden-word collision audit, and safety tests for `omniray_dev` v42 offline utilities
//! (`rle`, `bencode`, `lrc`).
//!
//! ## Integration Alignment Notes (for merge with `ap09` backend)
//! - Exact subtitles (ASCII-safe `·` separator, zero raw payload echo):
//!   - `rle`: `RLE · {enc|dec} · {runs} {run|runs} · {in_chars} -> {out_chars}` (strict ASCII letters).
//!   - `bencode`: `Bencode · {enc|dec} · int` or `Bencode · {enc|dec} · {n}B str`.
//!   - `lrc`: `LRC · {n}B · dec={lrc} · XOR=0x{bcc:02X}` (output `0x{lrc:02X}`).
//! - Caps: `MAX_V42_TEXT_CHARS = 512` (`513` and `4097` rejected); controls, `\u{00A0}`, and the
//!   canonical 17 Bidi/invisible scalars rejected BEFORE trimming.
//! - Optional case-insensitive mode consumed only when followed by whitespace + non-empty payload:
//!   - `rle` / `bencode`: `enc`/`encode`/`dec`/`decode` (default `enc`).
//!   - `lrc`: `text`/`hex` (default `text`).

use niridesk_design::validate_single_language_copy;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

// Matches `niridesk_sys::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES` (4096) + 1.
const OVERSIZED_LEN: usize = 4097;
// Matches v42 spec caps: payload 512 chars (+1), hex 1024 digits (+2).
const MAX_V42_TEXT_CHARS: usize = 512;
const OVERSIZED_V42_CHARS: usize = 513;

const BIDI_17: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

// Mirror of `niridesk_design::i18n::allowlist` forbidden meta phrases (module-private there).
const FORBIDDEN_META_CJK: &[&str] = &["取代", "旧面板", "非单纯换色", "零子进程", "旧版"];
const FORBIDDEN_META_ASCII_LOWER: &[&str] = &[
    "ext-session-lock", "domain 01", "domain 02", "domain 03", "domain 04", "domain 05",
    "domain 06", "domain 07", "domain 08", "domain 09", "domain 10", "01 blueprint",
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
    assert!(eval.color.is_none(), "offline v42 tool '{query}' must not emit a color swatch");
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
fn omniray_v42_rle_enc_dec_ascii_letters_and_boundaries() {
    let model = mk_test_shell_model(Vec::new());
    for (q, mode, want_out, runs, in_c, out_c, forbidden) in [
        ("rle A", "enc", "1A", 1, 1, 2, &[][..]),
        ("rle AAABBC", "enc", "3A2B1C", 3, 6, 6, &["AAABBC"][..]),
        ("RLE ENCODE aaabbbcccc", "enc", "3a3b4c", 3, 10, 6, &["aaabbb"][..]),
        ("rle HelloWorld", "enc", "1H1e2l1o1W1o1r1l1d", 9, 10, 18, &["Hello", "World"][..]),
        ("rle enc", "enc", "1e1n1c", 3, 3, 6, &[][..]),
        ("rle dec", "enc", "1d1e1c", 3, 3, 6, &[][..]),
        ("rle enc AABB", "enc", "2A2B", 2, 4, 4, &["AABB"][..]),
        ("rle dec 1A", "dec", "A", 1, 2, 1, &["1A"][..]),
        ("rle decode 3A2B1C", "dec", "AAABBC", 3, 6, 6, &["3A2B1C"][..]),
        ("rle dec 10a2Z", "dec", "aaaaaaaaaaZZ", 2, 5, 12, &["10a2Z"][..]),
        ("rle dec   3a2b   ", "dec", "aaabb", 2, 4, 5, &["3a2b"][..]),
    ] {
        let noun = if runs == 1 { "run" } else { "runs" };
        let sub = format!("RLE · {mode} · {runs} {noun} · {in_c} -> {out_c}");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong rle output for '{q}'");
            assert_subtitle_exact(q, &eval, &sub);
            assert_subtitle_no_echo(q, &eval, forbidden);
        }
    }
    let enc_max = assert_calc_top(&model, &format!("rle {}", "A".repeat(MAX_V42_TEXT_CHARS)));
    assert_eq!(enc_max.primary_output, "512A");
    assert_subtitle_exact("rle 512A", &enc_max, "RLE · enc · 1 run · 512 -> 4");
    let enc_alt = assert_calc_top(&model, &format!("rle {}", "AB".repeat(256)));
    assert_eq!(enc_alt.primary_output, "1A1B".repeat(256));
    assert_subtitle_exact("rle 256*AB", &enc_alt, "RLE · enc · 512 runs · 512 -> 1024");
    let dec_max = assert_calc_top(&model, "rle dec 512A");
    assert_eq!(dec_max.primary_output, "A".repeat(MAX_V42_TEXT_CHARS));
    assert_subtitle_exact("rle dec 512A", &dec_max, "RLE · dec · 1 run · 4 -> 512");
    let dec_alt = assert_calc_top(&model, &format!("rle dec {}", "1A".repeat(256)));
    assert_eq!(dec_alt.primary_output, "A".repeat(256));
    assert_subtitle_exact("rle dec 256*1A", &dec_alt, "RLE · dec · 256 runs · 512 -> 256");
}

#[test]
fn omniray_v42_bencode_enc_dec_canonical_int_and_utf8_str() {
    let model = mk_test_shell_model(Vec::new());
    for (q, mode, want_out, want_kind, forbidden) in [
        ("bencode 0", "enc", "i0e", "int".to_string(), &[][..]),
        ("bencode 42", "enc", "i42e", "int".to_string(), &["42"][..]),
        ("bencode -42", "enc", "i-42e", "int".to_string(), &["-42"][..]),
        ("BENCODE ENCODE 9223372036854775807", "enc", "i9223372036854775807e", "int".to_string(), &["9223372"][..]),
        ("bencode -9223372036854775808", "enc", "i-9223372036854775808e", "int".to_string(), &["9223372"][..]),
        ("bencode 007", "enc", "3:007", "3B str".to_string(), &["007"][..]),
        ("bencode -0", "enc", "2:-0", "2B str".to_string(), &["-0"][..]),
        ("bencode +42", "enc", "3:+42", "3B str".to_string(), &["+42"][..]),
        ("bencode Hello", "enc", "5:Hello", "5B str".to_string(), &["Hello"][..]),
        ("bencode café", "enc", "5:café", "5B str".to_string(), &["café"][..]),
        ("bencode 你好", "enc", "6:你好", "6B str".to_string(), &["你好"][..]),
        ("bencode 🦀", "enc", "4:🦀", "4B str".to_string(), &["🦀"][..]),
        ("bencode enc", "enc", "3:enc", "3B str".to_string(), &["3:enc"][..]),
        ("bencode decode", "enc", "6:decode", "6B str".to_string(), &["decode"][..]),
        ("bencode enc 42", "enc", "i42e", "int".to_string(), &["42"][..]),
        ("bencode dec i0e", "dec", "0", "int".to_string(), &["i0e"][..]),
        ("bencode decode i42e", "dec", "42", "int".to_string(), &["i42e"][..]),
        ("bencode dec i-42e", "dec", "-42", "int".to_string(), &["i-42e"][..]),
        ("bencode dec i9223372036854775807e", "dec", "9223372036854775807", "int".to_string(), &["9223372"][..]),
        ("bencode dec i-9223372036854775808e", "dec", "-9223372036854775808", "int".to_string(), &["9223372"][..]),
        ("bencode dec 5:Hello", "dec", "Hello", "5B str".to_string(), &["Hello"][..]),
        ("bencode dec 5:café", "dec", "café", "5B str".to_string(), &["café"][..]),
        ("bencode dec 6:你好", "dec", "你好", "6B str".to_string(), &["你好"][..]),
        ("bencode dec 4:🦀", "dec", "🦀", "4B str".to_string(), &["🦀"][..]),
        ("bencode dec   5:Hello   ", "dec", "Hello", "5B str".to_string(), &["Hello"][..]),
        ("bencode dec 5:a:b:c", "dec", "a:b:c", "5B str".to_string(), &["a:b:c"][..]),
    ] {
        let sub = format!("Bencode · {mode} · {want_kind}");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong bencode output for '{q}'");
            assert_subtitle_exact(q, &eval, &sub);
            assert_subtitle_no_echo(q, &eval, forbidden);
        }
    }
    let cjk = assert_calc_top(&model, "bencode dec 6:你好");
    assert_no_echo("bencode dec 6:你好", &cjk, &["6:"]);
    let max_a = "A".repeat(MAX_V42_TEXT_CHARS);
    let eval_max = assert_calc_top(&model, &format!("bencode {max_a}"));
    assert_eq!(eval_max.primary_output, format!("512:{max_a}"));
    assert_subtitle_exact("bencode 512A", &eval_max, "Bencode · enc · 512B str");
    let emoji_512 = "😀".repeat(MAX_V42_TEXT_CHARS);
    let eval_emoji = assert_calc_top(&model, &format!("bencode {emoji_512}"));
    assert_eq!(eval_emoji.primary_output, format!("2048:{emoji_512}"));
    assert_subtitle_exact("bencode 512😀", &eval_emoji, "Bencode · enc · 2048B str");
    let body_508 = "A".repeat(508);
    let eval_dec_512 = assert_calc_top(&model, &format!("bencode dec 508:{body_508}"));
    assert_eq!(eval_dec_512.primary_output, body_508);
    assert_subtitle_exact("bencode dec 508A", &eval_dec_512, "Bencode · dec · 508B str");
}

#[test]
fn omniray_v42_lrc_text_and_hex_checksum_and_bcc() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, n_bytes, lrc_dec, bcc_hex, forbidden) in [
        ("lrc A", "0xBF", 1, 191, "0x41", &[][..]),
        ("lrc text A", "0xBF", 1, 191, "0x41", &[][..]),
        ("lrc AB", "0x7D", 2, 125, "0x03", &["AB"][..]),
        ("lrc hello", "0xEC", 5, 236, "0x62", &["hello"][..]),
        ("lrc 你好", "0x78", 6, 120, "0x04", &["你好"][..]),
        ("lrc text", "0x3B", 4, 59, "0x1D", &["text"][..]),
        ("lrc hex", "0xBB", 3, 187, "0x75", &["hex"][..]),
        ("lrc hex 00", "0x00", 1, 0, "0x00", &[][..]),
        ("lrc hex 01 02 03", "0xFA", 3, 250, "0x00", &["01 02 03"][..]),
        ("LRC HEX 0a:0b:0c", "0xDF", 3, 223, "0x0D", &["0a:0b"][..]),
        ("lrc hex deadbeef", "0xC8", 4, 200, "0x22", &["deadbeef"][..]),
        ("lrc hex ff 01", "0x00", 2, 0, "0xFE", &["ff 01"][..]),
        ("lrc hex   41 42   ", "0x7D", 2, 125, "0x03", &["41 42"][..]),
    ] {
        let sub = format!("LRC · {n_bytes}B · dec={lrc_dec} · XOR={bcc_hex}");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong lrc output for '{q}'");
            assert_subtitle_exact(q, &eval, &sub);
            assert_no_echo(q, &eval, forbidden);
        }
    }
    let eval_text_512 = assert_calc_top(&model, &format!("lrc {}", "A".repeat(MAX_V42_TEXT_CHARS)));
    assert_eq!(eval_text_512.primary_output, "0x00");
    assert_subtitle_exact("lrc 512A", &eval_text_512, "LRC · 512B · dec=0 · XOR=0x00");
    let eval_hex_512 = assert_calc_top(&model, &format!("lrc hex {}", "01".repeat(MAX_V42_TEXT_CHARS)));
    assert_eq!(eval_hex_512.primary_output, "0x00");
    assert_subtitle_exact("lrc hex 512B", &eval_hex_512, "LRC · 512B · dec=0 · XOR=0x00");
}

#[test]
fn omniray_v42_bare_keywords_never_hijack_modes_isolated_and_collision_audit() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("rle", "rle", "run-length"),
        mk_test_desktop_app("bencode", "bencode", "bittorrent"),
        mk_test_desktop_app("lrc", "lrc", "checksum"),
    ]);
    for bare in ["rle", "rle   ", "RLE", "bencode", "bencode   ", "BENCODE", "lrc", "lrc   ", "LRC"] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "bare '{bare}' emitted Calc: {hits:?}");
        let expected_name = bare.trim().to_ascii_lowercase();
        assert!(
            matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected app '{expected_name}' #1 for bare '{bare}', got {hits:?}"
        );
    }
    for kw in ["rle", "bencode", "lrc"] {
        let cmd_hits = query_command_palette_only(kw);
        assert!(!cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "palette leaked Calc for '{kw}'");
        assert!(!OS_ACTIONS.iter().any(|a| a.id.eq_ignore_ascii_case(kw)), "OS action ID collision: '{kw}'");
        assert!(!STUDIO_SETTINGS.iter().any(|s| s.card_id.eq_ignore_ascii_case(kw)), "Studio setting ID collision: '{kw}'");
        for phrase in FORBIDDEN_META_ASCII_LOWER {
            assert!(!kw.contains(phrase), "keyword '{kw}' collides with forbidden meta '{phrase}'");
        }
    }
    for (q, want_out) in [
        ("rle AAABBC", "3A2B1C"),
        ("bencode 42", "i42e"),
        ("lrc hex 01 02 03", "0xFA"),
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
fn omniray_v42_unicode_whitespace_never_panics_and_math_stays_intact() {
    let model = mk_test_shell_model(Vec::new());
    for harmless in [
        "rle\u{3000}", "rle\u{00A0}",
        "bencode\u{3000}", "bencode\u{00A0}",
        "lrc\u{3000}", "lrc\u{00A0}",
        "rle dec 3\u{3000}A",
        "bencode dec 3:a\u{3000}b",
        "lrc hex 01\u{3000}02",
        "lrc hex 01\u{00A0}02",
    ] {
        assert_no_calc_in_apps_or_eq(&model, harmless, "Unicode whitespace split must not panic");
    }
    let math_eval = assert_eq_mode_calc_top(&model, "1+1");
    assert_eq!(math_eval.primary_output, "2");
    assert_eq!(math_eval.subtitle, "HEX 0x2 · OCT 0o2 · BIN 0b10");
}

#[test]
fn omniray_v42_rejects_malformed_bidi_control_nbsp_and_oversized() {
    let model = mk_test_shell_model(Vec::new());
    let big_v42 = "A".repeat(OVERSIZED_V42_CHARS);
    let big_max = "A".repeat(OVERSIZED_LEN);
    let oversized = [
        format!("rle {big_v42}"), format!("rle {big_max}"),
        "rle dec 513A".to_string(), format!("rle dec {}", "1A".repeat(257)),
        format!("rle dec {big_max}"),
        format!("bencode {big_v42}"), format!("bencode {big_max}"),
        format!("bencode dec 509:{}", "A".repeat(509)),
        format!("bencode dec 4097:{big_max}"),
        format!("lrc {big_v42}"), format!("lrc {big_max}"),
        format!("lrc hex {}", "01".repeat(OVERSIZED_V42_CHARS)),
        format!("lrc hex {big_max}"),
    ];
    for bad_q in [
        // rle
        "rle", "rle   ", "rle A1", "rle A B", "rle café", "rle 你好", "rle !!!",
        "rle dec 0A", "rle dec 01A", "rle dec 1000A", "rle dec 3", "rle dec 3A2",
        "rle dec A", "rle dec 3A 2B", "rle dec 3!", "rle dec -3A", "rle dec +3A",
        "rle A\u{00A0}B", "rle dec 1\u{00A0}A", "rle A\x1b", "rle A\x07", "rle A\u{0000}",
        "rle \u{009B}A", "rle A\tB", "rle A\nB", "rle dec 1\tA", "rle dec 1\nA",
        // bencode
        "bencode", "bencode   ",
        "bencode dec i-0e", "bencode dec i01e", "bencode dec i00e", "bencode dec i+1e",
        "bencode dec ie", "bencode dec i9223372036854775808e", "bencode dec i-9223372036854775809e",
        "bencode dec i12", "bencode dec i12ee",
        "bencode dec 0:", "bencode dec 05:Hello", "bencode dec :abc", "bencode dec 10000:a",
        "bencode dec +5:Hello", "bencode dec -5:Hello", "bencode dec 5 Hello",
        "bencode dec 4:Hello", "bencode dec 6:Hello", "bencode dec 4:café", "bencode dec 6:café",
        "bencode A\u{00A0}B", "bencode dec 3:a\u{00A0}b", "bencode A\x1b", "bencode A\x07",
        "bencode A\u{0000}", "bencode \u{009B}A", "bencode A\tB", "bencode A\nB",
        // lrc
        "lrc", "lrc   ",
        "lrc hex 0", "lrc hex 123", "lrc hex GG", "lrc hex 0x41", "lrc hex 41-42",
        "lrc hex :::",
        "lrc A\u{00A0}B", "lrc hex 01\u{00A0}02", "lrc A\x1b", "lrc A\x07",
        "lrc A\u{0000}", "lrc \u{009B}A", "lrc A\tB", "lrc A\nB",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed v42 query must not emit Calc");
    }
    for bidi in BIDI_17 {
        for q in [
            format!("rle A{bidi}B"),
            format!("rle dec 1A{bidi}"),
            format!("bencode A{bidi}B"),
            format!("bencode dec 5:a{bidi}b"),
            format!("lrc A{bidi}B"),
            format!("lrc hex 01{bidi}02"),
        ] {
            assert_no_calc_in_apps_or_eq(&model, &q, "Bidi/invisible scalar must be rejected");
        }
    }
    for q in &oversized {
        assert_no_calc_in_apps_or_eq(&model, q, "oversized v42 query must not emit Calc");
    }
}

#[test]
fn omniray_v42_outputs_pass_single_language_purity_in_both_locales() {
    let mut model = mk_test_shell_model(Vec::new());
    let queries = [
        "rle A", "rle AAABBC", "rle dec 1A", "rle dec 3A2B1C",
        "bencode 42", "bencode café", "bencode dec i-42e", "bencode dec 5:Hello",
        "lrc A", "lrc hello", "lrc hex 01 02 03", "lrc hex deadbeef",
    ];
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        model.snapshot.locale = loc;
        for q in queries {
            let eval = assert_calc_top(&model, q);
            assert_eq!(validate_single_language_copy(UiLocale::EnUs, &eval.primary_output), Ok(()),
                "primary_output failed EnUs purity under {loc:?} for '{q}': {:?}", eval.primary_output);
            assert_eq!(validate_single_language_copy(UiLocale::EnUs, &eval.subtitle), Ok(()),
                "subtitle failed EnUs purity under {loc:?} for '{q}': {:?}", eval.subtitle);
            let sub_low = eval.subtitle.to_ascii_lowercase();
            for phrase in FORBIDDEN_META_CJK {
                assert!(!eval.subtitle.contains(phrase), "subtitle leaked forbidden CJK '{phrase}' for '{q}'");
            }
            for phrase in FORBIDDEN_META_ASCII_LOWER {
                assert!(!sub_low.contains(phrase), "subtitle leaked forbidden ASCII '{phrase}' for '{q}'");
            }
        }
    }
}
