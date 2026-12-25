//! Unit tests for `coordinator_and_actions` covering Stage delegation fallback gates,
//! `EcoOnDemand` trim arming conditions, Quick Deck section slug mapping, and tray action
//! event resolution.

use niridesk_design::StageUiResidencePolicy;

use super::actions::{quick_deck_section_from_slug, resolve_tray_action_event};
use super::policy::should_arm_eco_idle_trim;
use super::stage_sync::stage_overlay_delegated;
use crate::state::{QuickDeckSection, UiEvent};

#[test]
fn stage_overlay_delegation_respects_ephemeral_active_and_disable_flags() {
    assert!(stage_overlay_delegated(false, true, false));
    assert!(!stage_overlay_delegated(true, true, false));
    assert!(!stage_overlay_delegated(false, false, false));
    assert!(!stage_overlay_delegated(false, true, true));
}

#[test]
fn eco_idle_trim_arms_only_for_non_ephemeral_eco_with_no_open_overlays() {
    assert!(should_arm_eco_idle_trim(
        false,
        StageUiResidencePolicy::EcoOnDemand,
        true
    ));
    assert!(!should_arm_eco_idle_trim(
        true,
        StageUiResidencePolicy::EcoOnDemand,
        true
    ));
    assert!(!should_arm_eco_idle_trim(
        false,
        StageUiResidencePolicy::EcoOnDemand,
        false
    ));
    assert!(!should_arm_eco_idle_trim(
        false,
        StageUiResidencePolicy::BalancedResident,
        true
    ));
    assert!(!should_arm_eco_idle_trim(
        false,
        StageUiResidencePolicy::UltraLowLatency,
        true
    ));
}

#[test]
fn quick_deck_section_from_slug_maps_known_sections_and_defaults_to_none() {
    assert_eq!(quick_deck_section_from_slug("audio"), QuickDeckSection::Audio);
    assert_eq!(quick_deck_section_from_slug("wifi"), QuickDeckSection::Wifi);
    assert_eq!(
        quick_deck_section_from_slug("bluetooth"),
        QuickDeckSection::Bluetooth
    );
    assert_eq!(quick_deck_section_from_slug("unknown"), QuickDeckSection::None);
    assert_eq!(quick_deck_section_from_slug(""), QuickDeckSection::None);
}

#[test]
fn resolve_tray_action_event_routes_menu_context_and_activate_paths() {
    match resolve_tray_action_event(":1.9/app".into(), 12, 34, false, None, false) {
        UiEvent::TrayActivate {
            registered_id,
            x,
            y,
        } => {
            assert_eq!(registered_id, ":1.9/app");
            assert_eq!((x, y), (12, 34));
        }
        _ => panic!("expected TrayActivate"),
    }

    match resolve_tray_action_event(
        ":1.9/menu".into(),
        5,
        6,
        true,
        Some("/MenuBar".into()),
        false,
    ) {
        UiEvent::TrayFetchMenu {
            registered_id,
            menu_path,
            x,
            y,
        } => {
            assert_eq!(registered_id, ":1.9/menu");
            assert_eq!(menu_path, "/MenuBar");
            assert_eq!((x, y), (5, 6));
        }
        _ => panic!("expected TrayFetchMenu for item_is_menu with path"),
    }

    match resolve_tray_action_event(":1.9/menu".into(), 7, 8, true, None, false) {
        UiEvent::TrayContextMenu {
            registered_id,
            x,
            y,
        } => {
            assert_eq!(registered_id, ":1.9/menu");
            assert_eq!((x, y), (7, 8));
        }
        _ => panic!("expected TrayContextMenu for item_is_menu without path"),
    }

    match resolve_tray_action_event(
        ":1.9/ctx".into(),
        9,
        10,
        false,
        Some("/Ctx".into()),
        true,
    ) {
        UiEvent::TrayFetchMenu {
            registered_id,
            menu_path,
            x,
            y,
        } => {
            assert_eq!(registered_id, ":1.9/ctx");
            assert_eq!(menu_path, "/Ctx");
            assert_eq!((x, y), (9, 10));
        }
        _ => panic!("expected TrayFetchMenu for context menu with path"),
    }

    match resolve_tray_action_event(":1.9/ctx".into(), 11, 12, false, None, true) {
        UiEvent::TrayContextMenu {
            registered_id,
            x,
            y,
        } => {
            assert_eq!(registered_id, ":1.9/ctx");
            assert_eq!((x, y), (11, 12));
        }
        _ => panic!("expected TrayContextMenu for context menu without path"),
    }
}
