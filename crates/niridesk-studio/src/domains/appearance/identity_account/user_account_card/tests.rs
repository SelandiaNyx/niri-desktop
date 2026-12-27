//! Headless pure-Rust unit tests for Bidi/control sanitization, bounded truncation, group/shell
//! validation, and localized formatters in `appearance::identity_account::user_account_card`.
//!
//! - **Owns**: Deterministic verification of `sanitize_account_display_text`,
//!   `format_user_display_name`, `sanitize_shell_path_display`, `format_shell_option_label`,
//!   `is_admin_group_name`, `sanitize_group_chip`, and dual-locale Polkit `chsh`
//!   confirmation/status formatters across the canonical 17 Bidi/invisible format chars, all 65
//!   C0/C1 controls, Unicode whitespace, scalar bounds, idempotency, and single-language purity
//!   via `validate_single_language_copy` without a GTK display server, `env::set_var`, or
//!   hardcoded host paths.
//! - **Does NOT own**: Live GTK rendering or Polkit integration tests.

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;

use super::sanitize::{
    MAX_ACCOUNT_FIELD_CHARS, MAX_ERROR_CHARS, MAX_GROUP_CHIP_CHARS, MAX_SHELL_PATH_CHARS,
    format_shell_changed_msg, format_shell_confirm_body, format_shell_failed_msg,
    format_shell_option_label, format_user_display_name, is_admin_group_name,
    sanitize_account_display_text, sanitize_group_chip, sanitize_shell_path_display,
};

type DisplayNameCase<'a> = (&'a str, &'a str, &'a str);
type ShellLabelCase<'a> = (&'a str, &'a str);
type AdminGroupCase<'a> = (&'a str, bool);
type TruncateCase<'a> = (&'a str, usize, &'a str);
type ChshShellFormatter = fn(&str, UiLocale) -> String;

const LOCALES: [UiLocale; 2] = [UiLocale::ZhCn, UiLocale::EnUs];

/// Exact canonical 17 Unicode Bidi override/isolate/mark and invisible format scalar values.
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Representative ASCII control whitespace and Unicode horizontal/line/ideographic spaces.
const UNICODE_SPACES: [char; 10] = [
    ' ', '\t', '\r', '\n', '\u{000B}', '\u{000C}', '\u{0085}', '\u{00A0}', '\u{2003}', '\u{3000}',
];

const REPRESENTATIVE_CONTROLS: [char; 8] = [
    '\x00', '\x07', '\x0B', '\x0C', '\x1B', '\x7F', '\u{0085}', '\u{009F}',
];

const fn is_strictly_ascending_chars<const N: usize>(chars: [char; N]) -> bool {
    let mut i = 1;
    while i < N {
        if (chars[i - 1] as u32) >= (chars[i] as u32) {
            return false;
        }
        i += 1;
    }
    true
}

const fn none_are_ascii_or_whitespace<const N: usize>(chars: [char; N]) -> bool {
    let mut i = 0;
    while i < N {
        let ch = chars[i];
        if ch.is_ascii() || ch == '\u{0085}' || ch == '\u{00A0}' || ch == '\u{2003}' {
            return false;
        }
        i += 1;
    }
    true
}

fn to_design_locale(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

fn contains_han(s: &str) -> bool {
    s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

fn has_forbidden_display_char(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || ALL_17_BIDI_CHARS.contains(&c))
}

fn all_c0_and_c1_controls() -> impl Iterator<Item = char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
}

fn assert_single_language(loc: UiLocale, text: &str) {
    assert_eq!(
        validate_single_language_copy(to_design_locale(loc), text),
        Ok(()),
        "single-language copy audit failed for {loc:?}: {text:?}"
    );
    match loc {
        UiLocale::ZhCn => assert!(contains_han(text), "expected Han text in {text:?}"),
        UiLocale::EnUs => assert!(!contains_han(text), "unexpected Han text in {text:?}"),
    }
}

#[test]
fn constants_and_canonical_bidi_table_invariants() {
    const { assert!(MAX_GROUP_CHIP_CHARS == 64) };
    const { assert!(MAX_ACCOUNT_FIELD_CHARS == 128) };
    const { assert!(MAX_SHELL_PATH_CHARS == 160) };
    const { assert!(MAX_ERROR_CHARS == 200) };
    const { assert!(MAX_GROUP_CHIP_CHARS < MAX_ACCOUNT_FIELD_CHARS) };
    const { assert!(MAX_ACCOUNT_FIELD_CHARS < MAX_SHELL_PATH_CHARS) };
    const { assert!(MAX_SHELL_PATH_CHARS < MAX_ERROR_CHARS) };
    const { assert!(ALL_17_BIDI_CHARS.len() == 17) };
    const { assert!(is_strictly_ascending_chars(ALL_17_BIDI_CHARS)) };
    const { assert!(none_are_ascii_or_whitespace(ALL_17_BIDI_CHARS)) };
    const { assert!(UNICODE_SPACES.len() == 10) };
    const { assert!(LOCALES.len() == 2) };

    for ch in ALL_17_BIDI_CHARS {
        assert!(!ch.is_whitespace(), "bidi char {ch:?} classified as space");
        assert!(!ch.is_control(), "bidi char {ch:?} classified as control");
    }
}

#[test]
fn sanitize_strips_all_17_bidi_chars_individually_and_combined() {
    let mut combined = String::from("  ");
    for ch in ALL_17_BIDI_CHARS {
        let wrapped = format!("a{ch}b");
        assert_eq!(sanitize_account_display_text(&wrapped, 16), "ab", "{ch:?}");
        assert_eq!(sanitize_account_display_text(&ch.to_string(), 16), "", "{ch:?}");
        combined.push(ch);
    }
    combined.push_str("alice");
    for ch in ALL_17_BIDI_CHARS {
        combined.push(ch);
    }
    combined.push_str("dev");
    assert_eq!(sanitize_account_display_text(&combined, 64), "alicedev");
}

#[test]
fn sanitize_handles_all_65_c0_and_c1_controls_whitespace_first() {
    let mut count = 0_usize;
    for ch in all_c0_and_c1_controls() {
        count += 1;
        let wrapped = format!("tok1{ch}tok2");
        let expected = if matches!(
            ch,
            '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}'
        ) {
            "tok1 tok2"
        } else {
            "tok1tok2"
        };
        assert_eq!(
            sanitize_account_display_text(&wrapped, 32),
            expected,
            "control {ch:?}"
        );
        let solo = ch.to_string();
        assert_eq!(sanitize_account_display_text(&solo, 32), "", "solo {ch:?}");
    }
    assert_eq!(count, 65);
}

#[test]
fn sanitize_collapses_unicode_whitespace_and_trims_edges() {
    for sp in UNICODE_SPACES {
        let input = format!("{sp}{sp}left{sp}{sp}right{sp}{sp}");
        assert_eq!(
            sanitize_account_display_text(&input, 32),
            "left right",
            "space {sp:?}"
        );
        assert_eq!(sanitize_account_display_text(&sp.to_string(), 32), "");
    }

    let hostile = "  \u{202E}alice\r\n\t\u{2066}smith\u{2069}\x00\x07\u{200B}\u{200F}\u{061C}\u{2060}\u{FEFF}  \u{00A0}dev\u{2003}\u{3000}";
    assert_eq!(sanitize_account_display_text(hostile, 64), "alice smith dev");
    assert_eq!(
        sanitize_account_display_text(
            "\r\n\t\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{200E}\x1b\u{200B}\u{0085}\u{3000}",
            32
        ),
        ""
    );
}

#[test]
fn sanitize_bounds_scalar_length_exact_off_by_one_and_utf8_safety() {
    let cases: [TruncateCase<'_>; 18] = [
        ("", 0, ""),
        ("", 8, ""),
        ("alice", 0, ""),
        ("alice", 1, "…"),
        ("a", 1, "a"),
        ("a ", 1, "a"),
        ("a\u{200B}", 1, "a"),
        ("a\u{200B}b", 1, "…"),
        ("alice", 4, "ali…"),
        ("alice", 5, "alice"),
        ("alice", 6, "alice"),
        ("abc   defgh", 5, "abc…"),
        ("a b", 2, "a…"),
        ("a b c", 3, "a…"),
        ("你好世界测试", 4, "你好世…"),
        ("你好世界", 4, "你好世界"),
        ("🦀é你", 3, "🦀é你"),
        ("🦀é你a", 3, "🦀é…"),
    ];
    for (raw, max_chars, expected) in cases {
        let got = sanitize_account_display_text(raw, max_chars);
        assert_eq!(got, expected, "raw={raw:?} max={max_chars}");
        assert!(got.chars().count() <= max_chars);
        assert!(!has_forbidden_display_char(&got));
    }

    let exact_err = "e".repeat(MAX_ERROR_CHARS);
    assert_eq!(sanitize_account_display_text(&exact_err, MAX_ERROR_CHARS), exact_err);

    let over_err = "e".repeat(MAX_ERROR_CHARS + 1);
    let capped = sanitize_account_display_text(&over_err, MAX_ERROR_CHARS);
    assert_eq!(capped.chars().count(), MAX_ERROR_CHARS);
    assert!(capped.ends_with('…'));
}

#[test]
fn user_display_name_sanitizes_deduplicates_and_caps_fields() {
    let cases: [DisplayNameCase<'_>; 10] = [
        ("alice", "Alice\r\n\u{202E}Doe", "alice (Alice Doe)"),
        ("alice", "alice", "alice"),
        ("  alice\u{200B}", "alice\u{00A0}", "alice"),
        ("alice", "Alice", "alice (Alice)"),
        ("alice", "\u{202E}\t\n\x07", "alice"),
        ("\u{202E}\x07", "\r\n\u{3000}", "—"),
        ("", "", "—"),
        ("\u{2066}", "Only\u{200B}Real", "OnlyReal"),
        ("al\x00ice", "al\u{200D}ice", "alice"),
        ("user\u{0085}1", "Real\u{2003}Name", "user 1 (Real Name)"),
    ];
    for (user, real, expected) in cases {
        let got = format_user_display_name(user, real);
        assert_eq!(got, expected, "user={user:?} real={real:?}");
        assert!(!has_forbidden_display_char(&got));
    }

    // Two distinct raw names sharing the first MAX_ACCOUNT_FIELD_CHARS scalars exceed the cap,
    // collapse to the same truncated string (127 chars + '…'), and therefore deduplicate.
    let shared_prefix = "a".repeat(MAX_ACCOUNT_FIELD_CHARS);
    let long_user = format!("{shared_prefix}X");
    let long_real = format!("{shared_prefix}Y");
    let deduped = format_user_display_name(&long_user, &long_real);
    assert_eq!(deduped.chars().count(), MAX_ACCOUNT_FIELD_CHARS);
    assert!(deduped.ends_with('…'));
    assert!(!deduped.contains('('));

    // Exact-cap distinct names (different final char at index 127) do NOT truncate or deduplicate.
    let exact_prefix = "a".repeat(MAX_ACCOUNT_FIELD_CHARS - 1);
    let exact_pair = format_user_display_name(
        &format!("{exact_prefix}X"),
        &format!("{exact_prefix}Y"),
    );
    assert_eq!(exact_pair.chars().count(), MAX_ACCOUNT_FIELD_CHARS * 2 + 3);
    assert!(exact_pair.contains(" ("));

    // Distinct truncated fields remain formatted as `safe_user (safe_real)`.
    let long_a = "u".repeat(MAX_ACCOUNT_FIELD_CHARS + 20);
    let long_b = "你".repeat(MAX_ACCOUNT_FIELD_CHARS + 20);
    let combined = format_user_display_name(&long_a, &long_b);
    let expected_a = format!("{}…", "u".repeat(MAX_ACCOUNT_FIELD_CHARS - 1));
    let expected_b = format!("{}…", "你".repeat(MAX_ACCOUNT_FIELD_CHARS - 1));
    assert_eq!(combined, format!("{expected_a} ({expected_b})"));
}

#[test]
fn shell_labels_and_paths_sanitize_match_known_shells_and_cap_length() {
    let cases: [ShellLabelCase<'_>; 14] = [
        ("/usr/bin/fish", "Fish (/usr/bin/fish)"),
        ("/bin/bash", "Bash (/bin/bash)"),
        ("/bin/zsh", "Zsh (/bin/zsh)"),
        ("/usr/bin/fish/", "Fish (/usr/bin/fish/)"),
        ("fish", "Fish (fish)"),
        ("bash", "Bash (bash)"),
        ("zsh", "Zsh (zsh)"),
        ("/bin/FISH", "/bin/FISH"),
        ("/usr/bin/fish ", "/usr/bin/fish"),
        ("/usr/bin/\u{202E}fish\n", "/usr/bin/fish"),
        ("/usr/bin/nu", "/usr/bin/nu"),
        ("", "—"),
        ("\u{202E}\r\n\x07", "—"),
        ("   \t\u{0085}\u{3000}", "—"),
    ];
    for (raw, expected) in cases {
        let got = format_shell_option_label(raw);
        assert_eq!(got, expected, "raw={raw:?}");
        assert!(!has_forbidden_display_char(&got));
    }

    assert_eq!(sanitize_shell_path_display("\u{202E}\r\n\x07"), "—");
    assert_eq!(sanitize_shell_path_display("  /bin/\u{2066}zsh\t"), "/bin/zsh");

    let exact_shell = format!("/bin/{}", "s".repeat(MAX_SHELL_PATH_CHARS - 5));
    assert_eq!(sanitize_shell_path_display(&exact_shell), exact_shell);

    let over_shell = format!("/usr/local/bin/{}", "s".repeat(MAX_SHELL_PATH_CHARS + 20));
    let capped_path = sanitize_shell_path_display(&over_shell);
    assert_eq!(capped_path.chars().count(), MAX_SHELL_PATH_CHARS);
    assert!(capped_path.ends_with('…'));

    let capped_label = format_shell_option_label(&over_shell);
    assert_eq!(capped_label.chars().count(), MAX_SHELL_PATH_CHARS);
    assert!(capped_label.ends_with('…'));

    let long_fish = format!("/{}/fish", "d".repeat(MAX_SHELL_PATH_CHARS));
    let capped_fish = format_shell_option_label(&long_fish);
    assert!(capped_fish.starts_with("Fish (/"));
    assert_eq!(capped_fish.chars().count(), MAX_SHELL_PATH_CHARS);
    assert!(capped_fish.ends_with('…'));
}

#[test]
fn group_chips_and_admin_check_resist_spoofing_and_cap_length() {
    let cases: [AdminGroupCase<'_>; 12] = [
        ("wheel", true),
        ("sudo", true),
        ("Wheel", false),
        ("SUDO", false),
        (" wheel", false),
        ("wheel ", false),
        ("\tsudo", false),
        ("sudo\n", false),
        ("wheel sudo", false),
        ("video", false),
        ("docker", false),
        ("", false),
    ];
    for (raw, expected) in cases {
        assert_eq!(is_admin_group_name(raw), expected, "raw={raw:?}");
    }

    for ch in ALL_17_BIDI_CHARS {
        assert!(!is_admin_group_name(&format!("wheel{ch}")), "{ch:?}");
        assert!(!is_admin_group_name(&format!("{ch}sudo")), "{ch:?}");
    }
    for ch in REPRESENTATIVE_CONTROLS {
        assert!(!is_admin_group_name(&format!("wheel{ch}")), "{ch:?}");
        assert!(!is_admin_group_name(&format!("{ch}wheel")), "{ch:?}");
    }

    assert_eq!(
        sanitize_group_chip("video\r\n\u{202E}render"),
        Some("video render".to_string())
    );
    assert_eq!(sanitize_group_chip("\u{202E}\t\x00\u{0085}\u{00A0}"), None);
    assert_eq!(sanitize_group_chip(""), None);

    let exact_group = "g".repeat(MAX_GROUP_CHIP_CHARS);
    assert_eq!(sanitize_group_chip(&exact_group), Some(exact_group));

    let over_group = "g".repeat(MAX_GROUP_CHIP_CHARS + 1);
    let capped = sanitize_group_chip(&over_group).expect("non-empty group");
    assert_eq!(capped.chars().count(), MAX_GROUP_CHIP_CHARS);
    assert!(capped.ends_with('…'));

    let cjk_group = "组".repeat(MAX_GROUP_CHIP_CHARS + 5);
    let capped_cjk = sanitize_group_chip(&cjk_group).expect("non-empty CJK group");
    assert_eq!(capped_cjk.chars().count(), MAX_GROUP_CHIP_CHARS);
    assert!(capped_cjk.ends_with('…'));
}

#[test]
fn chsh_confirm_body_sanitizes_and_passes_single_language_copy_audit() {
    let hostile_user = "alice\u{202E}\r\n\u{0085}dev";
    let hostile_shell = "/bin/\u{2066}fish\t\x07";
    let zh_clean = format_shell_confirm_body("测试账户", "/usr/bin/fish", UiLocale::ZhCn);
    let en_clean = format_shell_confirm_body("alice", "/usr/bin/fish", UiLocale::EnUs);
    assert_single_language(UiLocale::ZhCn, &zh_clean);
    assert_single_language(UiLocale::EnUs, &en_clean);
    assert_ne!(zh_clean, en_clean);
    assert!(!zh_clean.contains("Shell"));

    for loc in LOCALES {
        let confirm = format_shell_confirm_body(hostile_user, hostile_shell, loc);
        assert!(!has_forbidden_display_char(&confirm), "{loc:?}: {confirm:?}");
        assert!(confirm.contains("alice dev"));
        assert!(confirm.contains("/bin/fish"));
        if loc == UiLocale::EnUs {
            assert_single_language(loc, &confirm);
        } else {
            assert!(contains_han(&confirm));
        }

        let fallback = format_shell_confirm_body("\u{202E}\t\x07", "\r\n\u{2066}", loc);
        assert!(!has_forbidden_display_char(&fallback));
        assert_eq!(fallback.matches('—').count(), 2, "{loc:?}: {fallback:?}");
        assert_single_language(loc, &fallback);

        let long_user = "u".repeat(MAX_ACCOUNT_FIELD_CHARS + 40);
        let long_shell = format!("/bin/{}", "s".repeat(MAX_SHELL_PATH_CHARS + 40));
        let capped = format_shell_confirm_body(&long_user, &long_shell, loc);
        assert!(capped.contains(&format!("{}…", "u".repeat(MAX_ACCOUNT_FIELD_CHARS - 1))));
        assert!(capped.contains(&format!("/bin/{}…", "s".repeat(MAX_SHELL_PATH_CHARS - 6))));
        assert!(!has_forbidden_display_char(&capped));
    }
}

#[test]
fn chsh_changed_and_failed_formatters_enforce_purity_bounds_and_fallbacks() {
    let formatters: [ChshShellFormatter; 2] = [format_shell_changed_msg, format_shell_failed_msg];
    for fmt_fn in formatters {
        let zh = fmt_fn("/usr/bin/fish", UiLocale::ZhCn);
        let en = fmt_fn("/usr/bin/fish", UiLocale::EnUs);
        assert_single_language(UiLocale::ZhCn, &zh);
        assert_single_language(UiLocale::EnUs, &en);
        assert_ne!(zh, en);
    }

    let hostile_shell = "/bin/\u{2066}fish\t\x07";
    let hostile_err = "polkit\r\n\u{202E}denied:\t\x07auth\u{2066}";
    for loc in LOCALES {
        let changed = format_shell_changed_msg(hostile_shell, loc);
        assert!(!has_forbidden_display_char(&changed));
        assert!(changed.contains("/bin/fish"));
        assert_single_language(loc, &changed);

        let changed_empty = format_shell_changed_msg("\u{202E}\x00\u{3000}", loc);
        assert!(!has_forbidden_display_char(&changed_empty));
        assert!(changed_empty.contains('—'));
        assert_single_language(loc, &changed_empty);

        let failed = format_shell_failed_msg(hostile_err, loc);
        assert!(!has_forbidden_display_char(&failed));
        assert!(failed.contains("polkit denied: auth"));
        if loc == UiLocale::EnUs {
            assert_single_language(loc, &failed);
        } else {
            assert!(contains_han(&failed));
        }

        let localized_err = match loc {
            UiLocale::ZhCn => "鉴权服务拒绝请求",
            UiLocale::EnUs => "polkit service denied request",
        };
        assert_single_language(loc, &format_shell_failed_msg(localized_err, loc));

        let empty_failed = format_shell_failed_msg("\u{202E}\r\n\x07\u{00A0}", loc);
        assert!(!has_forbidden_display_char(&empty_failed));
        assert_single_language(loc, &empty_failed);
        match loc {
            UiLocale::ZhCn => assert!(empty_failed.contains("未知错误")),
            UiLocale::EnUs => assert!(empty_failed.contains("unknown error")),
        }

        let long_shell = format!("/bin/{}", "z".repeat(MAX_SHELL_PATH_CHARS + 30));
        let capped_changed = format_shell_changed_msg(&long_shell, loc);
        assert!(capped_changed.contains(&format!("/bin/{}…", "z".repeat(MAX_SHELL_PATH_CHARS - 6))));

        let long_err = "e".repeat(MAX_ERROR_CHARS + 30);
        let capped_failed = format_shell_failed_msg(&long_err, loc);
        assert!(capped_failed.contains(&format!("{}…", "e".repeat(MAX_ERROR_CHARS - 1))));
    }
}

#[test]
fn all_display_formatters_strip_every_bidi_and_representative_control() {
    for ch in ALL_17_BIDI_CHARS
        .into_iter()
        .chain(REPRESENTATIVE_CONTROLS)
    {
        let u = format!("al{ch}ice");
        let s = format!("/bin/{ch}zsh");
        let e = format!("err{ch}msg");
        assert!(!has_forbidden_display_char(&format_user_display_name(&u, &e)));
        assert!(!has_forbidden_display_char(&sanitize_shell_path_display(&s)));
        assert!(!has_forbidden_display_char(&format_shell_option_label(&s)));
        assert!(
            sanitize_group_chip(&u).is_none_or(|chip| !has_forbidden_display_char(&chip))
        );
        for loc in LOCALES {
            assert!(!has_forbidden_display_char(&format_shell_confirm_body(&u, &s, loc)));
            assert!(!has_forbidden_display_char(&format_shell_changed_msg(&s, loc)));
            assert!(!has_forbidden_display_char(&format_shell_failed_msg(&e, loc)));
        }
    }
}

#[test]
fn sanitize_helpers_are_idempotent_on_clean_and_truncated_outputs() {
    let samples = [
        "  \u{202E}alice\r\n\tdev  ",
        "你好世界测试用户名称",
        "/usr/bin/\u{2066}fish\n",
        "🦀é\u{200B}group\u{3000}name",
        &"x".repeat(MAX_ERROR_CHARS + 25),
    ];
    for raw in samples {
        let once = sanitize_account_display_text(raw, 12);
        let twice = sanitize_account_display_text(&once, 12);
        assert_eq!(once, twice, "not idempotent for {raw:?}");

        let path_once = sanitize_shell_path_display(raw);
        let path_twice = sanitize_shell_path_display(&path_once);
        assert_eq!(path_once, path_twice);

        if let Some(chip_once) = sanitize_group_chip(raw) {
            assert_eq!(sanitize_group_chip(&chip_once), Some(chip_once));
        }
    }
}
