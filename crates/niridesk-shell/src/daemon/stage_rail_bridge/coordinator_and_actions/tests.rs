//! Headless pure-Rust unit tests for `daemon::stage_rail_bridge::coordinator_and_actions`.
//!
//! - **Owns**: Deterministic verification of Stage overlay delegation gates, `EcoOnDemand` trim
//!   arming predicates, overlay retire/unrealize policy and delay invariants, `env_flag_enabled`
//!   parsing against the canonical 17 Bidi chars, all 65 C0/C1 controls, and Unicode whitespace,
//!   Quick Deck section slug mapping, exhaustive 8-state SNI tray action routing, and the
//!   `StudioTab::from_slug` / `StageUiResidencePolicy` contracts without a GTK display server,
//!   `env::set_var`, or hardcoded host paths.
//! - **Does NOT own**: Live `ShellCoordinator` GTK widgets or Stage IPC socket round-trips.

use std::time::Duration;

use niridesk_design::{StageUiResidencePolicy, UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::StudioTab;

use super::actions::{quick_deck_section_from_slug, resolve_tray_action_event};
use super::policy::{
    ECO_IDLE_DEEP_RECLAIM_DELAY, env_flag_enabled, overlay_retire_unrealize_delay,
    should_arm_eco_idle_trim, should_unrealize_overlay_on_retire,
};
use super::stage_sync::stage_overlay_delegated;
use crate::state::{QuickDeckSection, UiEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExpectedTrayRoute {
    Activate,
    FetchMenu,
    ContextMenu,
}

type DelegationRow = (bool, bool, bool, bool);
type EcoTrimRow = (bool, StageUiResidencePolicy, bool, bool);
type EnvFlagRow<'a> = (Option<&'a str>, bool);
type SectionSlugRow<'a> = (&'a str, QuickDeckSection);
type TrayRouteRow<'a> = (bool, Option<&'a str>, bool, ExpectedTrayRoute);
type RetireSurfaceRow<'a> = (&'a str, bool);

const ALL_POLICIES: [StageUiResidencePolicy; 3] = StageUiResidencePolicy::ALL;

const ULTRA_PINNED_SURFACES: [&str; 4] = [
    "niridesk-omniray",
    "niridesk-deck",
    "niridesk-notifications",
    "niridesk-ai",
];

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

const fn none_are_ascii<const N: usize>(chars: [char; N]) -> bool {
    let mut i = 0;
    while i < N {
        if chars[i].is_ascii() {
            return false;
        }
        i += 1;
    }
    true
}

const fn delays_are_bounded_and_ordered() -> bool {
    let eco = overlay_retire_unrealize_delay(StageUiResidencePolicy::EcoOnDemand).as_millis();
    let bal = overlay_retire_unrealize_delay(StageUiResidencePolicy::BalancedResident).as_millis();
    let ult = overlay_retire_unrealize_delay(StageUiResidencePolicy::UltraLowLatency).as_millis();
    let deep = ECO_IDLE_DEEP_RECLAIM_DELAY.as_millis();
    eco > 0 && eco <= bal && bal == ult && ult < deep
}

fn all_c0_and_c1_controls() -> impl Iterator<Item = char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
}

#[test]
fn policy_constants_and_const_predicates_hold_at_compile_time() {
    const { assert!(ECO_IDLE_DEEP_RECLAIM_DELAY.as_secs() == 30) };
    const {
        assert!(
            overlay_retire_unrealize_delay(StageUiResidencePolicy::EcoOnDemand).as_millis() == 120
        )
    };
    const {
        assert!(
            overlay_retire_unrealize_delay(StageUiResidencePolicy::BalancedResident).as_millis()
                == 350
        )
    };
    const {
        assert!(
            overlay_retire_unrealize_delay(StageUiResidencePolicy::UltraLowLatency).as_millis()
                == 350
        )
    };
    const { assert!(delays_are_bounded_and_ordered()) };
    const { assert!(stage_overlay_delegated(false, true, false)) };
    const { assert!(!stage_overlay_delegated(true, true, false)) };
    const { assert!(!stage_overlay_delegated(false, false, false)) };
    const { assert!(!stage_overlay_delegated(false, true, true)) };
    const { assert!(should_arm_eco_idle_trim(false, StageUiResidencePolicy::EcoOnDemand, true)) };
    const { assert!(!should_arm_eco_idle_trim(true, StageUiResidencePolicy::EcoOnDemand, true)) };
    const {
        assert!(!should_arm_eco_idle_trim(
            false,
            StageUiResidencePolicy::EcoOnDemand,
            false
        ))
    };
    const {
        assert!(!should_arm_eco_idle_trim(
            false,
            StageUiResidencePolicy::BalancedResident,
            true
        ))
    };
    const {
        assert!(!should_arm_eco_idle_trim(
            false,
            StageUiResidencePolicy::UltraLowLatency,
            true
        ))
    };
    const { assert!(ALL_POLICIES.len() == 3) };
    const { assert!(ULTRA_PINNED_SURFACES.len() == 4) };
    const { assert!(StudioTab::ALL.len() == 11) };
    const { assert!(ALL_17_BIDI_CHARS.len() == 17) };
    const { assert!(is_strictly_ascending_chars(ALL_17_BIDI_CHARS)) };
    const { assert!(none_are_ascii(ALL_17_BIDI_CHARS)) };
    const { assert!(UNICODE_SPACES.len() == 10) };

    assert_eq!(ECO_IDLE_DEEP_RECLAIM_DELAY, Duration::from_secs(30));
    assert_eq!(
        StageUiResidencePolicy::default(),
        StageUiResidencePolicy::BalancedResident
    );
}

#[test]
fn stage_overlay_delegation_exhaustive_8_state_truth_table() {
    let table: [DelegationRow; 8] = [
        (false, false, false, false),
        (false, false, true, false),
        (false, true, false, true),
        (false, true, true, false),
        (true, false, false, false),
        (true, false, true, false),
        (true, true, false, false),
        (true, true, true, false),
    ];
    for (ephemeral, stage_active, disabled_env, expected) in table {
        let got = stage_overlay_delegated(ephemeral, stage_active, disabled_env);
        assert_eq!(
            got, expected,
            "ephemeral={ephemeral} active={stage_active} disabled={disabled_env}"
        );
        assert_eq!(got, !ephemeral && stage_active && !disabled_env);
    }
}

#[test]
fn eco_idle_trim_exhaustive_12_state_truth_table() {
    let table: [EcoTrimRow; 12] = [
        (false, StageUiResidencePolicy::BalancedResident, false, false),
        (false, StageUiResidencePolicy::BalancedResident, true, false),
        (true, StageUiResidencePolicy::BalancedResident, false, false),
        (true, StageUiResidencePolicy::BalancedResident, true, false),
        (false, StageUiResidencePolicy::EcoOnDemand, false, false),
        (false, StageUiResidencePolicy::EcoOnDemand, true, true),
        (true, StageUiResidencePolicy::EcoOnDemand, false, false),
        (true, StageUiResidencePolicy::EcoOnDemand, true, false),
        (false, StageUiResidencePolicy::UltraLowLatency, false, false),
        (false, StageUiResidencePolicy::UltraLowLatency, true, false),
        (true, StageUiResidencePolicy::UltraLowLatency, false, false),
        (true, StageUiResidencePolicy::UltraLowLatency, true, false),
    ];
    for (ephemeral, policy, open_empty, expected) in table {
        let got = should_arm_eco_idle_trim(ephemeral, policy, open_empty);
        assert_eq!(
            got, expected,
            "ephemeral={ephemeral} policy={policy:?} open_empty={open_empty}"
        );
    }
}

#[test]
fn should_unrealize_overlay_on_retire_matrix_and_spoof_resistance() {
    let ultra_cases: [RetireSurfaceRow<'_>; 14] = [
        ("niridesk-omniray", false),
        ("niridesk-deck", false),
        ("niridesk-notifications", false),
        ("niridesk-ai", false),
        ("niridesk-polkit", true),
        ("niridesk-power", true),
        ("niridesk-osd", true),
        ("niridesk-toast", true),
        ("niridesk-wallpaper", true),
        ("", true),
        ("unknown", true),
        ("NIRIDESK-OMNIRAY", true),
        (" niridesk-deck", true),
        ("niridesk-ai ", true),
    ];

    for (surface_key, ultra_expected) in ultra_cases {
        assert!(
            should_unrealize_overlay_on_retire(
                StageUiResidencePolicy::BalancedResident,
                surface_key
            ),
            "BalancedResident must unrealize {surface_key:?}"
        );
        assert!(
            should_unrealize_overlay_on_retire(StageUiResidencePolicy::EcoOnDemand, surface_key),
            "EcoOnDemand must unrealize {surface_key:?}"
        );
        assert_eq!(
            should_unrealize_overlay_on_retire(
                StageUiResidencePolicy::UltraLowLatency,
                surface_key
            ),
            ultra_expected,
            "UltraLowLatency surface={surface_key:?}"
        );
    }

    // Bidi, Unicode whitespace, and control suffixes must never match pinned high-frequency keys.
    for key in ULTRA_PINNED_SURFACES {
        for ch in ALL_17_BIDI_CHARS {
            assert!(should_unrealize_overlay_on_retire(
                StageUiResidencePolicy::UltraLowLatency,
                &format!("{key}{ch}")
            ));
            assert!(should_unrealize_overlay_on_retire(
                StageUiResidencePolicy::UltraLowLatency,
                &format!("{ch}{key}")
            ));
        }
        for sp in UNICODE_SPACES {
            assert!(should_unrealize_overlay_on_retire(
                StageUiResidencePolicy::UltraLowLatency,
                &format!("{key}{sp}")
            ));
        }
    }
}

#[test]
fn env_flag_enabled_accepts_only_trimmed_one_or_ascii_true() {
    let cases: [EnvFlagRow<'_>; 28] = [
        (None, false),
        (Some(""), false),
        (Some("   "), false),
        (Some("\t\r\n"), false),
        (Some("1"), true),
        (Some(" 1 "), true),
        (Some("\t1\n"), true),
        (Some("\u{00A0}1\u{3000}"), true),
        (Some("true"), true),
        (Some("TRUE"), true),
        (Some("True"), true),
        (Some("tRuE"), true),
        (Some("\u{0085}true\u{2003}"), true),
        (Some("0"), false),
        (Some("false"), false),
        (Some("FALSE"), false),
        (Some("yes"), false),
        (Some("on"), false),
        (Some("2"), false),
        (Some("-1"), false),
        (Some("01"), false),
        (Some("1.0"), false),
        (Some("true1"), false),
        (Some("1true"), false),
        (Some("true false"), false),
        (Some("true\u{202E}"), false),
        (Some("\u{2066}1\u{2069}"), false),
        (Some("1\x00"), false),
    ];
    for (input, expected) in cases {
        assert_eq!(env_flag_enabled(input), expected, "input={input:?}");
    }

    for ch in ALL_17_BIDI_CHARS {
        assert!(!env_flag_enabled(Some(&format!("{ch}1"))), "{ch:?}");
        assert!(!env_flag_enabled(Some(&format!("1{ch}"))), "{ch:?}");
        assert!(!env_flag_enabled(Some(&format!("{ch}true"))), "{ch:?}");
        assert!(!env_flag_enabled(Some(&format!("true{ch}"))), "{ch:?}");
    }
}

#[test]
fn env_flag_enabled_handles_all_65_c0_and_c1_controls() {
    let mut count = 0_usize;
    for ch in all_c0_and_c1_controls() {
        count += 1;
        let expected = ch.is_whitespace();
        assert_eq!(
            env_flag_enabled(Some(&format!("{ch}1"))),
            expected,
            "prefix 1 with {ch:?}"
        );
        assert_eq!(
            env_flag_enabled(Some(&format!("1{ch}"))),
            expected,
            "suffix 1 with {ch:?}"
        );
        assert_eq!(
            env_flag_enabled(Some(&format!("{ch}true"))),
            expected,
            "prefix true with {ch:?}"
        );
        assert_eq!(
            env_flag_enabled(Some(&format!("TRUE{ch}"))),
            expected,
            "suffix TRUE with {ch:?}"
        );
    }
    assert_eq!(count, 65);
}

#[test]
fn quick_deck_section_from_slug_maps_exact_slugs_and_rejects_spoofs() {
    let cases: [SectionSlugRow<'_>; 14] = [
        ("audio", QuickDeckSection::Audio),
        ("wifi", QuickDeckSection::Wifi),
        ("bluetooth", QuickDeckSection::Bluetooth),
        // "wireless" is intercepted in `handle_stage_rail_action` before calling this helper.
        ("wireless", QuickDeckSection::None),
        ("unknown", QuickDeckSection::None),
        ("none", QuickDeckSection::None),
        ("", QuickDeckSection::None),
        ("Audio", QuickDeckSection::None),
        ("WIFI", QuickDeckSection::None),
        ("Bluetooth", QuickDeckSection::None),
        (" audio", QuickDeckSection::None),
        ("wifi ", QuickDeckSection::None),
        ("bluetooth\n", QuickDeckSection::None),
        ("audio\x00", QuickDeckSection::None),
    ];
    for (slug, expected) in cases {
        assert_eq!(quick_deck_section_from_slug(slug), expected, "slug={slug:?}");
    }

    for base in ["audio", "wifi", "bluetooth"] {
        for ch in ALL_17_BIDI_CHARS {
            assert_eq!(
                quick_deck_section_from_slug(&format!("{ch}{base}")),
                QuickDeckSection::None
            );
            assert_eq!(
                quick_deck_section_from_slug(&format!("{base}{ch}")),
                QuickDeckSection::None
            );
        }
        for sp in UNICODE_SPACES {
            assert_eq!(
                quick_deck_section_from_slug(&format!("{sp}{base}")),
                QuickDeckSection::None
            );
            assert_eq!(
                quick_deck_section_from_slug(&format!("{base}{sp}")),
                QuickDeckSection::None
            );
        }
    }

    let overlong = "audio".repeat(64);
    assert_eq!(quick_deck_section_from_slug(&overlong), QuickDeckSection::None);
}

#[test]
fn resolve_tray_action_event_exhaustive_8_state_routing_table() {
    let table: [TrayRouteRow<'_>; 8] = [
        (false, None, false, ExpectedTrayRoute::Activate),
        (false, Some("/MenuBar"), false, ExpectedTrayRoute::Activate),
        (false, None, true, ExpectedTrayRoute::ContextMenu),
        (false, Some("/Ctx"), true, ExpectedTrayRoute::FetchMenu),
        (true, None, false, ExpectedTrayRoute::ContextMenu),
        (true, Some("/MenuBar"), false, ExpectedTrayRoute::FetchMenu),
        (true, None, true, ExpectedTrayRoute::ContextMenu),
        (true, Some("/Both"), true, ExpectedTrayRoute::FetchMenu),
    ];

    for (idx, (item_is_menu, menu_path, force_ctx, expected)) in table.into_iter().enumerate() {
        let id = format!(":1.42/item-{idx}");
        let x = idx as i32 * 10 - 5;
        let y = idx as i32 * 20;
        let ev = resolve_tray_action_event(
            id.clone(),
            x,
            y,
            item_is_menu,
            menu_path.map(str::to_string),
            force_ctx,
        );
        match (ev, expected) {
            (
                UiEvent::TrayActivate {
                    registered_id,
                    x: gx,
                    y: gy,
                },
                ExpectedTrayRoute::Activate,
            ) => {
                assert_eq!(registered_id, id);
                assert_eq!((gx, gy), (x, y));
            }
            (
                UiEvent::TrayFetchMenu {
                    registered_id,
                    menu_path: gp,
                    x: gx,
                    y: gy,
                },
                ExpectedTrayRoute::FetchMenu,
            ) => {
                assert_eq!(registered_id, id);
                assert_eq!(gp, menu_path.expect("FetchMenu requires Some path"));
                assert_eq!((gx, gy), (x, y));
            }
            (
                UiEvent::TrayContextMenu {
                    registered_id,
                    x: gx,
                    y: gy,
                },
                ExpectedTrayRoute::ContextMenu,
            ) => {
                assert_eq!(registered_id, id);
                assert_eq!((gx, gy), (x, y));
            }
            (_, exp) => panic!(
                "case {idx} (menu={item_is_menu}, path={menu_path:?}, ctx={force_ctx}): expected {exp:?}"
            ),
        }
    }
}

#[test]
fn resolve_tray_action_event_preserves_extreme_coords_and_opaque_ids() {
    let coords = [
        (0, 0),
        (-1, -1),
        (i32::MIN, i32::MAX),
        (i32::MAX, i32::MIN),
    ];
    for (x, y) in coords {
        match resolve_tray_action_event(String::new(), x, y, false, None, false) {
            UiEvent::TrayActivate {
                registered_id,
                x: gx,
                y: gy,
            } => {
                assert_eq!(registered_id, "");
                assert_eq!((gx, gy), (x, y));
            }
            _ => panic!("expected TrayActivate for coords ({x}, {y})"),
        }
    }

    // Pure router passes opaque D-Bus IDs and menu paths verbatim (including empty or long paths).
    let long_id = format!(":1.9/{}", "a".repeat(2048));
    let opaque_path = "/Menu/\u{202E}项\x07";
    match resolve_tray_action_event(
        long_id.clone(),
        12,
        -34,
        true,
        Some(opaque_path.to_string()),
        false,
    ) {
        UiEvent::TrayFetchMenu {
            registered_id,
            menu_path,
            x,
            y,
        } => {
            assert_eq!(registered_id, long_id);
            assert_eq!(menu_path, opaque_path);
            assert_eq!((x, y), (12, -34));
        }
        _ => panic!("expected TrayFetchMenu for long opaque id"),
    }

    match resolve_tray_action_event(":1.9/empty".into(), 0, 0, false, Some(String::new()), true) {
        UiEvent::TrayFetchMenu { menu_path, .. } => assert_eq!(menu_path, ""),
        _ => panic!("expected TrayFetchMenu with empty path"),
    }
}

#[test]
fn studio_tab_slug_contract_matches_all_11_tabs_and_rejects_invalid() {
    for tab in StudioTab::ALL {
        let slug = tab.as_slug();
        assert_eq!(StudioTab::from_slug(slug), Some(tab), "slug={slug:?}");
        assert_eq!(
            StudioTab::from_slug(&format!("  {}  ", slug.to_ascii_uppercase())),
            Some(tab),
            "uppercase trimmed slug={slug:?}"
        );
    }

    for invalid in ["", "   ", "nonexistent-tab", "appearance\x00", "home\u{202E}"] {
        assert_eq!(StudioTab::from_slug(invalid), None, "invalid={invalid:?}");
    }
    for ch in ALL_17_BIDI_CHARS {
        assert_eq!(StudioTab::from_slug(&format!("appearance{ch}")), None);
    }
}

#[test]
fn residence_policy_slugs_and_localized_copy_stay_consistent_and_pure() {
    for policy in ALL_POLICIES {
        assert_eq!(
            StageUiResidencePolicy::from_slug(policy.as_str()),
            Some(policy),
            "round-trip failed for {policy:?}"
        );
        assert!(overlay_retire_unrealize_delay(policy) < ECO_IDLE_DEEP_RECLAIM_DELAY);
        for loc in [DesignLocale::ZhCn, DesignLocale::EnUs] {
            let label = policy.label(loc);
            let desc = policy.description(loc);
            assert!(!label.is_empty());
            assert!(!desc.is_empty());
            assert_eq!(
                validate_single_language_copy(loc, label),
                Ok(()),
                "label audit {policy:?} {loc:?}: {label:?}"
            );
            assert_eq!(
                validate_single_language_copy(loc, desc),
                Ok(()),
                "desc audit {policy:?} {loc:?}: {desc:?}"
            );
        }
    }

    let sections = [
        QuickDeckSection::None,
        QuickDeckSection::Audio,
        QuickDeckSection::Wifi,
        QuickDeckSection::Bluetooth,
    ];
    for (i, a) in sections.iter().enumerate() {
        for (j, b) in sections.iter().enumerate() {
            assert_eq!(a == b, i == j);
        }
    }
}
