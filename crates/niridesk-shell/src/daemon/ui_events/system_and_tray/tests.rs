//! Pure unit tests for `daemon::ui_events::system_and_tray` helper logic (no GTK display).
//!
//! ## What This File Owns
//! - Single-locale Wi-Fi auth prompt formatting edge cases (Bidi/controls/Unicode ws/long SSIDs).
//! - Saturating tray item count conversion boundaries and monotonicity.
//! - Studio `app_id` ASCII case-insensitive matching and rejection of lookalikes/padding/controls.
//! - Polkit cancel cookie precedence, Unicode whitespace trimming, and fallback invariants.
//! - `PerfMode` and archetype `CornerProfile` cycling helpers consumed by `radio_and_modes`.
//!
//! ## What This File Does NOT Own
//! - GTK4 coordinator event routing tests (requires a live display server).

use niridesk_design::{CornerProfile, find_preset};
use niridesk_ipc::{PerfMode, UiLocale};

use super::power_and_polkit::{is_studio_app_id, resolve_polkit_cancel_cookie};
use super::radio_and_modes::wifi_needs_auth_label;
use super::tray_and_calendar::clamp_tray_item_count;
use crate::daemon::STUDIO_APP_ID;
use crate::state::next_archetype_preset_id;

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format code points.
const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

/// 18 canonical Unicode `White_Space` code points spanning ASCII, controls, and typographic spaces.
const ALL_18_UNICODE_WS: [char; 18] = [
    ' ', '\t', '\n', '\u{000B}', '\u{000C}', '\r', '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2000}',
    '\u{2003}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

/// All 65 C0 (`U+0000..=U+001F`), DEL (`U+007F`), and C1 (`U+0080..=U+009F`) control characters.
fn all_65_controls() -> impl Iterator<Item = char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
}

fn contains_cjk(text: &str) -> bool {
    text.chars().any(|ch| ('\u{4E00}'..='\u{9FFF}').contains(&ch))
}

#[test]
fn unicode_test_tables_satisfy_expected_counts_and_predicates() {
    assert_eq!(ALL_17_BIDI.len(), 17);
    assert_eq!(ALL_18_UNICODE_WS.len(), 18);
    assert_eq!(all_65_controls().count(), 65);
    for ch in ALL_18_UNICODE_WS {
        assert!(ch.is_whitespace(), "expected whitespace for {ch:?}");
    }
    for ch in all_65_controls() {
        assert!(ch.is_control(), "expected control for {ch:?}");
    }
}

#[test]
fn wifi_needs_auth_label_formats_clean_single_locale() {
    assert_eq!(
        wifi_needs_auth_label(UiLocale::ZhCn, "Home-5G"),
        "连接 Home-5G 需要密码，请在 Studio 网络页输入"
    );
    assert_eq!(
        wifi_needs_auth_label(UiLocale::EnUs, "Home-5G"),
        "Home-5G requires a password — open Studio Network"
    );
    assert!(!contains_cjk(&wifi_needs_auth_label(UiLocale::EnUs, "Home-5G")));
}

#[test]
fn wifi_needs_auth_label_handles_empty_unicode_and_special_ssids() {
    assert_eq!(
        wifi_needs_auth_label(UiLocale::ZhCn, ""),
        "连接  需要密码，请在 Studio 网络页输入"
    );
    assert_eq!(
        wifi_needs_auth_label(UiLocale::EnUs, ""),
        " requires a password — open Studio Network"
    );

    let unicode_ssid = "Café-5G 🌐";
    assert_eq!(
        wifi_needs_auth_label(UiLocale::ZhCn, unicode_ssid),
        "连接 Café-5G 🌐 需要密码，请在 Studio 网络页输入"
    );
    let en_unicode = wifi_needs_auth_label(UiLocale::EnUs, unicode_ssid);
    assert_eq!(
        en_unicode,
        "Café-5G 🌐 requires a password — open Studio Network"
    );
    assert!(!contains_cjk(&en_unicode));

    let special_ssid = "a'b\"c&d$e%f\\g/../;rm";
    assert!(wifi_needs_auth_label(UiLocale::ZhCn, special_ssid).contains(special_ssid));
    let en_special = wifi_needs_auth_label(UiLocale::EnUs, special_ssid);
    assert!(en_special.contains(special_ssid));
    assert!(!contains_cjk(&en_special));
}

#[test]
fn wifi_needs_auth_label_sanitizes_bidi_controls_ws_and_keeps_long_ssids() {
    for ch in ALL_17_BIDI
        .iter()
        .copied()
        .chain(ALL_18_UNICODE_WS.iter().copied())
        .chain(all_65_controls())
    {
        let ssid = format!("ap{ch}5g");
        let zh = wifi_needs_auth_label(UiLocale::ZhCn, &ssid);
        let en = wifi_needs_auth_label(UiLocale::EnUs, &ssid);
        let expected = if ch.is_whitespace() { "ap 5g" } else { "ap5g" };
        assert_eq!(zh, format!("连接 {expected} 需要密码，请在 Studio 网络页输入"), "{ch:?}");
        assert_eq!(en, format!("{expected} requires a password — open Studio Network"), "{ch:?}");
        assert!(!contains_cjk(&en), "CJK leaked into EnUs for {ch:?}");
    }

    let spoof = "  \u{202E}Cafe\r\n\tFree\x1b[31m\0\u{2066}  ";
    assert_eq!(
        wifi_needs_auth_label(UiLocale::ZhCn, spoof),
        "连接 Cafe Free[31m 需要密码，请在 Studio 网络页输入"
    );
    assert_eq!(
        wifi_needs_auth_label(UiLocale::EnUs, spoof),
        "Cafe Free[31m requires a password — open Studio Network"
    );

    let long_ssid = "网络📶".repeat(512);
    let zh_long = wifi_needs_auth_label(UiLocale::ZhCn, &long_ssid);
    let en_long = wifi_needs_auth_label(UiLocale::EnUs, &long_ssid);
    assert!(zh_long.contains(&long_ssid));
    assert!(en_long.contains(&long_ssid));
    assert!(zh_long.len() > long_ssid.len());
    assert!(en_long.len() > long_ssid.len());
}

#[test]
fn clamp_tray_item_count_saturates_safely() {
    assert_eq!(clamp_tray_item_count(0), 0);
    assert_eq!(clamp_tray_item_count(42), 42);
    assert_eq!(clamp_tray_item_count(usize::MAX / 2), u32::MAX);
    assert_eq!(clamp_tray_item_count(usize::MAX), u32::MAX);
}

#[test]
fn clamp_tray_item_count_respects_exact_u32_max_boundary_and_monotonicity() {
    let u32_max_usize = usize::try_from(u32::MAX).unwrap_or(usize::MAX);
    let samples = [
        0_usize,
        1,
        2,
        255,
        usize::from(u16::MAX),
        u32_max_usize.saturating_sub(2),
        u32_max_usize.saturating_sub(1),
        u32_max_usize,
        u32_max_usize.saturating_add(1),
        usize::MAX / 2,
        usize::MAX,
    ];
    assert_eq!(clamp_tray_item_count(1), 1);
    assert_eq!(clamp_tray_item_count(u32_max_usize.saturating_sub(1)), u32::MAX - 1);
    assert_eq!(clamp_tray_item_count(u32_max_usize), u32::MAX);
    assert_eq!(clamp_tray_item_count(u32_max_usize.saturating_add(1)), u32::MAX);

    let mut prev = 0_u32;
    for s in samples {
        let clamped = clamp_tray_item_count(s);
        assert!(clamped >= prev, "non-monotonic at {s}: {clamped} < {prev}");
        if s <= u32_max_usize {
            assert_eq!(usize::try_from(clamped).ok(), Some(s));
        } else {
            assert_eq!(clamped, u32::MAX);
        }
        prev = clamped;
    }
}

#[test]
fn is_studio_app_id_matches_case_insensitively() {
    assert!(!STUDIO_APP_ID.is_empty());
    assert!(STUDIO_APP_ID.is_ascii());
    assert!(!STUDIO_APP_ID.chars().any(|c| c.is_whitespace() || c.is_control()));

    assert!(is_studio_app_id(Some(STUDIO_APP_ID)));
    assert!(is_studio_app_id(Some("org.niridesk.Studio")));
    assert!(is_studio_app_id(Some("org.niridesk.studio")));
    assert!(is_studio_app_id(Some("ORG.NIRIDESK.STUDIO")));
    assert!(is_studio_app_id(Some("Org.NiriDesk.StUdIo")));
    assert!(!is_studio_app_id(Some("org.niridesk.Shell")));
    assert!(!is_studio_app_id(None));
}

#[test]
fn is_studio_app_id_rejects_padding_substrings_controls_and_homoglyphs() {
    let long_id = format!("{STUDIO_APP_ID}.{}", "x".repeat(4096));
    for rejected in [
        "",
        " ",
        " org.niridesk.Studio",
        "org.niridesk.Studio ",
        "org.niridesk.Studio.dev",
        "foo.org.niridesk.Studio",
        "org.niridesk.Studi",
        "studio",
        "org.niridesk.Studio\0",
        "org.niridesk.Studio\n",
        "org.niridesk.Studio\u{200B}",
        // Fullwidth Latin 'Ｓ', Cyrillic 'о', Unicode case-folding Kelvin 'K' and long-s 'ſ'.
        "org.niridesk.Ｓtudio",
        "org.nirides\u{212A}.Studio",
        "org.niridesk.\u{017F}tudio",
        "\u{043E}rg.niridesk.Studio",
        long_id.as_str(),
    ] {
        assert!(!is_studio_app_id(Some(rejected)), "rejected={rejected:?}");
    }

    for ch in ALL_17_BIDI
        .iter()
        .copied()
        .chain(ALL_18_UNICODE_WS.iter().copied())
        .chain(all_65_controls())
    {
        assert!(!is_studio_app_id(Some(&format!("{ch}{STUDIO_APP_ID}"))));
        assert!(!is_studio_app_id(Some(&format!("{STUDIO_APP_ID}{ch}"))));
        assert!(!is_studio_app_id(Some(&format!("org.niridesk.{ch}Studio"))));
    }
}

#[test]
fn resolve_polkit_cancel_cookie_prefers_explicit_then_active() {
    assert_eq!(
        resolve_polkit_cancel_cookie("req-1".to_string(), Some("act-2".to_string())),
        "req-1"
    );
    assert_eq!(
        resolve_polkit_cancel_cookie(String::new(), Some("act-2".to_string())),
        "act-2"
    );
    assert_eq!(resolve_polkit_cancel_cookie(String::new(), None), "");
}

#[test]
fn resolve_polkit_cancel_cookie_handles_unicode_ws_and_boundary_values() {
    assert_eq!(
        resolve_polkit_cancel_cookie("2-abc123:def456".to_string(), None),
        "2-abc123:def456"
    );
    assert_eq!(
        resolve_polkit_cancel_cookie(String::new(), Some(String::new())),
        ""
    );
    // Internal whitespace is preserved verbatim when explicit cookie is non-empty.
    assert_eq!(
        resolve_polkit_cancel_cookie("  req inner \t".to_string(), Some("act-2".to_string())),
        "req inner"
    );
    assert_eq!(
        resolve_polkit_cancel_cookie(String::new(), Some("cookie:with-sep".to_string())),
        "cookie:with-sep"
    );

    // Every canonical Unicode whitespace character in `requested` falls back to `active`,
    // and is stripped when wrapping an explicit cookie.
    for ws in ALL_18_UNICODE_WS {
        let only_ws = ws.to_string().repeat(2);
        assert_eq!(
            resolve_polkit_cancel_cookie(only_ws, Some("act-ws".to_string())),
            "act-ws",
            "ws-only {ws:?} should fall back"
        );
        let wrapped = format!("{ws}req-1{ws}");
        assert_eq!(
            resolve_polkit_cancel_cookie(wrapped, Some("act-ws".to_string())),
            "req-1",
            "ws {ws:?} should trim"
        );
    }

    // Both `requested` and `active` are stripped of Bidi/controls and trimmed symmetrically.
    assert_eq!(
        resolve_polkit_cancel_cookie(String::new(), Some("   ".to_string())),
        ""
    );
    assert_eq!(
        resolve_polkit_cancel_cookie("   ".to_string(), Some("  act-2  ".to_string())),
        "act-2"
    );
    assert_eq!(
        resolve_polkit_cancel_cookie("\u{200B}".to_string(), Some("act-2".to_string())),
        "act-2"
    );
    assert_eq!(
        resolve_polkit_cancel_cookie(
            " \u{202E}\x07\x1b ".to_string(),
            Some(" \u{2066}act-clean\u{FEFF}\x00 ".to_string())
        ),
        "act-clean"
    );
    assert_eq!(
        resolve_polkit_cancel_cookie(
            "\u{200B} req-clean\u{202E}\x07 ".to_string(),
            Some("act-2".to_string())
        ),
        "req-clean"
    );
    for ch in ALL_17_BIDI.iter().copied().chain(all_65_controls()) {
        assert_eq!(
            resolve_polkit_cancel_cookie(ch.to_string(), Some(format!(" {ch}act{ch} "))),
            "act",
            "failed to strip {ch:?}"
        );
        assert_eq!(
            resolve_polkit_cancel_cookie(String::new(), Some(ch.to_string())),
            "",
            "active-only {ch:?} should become empty"
        );
    }
}

#[test]
fn perf_mode_cycle_slugs_profiles_and_labels_stay_consistent() {
    assert_eq!(PerfMode::default(), PerfMode::Balanced);
    assert_eq!(
        PerfMode::ALL,
        [
            PerfMode::Eco,
            PerfMode::Balanced,
            PerfMode::Performance,
            PerfMode::Gaming,
        ]
    );

    assert_eq!(PerfMode::Eco.next(), PerfMode::Balanced);
    assert_eq!(PerfMode::Balanced.next(), PerfMode::Performance);
    assert_eq!(PerfMode::Performance.next(), PerfMode::Gaming);
    assert_eq!(PerfMode::Gaming.next(), PerfMode::Eco);

    for start in PerfMode::ALL {
        let cycled = start.next().next().next().next();
        assert_eq!(cycled, start);
        assert_eq!(PerfMode::from_slug(start.as_slug()), Some(start));
        assert!(!contains_cjk(start.label(UiLocale::EnUs)));
        assert!(!start.label(UiLocale::ZhCn).is_empty());
        assert!(!start.label(UiLocale::EnUs).is_empty());
    }

    assert_eq!(PerfMode::from_slug("  Power-Saver  "), Some(PerfMode::Eco));
    assert_eq!(PerfMode::from_slug("powersaver"), Some(PerfMode::Eco));
    assert_eq!(PerfMode::from_slug("BAL"), Some(PerfMode::Balanced));
    assert_eq!(PerfMode::from_slug("perf"), Some(PerfMode::Performance));
    assert_eq!(PerfMode::from_slug("  GAME "), Some(PerfMode::Gaming));

    for invalid in [
        "",
        "   ",
        "turbo",
        "auto",
        "eco\0",
        "eco\u{202E}",
        "\u{017F}co",
        "balanc\u{212A}",
    ] {
        assert_eq!(PerfMode::from_slug(invalid), None, "invalid={invalid:?}");
    }

    for ws in ALL_18_UNICODE_WS {
        assert_eq!(
            PerfMode::from_slug(&format!("{ws}eco{ws}")),
            Some(PerfMode::Eco),
            "ws={ws:?}"
        );
    }
    for ch in ALL_17_BIDI {
        assert_eq!(PerfMode::from_slug(&format!("{ch}eco")), None, "bidi={ch:?}");
        assert_eq!(PerfMode::from_slug(&format!("eco{ch}")), None, "bidi={ch:?}");
    }
    for ctrl in all_65_controls() {
        let expected = if ctrl.is_whitespace() {
            Some(PerfMode::Eco)
        } else {
            None
        };
        assert_eq!(
            PerfMode::from_slug(&format!("{ctrl}eco{ctrl}")),
            expected,
            "ctrl={ctrl:?}"
        );
    }

    assert_eq!(PerfMode::Eco.ppd_profile(), "power-saver");
    assert_eq!(PerfMode::Balanced.ppd_profile(), "balanced");
    assert_eq!(PerfMode::Performance.ppd_profile(), "performance");
    assert_eq!(PerfMode::Gaming.ppd_profile(), "performance");

    assert_eq!(PerfMode::Eco.pipewire_quantum(), 1024);
    assert_eq!(PerfMode::Balanced.pipewire_quantum(), 1024);
    assert_eq!(PerfMode::Performance.pipewire_quantum(), 512);
    assert_eq!(PerfMode::Gaming.pipewire_quantum(), 512);

    assert_eq!(PerfMode::Eco.label(UiLocale::ZhCn), "节能");
    assert_eq!(PerfMode::Balanced.label(UiLocale::ZhCn), "均衡");
    assert_eq!(PerfMode::Performance.label(UiLocale::ZhCn), "性能");
    assert_eq!(PerfMode::Gaming.label(UiLocale::ZhCn), "游戏");
    assert_eq!(PerfMode::Eco.label(UiLocale::EnUs), "Eco");
    assert_eq!(PerfMode::Balanced.label(UiLocale::EnUs), "Balanced");
    assert_eq!(PerfMode::Performance.label(UiLocale::EnUs), "Performance");
    assert_eq!(PerfMode::Gaming.label(UiLocale::EnUs), "Gaming");
}

#[test]
fn archetype_preset_cycle_advances_across_all_three_corner_profiles() {
    let transitions = [
        (CornerProfile::ArchitecturalCrisp, CornerProfile::SoftTactile),
        (CornerProfile::SoftTactile, CornerProfile::TechnicalChamfer),
        (CornerProfile::TechnicalChamfer, CornerProfile::ArchitecturalCrisp),
    ];

    for (current, expected_next) in transitions {
        let next_id = next_archetype_preset_id(current);
        assert!(!next_id.is_empty());
        assert!(next_id.is_ascii());
        assert!(!next_id.chars().any(|c| c.is_whitespace() || c.is_control()));
        let resolved = find_preset(next_id).map(|p| p.corner_profile);
        assert_eq!(
            resolved,
            Some(expected_next),
            "current={current:?} next_id={next_id:?}"
        );
    }

    // Three consecutive transitions return to the starting corner profile.
    let start = CornerProfile::ArchitecturalCrisp;
    let p1 = find_preset(next_archetype_preset_id(start)).map(|p| p.corner_profile);
    assert_eq!(p1, Some(CornerProfile::SoftTactile));
    let p2 = find_preset(next_archetype_preset_id(CornerProfile::SoftTactile))
        .map(|p| p.corner_profile);
    assert_eq!(p2, Some(CornerProfile::TechnicalChamfer));
    let p3 = find_preset(next_archetype_preset_id(CornerProfile::TechnicalChamfer))
        .map(|p| p.corner_profile);
    assert_eq!(p3, Some(start));
}

#[test]
fn wifi_needs_auth_label_preserves_combining_marks_and_non_cjk_scripts() {
    let combining = "Cafe\u{0301}-5G";
    assert_eq!(
        wifi_needs_auth_label(UiLocale::ZhCn, combining),
        "连接 Cafe\u{0301}-5G 需要密码，请在 Studio 网络页输入"
    );
    let en = wifi_needs_auth_label(UiLocale::EnUs, combining);
    assert_eq!(en, "Cafe\u{0301}-5G requires a password — open Studio Network");
    assert!(!contains_cjk(&en));

    let cyrillic = "Домашняя\u{202E}-WiFi\x07";
    assert_eq!(
        wifi_needs_auth_label(UiLocale::EnUs, cyrillic),
        "Домашняя-WiFi requires a password — open Studio Network"
    );
    assert!(!contains_cjk(&wifi_needs_auth_label(UiLocale::EnUs, cyrillic)));
}

#[test]
fn resolve_polkit_cancel_cookie_handles_long_tokens_and_mixed_noise_fallbacks() {
    let long_cookie = format!("2-{}:{}", "a".repeat(256), "b".repeat(256));
    assert_eq!(
        resolve_polkit_cancel_cookie(long_cookie.clone(), Some("act-short".to_string())),
        long_cookie
    );
    assert_eq!(
        resolve_polkit_cancel_cookie(
            "\t\u{200B}\u{202E}\x07\x1b\u{00A0}\u{3000}".to_string(),
            Some("\u{FEFF}  \u{2066}act/1:2_3-4\u{2069}\x00  ".to_string())
        ),
        "act/1:2_3-4"
    );
    assert_eq!(
        resolve_polkit_cancel_cookie(
            "\u{200B}\u{202E}".to_string(),
            Some("\u{2066}\x07\u{00A0}".to_string())
        ),
        ""
    );
}

#[test]
fn studio_app_id_and_perf_mode_slug_reject_combining_and_interior_bidi_noise() {
    for rejected_id in [
        "org.niridesk.Studio\u{0301}",
        "org.niridesk.\u{0301}Studio",
        "org.niridesk.S\u{202E}tudio",
        "org.niridesk.S\x07tudio",
    ] {
        assert!(!is_studio_app_id(Some(rejected_id)), "id={rejected_id:?}");
    }

    for rejected_slug in [
        "eco\u{0301}",
        "e\u{200B}co",
        "bal\x07anced",
        "perf\u{202E}ormance",
        "gam\u{00A0}ing",
        "ｅｃｏ",
    ] {
        assert_eq!(PerfMode::from_slug(rejected_slug), None, "slug={rejected_slug:?}");
    }
}
