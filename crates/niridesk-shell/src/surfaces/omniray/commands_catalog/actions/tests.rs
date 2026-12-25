//! Unit tests for Omni-Ray Instant OS Actions (`actions/`).
//!
//! # Coverage
//! - Verbatim 27-action count, canonical ordering, and unique IDs / `OsActionKind` variants.
//! - Strict pure single-language copy verification via `validate_single_language_copy` on
//!   every action's `title`, `subtitle`, and `badge` in both `zh_CN` and `en_US`.
//! - Complete `to_ui_event` dispatch verification across all 27 variants.
//! - Pure single-language live state badge checks across toggled `ShellModel` states and
//!   all `DesktopModeProfile` values without touching host state files.

use std::collections::HashSet;

use niridesk_design::{ColorMode, validate_single_language_copy};
use niridesk_ipc::{PerfMode, RailStyle, ShellSurface, StudioTab, SurfaceAction, UiLocale};
use niridesk_sys::desktop_modes::DesktopModeProfile;
use niridesk_sys::niri::{NiriCast, NiriCastKind, NiriCastTarget};
use niridesk_sys::{StateStore, UserDesktopState};

use super::{OS_ACTIONS, OsActionKind, desktop_mode_live_badge_for_active};
use crate::state::{PowerActionKind, ShellModel, UiEvent};

const EXPECTED_IDS_IN_ORDER: [&str; 27] = [
    "action-lock-screen",
    "action-reload-theme",
    "action-toggle-dark-light",
    "action-cycle-perf",
    "action-mode-focus",
    "action-mode-gaming",
    "action-mode-presentation",
    "action-mode-eco",
    "action-mode-undo",
    "action-toggle-dnd",
    "action-toggle-night-light",
    "action-toggle-idle-inhibit",
    "action-toggle-screen-record",
    "action-ocr-capture",
    "action-pixel-color-pick",
    "action-toggle-language",
    "action-open-studio-home",
    "action-welcome-guide",
    "action-cycle-wallpaper",
    "action-cycle-archetype",
    "action-toggle-audio-mute",
    "action-toggle-rail-style",
    "action-toggle-overview",
    "action-cast-window",
    "action-cast-monitor",
    "action-cast-clear",
    "action-cast-stop-all",
];

fn ephemeral_model() -> ShellModel {
    let store = StateStore::open_in_memory().expect("in-memory state store");
    ShellModel::new(true, store, UserDesktopState::default())
}

#[test]
fn os_actions_count_order_and_uniqueness_match_verbatim_catalog() {
    assert_eq!(OS_ACTIONS.len(), 27);
    let actual_ids: Vec<&str> = OS_ACTIONS.iter().map(|a| a.id).collect();
    assert_eq!(actual_ids, EXPECTED_IDS_IN_ORDER);

    let mut seen_ids = HashSet::with_capacity(OS_ACTIONS.len());
    let mut seen_kinds = HashSet::with_capacity(OS_ACTIONS.len());
    for entry in OS_ACTIONS {
        assert!(seen_ids.insert(entry.id), "duplicate id '{}'", entry.id);
        assert!(
            seen_kinds.insert(std::mem::discriminant(&entry.kind)),
            "duplicate OsActionKind {:?}",
            entry.kind
        );
        assert!(!entry.icon_name.trim().is_empty(), "empty icon on {}", entry.id);
        assert!(!entry.keywords.trim().is_empty(), "empty keywords on {}", entry.id);
    }
}

#[test]
fn all_27_os_actions_have_strict_single_language_copy_in_both_locales() {
    for entry in OS_ACTIONS {
        for loc in UiLocale::ALL {
            assert_eq!(
                validate_single_language_copy(loc, entry.title(loc)),
                Ok(()),
                "title copy purity failed for {} ({loc:?})",
                entry.id
            );
            assert_eq!(
                validate_single_language_copy(loc, entry.subtitle(loc)),
                Ok(()),
                "subtitle copy purity failed for {} ({loc:?})",
                entry.id
            );
            assert_eq!(
                validate_single_language_copy(loc, entry.badge(loc)),
                Ok(()),
                "badge copy purity failed for {} ({loc:?})",
                entry.id
            );
        }
    }
}

#[test]
fn to_ui_event_maps_all_27_actions_verbatim() {
    for entry in OS_ACTIONS {
        let ev = entry.to_ui_event(UiLocale::ZhCn, RailStyle::FloatingIslands);
        let ok = match entry.kind {
            OsActionKind::LockScreen => matches!(ev, UiEvent::ExecutePowerAction(PowerActionKind::Lock)),
            OsActionKind::ReloadTheme => matches!(ev, UiEvent::ReloadTheme { preset: None, dark: None }),
            OsActionKind::ToggleDarkLight => matches!(ev, UiEvent::ToggleDarkLight),
            OsActionKind::CyclePerfMode => matches!(ev, UiEvent::CyclePerfMode),
            OsActionKind::FocusMode => matches!(ev, UiEvent::ApplyDesktopMode(s) if s == "focus"),
            OsActionKind::GamingMode => matches!(ev, UiEvent::ApplyDesktopMode(s) if s == "gaming"),
            OsActionKind::PresentationMode => {
                matches!(ev, UiEvent::ApplyDesktopMode(s) if s == "presentation")
            }
            OsActionKind::EcoMode => matches!(ev, UiEvent::ApplyDesktopMode(s) if s == "eco"),
            OsActionKind::UndoDesktopMode => matches!(ev, UiEvent::ApplyDesktopMode(s) if s == "undo"),
            OsActionKind::ToggleDnd => matches!(ev, UiEvent::ToggleDnd),
            OsActionKind::ToggleNightLight => matches!(ev, UiEvent::ToggleNightLight),
            OsActionKind::ToggleIdleInhibit => matches!(ev, UiEvent::ToggleIdleInhibit),
            OsActionKind::ToggleScreenRecord => matches!(ev, UiEvent::ToggleScreenRecord),
            OsActionKind::OcrCapture => matches!(ev, UiEvent::TriggerOcrCapture),
            OsActionKind::PixelColorPick => matches!(ev, UiEvent::TriggerColorPick),
            OsActionKind::ToggleLanguage => matches!(ev, UiEvent::SetLocale(UiLocale::EnUs)),
            OsActionKind::OpenStudioHome => matches!(
                ev,
                UiEvent::Surface {
                    surface: ShellSurface::Studio(Some(StudioTab::Home)),
                    action: SurfaceAction::Open
                }
            ),
            OsActionKind::OpenWelcomeGuide => matches!(ev, UiEvent::OpenStudioWelcome),
            OsActionKind::CycleWallpaper => matches!(ev, UiEvent::CycleWallpaper),
            OsActionKind::CycleArchetype => matches!(ev, UiEvent::CycleArchetypeTheme),
            OsActionKind::ToggleAudioMute => matches!(ev, UiEvent::ToggleMute),
            OsActionKind::ToggleRailStyle => matches!(
                ev,
                UiEvent::SetRailStyle {
                    style: RailStyle::UnifiedSpine,
                    show_telemetry: None
                }
            ),
            OsActionKind::ToggleOverview => matches!(ev, UiEvent::ToggleOverview),
            OsActionKind::CastSetFocusedWindow => matches!(ev, UiEvent::CastSetWindow(None)),
            OsActionKind::CastSetFocusedMonitor => matches!(ev, UiEvent::CastSetMonitor(None)),
            OsActionKind::CastClearTarget => matches!(ev, UiEvent::CastClearTarget),
            OsActionKind::CastStopAll => matches!(ev, UiEvent::CastStopAll),
        };
        assert!(ok, "unexpected UiEvent for {}", entry.id);
    }

    let lang = OS_ACTIONS
        .iter()
        .find(|a| a.kind == OsActionKind::ToggleLanguage)
        .expect("ToggleLanguage entry");
    assert!(matches!(
        lang.to_ui_event(UiLocale::EnUs, RailStyle::FloatingIslands),
        UiEvent::SetLocale(UiLocale::ZhCn)
    ));

    let rail = OS_ACTIONS
        .iter()
        .find(|a| a.kind == OsActionKind::ToggleRailStyle)
        .expect("ToggleRailStyle entry");
    assert!(matches!(
        rail.to_ui_event(UiLocale::ZhCn, RailStyle::UnifiedSpine),
        UiEvent::SetRailStyle {
            style: RailStyle::FloatingIslands,
            show_telemetry: None
        }
    ));
}

#[test]
fn live_state_badges_are_pure_and_reflect_model_state_toggles() {
    let mut model = ephemeral_model();

    let assert_all_pure = |m: &ShellModel| {
        for entry in OS_ACTIONS {
            for loc in UiLocale::ALL {
                if let Some(badge) = entry.live_state_badge(m, loc) {
                    assert_eq!(
                        validate_single_language_copy(loc, badge),
                        Ok(()),
                        "live badge '{badge}' impure for {} ({loc:?})",
                        entry.id
                    );
                }
            }
        }
    };

    assert_all_pure(&model);

    let find = |kind: OsActionKind| {
        OS_ACTIONS
            .iter()
            .find(|a| a.kind == kind)
            .expect("action present")
    };

    model.theme.mode = ColorMode::Light;
    model.snapshot.perf_mode = PerfMode::Gaming;
    model.snapshot.dnd_enabled = true;
    model.night_light_enabled = true;
    model.snapshot.idle_inhibited = true;
    model.snapshot.recording_active = true;
    model.snapshot.audio_muted = true;
    model.snapshot.rail_style = RailStyle::UnifiedSpine;
    model.niri.overview_open = true;
    model.niri.casts.insert(
        7,
        NiriCast {
            stream_id: 7,
            session_id: 1,
            kind: NiriCastKind::PipeWire,
            target: NiriCastTarget::Output {
                name: "DP-1".to_string(),
            },
            is_dynamic_target: false,
            is_active: true,
            pid: None,
            pw_node_id: None,
        },
    );

    assert_all_pure(&model);
    assert_eq!(find(OsActionKind::ToggleDarkLight).live_state_badge(&model, UiLocale::ZhCn), Some("当前浅色"));
    assert_eq!(find(OsActionKind::ToggleDarkLight).live_state_badge(&model, UiLocale::EnUs), Some("Light"));
    assert_eq!(find(OsActionKind::CyclePerfMode).live_state_badge(&model, UiLocale::ZhCn), Some("游戏"));
    assert_eq!(find(OsActionKind::CyclePerfMode).live_state_badge(&model, UiLocale::EnUs), Some("Gaming"));
    assert_eq!(find(OsActionKind::ToggleDnd).live_state_badge(&model, UiLocale::ZhCn), Some("已开启"));
    assert_eq!(find(OsActionKind::ToggleDnd).live_state_badge(&model, UiLocale::EnUs), Some("ON"));
    assert_eq!(find(OsActionKind::ToggleNightLight).live_state_badge(&model, UiLocale::EnUs), Some("ON"));
    assert_eq!(find(OsActionKind::ToggleIdleInhibit).live_state_badge(&model, UiLocale::ZhCn), Some("已唤醒"));
    assert_eq!(find(OsActionKind::ToggleScreenRecord).live_state_badge(&model, UiLocale::EnUs), Some("REC"));
    assert_eq!(find(OsActionKind::ToggleLanguage).live_state_badge(&model, UiLocale::ZhCn), Some("简体中文"));
    assert_eq!(find(OsActionKind::ToggleLanguage).live_state_badge(&model, UiLocale::EnUs), Some("English"));
    assert_eq!(find(OsActionKind::ToggleAudioMute).live_state_badge(&model, UiLocale::ZhCn), Some("已静音"));
    assert_eq!(find(OsActionKind::ToggleRailStyle).live_state_badge(&model, UiLocale::EnUs), Some("Spine"));
    assert_eq!(find(OsActionKind::ToggleOverview).live_state_badge(&model, UiLocale::ZhCn), Some("已打开"));
    assert_eq!(find(OsActionKind::CastStopAll).live_state_badge(&model, UiLocale::ZhCn), Some("投屏中"));
    assert_eq!(find(OsActionKind::CastStopAll).live_state_badge(&model, UiLocale::EnUs), Some("Active"));

    // Ephemeral models never read desktop-mode state from disk.
    for kind in [
        OsActionKind::FocusMode,
        OsActionKind::GamingMode,
        OsActionKind::PresentationMode,
        OsActionKind::EcoMode,
        OsActionKind::UndoDesktopMode,
    ] {
        assert_eq!(find(kind).live_state_badge(&model, UiLocale::ZhCn), None);
        assert_eq!(find(kind).live_state_badge(&model, UiLocale::EnUs), None);
    }

    // All DesktopModeProfile values produce pure single-language badges.
    for profile in [
        DesktopModeProfile::Focus,
        DesktopModeProfile::Gaming,
        DesktopModeProfile::Presentation,
        DesktopModeProfile::Eco,
    ] {
        for loc in UiLocale::ALL {
            let undo = desktop_mode_live_badge_for_active(
                OsActionKind::UndoDesktopMode,
                Some(profile),
                loc,
            )
            .expect("undo badge");
            assert_eq!(validate_single_language_copy(loc, undo), Ok(()));
        }
    }
}
