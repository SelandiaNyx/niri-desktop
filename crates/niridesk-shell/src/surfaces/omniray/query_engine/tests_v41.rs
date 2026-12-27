//! End-to-end Omni-Ray query, bare-word anti-hijack, Unicode whitespace, locale purity,
//! forbidden-word collision audit, and safety tests for `omniray_dev` v41 offline utilities
//! (`qp`, `netstr`, `a1z26`).
//!
//! ## Integration Alignment Notes (for merge with `ao09` backend)
//! - Exact subtitles (ASCII-safe `·` separator, zero raw payload echo):
//!   - `qp`: `QP · {enc|dec} · {in_bytes}B -> {out_bytes}B` (single-line UTF-8 RFC 2045 QP).
//!   - `netstr`: `Netstring · {enc|dec} · {n}B` (DJB `<byte_len>:<payload>,`, 1..=4 digits).
//!   - `a1z26`: `A1Z26 · {enc|dec} · {total_letters} {letter|letters}` (A=1..Z=26).
//! - Caps: `MAX_V41_TEXT_CHARS = 512` (`513` and `4097` rejected); controls, `\u{00A0}`, and the
//!   canonical 17 Bidi/invisible scalars rejected BEFORE trimming (and in decoded `qp` output).
//! - Optional case-insensitive mode `enc`/`encode`/`dec`/`decode` (consumed only when followed by
//!   whitespace + non-empty payload); default `enc`.

use niridesk_design::validate_single_language_copy;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

// Matches `niridesk_sys::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES` (4096) + 1.
const OVERSIZED_LEN: usize = 4097;
// Matches v41 spec caps: payload 512 chars (+1).
const MAX_V41_TEXT_CHARS: usize = 512;
const OVERSIZED_V41_CHARS: usize = 513;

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
    assert!(eval.color.is_none(), "offline v41 tool '{query}' must not emit a color swatch");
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
fn omniray_v41_qp_enc_dec_utf8_no_wrap_and_mode_default() {
    let model = mk_test_shell_model(Vec::new());
    for (q, mode, want_out, in_b, out_b, forbidden) in [
        ("qp =", "enc", "=3D", 1, 3, &["="][..]),
        ("QP ENCODE a=b c", "enc", "a=3Db c", 5, 7, &["a=b"][..]),
        ("qp Hello, World! = 100%", "enc", "Hello, World! =3D 100%", 20, 22, &["Hello", "World"][..]),
        ("qp café", "enc", "caf=C3=A9", 5, 9, &["café"][..]),
        ("qp 你好", "enc", "=E4=BD=A0=E5=A5=BD", 6, 18, &["你好"][..]),
        ("qp 🦀", "enc", "=F0=9F=A6=80", 4, 12, &["🦀"][..]),
        ("qp enc", "enc", "enc", 3, 3, &[][..]),
        ("qp dec", "enc", "dec", 3, 3, &["dec"][..]),
        ("qp enc Hello", "enc", "Hello", 5, 5, &["Hello"][..]),
        ("qp dec =3D", "dec", "=", 3, 1, &["=3D"][..]),
        ("qp decode =3d", "dec", "=", 3, 1, &["=3d"][..]),
        ("qp dec caf=c3=a9", "dec", "café", 9, 5, &["=c3=a9"][..]),
        ("qp dec =E4=BD=A0=E5=A5=BD", "dec", "你好", 18, 6, &["=E4"][..]),
        ("qp dec =F0=9F=A6=80", "dec", "🦀", 12, 4, &["=F0"][..]),
        ("qp dec Hello=20", "dec", "Hello ", 8, 6, &["=20"][..]),
        ("qp dec =20", "dec", " ", 3, 1, &["=20"][..]),
        ("qp dec a=3Db c=20", "dec", "a=b c ", 10, 6, &["=3D", "=20"][..]),
        ("qp dec Hi there", "dec", "Hi there", 8, 8, &["Hi there"][..]),
        ("qp dec   =3D", "dec", "=", 3, 1, &["=3D"][..]),
    ] {
        let sub = format!("QP · {mode} · {in_b}B -> {out_b}B");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong qp output for '{q}'");
            assert_subtitle_exact(q, &eval, &sub);
            assert_subtitle_no_echo(q, &eval, forbidden);
        }
    }
    // Verify no 76-column soft-wrapping and full multi-byte UTF-8 transform has zero raw echo.
    let cjk = assert_calc_top(&model, "qp 你好");
    assert_no_echo("qp 你好", &cjk, &["你好"]);
    let long_100 = "A".repeat(100);
    let eval_100 = assert_calc_top(&model, &format!("qp {long_100}"));
    assert_eq!(eval_100.primary_output, long_100);
    assert_subtitle_exact("qp 100A", &eval_100, "QP · enc · 100B -> 100B");
    let max_a = "A".repeat(MAX_V41_TEXT_CHARS);
    let eval_max_a = assert_calc_top(&model, &format!("qp {max_a}"));
    assert_eq!(eval_max_a.primary_output, max_a);
    assert_subtitle_exact("qp 512A", &eval_max_a, "QP · enc · 512B -> 512B");
    let eval_max_eq = assert_calc_top(&model, &format!("qp {}", "=".repeat(MAX_V41_TEXT_CHARS)));
    assert_eq!(eval_max_eq.primary_output, "=3D".repeat(MAX_V41_TEXT_CHARS));
    assert_subtitle_exact("qp 512=", &eval_max_eq, "QP · enc · 512B -> 1536B");
    let eval_max_e = assert_calc_top(&model, &format!("qp {}", "é".repeat(MAX_V41_TEXT_CHARS)));
    assert_eq!(eval_max_e.primary_output, "=C3=A9".repeat(MAX_V41_TEXT_CHARS));
    assert_subtitle_exact("qp 512é", &eval_max_e, "QP · enc · 1024B -> 3072B");
    let eval_dec_510 = assert_calc_top(&model, &format!("qp dec {}", "=3D".repeat(170)));
    assert_eq!(eval_dec_510.primary_output, "=".repeat(170));
    assert_subtitle_exact("qp dec 170*=3D", &eval_dec_510, "QP · dec · 510B -> 170B");
    let eval_dec_512 = assert_calc_top(&model, &format!("qp dec {max_a}"));
    assert_eq!(eval_dec_512.primary_output, max_a);
    assert_subtitle_exact("qp dec 512A", &eval_dec_512, "QP · dec · 512B -> 512B");
}

#[test]
fn omniray_v41_netstr_enc_dec_utf8_bytes_and_boundaries() {
    let model = mk_test_shell_model(Vec::new());
    for (q, mode, want_out, n_bytes, forbidden) in [
        ("netstr Hello", "enc", "5:Hello,", 5, &["Hello"][..]),
        ("NETSTR ENCODE a=b:c,d", "enc", "7:a=b:c,d,", 7, &["a=b:c,d"][..]),
        ("netstr 5:Hello,", "enc", "8:5:Hello,,", 8, &["Hello"][..]),
        ("netstr café", "enc", "5:café,", 5, &["café"][..]),
        ("netstr 你好世界", "enc", "12:你好世界,", 12, &["你好世界"][..]),
        ("netstr 🦀", "enc", "4:🦀,", 4, &["🦀"][..]),
        ("netstr enc", "enc", "3:enc,", 3, &["3:enc"][..]),
        ("netstr decode", "enc", "6:decode,", 6, &["decode"][..]),
        ("netstr dec 5:Hello,", "dec", "Hello", 5, &["Hello"][..]),
        ("netstr decode 8:5:Hello,,", "dec", "5:Hello,", 8, &["Hello"][..]),
        ("netstr dec 5:a=b:c,", "dec", "a=b:c", 5, &["a=b:c"][..]),
        ("netstr dec 5:a,b,c,", "dec", "a,b,c", 5, &["a,b,c"][..]),
        ("netstr dec 5:café,", "dec", "café", 5, &["café"][..]),
        ("netstr dec 12:你好世界,", "dec", "你好世界", 12, &["你好世界"][..]),
        ("netstr dec 4:🦀,", "dec", "🦀", 4, &["🦀"][..]),
        ("netstr dec 1:a,", "dec", "a", 1, &["1:a"][..]),
        ("netstr dec 10:HelloRust!,", "dec", "HelloRust!", 10, &["HelloRust"][..]),
    ] {
        let sub = format!("Netstring · {mode} · {n_bytes}B");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong netstr output for '{q}'");
            assert_subtitle_exact(q, &eval, &sub);
            assert_subtitle_no_echo(q, &eval, forbidden);
        }
    }
    let max_a = "A".repeat(MAX_V41_TEXT_CHARS);
    let eval_max_enc = assert_calc_top(&model, &format!("netstr {max_a}"));
    assert_eq!(eval_max_enc.primary_output, format!("512:{max_a},"));
    assert_subtitle_exact("netstr 512A", &eval_max_enc, "Netstring · enc · 512B");
    let emoji_512 = "😀".repeat(MAX_V41_TEXT_CHARS);
    let eval_emoji = assert_calc_top(&model, &format!("netstr {emoji_512}"));
    assert_eq!(eval_emoji.primary_output, format!("2048:{emoji_512},"));
    assert_subtitle_exact("netstr 512😀", &eval_emoji, "Netstring · enc · 2048B");
    // Exact 512-char netstring decode boundary: "507:" (4) + 507 'A' + "," (1) = 512 chars.
    let body_507 = "A".repeat(507);
    let eval_dec_512 = assert_calc_top(&model, &format!("netstr dec 507:{body_507},"));
    assert_eq!(eval_dec_512.primary_output, body_507);
    assert_subtitle_exact("netstr dec 507A", &eval_dec_512, "Netstring · dec · 507B");
}

#[test]
fn omniray_v41_a1z26_enc_dec_words_skip_non_alpha_and_pluralization() {
    let model = mk_test_shell_model(Vec::new());
    for (q, mode, want_out, letters, forbidden) in [
        ("a1z26 Hello, World!", "enc", "8-5-12-12-15 23-15-18-12-4", 10, &["Hello", "World"][..]),
        ("A1Z26 ENCODE 123 hello 456! world", "enc", "8-5-12-12-15 23-15-18-12-4", 10, &["hello", "world"][..]),
        ("a1z26 café Rust!", "enc", "3-1-6 18-21-19-20", 7, &["caf", "Rust"][..]),
        ("a1z26 A-B", "enc", "1-2", 2, &["A-B"][..]),
        ("a1z26 A", "enc", "1", 1, &[][..]),
        ("a1z26 z", "enc", "26", 1, &["z"][..]),
        ("a1z26 enc", "enc", "5-14-3", 3, &[][..]),
        ("a1z26 foo\u{3000}bar", "enc", "6-15-15-2-1-18", 6, &["foo", "bar"][..]),
        ("a1z26 dec 1", "dec", "A", 1, &[][..]),
        ("a1z26 decode 26", "dec", "Z", 1, &[][..]),
        ("a1z26 dec 8-5-12-12-15   23-15-18-12-4", "dec", "HELLO WORLD", 10, &["8-5", "23-15"][..]),
        ("a1z26 dec 14-9-18-9 4-5-19-11", "dec", "NIRI DESK", 8, &["14-9", "4-5"][..]),
    ] {
        let noun = if letters == 1 { "letter" } else { "letters" };
        let sub = format!("A1Z26 · {mode} · {letters} {noun}");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong a1z26 output for '{q}'");
            assert_subtitle_exact(q, &eval, &sub);
            if mode == "enc" {
                assert_no_echo(q, &eval, forbidden);
            } else {
                assert_subtitle_no_echo(q, &eval, forbidden);
            }
        }
    }
    let eval_enc_512 = assert_calc_top(&model, &format!("a1z26 {}", "a".repeat(MAX_V41_TEXT_CHARS)));
    assert_eq!(eval_enc_512.primary_output, std::iter::repeat_n("1", MAX_V41_TEXT_CHARS).collect::<Vec<_>>().join("-"));
    assert_subtitle_exact("a1z26 512a", &eval_enc_512, "A1Z26 · enc · 512 letters");
    // Exact 512-char decode boundary: "1 " * 255 (510 chars) + "26" (2 chars) = 512 chars.
    let dec_512_q = format!("a1z26 dec {}26", "1 ".repeat(255));
    let eval_dec_512 = assert_calc_top(&model, &dec_512_q);
    assert_eq!(eval_dec_512.primary_output, format!("{}Z", "A ".repeat(255)));
    assert_subtitle_exact("a1z26 dec 512", &eval_dec_512, "A1Z26 · dec · 256 letters");
}

#[test]
fn omniray_v41_bare_keywords_never_hijack_modes_isolated_and_collision_audit() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("qp", "qp", "quoted-printable"),
        mk_test_desktop_app("netstr", "netstr", "netstring"),
        mk_test_desktop_app("a1z26", "a1z26", "letter-index"),
    ]);
    for bare in ["qp", "qp   ", "QP", "netstr", "netstr   ", "NETSTR", "a1z26", "a1z26   ", "A1Z26"] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "bare '{bare}' emitted Calc: {hits:?}");
        let expected_name = bare.trim().to_ascii_lowercase();
        assert!(
            matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected app '{expected_name}' #1 for bare '{bare}', got {hits:?}"
        );
    }
    for kw in ["qp", "netstr", "a1z26"] {
        let cmd_hits = query_command_palette_only(kw);
        assert!(!cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "palette leaked Calc for '{kw}'");
        // Forbidden-word collision audit: keywords never collide with existing command/setting IDs
        // or forbidden meta phrases.
        assert!(!OS_ACTIONS.iter().any(|a| a.id.eq_ignore_ascii_case(kw)), "OS action ID collision: '{kw}'");
        assert!(!STUDIO_SETTINGS.iter().any(|s| s.card_id.eq_ignore_ascii_case(kw)), "Studio setting ID collision: '{kw}'");
        for phrase in FORBIDDEN_META_ASCII_LOWER {
            assert!(!kw.contains(phrase), "keyword '{kw}' collides with forbidden meta '{phrase}'");
        }
    }
    for (q, want_out) in [
        ("qp café", "caf=C3=A9"),
        ("netstr Hello", "5:Hello,"),
        ("a1z26 Hello, World!", "8-5-12-12-15 23-15-18-12-4"),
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
fn omniray_v41_unicode_whitespace_never_panics_and_math_stays_intact() {
    let model = mk_test_shell_model(Vec::new());
    for harmless in [
        "foo\u{3000}bar", "foo\u{00A0}bar",
        "qp\u{3000}", "qp\u{00A0}",
        "netstr\u{3000}", "netstr\u{00A0}",
        "a1z26\u{3000}", "a1z26\u{00A0}",
        "qp dec =3\u{3000}D",
        "netstr dec 3:a\u{3000}b,",
        "a1z26 dec 1\u{3000}2",
        "a1z26 dec 1-2\u{3000}3",
    ] {
        assert_no_calc_in_apps_or_eq(&model, harmless, "Unicode whitespace split must not panic");
    }
    let math_eval = assert_eq_mode_calc_top(&model, "1+1");
    assert_eq!(math_eval.primary_output, "2");
    assert_eq!(math_eval.subtitle, "HEX 0x2 · OCT 0o2 · BIN 0b10");
}

#[test]
fn omniray_v41_rejects_malformed_bidi_control_nbsp_and_oversized() {
    let model = mk_test_shell_model(Vec::new());
    let big_v41 = "A".repeat(OVERSIZED_V41_CHARS);
    let big_max = "A".repeat(OVERSIZED_LEN);
    let oversized = [
        format!("qp {big_v41}"), format!("qp {big_max}"),
        format!("qp dec {big_v41}"), format!("qp dec {}", "=3D".repeat(171)),
        format!("netstr {big_v41}"), format!("netstr {big_max}"),
        format!("netstr dec 508:{},", "A".repeat(508)),
        format!("netstr dec 4097:{big_max},"),
        format!("a1z26 {big_v41}"), format!("a1z26 {big_max}"),
        format!("a1z26 dec {}1", "1-".repeat(256)),
        format!("a1z26 dec {big_max}"),
    ];
    for bad_q in [
        // qp
        "qp", "qp   ", "qp dec =", "qp dec =3", "qp dec =3G", "qp dec =GG", "qp dec abc=",
        "qp dec café", "qp dec =FF", "qp dec =C3", "qp dec =E2=82",
        "qp dec =0A", "qp dec =09", "qp dec =00", "qp dec =7F", "qp dec =C2=9B",
        "qp dec =C2=A0", "qp dec =E2=80=8B", "qp dec =EF=BB=BF", "qp dec =E2=80=AE",
        "qp A\u{00A0}B", "qp dec A\u{00A0}B", "qp A\x1b", "qp A\x07", "qp A\u{0000}",
        "qp \u{009B}A", "qp A\tB", "qp A\nB", "qp dec A\tB", "qp dec A\nB",
        // netstr
        "netstr", "netstr   ", "netstr dec 4:Rust", "netstr dec 4:Rust,,", "netstr dec 4:Rust,x",
        "netstr dec 0:,", "netstr dec 04:Rust,", "netstr dec :Rust,", "netstr dec 10000:a,",
        "netstr dec +4:Rust,", "netstr dec -4:Rust,", "netstr dec 4 Rust,",
        "netstr dec 4:café,", "netstr dec 6:café,", "netstr dec 4:你好,",
        "netstr dec 3:Rust,", "netstr dec 5:Rust,",
        "netstr A\u{00A0}B", "netstr dec 4:a\u{00A0}b,", "netstr dec 3:a\x07b,",
        "netstr A\x1b", "netstr A\x07", "netstr A\u{0000}", "netstr \u{009B}A",
        "netstr A\tB", "netstr A\nB",
        // a1z26
        "a1z26", "a1z26   ", "a1z26 12345", "a1z26 !!!", "a1z26 你好",
        "a1z26 dec 0", "a1z26 dec 27", "a1z26 dec 99", "a1z26 dec 100",
        "a1z26 dec 01", "a1z26 dec 001", "a1z26 dec -1", "a1z26 dec 1-",
        "a1z26 dec 1--2", "a1z26 dec -", "a1z26 dec +1", "a1z26 dec 1,2",
        "a1z26 dec 1a", "a1z26 dec a",
        "a1z26 A\u{00A0}B", "a1z26 dec 1\u{00A0}2", "a1z26 A\x1b", "a1z26 A\x07",
        "a1z26 A\u{0000}", "a1z26 \u{009B}A", "a1z26 A\tB", "a1z26 A\nB",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed v41 query must not emit Calc");
    }
    for bidi in BIDI_17 {
        for q in [
            format!("qp A{bidi}B"),
            format!("qp dec A{bidi}B"),
            format!("netstr A{bidi}B"),
            format!("netstr dec 5:a{bidi}b,"),
            format!("a1z26 A{bidi}B"),
            format!("a1z26 dec 1{bidi}2"),
        ] {
            assert_no_calc_in_apps_or_eq(&model, &q, "Bidi/invisible scalar must be rejected");
        }
    }
    for q in &oversized {
        assert_no_calc_in_apps_or_eq(&model, q, "oversized v41 query must not emit Calc");
    }
}

#[test]
fn omniray_v41_outputs_pass_single_language_purity_in_both_locales() {
    let mut model = mk_test_shell_model(Vec::new());
    let queries = [
        "qp =", "qp café", "qp 你好", "qp dec =3D", "qp dec Hello=20",
        "netstr Hello", "netstr café", "netstr dec 5:Hello,", "netstr dec 1:a,",
        "a1z26 Hello, World!", "a1z26 A", "a1z26 dec 1", "a1z26 dec 8-5-12-12-15",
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
