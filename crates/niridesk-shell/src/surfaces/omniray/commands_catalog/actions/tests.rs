//! Unit tests for Omni-Ray Instant OS Actions (`actions/`).
//!
//! # Coverage
//! - Verbatim 27-action count, canonical ordering, unique IDs / `OsActionKind` variants, unique
//!   shortcut hints, `-symbolic` icon naming, and `const fn` accessor evaluability.
//! - Zero Bidi/invisible format (17), C0/DEL/C1 control (65), or non-control non-ASCII Unicode
//!   whitespace (18) scalars across every catalog string field.
//! - Strict pure single-language copy verification via `validate_single_language_copy` on
//!   every action's `title`, `subtitle`, and `badge` in both `zh_CN` and `en_US`.
//! - Complete `to_ui_event` dispatch matrix across all 27 variants × both locales × both rail
//!   styles, including toggle involutions.
//! - Exhaustive pure single-language live state badge checks across default/off and toggled-on
//!   `ShellModel` states, all 4 `PerfMode` values, cast presence edge cases, and the full
//!   `27 × 5 × 2` `desktop_mode_live_badge_for_active` matrix without touching host state files.

use std::collections::HashSet;

use niridesk_design::{ColorMode, validate_single_language_copy};
use niridesk_ipc::{PerfMode, RailStyle, ShellSurface, StudioTab, SurfaceAction, UiLocale};
use niridesk_sys::desktop_modes::DesktopModeProfile;
use niridesk_sys::niri::{NiriCast, NiriCastKind, NiriCastTarget};
use niridesk_sys::{StateStore, UserDesktopState};

use super::{OS_ACTIONS, OsActionEntry, OsActionKind, desktop_mode_live_badge_for_active};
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

const BIDI_AND_FORMAT_17: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const NON_CONTROL_UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn control_chars_65() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for code in 0x00_u32..=0x1F {
        out.push(char::from_u32(code).expect("valid C0 scalar"));
    }
    out.push('\u{007F}');
    for code in 0x80_u32..=0x9F {
        out.push(char::from_u32(code).expect("valid C1 scalar"));
    }
    assert_eq!(out.len(), 65);
    out
}

fn assert_no_forbidden_scalars(field: &str, id: &str, value: &str, controls: &[char]) {
    assert!(!value.is_empty(), "{field} empty for {id}");
    assert_eq!(value, value.trim(), "{field} has leading/trailing whitespace for {id}");
    for ch in BIDI_AND_FORMAT_17 {
        assert!(
            !value.contains(ch),
            "{field} contains Bidi/format U+{:04X} for {id}",
            ch as u32
        );
    }
    for &ch in controls {
        assert!(
            !value.contains(ch),
            "{field} contains control U+{:04X} for {id}",
            ch as u32
        );
    }
    for ch in NON_CONTROL_UNICODE_WS_18 {
        assert!(
            !value.contains(ch),
            "{field} contains non-ASCII WS U+{:04X} for {id}",
            ch as u32
        );
    }
}

fn ephemeral_model() -> ShellModel {
    let store = StateStore::open_in_memory().expect("in-memory state store");
    ShellModel::new(true, store, UserDesktopState::default())
}

fn find_entry(kind: OsActionKind) -> &'static OsActionEntry {
    OS_ACTIONS
        .iter()
        .find(|a| a.kind == kind)
        .expect("action present")
}

#[test]
fn os_actions_count_order_and_uniqueness_match_verbatim_catalog() {
    assert_eq!(OS_ACTIONS.len(), 27);
    let actual_ids: Vec<&str> = OS_ACTIONS.iter().map(|a| a.id).collect();
    assert_eq!(actual_ids, EXPECTED_IDS_IN_ORDER);

    let mut seen_ids = HashSet::with_capacity(OS_ACTIONS.len());
    let mut seen_kinds = HashSet::with_capacity(OS_ACTIONS.len());
    let mut seen_shortcuts = HashSet::new();
    for entry in OS_ACTIONS {
        assert!(seen_ids.insert(entry.id), "duplicate id '{}'", entry.id);
        assert!(
            entry.id.starts_with("action-")
                && entry
                    .id
                    .bytes()
                    .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-')),
            "non-kebab ASCII id '{}'",
            entry.id
        );
        assert!(
            seen_kinds.insert(std::mem::discriminant(&entry.kind)),
            "duplicate OsActionKind {:?}",
            entry.kind
        );
        assert!(
            entry.icon_name.ends_with("-symbolic"),
            "icon '{}' on {} should end with -symbolic",
            entry.icon_name,
            entry.id
        );
        if let Some(hint) = entry.shortcut_hint {
            assert!(
                seen_shortcuts.insert(hint),
                "duplicate shortcut_hint '{hint}' on {}",
                entry.id
            );
        }
    }
    assert_eq!(seen_shortcuts.len(), 8);
}

#[test]
fn catalog_strings_are_clean_of_bidi_controls_unicode_ws_and_const_evaluable() {
    // Compile-time check that localized accessors remain `const fn`.
    const FIRST: OsActionEntry = OS_ACTIONS[0];
    const FIRST_TITLE_ZH: &str = FIRST.title(UiLocale::ZhCn);
    const FIRST_TITLE_EN: &str = FIRST.title(UiLocale::EnUs);
    const FIRST_SUB_ZH: &str = FIRST.subtitle(UiLocale::ZhCn);
    const FIRST_SUB_EN: &str = FIRST.subtitle(UiLocale::EnUs);
    const FIRST_BADGE_ZH: &str = FIRST.badge(UiLocale::ZhCn);
    const FIRST_BADGE_EN: &str = FIRST.badge(UiLocale::EnUs);
    assert!(!FIRST_TITLE_ZH.is_empty() && !FIRST_TITLE_EN.is_empty());
    assert!(!FIRST_SUB_ZH.is_empty() && !FIRST_SUB_EN.is_empty());
    assert_eq!(FIRST_BADGE_ZH, "快捷动作");
    assert_eq!(FIRST_BADGE_EN, "Action");

    let controls = control_chars_65();
    for entry in OS_ACTIONS {
        assert_no_forbidden_scalars("id", entry.id, entry.id, &controls);
        assert_no_forbidden_scalars("icon_name", entry.id, entry.icon_name, &controls);
        assert_no_forbidden_scalars("keywords", entry.id, entry.keywords, &controls);
        if let Some(hint) = entry.shortcut_hint {
            assert_no_forbidden_scalars("shortcut_hint", entry.id, hint, &controls);
        }
        for loc in UiLocale::ALL {
            assert_no_forbidden_scalars("title", entry.id, entry.title(loc), &controls);
            assert_no_forbidden_scalars("subtitle", entry.id, entry.subtitle(loc), &controls);
            assert_no_forbidden_scalars("badge", entry.id, entry.badge(loc), &controls);
        }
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
fn to_ui_event_maps_all_27_actions_across_all_locales_and_rail_styles() {
    for loc in UiLocale::ALL {
        for rail in [RailStyle::FloatingIslands, RailStyle::UnifiedSpine] {
            let expected_next_loc = loc.toggle();
            let expected_next_rail = match rail {
                RailStyle::FloatingIslands => RailStyle::UnifiedSpine,
                RailStyle::UnifiedSpine => RailStyle::FloatingIslands,
            };
            for entry in OS_ACTIONS {
                let ev = entry.to_ui_event(loc, rail);
                let ok = match entry.kind {
                    OsActionKind::LockScreen => {
                        matches!(ev, UiEvent::ExecutePowerAction(PowerActionKind::Lock))
                    }
                    OsActionKind::ReloadTheme => {
                        matches!(ev, UiEvent::ReloadTheme { preset: None, dark: None })
                    }
                    OsActionKind::ToggleDarkLight => matches!(ev, UiEvent::ToggleDarkLight),
                    OsActionKind::CyclePerfMode => matches!(ev, UiEvent::CyclePerfMode),
                    OsActionKind::FocusMode => {
                        matches!(ev, UiEvent::ApplyDesktopMode(s) if s == "focus")
                    }
                    OsActionKind::GamingMode => {
                        matches!(ev, UiEvent::ApplyDesktopMode(s) if s == "gaming")
                    }
                    OsActionKind::PresentationMode => {
                        matches!(ev, UiEvent::ApplyDesktopMode(s) if s == "presentation")
                    }
                    OsActionKind::EcoMode => {
                        matches!(ev, UiEvent::ApplyDesktopMode(s) if s == "eco")
                    }
                    OsActionKind::UndoDesktopMode => {
                        matches!(ev, UiEvent::ApplyDesktopMode(s) if s == "undo")
                    }
                    OsActionKind::ToggleDnd => matches!(ev, UiEvent::ToggleDnd),
                    OsActionKind::ToggleNightLight => matches!(ev, UiEvent::ToggleNightLight),
                    OsActionKind::ToggleIdleInhibit => matches!(ev, UiEvent::ToggleIdleInhibit),
                    OsActionKind::ToggleScreenRecord => matches!(ev, UiEvent::ToggleScreenRecord),
                    OsActionKind::OcrCapture => matches!(ev, UiEvent::TriggerOcrCapture),
                    OsActionKind::PixelColorPick => matches!(ev, UiEvent::TriggerColorPick),
                    OsActionKind::ToggleLanguage => {
                        matches!(ev, UiEvent::SetLocale(next) if next == expected_next_loc)
                    }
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
                            style,
                            show_telemetry: None
                        } if style == expected_next_rail
                    ),
                    OsActionKind::ToggleOverview => matches!(ev, UiEvent::ToggleOverview),
                    OsActionKind::CastSetFocusedWindow => {
                        matches!(ev, UiEvent::CastSetWindow(None))
                    }
                    OsActionKind::CastSetFocusedMonitor => {
                        matches!(ev, UiEvent::CastSetMonitor(None))
                    }
                    OsActionKind::CastClearTarget => matches!(ev, UiEvent::CastClearTarget),
                    OsActionKind::CastStopAll => matches!(ev, UiEvent::CastStopAll),
                };
                assert!(ok, "unexpected UiEvent for {} ({loc:?}, {rail:?})", entry.id);
            }
        }
    }

    // Involution check on stateful toggles.
    let lang = find_entry(OsActionKind::ToggleLanguage);
    let UiEvent::SetLocale(mid) = lang.to_ui_event(UiLocale::ZhCn, RailStyle::FloatingIslands)
    else {
        panic!("expected SetLocale");
    };
    assert!(matches!(
        lang.to_ui_event(mid, RailStyle::FloatingIslands),
        UiEvent::SetLocale(UiLocale::ZhCn)
    ));
}

#[test]
fn live_state_badges_cover_default_toggled_perf_modes_and_cast_edge_case() {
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

    // Baseline default/off state checks in both locales.
    model.theme.mode = ColorMode::Dark;
    model.snapshot.perf_mode = PerfMode::Balanced;
    model.snapshot.dnd_enabled = false;
    model.night_light_enabled = false;
    model.snapshot.idle_inhibited = false;
    model.snapshot.recording_active = false;
    model.snapshot.audio_muted = false;
    model.snapshot.rail_style = RailStyle::FloatingIslands;
    model.niri.overview_open = false;
    model.niri.casts.clear();
    assert_all_pure(&model);

    let default_cases = [
        (OsActionKind::ToggleDarkLight, "当前深色", "Dark"),
        (OsActionKind::CyclePerfMode, "均衡", "Balanced"),
        (OsActionKind::ToggleDnd, "已关闭", "OFF"),
        (OsActionKind::ToggleNightLight, "已关闭", "OFF"),
        (OsActionKind::ToggleIdleInhibit, "自动息屏", "Auto"),
        (OsActionKind::ToggleScreenRecord, "待机", "Idle"),
        (OsActionKind::ToggleLanguage, "简体中文", "English"),
        (OsActionKind::ToggleAudioMute, "正常发声", "Live"),
        (OsActionKind::ToggleRailStyle, "浮岛", "Islands"),
        (OsActionKind::ToggleOverview, "未打开", "Closed"),
        (OsActionKind::CastStopAll, "无投屏", "Idle"),
    ];
    for (kind, zh, en) in default_cases {
        assert_eq!(find_entry(kind).live_state_badge(&model, UiLocale::ZhCn), Some(zh));
        assert_eq!(find_entry(kind).live_state_badge(&model, UiLocale::EnUs), Some(en));
    }

    // Stateless actions and ephemeral desktop-mode actions must always return `None`.
    for kind in [
        OsActionKind::LockScreen,
        OsActionKind::ReloadTheme,
        OsActionKind::OcrCapture,
        OsActionKind::PixelColorPick,
        OsActionKind::OpenStudioHome,
        OsActionKind::OpenWelcomeGuide,
        OsActionKind::CycleWallpaper,
        OsActionKind::CycleArchetype,
        OsActionKind::CastSetFocusedWindow,
        OsActionKind::CastSetFocusedMonitor,
        OsActionKind::CastClearTarget,
        OsActionKind::FocusMode,
        OsActionKind::GamingMode,
        OsActionKind::PresentationMode,
        OsActionKind::EcoMode,
        OsActionKind::UndoDesktopMode,
    ] {
        for loc in UiLocale::ALL {
            assert_eq!(find_entry(kind).live_state_badge(&model, loc), None);
        }
    }

    // All 4 PerfMode variants in both locales.
    for (mode, zh, en) in [
        (PerfMode::Eco, "节能", "Eco"),
        (PerfMode::Balanced, "均衡", "Balanced"),
        (PerfMode::Performance, "性能", "Perf"),
        (PerfMode::Gaming, "游戏", "Gaming"),
    ] {
        model.snapshot.perf_mode = mode;
        assert_all_pure(&model);
        assert_eq!(
            find_entry(OsActionKind::CyclePerfMode).live_state_badge(&model, UiLocale::ZhCn),
            Some(zh)
        );
        assert_eq!(
            find_entry(OsActionKind::CyclePerfMode).live_state_badge(&model, UiLocale::EnUs),
            Some(en)
        );
    }

    // Toggled-on state checks in both locales.
    model.theme.mode = ColorMode::Light;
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

    let active_cases = [
        (OsActionKind::ToggleDarkLight, "当前浅色", "Light"),
        (OsActionKind::CyclePerfMode, "游戏", "Gaming"),
        (OsActionKind::ToggleDnd, "已开启", "ON"),
        (OsActionKind::ToggleNightLight, "已开启", "ON"),
        (OsActionKind::ToggleIdleInhibit, "已唤醒", "Awake"),
        (OsActionKind::ToggleScreenRecord, "录制中", "REC"),
        (OsActionKind::ToggleAudioMute, "已静音", "Muted"),
        (OsActionKind::ToggleRailStyle, "脊柱", "Spine"),
        (OsActionKind::ToggleOverview, "已打开", "Open"),
        (OsActionKind::CastStopAll, "投屏中", "Active"),
    ];
    for (kind, zh, en) in active_cases {
        assert_eq!(find_entry(kind).live_state_badge(&model, UiLocale::ZhCn), Some(zh));
        assert_eq!(find_entry(kind).live_state_badge(&model, UiLocale::EnUs), Some(en));
    }

    // Inactive cast entries must report idle ("无投屏" / "Idle").
    model.niri.casts.clear();
    model.niri.casts.insert(
        8,
        NiriCast {
            stream_id: 8,
            session_id: 2,
            kind: NiriCastKind::PipeWire,
            target: NiriCastTarget::Nothing {},
            is_dynamic_target: true,
            is_active: false,
            pid: None,
            pw_node_id: None,
        },
    );
    assert_eq!(
        find_entry(OsActionKind::CastStopAll).live_state_badge(&model, UiLocale::ZhCn),
        Some("无投屏")
    );
    assert_eq!(
        find_entry(OsActionKind::CastStopAll).live_state_badge(&model, UiLocale::EnUs),
        Some("Idle")
    );
}

#[test]
fn desktop_mode_live_badge_matrix_covers_all_27_kinds_and_profiles() {
    let profiles = [
        None,
        Some(DesktopModeProfile::Focus),
        Some(DesktopModeProfile::Gaming),
        Some(DesktopModeProfile::Presentation),
        Some(DesktopModeProfile::Eco),
    ];

    for entry in OS_ACTIONS {
        for active in profiles {
            for loc in UiLocale::ALL {
                let got = desktop_mode_live_badge_for_active(entry.kind, active, loc);
                if let Some(badge) = got {
                    assert_eq!(
                        validate_single_language_copy(loc, badge),
                        Ok(()),
                        "impure desktop-mode badge '{badge}' for {} ({loc:?})",
                        entry.id
                    );
                }
                let expected = match (entry.kind, active, loc) {
                    (OsActionKind::FocusMode, Some(DesktopModeProfile::Focus), UiLocale::ZhCn)
                    | (OsActionKind::GamingMode, Some(DesktopModeProfile::Gaming), UiLocale::ZhCn)
                    | (
                        OsActionKind::PresentationMode,
                        Some(DesktopModeProfile::Presentation),
                        UiLocale::ZhCn,
                    )
                    | (OsActionKind::EcoMode, Some(DesktopModeProfile::Eco), UiLocale::ZhCn) => {
                        Some("当前启用")
                    }
                    (OsActionKind::FocusMode, Some(DesktopModeProfile::Focus), UiLocale::EnUs)
                    | (OsActionKind::GamingMode, Some(DesktopModeProfile::Gaming), UiLocale::EnUs)
                    | (
                        OsActionKind::PresentationMode,
                        Some(DesktopModeProfile::Presentation),
                        UiLocale::EnUs,
                    )
                    | (OsActionKind::EcoMode, Some(DesktopModeProfile::Eco), UiLocale::EnUs) => {
                        Some("Active")
                    }
                    (OsActionKind::UndoDesktopMode, Some(p), UiLocale::ZhCn) => Some(match p {
                        DesktopModeProfile::Focus => "撤销专注",
                        DesktopModeProfile::Gaming => "撤销游戏",
                        DesktopModeProfile::Presentation => "撤销演示",
                        DesktopModeProfile::Eco => "撤销省电",
                    }),
                    (OsActionKind::UndoDesktopMode, Some(p), UiLocale::EnUs) => Some(match p {
                        DesktopModeProfile::Focus => "Undo Focus",
                        DesktopModeProfile::Gaming => "Undo Gaming",
                        DesktopModeProfile::Presentation => "Undo Present",
                        DesktopModeProfile::Eco => "Undo Eco",
                    }),
                    _ => None,
                };
                assert_eq!(
                    got, expected,
                    "mismatch for {} with active={active:?} loc={loc:?}",
                    entry.id
                );
            }
        }
    }
}
