//! End-to-end Omni-Ray query, bare-word anti-hijack, Unicode whitespace, locale purity,
//! forbidden-word collision audit, and safety tests for `omniray_dev` v43 offline utilities
//! (`ihex`, `nmea`, `mod97`).
//!
//! ## Integration Alignment Notes (for merge with `aq09` backend)
//! - Exact subtitles (ASCII-safe `·` separator, zero raw payload echo):
//!   - `ihex enc`: `IHEX · enc · 0x{addr:04X} · {len}B · ck=0x{ck:02X}` (output `:{len:02X}{addr:04X}00{data_upper}{ck:02X}`).
//!   - `ihex dec`: `IHEX · dec · {type_name} · 0x{addr:04X} · {ll}B · valid` (`DATA`/`EOF`/`ESA`/`SSA`/`ELA`/`SLA`).
//!   - `nmea enc`: `NMEA · enc · {n}B · XOR=0x{xor:02X}` (output `${body}*{xor:02X}`).
//!   - `nmea dec`: `NMEA · dec · {n}B · got=0x{given:02X} · calc=0x{calc:02X}` (output `VALID · 0x{calc:02X}` or `INVALID · want 0x{calc:02X}`).
//!   - `mod97 gen`: `MOD97 · gen · {n} digits · full={n_plus_2} digits` (output `{cd:02}`).
//!   - `mod97 check`: `MOD97 · check · {n} digits · rem={rem}` (output `VALID` or `INVALID`).
//! - Caps: `MAX_V43_TEXT_CHARS = 512` (ihex dec `:` + `10..=520` even hex digits, nmea body `1..=120`,
//!   mod97 gen `1..=64` digits, check `3..=66` digits); controls, `\u{00A0}`, and the canonical 17
//!   Bidi/invisible scalars rejected BEFORE trimming.
//! - Optional case-insensitive mode consumed only when followed by whitespace + non-empty payload:
//!   - `ihex` / `nmea`: `enc`/`encode`/`dec`/`decode`.
//!   - `mod97`: `gen`/`check` (default `gen`).

use niridesk_design::validate_single_language_copy;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

// Matches `niridesk_sys::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES` (4096) + 1.
const OVERSIZED_LEN: usize = 4097;
// Matches v43 spec caps: text payload 512 chars (+1).
const OVERSIZED_V43_CHARS: usize = 513;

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
    assert!(eval.color.is_none(), "offline v43 tool '{query}' must not emit a color swatch");
    for (field, text) in [("primary_output", &eval.primary_output), ("subtitle", &eval.subtitle)] {
        assert!(!text.chars().any(char::is_control), "{field} leaked control char for '{query}'");
        assert!(!text.chars().any(is_bidi_or_invisible_format), "{field} leaked Bidi char for '{query}'");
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
fn omniray_v43_ihex_enc_dec_all_record_types_and_boundaries() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden) in [
        ("ihex enc 0 01", ":0100000001FE", "IHEX · enc · 0x0000 · 1B · ck=0xFE", &[][..]),
        (
            "ihex encode 1000 DE AD BE EF",
            ":04100000DEADBEEFB4",
            "IHEX · enc · 0x1000 · 4B · ck=0xB4",
            &["DE AD BE EF", "DEADBEEF"][..],
        ),
        (
            "IHEX ENC 0a aa:bb:cc",
            ":03000A00AABBCCC2",
            "IHEX · enc · 0x000A · 3B · ck=0xC2",
            &["aa:bb:cc", "AABBCC"][..],
        ),
        ("ihex enc ffff 00", ":01FFFF000001", "IHEX · enc · 0xFFFF · 1B · ck=0x01", &[][..]),
        (
            "ihex dec :04010000214601365D",
            "21460136",
            "IHEX · dec · DATA · 0x0100 · 4B · valid",
            &["21460136"][..],
        ),
        ("ihex decode :00000001FF", "empty", "IHEX · dec · EOF · 0x0000 · 0B · valid", &["00000001FF"][..]),
        ("ihex dec :020000021200EA", "1200", "IHEX · dec · ESA · 0x0000 · 2B · valid", &["1200EA"][..]),
        ("ihex dec :0400000300003800C1", "00003800", "IHEX · dec · SSA · 0x0000 · 4B · valid", &["00003800"][..]),
        ("ihex dec :02000004FFFFFC", "FFFF", "IHEX · dec · ELA · 0x0000 · 2B · valid", &["FFFFFC"][..]),
        ("ihex dec :04000005000000CD2A", "000000CD", "IHEX · dec · SLA · 0x0000 · 4B · valid", &["000000CD"][..]),
        (
            "ihex dec   :04010000214601365D   ",
            "21460136",
            "IHEX · dec · DATA · 0x0100 · 4B · valid",
            &["21460136"][..],
        ),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong ihex output for '{q}'");
            assert_subtitle_exact(q, &eval, want_sub);
            assert_subtitle_no_echo(q, &eval, forbidden);
        }
    }
    let data_255 = "01".repeat(255);
    let enc_max = assert_calc_top(&model, &format!("ihex enc 0010 {data_255}"));
    assert_eq!(enc_max.primary_output, format!(":FF001000{data_255}F2"));
    assert_subtitle_exact("ihex enc 255B", &enc_max, "IHEX · enc · 0x0010 · 255B · ck=0xF2");
    let dec_max = assert_calc_top(&model, &format!("ihex dec :FF001000{data_255}F2"));
    assert_eq!(dec_max.primary_output, data_255);
    assert_subtitle_exact("ihex dec 255B", &dec_max, "IHEX · dec · DATA · 0x0010 · 255B · valid");
}

#[test]
fn omniray_v43_nmea_enc_dec_checksum_and_boundaries() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden) in [
        (
            "nmea enc GPRMC,123519,A",
            "$GPRMC,123519,A*07",
            "NMEA · enc · 14B · XOR=0x07",
            &["GPRMC", "123519"][..],
        ),
        (
            "NMEA ENCODE $GPRMC,123519,A",
            "$GPRMC,123519,A*07",
            "NMEA · enc · 14B · XOR=0x07",
            &["GPRMC", "123519"][..],
        ),
        (
            "nmea enc GPGGA,092750.000,5321.6802,N",
            "$GPGGA,092750.000,5321.6802,N*04",
            "NMEA · enc · 28B · XOR=0x04",
            &["GPGGA", "092750", "5321.6802"][..],
        ),
        ("nmea enc A,1", "$A,1*5C", "NMEA · enc · 3B · XOR=0x5C", &["A,1"][..]),
        (
            "nmea dec $GPRMC,123519,A*07",
            "VALID · 0x07",
            "NMEA · dec · 14B · got=0x07 · calc=0x07",
            &["GPRMC", "123519"][..],
        ),
        (
            "nmea decode !GPRMC,123519,A*07",
            "VALID · 0x07",
            "NMEA · dec · 14B · got=0x07 · calc=0x07",
            &["GPRMC", "123519"][..],
        ),
        (
            "nmea dec $GPRMC,123519,A*FF",
            "INVALID · want 0x07",
            "NMEA · dec · 14B · got=0xFF · calc=0x07",
            &["GPRMC", "123519"][..],
        ),
        (
            "nmea dec $P,X*24",
            "VALID · 0x24",
            "NMEA · dec · 3B · got=0x24 · calc=0x24",
            &["P,X"][..],
        ),
        (
            "nmea dec   $A,1*5c   ",
            "VALID · 0x5C",
            "NMEA · dec · 3B · got=0x5C · calc=0x5C",
            &["A,1"][..],
        ),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong nmea output for '{q}'");
            assert_subtitle_exact(q, &eval, want_sub);
            assert_subtitle_no_echo(q, &eval, forbidden);
        }
    }
    let body_120 = format!("A,{}", "B".repeat(118));
    let enc_max = assert_calc_top(&model, &format!("nmea enc {body_120}"));
    assert_eq!(enc_max.primary_output, format!("${body_120}*6D"));
    assert_subtitle_exact("nmea enc 120B", &enc_max, "NMEA · enc · 120B · XOR=0x6D");
    let dec_max = assert_calc_top(&model, &format!("nmea dec ${body_120}*6D"));
    assert_eq!(dec_max.primary_output, "VALID · 0x6D");
    assert_subtitle_exact("nmea dec 120B", &dec_max, "NMEA · dec · 120B · got=0x6D · calc=0x6D");
}

#[test]
fn omniray_v43_mod97_gen_and_check_and_boundaries() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden) in [
        ("mod97 123456", "76", "MOD97 · gen · 6 digits · full=8 digits", &["123456"][..]),
        ("mod97 gen 123456", "76", "MOD97 · gen · 6 digits · full=8 digits", &["123456"][..]),
        ("MOD97 GEN 123-456", "76", "MOD97 · gen · 6 digits · full=8 digits", &["123-456"][..]),
        ("mod97 12 34 56", "76", "MOD97 · gen · 6 digits · full=8 digits", &["12 34 56"][..]),
        ("mod97 0", "98", "MOD97 · gen · 1 digits · full=3 digits", &[][..]),
        ("mod97 9", "71", "MOD97 · gen · 1 digits · full=3 digits", &[][..]),
        ("mod97 79", "55", "MOD97 · gen · 2 digits · full=4 digits", &["79"][..]),
        (
            "mod97 5100754706111145900",
            "62",
            "MOD97 · gen · 19 digits · full=21 digits",
            &["5100754"][..],
        ),
        ("mod97 check 12345676", "VALID", "MOD97 · check · 8 digits · rem=1", &["12345676"][..]),
        ("MOD97 CHECK 1234-5676", "VALID", "MOD97 · check · 8 digits · rem=1", &["1234-5676"][..]),
        ("mod97 check 12345600", "INVALID", "MOD97 · check · 8 digits · rem=22", &["12345600"][..]),
        ("mod97 check 098", "VALID", "MOD97 · check · 3 digits · rem=1", &["098"][..]),
        ("mod97 check 7955", "VALID", "MOD97 · check · 4 digits · rem=1", &["7955"][..]),
        ("mod97 check 7900", "INVALID", "MOD97 · check · 4 digits · rem=43", &["7900"][..]),
        (
            "mod97 check 510075470611114590062",
            "VALID",
            "MOD97 · check · 21 digits · rem=1",
            &["5100754"][..],
        ),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong mod97 output for '{q}'");
            assert_subtitle_exact(q, &eval, want_sub);
            assert_subtitle_no_echo(q, &eval, forbidden);
        }
    }
    let nines_64 = "9".repeat(64);
    let gen_max = assert_calc_top(&model, &format!("mod97 {nines_64}"));
    assert_eq!(gen_max.primary_output, "93");
    assert_subtitle_exact("mod97 64x9", &gen_max, "MOD97 · gen · 64 digits · full=66 digits");
    let check_max = assert_calc_top(&model, &format!("mod97 check {nines_64}93"));
    assert_eq!(check_max.primary_output, "VALID");
    assert_subtitle_exact("mod97 check 66d", &check_max, "MOD97 · check · 66 digits · rem=1");
}

#[test]
fn omniray_v43_bare_keywords_never_hijack_modes_isolated_and_collision_audit() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("ihex", "ihex", "intel-hex"),
        mk_test_desktop_app("nmea", "nmea", "gps-checksum"),
        mk_test_desktop_app("mod97", "mod97", "iban-check"),
    ]);
    for bare in ["ihex", "ihex   ", "IHEX", "nmea", "nmea   ", "NMEA", "mod97", "mod97   ", "MOD97"] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "bare '{bare}' emitted Calc: {hits:?}");
        let expected_name = bare.trim().to_ascii_lowercase();
        assert!(
            matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected app '{expected_name}' #1 for bare '{bare}', got {hits:?}"
        );
    }
    for kw in ["ihex", "nmea", "mod97"] {
        let cmd_hits = query_command_palette_only(kw);
        assert!(!cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "palette leaked Calc for '{kw}'");
        assert!(!OS_ACTIONS.iter().any(|a| a.id.eq_ignore_ascii_case(kw)), "OS action ID collision: '{kw}'");
        assert!(!STUDIO_SETTINGS.iter().any(|s| s.card_id.eq_ignore_ascii_case(kw)), "Studio setting ID collision: '{kw}'");
        for phrase in FORBIDDEN_META_ASCII_LOWER {
            assert!(!kw.contains(phrase), "keyword '{kw}' collides with forbidden meta '{phrase}'");
        }
    }
    for (q, want_out) in [
        ("ihex enc 0 01", ":0100000001FE"),
        ("nmea enc A,1", "$A,1*5C"),
        ("mod97 123456", "76"),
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
fn omniray_v43_unicode_whitespace_never_panics_and_math_stays_intact() {
    let model = mk_test_shell_model(Vec::new());
    for harmless in [
        "ihex\u{3000}", "ihex\u{00A0}",
        "nmea\u{3000}", "nmea\u{00A0}",
        "mod97\u{3000}", "mod97\u{00A0}",
        "ihex enc 0\u{3000}01",
        "nmea enc A,\u{3000}1",
        "mod97 123\u{3000}456",
        "mod97 123\u{00A0}456",
    ] {
        assert_no_calc_in_apps_or_eq(&model, harmless, "Unicode whitespace split must not panic");
    }
    let math_eval = assert_eq_mode_calc_top(&model, "1+1");
    assert_eq!(math_eval.primary_output, "2");
    assert_eq!(math_eval.subtitle, "HEX 0x2 · OCT 0o2 · BIN 0b10");
}

#[test]
fn omniray_v43_rejects_malformed_bidi_control_nbsp_and_oversized() {
    let model = mk_test_shell_model(Vec::new());
    let big_v43 = "A".repeat(OVERSIZED_V43_CHARS);
    let big_max = "9".repeat(OVERSIZED_LEN);
    let oversized = [
        format!("ihex enc 0 {}", "01".repeat(256)),
        format!("ihex enc 0 {big_max}"),
        format!("ihex dec :{}", "00".repeat(261)),
        format!("nmea enc A,{}", "B".repeat(119)),
        format!("nmea enc {big_v43}"),
        format!("nmea dec $A,{}*00", "B".repeat(119)),
        format!("mod97 {}", "9".repeat(65)),
        format!("mod97 {big_max}"),
        format!("mod97 check {}", "9".repeat(67)),
        format!("mod97 check {big_max}"),
    ];
    for bad_q in [
        // ihex
        "ihex", "ihex   ", "ihex enc", "ihex enc 0", "ihex enc 12345 01", "ihex enc G 01",
        "ihex enc 0 1", "ihex enc 0 ZZ", "ihex enc 0 :::",
        "ihex dec 00000001FF", "ihex dec :00000001F", "ihex dec :00000001FE",
        "ihex dec :00000006FF", "ihex dec :01000000FF", "ihex dec :0000", "ihex dec :ZZZZZZZZZZ",
        "ihex enc 0\u{00A0}01", "ihex dec :00\u{00A0}000001FF",
        "ihex enc 0 01\x1b02", "ihex dec :00000001\x07FF", "ihex enc 0 0\u{0000}1",
        "ihex \u{009B}enc 0 01", "ihex enc 0\t01", "ihex enc 0\n01",
        // nmea
        "nmea", "nmea   ", "nmea enc", "nmea enc 1,A", "nmea enc GPRMC123519A",
        "nmea enc A,1*00", "nmea enc A,$1", "nmea enc A,!1", "nmea enc café,1",
        "nmea dec GPRMC,123519,A*07", "nmea dec $GPRMC,123519,A", "nmea dec $A,1*5",
        "nmea dec $A,1*5C0", "nmea dec $A,1*ZZ", "nmea dec $A*1*5C", "nmea dec $*00",
        "nmea enc A\u{00A0},1", "nmea dec $A\u{00A0},1*5C",
        "nmea enc A,\x1b1", "nmea dec $A,\x071*5C", "nmea enc A,\u{0000}1",
        "nmea \u{009B}enc A,1", "nmea enc A\t,1", "nmea enc A\n,1",
        // mod97
        "mod97", "mod97   ", "mod97 gen", "mod97 check", "mod97 check 12",
        "mod97 12A3", "mod97 -123", "mod97 +123", "mod97 ---", "mod97 12.34",
        "mod97 12\u{00A0}34", "mod97 check 12\u{00A0}34",
        "mod97 12\x1b34", "mod97 12\x0734", "mod97 12\u{0000}34",
        "mod97 \u{009B}1234", "mod97 12\t34", "mod97 12\n34",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed v43 query must not emit Calc");
    }
    for bidi in BIDI_17 {
        for q in [
            format!("ihex enc 0{bidi}01"),
            format!("ihex dec :0000{bidi}0001FF"),
            format!("nmea enc A,{bidi}1"),
            format!("nmea dec $A,{bidi}1*5C"),
            format!("mod97 12{bidi}34"),
            format!("mod97 check 1234{bidi}5676"),
        ] {
            assert_no_calc_in_apps_or_eq(&model, &q, "Bidi/invisible scalar must be rejected");
        }
    }
    for q in &oversized {
        assert_no_calc_in_apps_or_eq(&model, q, "oversized v43 query must not emit Calc");
    }
}

#[test]
fn omniray_v43_outputs_pass_single_language_purity_in_both_locales() {
    let mut model = mk_test_shell_model(Vec::new());
    let queries = [
        "ihex enc 0 01", "ihex enc 1000 DE AD BE EF",
        "ihex dec :04010000214601365D", "ihex dec :00000001FF",
        "nmea enc GPRMC,123519,A", "nmea dec $GPRMC,123519,A*07", "nmea dec $GPRMC,123519,A*FF",
        "mod97 123456", "mod97 check 12345676", "mod97 check 12345600",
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
