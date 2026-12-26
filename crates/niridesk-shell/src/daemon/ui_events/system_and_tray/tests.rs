//! Pure unit tests for `daemon::ui_events::system_and_tray` helper logic (no GTK display).
//!
//! ## What This File Owns
//! - Single-locale Wi-Fi auth prompt formatting edge cases.
//! - Saturating tray item count conversion boundaries.
//! - Studio `app_id` ASCII case-insensitive matching and rejection of lookalikes/padding.
//! - Polkit cancel cookie precedence and fallback invariants.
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

fn contains_cjk(text: &str) -> bool {
    text.chars().any(|ch| ('\u{4E00}'..='\u{9FFF}').contains(&ch))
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

    let special_ssid = "a'b\"c&d$e%f\\g";
    assert!(wifi_needs_auth_label(UiLocale::ZhCn, special_ssid).contains(special_ssid));
    let en_special = wifi_needs_auth_label(UiLocale::EnUs, special_ssid);
    assert!(en_special.contains(special_ssid));
    assert!(!contains_cjk(&en_special));
}

#[test]
fn clamp_tray_item_count_saturates_safely() {
    assert_eq!(clamp_tray_item_count(0), 0);
    assert_eq!(clamp_tray_item_count(42), 42);
    assert_eq!(clamp_tray_item_count(usize::MAX), u32::MAX);
}

#[test]
fn clamp_tray_item_count_respects_exact_u32_max_boundary() {
    let u32_max_usize = usize::try_from(u32::MAX).unwrap_or(usize::MAX);
    assert_eq!(clamp_tray_item_count(1), 1);
    assert_eq!(clamp_tray_item_count(u32_max_usize.saturating_sub(1)), u32::MAX - 1);
    assert_eq!(clamp_tray_item_count(u32_max_usize), u32::MAX);
    assert_eq!(
        clamp_tray_item_count(u32_max_usize.saturating_add(1)),
        u32::MAX
    );
}

#[test]
fn is_studio_app_id_matches_case_insensitively() {
    assert!(is_studio_app_id(Some("org.niridesk.Studio")));
    assert!(is_studio_app_id(Some("org.niridesk.studio")));
    assert!(!is_studio_app_id(Some("org.niridesk.Shell")));
    assert!(!is_studio_app_id(None));
}

#[test]
fn is_studio_app_id_rejects_padding_substrings_controls_and_homoglyphs() {
    assert!(is_studio_app_id(Some(STUDIO_APP_ID)));
    assert!(is_studio_app_id(Some("ORG.NIRIDESK.STUDIO")));
    assert!(is_studio_app_id(Some("Org.NiriDesk.StUdIo")));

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
        "org.niridesk.Ｓtudio",
    ] {
        assert!(!is_studio_app_id(Some(rejected)), "rejected={rejected:?}");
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
fn resolve_polkit_cancel_cookie_handles_empty_active_and_verbatim_values() {
    assert_eq!(
        resolve_polkit_cancel_cookie("2-abc123:def456".to_string(), None),
        "2-abc123:def456"
    );
    assert_eq!(
        resolve_polkit_cancel_cookie(String::new(), Some(String::new())),
        ""
    );
    // Whitespace-only requested cookies fall back to active; explicit cookies are trimmed.
    assert_eq!(
        resolve_polkit_cancel_cookie("   ".to_string(), Some("act-2".to_string())),
        "act-2"
    );
    assert_eq!(
        resolve_polkit_cancel_cookie("\t\r\n".to_string(), None),
        ""
    );
    assert_eq!(
        resolve_polkit_cancel_cookie("  req-trimmed \t".to_string(), Some("act-2".to_string())),
        "req-trimmed"
    );
    assert_eq!(
        resolve_polkit_cancel_cookie(String::new(), Some("cookie:with-sep".to_string())),
        "cookie:with-sep"
    );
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

    // Accepted aliases with trimming and ASCII case-insensitivity.
    assert_eq!(PerfMode::from_slug("  Power-Saver  "), Some(PerfMode::Eco));
    assert_eq!(PerfMode::from_slug("powersaver"), Some(PerfMode::Eco));
    assert_eq!(PerfMode::from_slug("BAL"), Some(PerfMode::Balanced));
    assert_eq!(PerfMode::from_slug("perf"), Some(PerfMode::Performance));
    assert_eq!(PerfMode::from_slug("  GAME "), Some(PerfMode::Gaming));

    for invalid in ["", "   ", "turbo", "auto", "eco\0", "eco\u{202E}"] {
        assert_eq!(PerfMode::from_slug(invalid), None, "invalid={invalid:?}");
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
