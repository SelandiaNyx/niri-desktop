//! Unit tests for Omni-Ray math expressions, CSS/OKLCH color swatches, unit/base conversions,
//! untrusted UTF-8/recursion-depth safety bounds, and pseudo-random fuzz resilience.
//!
//! - **What this file owns**: Tests exercising `eval_omni_expression` and `parse_hex_color`.
//! - **Explicitly does NOT own**: Desktop app parsing (`scanner_and_state.rs`) or launching
//!   (`launch_and_gpu.rs`).

use super::super::omniray_colors::{parse_css_color_func, parse_hex_color};
use super::super::omniray_eval::eval_omni_expression;

#[test]
fn omni_calculator_evaluates_math_hex_colors_and_unit_conversions() {
    let math = eval_omni_expression("1920 * 1.25").expect("eval 1920*1.25");
    assert_eq!(math.primary_output, "2400");

    let scale_4k = eval_omni_expression("3840 / 1.25").expect("eval 3840/1.25");
    assert_eq!(scale_4k.primary_output, "3072");

    let hex_color = eval_omni_expression("0x39C5BB").expect("eval 0x39C5BB");
    assert_eq!(hex_color.primary_output, "3786171");
    assert_eq!(
        hex_color.color.as_ref().map(|c| c.hex.as_str()),
        Some("#39C5BB")
    );

    let css_color = eval_omni_expression("#39c5bb").expect("eval #39c5bb");
    assert_eq!(css_color.primary_output, "#39C5BB");
    assert!(css_color.subtitle.contains("RGB(57, 197, 187)"));
    assert!(css_color.subtitle.contains("OKLCH("));

    let temp = eval_omni_expression("72F in C").expect("eval 72F in C");
    assert_eq!(temp.primary_output, "22.22 °C");

    let gib = eval_omni_expression("12809404416 B in GiB").expect("eval VRAM GiB");
    assert!(gib.primary_output.starts_with("11.929"), "got {}", gib.primary_output);
}

#[test]
fn untrusted_hex_colors_and_deep_math_do_not_panic_or_overflow() {
    // Multi-byte UTF-8 payloads of byte length 3/6/8 must return None, never panic on slice.
    assert!(parse_hex_color("12🦀").is_none());
    assert!(parse_hex_color("1é2345").is_none());
    assert!(parse_hex_color("🦀").is_none());
    assert!(eval_omni_expression("#12🦀").is_none());
    assert!(eval_omni_expression("#1é2345").is_none());

    // Deeply nested parentheses / unary / exponentiation must abort cleanly at MAX_MATH_DEPTH.
    let deep_parens = format!("{}1{}", "(".repeat(200), ")".repeat(200));
    assert!(eval_omni_expression(&deep_parens).is_none());

    let deep_unary = format!("{}1", "-".repeat(200));
    assert!(eval_omni_expression(&deep_unary).is_none());
}

#[test]
fn math_parser_rejects_out_of_range_shifts_and_non_integer_bitwise_operands() {
    assert!(eval_omni_expression("1 << 64").is_none());
    assert!(eval_omni_expression("1 << -1").is_none());
    assert!(eval_omni_expression("1 << 0.5").is_none());
    assert!(eval_omni_expression("1.5 | 2").is_none());
    assert!(eval_omni_expression("2.2 & 3").is_none());
    assert_eq!(eval_omni_expression("1 << 10").unwrap().primary_output, "1024");
    assert_eq!(eval_omni_expression("1024 >> 3").unwrap().primary_output, "128");
    assert_eq!(eval_omni_expression("0xFF & 0x0F").unwrap().primary_output, "15");
    assert_eq!(eval_omni_expression("0xF0 | 0x0F").unwrap().primary_output, "255");
}

#[test]
fn math_parser_supports_scientific_notation_without_breaking_css_units() {
    assert_eq!(eval_omni_expression("1e6").unwrap().primary_output, "1000000");
    assert_eq!(eval_omni_expression("2.5e-3 * 1000").unwrap().primary_output, "2.5");
    assert_eq!(eval_omni_expression("1e9 B in GB").unwrap().primary_output, "1 GB");
    assert_eq!(eval_omni_expression("2em to px").unwrap().primary_output, "32 px");
}

#[test]
fn omni_eval_supports_math_funcs_css_colors_and_desktop_units() {
    // Constants & math functions (including depth limit & domain errors returning None)
    let pi_res = eval_omni_expression("pi").unwrap();
    assert!(pi_res.primary_output.starts_with("3.14159"));
    assert!(eval_omni_expression("e").unwrap().primary_output.starts_with("2.71828"));
    assert_eq!(eval_omni_expression("sqrt(144)").unwrap().primary_output, "12");
    assert_eq!(eval_omni_expression("abs(-42.5)").unwrap().primary_output, "42.5");
    assert_eq!(eval_omni_expression("round(3.6)").unwrap().primary_output, "4");
    assert_eq!(eval_omni_expression("floor(3.9)").unwrap().primary_output, "3");
    assert_eq!(eval_omni_expression("ceil(3.1)").unwrap().primary_output, "4");
    assert_eq!(eval_omni_expression("sin(0)").unwrap().primary_output, "0");
    assert_eq!(eval_omni_expression("cos(0)").unwrap().primary_output, "1");
    assert_eq!(eval_omni_expression("log2(1024)").unwrap().primary_output, "10");
    assert_eq!(eval_omni_expression("log10(1000)").unwrap().primary_output, "3");
    assert!(eval_omni_expression("sqrt(-1)").is_none());
    assert!(eval_omni_expression("log2(0)").is_none());

    // Colors: #rgb, #rrggbb, rgb(...), hsl(...)
    let short_hex = eval_omni_expression("#0af").unwrap();
    assert_eq!(short_hex.primary_output, "#00AAFF");
    assert!(short_hex.color.is_some());

    let full_hex = eval_omni_expression("#39C5BB").unwrap();
    let sw = full_hex.color.unwrap();
    assert_eq!((sw.r, sw.g, sw.b), (57, 197, 187));
    assert!(sw.hsl_summary.starts_with("HSL("));
    assert!(sw.oklch_summary.starts_with("OKLCH("));

    let rgb_res = eval_omni_expression("rgb(57, 197, 187)").unwrap();
    assert_eq!(rgb_res.primary_output, "#39C5BB");
    assert_eq!(rgb_res.color.as_ref().unwrap().hex, "#39C5BB");

    let hsl_cyan = eval_omni_expression("hsl(180, 100%, 50%)").unwrap();
    assert_eq!(hsl_cyan.primary_output, "#00FFFF");
    let hsl_swatch = hsl_cyan.color.unwrap();
    assert_eq!((hsl_swatch.r, hsl_swatch.g, hsl_swatch.b), (0, 255, 255));
    assert!(hsl_swatch.hsl_summary.contains("180°"));
    assert!(hsl_swatch.oklch_summary.starts_with("OKLCH("));
    assert!(eval_omni_expression("rgb(999, 0, 0)").is_none());
    assert!(eval_omni_expression("hsl(120, 150%, 50%)").is_none());

    // Developer & desktop unit conversions
    assert_eq!(eval_omni_expression("160hz in ms").unwrap().primary_output, "6.25 ms");
    assert_eq!(eval_omni_expression("6.25ms to hz").unwrap().primary_output, "160 Hz");
    assert_eq!(eval_omni_expression("24px in rem").unwrap().primary_output, "1.5 rem");
    assert_eq!(eval_omni_expression("2rem to px").unwrap().primary_output, "32 px");
    assert_eq!(eval_omni_expression("2 GiB in MiB").unwrap().primary_output, "2048 MiB");
    assert_eq!(eval_omni_expression("1024 KiB in MiB").unwrap().primary_output, "1 MiB");
    assert_eq!(eval_omni_expression("1 TiB in GiB").unwrap().primary_output, "1024 GiB");
    assert_eq!(eval_omni_expression("100°C in °F").unwrap().primary_output, "212 °F");
    assert_eq!(eval_omni_expression("10 km in mi").unwrap().primary_output, "6.2137 mi");
    assert_eq!(eval_omni_expression("100 kg in lb").unwrap().primary_output, "220.4623 lb");
    assert_eq!(eval_omni_expression("10 inch in cm").unwrap().primary_output, "25.4 cm");
}

#[test]
fn fuzz_eval_omni_expression_never_panics_over_1200_inputs() {
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    let edge_cases = [
        "",
        "=",
        "#",
        "#zzzzzz",
        "rgb(",
        "rgb(,,)",
        "hsl(NaN, NaN%, NaN%)",
        "160hz in",
        "0hz in ms",
        "0ms in hz",
        "1 / 0",
        "2 ** 100000",
        &format!("{}1{}", "(".repeat(128), ")".repeat(128)),
        "pi * sqrt(-1)",
        "é()",
        "1<<999999999",
        "9999999999999999999999999999 in hex",
    ];
    for s in edge_cases {
        let _ = eval_omni_expression(s);
    }

    let tokens = [
        "0", "1", "9", ".", "_", "+", "-", "*", "/", "^", "(", ")", ",", "#", "x", "rgb(",
        "hsl(", "sqrt(", "log2(", "pi", "hz", "ms", "px", "rem", "GiB", " in ", " to ", "°C",
        "°F", "\u{3C0}", "\u{1F431}", "\0", "NaN", "Inf", "%", " ",
    ];
    for _ in 0..1200 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let len = ((seed >> 24) as usize % 20) + 1;
        let mut q = String::new();
        for _ in 0..len {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            q.push_str(tokens[(seed >> 40) as usize % tokens.len()]);
        }
        let _ = eval_omni_expression(&q);
    }
}

#[test]
fn emoji_table_has_350_plus_entries_and_searches_bilingually() {
    use super::super::omniray_emoji::{EMOJI_TABLE, EmojiCategory, search_emojis};

    assert!(
        EMOJI_TABLE.len() >= 350,
        "expected >= 350 emoji/glyph/kaomoji entries, got {}",
        EMOJI_TABLE.len()
    );

    // Empty query returns bounded slice
    assert_eq!(search_emojis("", 12).len(), 12);
    assert!(search_emojis("cat", 0).is_empty());

    // Exact glyph match ranks first
    let exact = search_emojis("🦀", 5);
    assert_eq!(exact.first().map(|e| e.glyph), Some("🦀"));

    // Bilingual search (English & Chinese)
    let en_fire = search_emojis("fire", 10);
    assert!(en_fire.iter().any(|e| e.glyph == "🔥"));
    let zh_cat = search_emojis("猫娘", 10);
    assert!(zh_cat.iter().any(|e| e.category == EmojiCategory::Kaomoji));
    let arrows = search_emojis("arrow right", 10);
    assert!(arrows.iter().any(|e| e.glyph == "→"));
    let math = search_emojis("求和", 10);
    assert!(math.iter().any(|e| e.glyph == "∑"));
}

#[test]
fn snippets_load_fallback_on_missing_corrupt_oversized_and_symlink() {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::TempTestDir;
    use super::super::omniray_snippets::{
        MAX_SNIPPETS_FILE_BYTES, default_snippets, load_snippets_from,
    };

    let tmp = TempTestDir::new("niridesk-snippets-fallback");
    let defaults = default_snippets();
    assert!(!defaults.is_empty());

    // Missing file -> built-in defaults
    assert_eq!(load_snippets_from(&tmp.path().join("missing.json")), defaults);

    // Corrupt JSON -> built-in defaults
    let corrupt = tmp.path().join("corrupt.json");
    fs::write(&corrupt, b"{not valid json").unwrap();
    assert_eq!(load_snippets_from(&corrupt), defaults);

    // Oversized file -> built-in defaults
    let huge = tmp.path().join("huge.json");
    fs::write(&huge, vec![b' '; MAX_SNIPPETS_FILE_BYTES + 128]).unwrap();
    assert_eq!(load_snippets_from(&huge), defaults);

    // Symlink target -> refused, falls back to built-in defaults
    let real_target = tmp.path().join("real.json");
    fs::write(&real_target, br#"[{"key":"x","text":"secret"}]"#).unwrap();
    let link_path = tmp.path().join("link.json");
    symlink(&real_target, &link_path).unwrap();
    assert_eq!(load_snippets_from(&link_path), defaults);
}

#[test]
fn snippets_atomic_0600_roundtrip_upsert_and_remove() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::TempTestDir;
    use super::super::omniray_snippets::{
        SnippetEntry, load_snippets_from, remove_snippet_in, save_snippets_to, search_snippets,
        upsert_snippet_in,
    };

    let tmp = TempTestDir::new("niridesk-snippets-rw");
    let path = tmp.path().join("snippets.json");

    let initial = vec![SnippetEntry {
        key: "hi".to_string(),
        text: "Hello {{clipboard}}".to_string(),
    }];
    save_snippets_to(&path, &initial).unwrap();
    let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "snippets.json must be written with mode 0600");

    let after_add = upsert_snippet_in(&path, "sig", "Best regards, {{date}}").unwrap();
    assert_eq!(after_add.len(), 2);
    assert_eq!(load_snippets_from(&path), after_add);

    let after_update = upsert_snippet_in(&path, "hi", "Updated").unwrap();
    assert_eq!(after_update.len(), 2);
    assert_eq!(after_update[0].text, "Updated");

    let hits = search_snippets(&after_update, "si", 5);
    assert_eq!(hits.first().map(|s| s.key.as_str()), Some("sig"));

    let (after_rm, removed) = remove_snippet_in(&path, "sig").unwrap();
    assert!(removed);
    assert_eq!(after_rm.len(), 1);
    let (_, removed_again) = remove_snippet_in(&path, "sig").unwrap();
    assert!(!removed_again);
}

#[test]
fn snippets_command_parser_and_template_expansion_work_deterministically() {
    use super::super::omniray_snippets::{
        SnippetCommand, expand_snippet_template, is_valid_snippet_key, parse_snippet_command,
    };

    assert_eq!(
        parse_snippet_command("+ mail = user@example.org"),
        Some(SnippetCommand::Add {
            key: "mail".to_string(),
            text: "user@example.org".to_string(),
        })
    );
    assert_eq!(
        parse_snippet_command("- mail"),
        Some(SnippetCommand::Remove {
            key: "mail".to_string(),
        })
    );
    assert!(parse_snippet_command("+ bad key = value").is_none());
    assert!(parse_snippet_command("+ empty =   ").is_none());
    assert!(!is_valid_snippet_key(""));
    assert!(!is_valid_snippet_key("a=b"));
    assert!(!is_valid_snippet_key("a\nb"));

    // 1735000000 = 2024-12-24 00:26:40 UTC -> UTC+8 = 2024-12-24 08:26:40
    let expanded = expand_snippet_template(
        "{{date}} | {{time}} | {{datetime}} | {{clipboard}}",
        Some("clip-val"),
        1_735_000_000,
        8 * 3600,
    );
    assert_eq!(
        expanded,
        "2024-12-24 | 08:26:40 | 2024-12-24 08:26 | clip-val"
    );

    let no_clip = expand_snippet_template("hi {{clipboard}}!", None, 0, 0);
    assert_eq!(no_clip, "hi !");
}

#[test]
fn omni_eval_timestamp_iso_and_world_clock_conversions() {
    // Seconds -> UTC date
    let ts_utc = eval_omni_expression("1735000000 to date").expect("epoch to date");
    assert_eq!(ts_utc.primary_output, "2024-12-24 00:26:40 UTC");

    // Milliseconds auto-detection -> UTC date
    let ts_ms = eval_omni_expression("1735000000000 to date").expect("epoch ms to date");
    assert_eq!(ts_ms.primary_output, "2024-12-24 00:26:40 UTC");

    // Epoch -> specific timezones (winter: NY=EST UTC-5, London=GMT UTC+0, Tokyo=JST UTC+9, Shanghai=CST UTC+8)
    assert_eq!(
        eval_omni_expression("1735000000 to tokyo").unwrap().primary_output,
        "2024-12-24 09:26:40 JST"
    );
    assert_eq!(
        eval_omni_expression("1735000000 to shanghai").unwrap().primary_output,
        "2024-12-24 08:26:40 CST"
    );
    assert_eq!(
        eval_omni_expression("1735000000 to ny").unwrap().primary_output,
        "2024-12-23 19:26:40 EST"
    );
    assert_eq!(
        eval_omni_expression("1735000000 to london").unwrap().primary_output,
        "2024-12-24 00:26:40 GMT"
    );

    // Summer DST check: 2024-07-01 12:00:00 UTC = 1719835200 (NY=EDT UTC-4, London=BST UTC+1)
    assert_eq!(
        eval_omni_expression("1719835200 to ny").unwrap().primary_output,
        "2024-07-01 08:00:00 EDT"
    );
    assert_eq!(
        eval_omni_expression("1719835200 to london").unwrap().primary_output,
        "2024-07-01 13:00:00 BST"
    );

    // ISO date -> Unix epoch (including leap day)
    assert_eq!(
        eval_omni_expression("2024-12-24 00:26:40 to epoch").unwrap().primary_output,
        "1735000000"
    );
    assert_eq!(
        eval_omni_expression("2024-02-29 to unix").unwrap().primary_output,
        "1709164800"
    );
    assert!(eval_omni_expression("2023-02-29 to epoch").is_none());

    // Live zero-network world clocks
    for zone in ["utc", "tokyo", "ny", "london", "shanghai"] {
        let res = eval_omni_expression(&format!("now in {zone}")).expect("now in zone");
        assert!(!res.primary_output.is_empty());
        assert!(res.subtitle.contains("Unix "));
    }
    assert!(eval_omni_expression("now to epoch").unwrap().primary_output.parse::<i64>().is_ok());
}

#[test]
fn emoji_search_covers_all_categories_and_multi_token_queries() {
    use super::super::omniray_emoji::{EMOJI_TABLE, EmojiCategory, search_emojis};

    for cat in [
        EmojiCategory::Smileys,
        EmojiCategory::Hands,
        EmojiCategory::Hearts,
        EmojiCategory::Nature,
        EmojiCategory::Objects,
        EmojiCategory::Arrows,
        EmojiCategory::Symbols,
        EmojiCategory::MathUi,
        EmojiCategory::Kaomoji,
    ] {
        assert!(
            EMOJI_TABLE.iter().any(|e| e.category == cat),
            "missing entries in category {cat:?}"
        );
        assert!(!cat.label_zh().is_empty());
        assert!(!cat.label_en().is_empty());
    }
    let multi = search_emojis("green check", 10);
    assert!(multi.iter().any(|e| e.glyph == "✅"));
    let kaomoji = search_emojis("shrug", 5);
    assert!(kaomoji.iter().any(|e| e.glyph.contains("ツ")));
}

#[test]
fn emoji_table_entries_have_non_empty_bilingual_names() {
    use super::super::omniray_emoji::EMOJI_TABLE;

    for entry in EMOJI_TABLE {
        assert!(!entry.glyph.trim().is_empty());
        assert!(!entry.name_zh.trim().is_empty(), "empty zh for {}", entry.glyph);
        assert!(!entry.name_en.trim().is_empty(), "empty en for {}", entry.glyph);
    }
}

#[test]
fn snippets_load_empty_json_array_stays_empty() {
    use std::fs;

    use super::TempTestDir;
    use super::super::omniray_snippets::load_snippets_from;

    let tmp = TempTestDir::new("niridesk-snippets-empty");
    let path = tmp.path().join("snippets.json");
    fs::write(&path, b"[]").unwrap();
    assert!(load_snippets_from(&path).is_empty());
}

#[test]
fn snippets_reject_symlink_on_save_and_oversized_text() {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::TempTestDir;
    use super::super::omniray_snippets::{
        MAX_SNIPPET_TEXT_CHARS, SnippetEntry, save_snippets_to, upsert_snippet_in,
    };

    let tmp = TempTestDir::new("niridesk-snippets-sec");
    let real = tmp.path().join("real.json");
    fs::write(&real, b"[]").unwrap();
    let link = tmp.path().join("link.json");
    symlink(&real, &link).unwrap();

    assert!(save_snippets_to(&link, &[]).is_err());

    let normal = tmp.path().join("normal.json");
    let huge_text = "x".repeat(MAX_SNIPPET_TEXT_CHARS + 1);
    assert!(upsert_snippet_in(&normal, "too_big", &huge_text).is_err());
    assert!(save_snippets_to(
        &normal,
        &[SnippetEntry {
            key: "ok".to_string(),
            text: "hi".to_string(),
        }]
    )
    .is_ok());
}

#[test]
fn snippets_deduplicate_keys_and_skip_invalid_entries_on_load() {
    use std::fs;

    use super::TempTestDir;
    use super::super::omniray_snippets::load_snippets_from;

    let tmp = TempTestDir::new("niridesk-snippets-dedup");
    let path = tmp.path().join("snippets.json");
    fs::write(
        &path,
        br#"[
            {"key":"dup","text":"first"},
            {"key":"bad key","text":"ignored"},
            {"key":"empty","text":"   "},
            {"key":"dup","text":"second"}
        ]"#,
    )
    .unwrap();
    let loaded = load_snippets_from(&path);
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].key, "dup");
    assert_eq!(loaded[0].text, "second");
}

#[test]
fn snippets_expand_multiple_occurrences_of_clipboard_and_date() {
    use super::super::omniray_snippets::expand_snippet_template;

    let out = expand_snippet_template(
        "[{{date}}] {{clipboard}} -> {{clipboard}}",
        Some("niridesk"),
        0,
        0,
    );
    assert_eq!(out, "[1970-01-01] niridesk -> niridesk");
}

#[test]
fn omni_eval_microsecond_epoch_and_negative_epoch_dates() {
    let us = eval_omni_expression("1735000000000000 to date").expect("us epoch");
    assert_eq!(us.primary_output, "2024-12-24 00:26:40 UTC");
    assert!(us.subtitle.contains("src us"));

    let zero = eval_omni_expression("0 to date").expect("epoch zero");
    assert_eq!(zero.primary_output, "1970-01-01 00:00:00 UTC");

    let iso_z = eval_omni_expression("2024-12-24T00:26:40Z to epoch").expect("iso z");
    assert_eq!(iso_z.primary_output, "1735000000");

    assert!(eval_omni_expression("2024-13-01 to epoch").is_none());
    assert!(eval_omni_expression("2024-01-01 25:00:00 to epoch").is_none());
}

#[test]
fn omni_eval_world_clock_bilingual_zone_aliases() {
    for (q, expected_tag) in [
        ("1735000000 to 东京", "JST"),
        ("1735000000 to 上海", "CST"),
        ("1735000000 to 北京", "CST"),
        ("1735000000 to 纽约", "EST"),
        ("1735000000 to 伦敦", "GMT"),
    ] {
        let res = eval_omni_expression(q).expect("bilingual zone");
        assert!(res.primary_output.ends_with(expected_tag), "got {}", res.primary_output);
    }
}

#[test]
fn omni_eval_base_and_css_conversions_remain_exact() {
    assert_eq!(eval_omni_expression("0xff to dec").unwrap().primary_output, "255");
    assert_eq!(eval_omni_expression("42 to bin").unwrap().primary_output, "0b101010");
    assert_eq!(eval_omni_expression("255 to oct").unwrap().primary_output, "0o377");
    assert_eq!(eval_omni_expression("512 GiB to MiB").unwrap().primary_output, "524288 MiB");
    assert_eq!(eval_omni_expression("16px to rem").unwrap().primary_output, "1 rem");
}

#[test]
fn omniray_boundary_non_ascii_case_whitespace_and_color_inputs_never_panic() {
    // 8-byte multi-byte payloads and underscore-separated non-ASCII hex strings
    assert!(parse_hex_color("🦀🦀").is_none());
    assert!(parse_hex_color("12é4567").is_none());
    assert!(parse_hex_color("1_2_🦀").is_none());
    let rgba = parse_hex_color("39C5BB80").expect("valid 8-digit RGBA hex");
    assert_eq!((rgba.hex.as_str(), rgba.r, rgba.g, rgba.b, rgba.a), ("#39C5BB80", 57, 197, 187, 128));

    // CSS color function boundaries: empty/multi-byte names, NaN/Inf, out-of-range alpha/lightness
    for bad in [
        "()",
        "🦀()",
        "İ()",
        "rgb(🦀, 0, 0)",
        "rgb(NaN, 0, 0)",
        "rgb(0, 0, 0, NaN)",
        "rgb(0, 0, 0, Inf)",
        "rgb(0, 0, 0, -0.1)",
        "hsl(1e309, 50%, 50%)",
        "hsl(180, 50%, -1%)",
    ] {
        assert!(parse_css_color_func(bad).is_none(), "expected None for {bad:?}");
    }
    let rgba_fn = parse_css_color_func("rgba(255, 0, 0, 0.5)").expect("valid rgba()");
    assert_eq!((rgba_fn.hex.as_str(), rgba_fn.a), ("#FF000080", 128));

    // 8-byte `0x` literals with non-ASCII tails must return None without slicing panic
    assert!(eval_omni_expression("0x12🦀").is_none());
    assert!(eval_omni_expression("0x🦀é").is_none());

    // Case-expanding `'İ'` (2 UTF-8 bytes -> 3 bytes under full `to_lowercase()`) must not panic
    // when splitting unit/datetime expressions via `to_ascii_lowercase()`
    for q in [
        "İ px in rem",
        "İ16px in rem",
        "16px in İrem",
        "İ in utc",
        "İ to epoch",
        "100px\u{00A0}in\u{00A0}rem",
        "1735000000\u{3000}to\u{3000}tokyo",
        "1e\u{00A0}2 + 0",
        "1e+é + 0",
        "1E🦀 + 0",
    ] {
        assert!(eval_omni_expression(q).is_none(), "expected None for {q:?}");
    }

    // Multi-byte Unicode whitespace in MathParser::skip_ws / units / leading '=' trimming
    assert_eq!(eval_omni_expression("1\u{3000}+\u{00A0}2").unwrap().primary_output, "3");
    assert_eq!(eval_omni_expression("1\u{2009}*\u{200A}3").unwrap().primary_output, "3");
    assert_eq!(eval_omni_expression("2\u{3000}**\u{3000}3").unwrap().primary_output, "8");
    assert_eq!(eval_omni_expression("1\u{3000}GiB in MiB").unwrap().primary_output, "1024 MiB");
    assert_eq!(eval_omni_expression("=\u{3000}#39c5bb").unwrap().primary_output, "#39C5BB");
}
