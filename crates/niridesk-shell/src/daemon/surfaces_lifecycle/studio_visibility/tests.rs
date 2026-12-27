//! Unit tests for pure Studio visibility state-machine planning, deterministic Niri window
//! lookup, overlay unmap timing, and sibling mutual-exclusion classification.
//!
//! Runs without requiring a Wayland display or GTK4 initialization.

use std::collections::HashMap;
use std::time::Duration;

use niridesk_ipc::{OsdPayload, ShellSurface, StudioTab, SurfaceAction};
use niridesk_sys::{NiriWindow, NiriWindowLayout};

use crate::daemon::STUDIO_APP_ID;
use crate::state::BackendCommand;

use super::overlay_surfaces::{
    DRAWER_UNMAP_DELAY_MS, FAST_UNMAP_DELAY_MS, ISLAND_UNMAP_DELAY_MS, OMNIRAY_UNMAP_DELAY_MS,
    QUICK_DECK_UNMAP_DELAY_MS, is_sibling_exclusion_surface, unmap_delay_for,
};
use super::studio_window::{
    find_studio_window_in, plan_studio_visibility, should_flush_external_focus_sync,
};

/// 17 Unicode bidirectional formatting characters used to verify exact `app_id` matching.
const BIDI_CONTROLS: [char; 17] = [
    '\u{061C}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}',
    '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{FEFF}', '\u{200B}', '\u{200C}', '\u{200D}',
    '\u{2060}',
];

/// 18 Unicode whitespace characters (ASCII + Zs/Zl/Zp).
const UNICODE_WS: [char; 18] = [
    ' ', '\t', '\n', '\r', '\u{000B}', '\u{000C}', '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2000}',
    '\u{2001}', '\u{2002}', '\u{2003}', '\u{2007}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{3000}',
];

/// Collect all 65 ASCII/C1 control characters (`0x00..=0x1F`, `0x7F`, `0x80..=0x9F`).
fn control_chars() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for b in 0x00u8..=0x1F {
        out.push(b as char);
    }
    out.push(0x7F as char);
    for b in 0x80u8..=0x9F {
        out.push(b as char);
    }
    out
}

fn make_win(id: u64, app_id: Option<&str>, is_focused: bool) -> NiriWindow {
    NiriWindow {
        id,
        title: Some("Window".to_string()),
        app_id: app_id.map(str::to_string),
        pid: Some(1000 + (id % 50_000) as i32),
        workspace_id: Some(1),
        is_focused,
        is_floating: false,
        is_urgent: false,
        layout: NiriWindowLayout::default(),
        focus_timestamp: None,
    }
}

#[test]
fn find_studio_window_prefers_focused_then_lowest_id_case_insensitive() {
    let mut windows = HashMap::new();
    assert!(find_studio_window_in(&windows).is_none());

    windows.insert(10, make_win(10, Some("firefox"), true));
    windows.insert(40, make_win(40, Some("org.niridesk.studio"), false));
    windows.insert(20, make_win(20, Some(STUDIO_APP_ID), false));
    windows.insert(30, make_win(30, Some("Org.NiriDesk.Studio"), false));

    let chosen = find_studio_window_in(&windows);
    assert_eq!(chosen.as_ref().map(|w| w.id), Some(20));

    // Focused higher id beats unfocused lower id.
    windows.insert(50, make_win(50, Some("ORG.NIRIDESK.STUDIO"), true));
    assert_eq!(find_studio_window_in(&windows).map(|w| w.id), Some(50));

    // Among multiple focused Studio windows, lowest id wins deterministically.
    windows.insert(15, make_win(15, Some("org.niridesk.studio"), true));
    assert_eq!(find_studio_window_in(&windows).map(|w| w.id), Some(15));
}

#[test]
fn find_studio_window_handles_u64_id_boundaries_and_preserves_metadata() {
    let mut windows = HashMap::new();
    let mut max_win = make_win(u64::MAX, Some(STUDIO_APP_ID), false);
    max_win.title = Some("Max Studio".to_string());
    max_win.workspace_id = Some(9);
    max_win.is_floating = true;
    max_win.is_urgent = true;
    windows.insert(u64::MAX, max_win);

    let found_max = find_studio_window_in(&windows).expect("u64::MAX window must match");
    assert_eq!(found_max.id, u64::MAX);
    assert_eq!(found_max.title.as_deref(), Some("Max Studio"));
    assert_eq!(found_max.workspace_id, Some(9));
    assert!(found_max.is_floating);
    assert!(found_max.is_urgent);

    // `id = 0` must compare strictly lower than `u64::MAX` under `Reverse(u64)`.
    windows.insert(0, make_win(0, Some(STUDIO_APP_ID), false));
    assert_eq!(find_studio_window_in(&windows).map(|w| w.id), Some(0));

    // Focused `u64::MAX` still outranks unfocused `0`.
    windows.insert(u64::MAX, make_win(u64::MAX, Some(STUDIO_APP_ID), true));
    assert_eq!(find_studio_window_in(&windows).map(|w| w.id), Some(u64::MAX));
}

#[test]
fn find_studio_window_rejects_none_suffixes_bidi_controls_and_unicode_whitespace() {
    let mut windows = HashMap::new();
    let mut next_id = 1u64;

    for bad in [
        None,
        Some(""),
        Some("org.niridesk.studio.extra"),
        Some("prefix.org.niridesk.studio"),
        Some("org.niridesk.shell"),
        Some("org.niridesk.studıo"), // Turkish dotless i must not fold to ASCII 'i'
    ] {
        windows.insert(next_id, make_win(next_id, bad, true));
        next_id += 1;
    }

    for ch in BIDI_CONTROLS {
        let prefixed = format!("{ch}{STUDIO_APP_ID}");
        let suffixed = format!("{STUDIO_APP_ID}{ch}");
        windows.insert(next_id, make_win(next_id, Some(&prefixed), true));
        next_id += 1;
        windows.insert(next_id, make_win(next_id, Some(&suffixed), true));
        next_id += 1;
    }

    for ch in UNICODE_WS {
        let padded = format!("{ch}{STUDIO_APP_ID}{ch}");
        windows.insert(next_id, make_win(next_id, Some(&padded), true));
        next_id += 1;
    }

    let ctrls = control_chars();
    assert_eq!(ctrls.len(), 65);
    for ch in ctrls {
        let injected = format!("{STUDIO_APP_ID}{ch}");
        windows.insert(next_id, make_win(next_id, Some(&injected), true));
        next_id += 1;
    }

    assert!(find_studio_window_in(&windows).is_none());
}

#[test]
fn plan_studio_visibility_niri_live_toggle_focus_tab_and_close() {
    let unfocused = make_win(7, Some(STUDIO_APP_ID), false);
    let focused = make_win(7, Some(STUDIO_APP_ID), true);

    // Absent -> Toggle opens immediately and closes siblings (regardless of `currently_open`).
    for currently_open in [false, true] {
        let open_plan = plan_studio_visibility(
            SurfaceAction::Toggle,
            None,
            false,
            true,
            true,
            None,
            currently_open,
        );
        assert!(open_plan.target_open);
        assert!(open_plan.close_siblings_and_flush);
        assert!(matches!(
            open_plan.commands.as_slice(),
            [BackendCommand::OpenStudio(None)]
        ));
    }

    // Absent + tab -> Toggle forwards requested tab to OpenStudio.
    let open_tab_plan = plan_studio_visibility(
        SurfaceAction::Toggle,
        Some(StudioTab::Appearance),
        false,
        true,
        true,
        None,
        false,
    );
    assert!(open_tab_plan.target_open);
    assert!(open_tab_plan.close_siblings_and_flush);
    assert!(matches!(
        open_tab_plan.commands.as_slice(),
        [BackendCommand::OpenStudio(Some(StudioTab::Appearance))]
    ));

    // Present & unfocused + no tab -> FocusWindow only (no redundant OpenStudio spawn).
    let focus_only_plan = plan_studio_visibility(
        SurfaceAction::Toggle,
        None,
        false,
        true,
        true,
        Some(&unfocused),
        false,
    );
    assert!(focus_only_plan.target_open);
    assert!(focus_only_plan.close_siblings_and_flush);
    assert!(matches!(
        focus_only_plan.commands.as_slice(),
        [BackendCommand::FocusWindow(7)]
    ));

    // Present & unfocused + tab -> forwards tab switch then FocusWindow.
    let focus_plan = plan_studio_visibility(
        SurfaceAction::Toggle,
        Some(StudioTab::NetworkBluetooth),
        false,
        true,
        true,
        Some(&unfocused),
        false,
    );
    assert!(focus_plan.target_open);
    assert!(focus_plan.close_siblings_and_flush);
    assert!(matches!(
        focus_plan.commands.as_slice(),
        [
            BackendCommand::OpenStudio(Some(StudioTab::NetworkBluetooth)),
            BackendCommand::FocusWindow(7)
        ]
    ));

    // Present & focused + no tab -> graceful CloseWindow, does not flush siblings.
    let close_plan = plan_studio_visibility(
        SurfaceAction::Toggle,
        None,
        false,
        true,
        true,
        Some(&focused),
        true,
    );
    assert!(!close_plan.target_open);
    assert!(!close_plan.close_siblings_and_flush);
    assert!(matches!(
        close_plan.commands.as_slice(),
        [BackendCommand::CloseWindow(7)]
    ));

    // Present & focused + specific tab -> switches tab and stays focused.
    let tab_plan = plan_studio_visibility(
        SurfaceAction::Toggle,
        Some(StudioTab::PerformanceGaming),
        false,
        true,
        true,
        Some(&focused),
        true,
    );
    assert!(tab_plan.target_open);
    assert!(tab_plan.close_siblings_and_flush);
    assert!(matches!(
        tab_plan.commands.as_slice(),
        [
            BackendCommand::OpenStudio(Some(StudioTab::PerformanceGaming)),
            BackendCommand::FocusWindow(7)
        ]
    ));
}

#[test]
fn plan_studio_visibility_niri_live_explicit_open_and_close_preserve_u64_max_id() {
    let win_max = make_win(u64::MAX, Some(STUDIO_APP_ID), true);
    let win_zero = make_win(0, Some(STUDIO_APP_ID), false);

    // Explicit Open when absent spawns OpenStudio(tab).
    let open_absent = plan_studio_visibility(
        SurfaceAction::Open,
        Some(StudioTab::DisplayInput),
        false,
        true,
        true,
        None,
        false,
    );
    assert!(open_absent.target_open);
    assert!(open_absent.close_siblings_and_flush);
    assert!(matches!(
        open_absent.commands.as_slice(),
        [BackendCommand::OpenStudio(Some(StudioTab::DisplayInput))]
    ));

    // Explicit Open when present without tab focuses without spawning.
    let open_present = plan_studio_visibility(
        SurfaceAction::Open,
        None,
        false,
        true,
        true,
        Some(&win_zero),
        true,
    );
    assert!(open_present.target_open);
    assert!(open_present.close_siblings_and_flush);
    assert!(matches!(
        open_present.commands.as_slice(),
        [BackendCommand::FocusWindow(0)]
    ));

    // Explicit Open when present with tab switches tab then focuses.
    let open_present_tab = plan_studio_visibility(
        SurfaceAction::Open,
        Some(StudioTab::DisplayInput),
        false,
        true,
        true,
        Some(&win_max),
        false,
    );
    assert!(open_present_tab.target_open);
    assert!(open_present_tab.close_siblings_and_flush);
    assert!(matches!(
        open_present_tab.commands.as_slice(),
        [
            BackendCommand::OpenStudio(Some(StudioTab::DisplayInput)),
            BackendCommand::FocusWindow(u64::MAX)
        ]
    ));

    // Explicit Close when present closes that exact window id (ignores tab).
    let close_present = plan_studio_visibility(
        SurfaceAction::Close,
        Some(StudioTab::DisplayInput),
        false,
        true,
        true,
        Some(&win_max),
        false,
    );
    assert!(!close_present.target_open);
    assert!(!close_present.close_siblings_and_flush);
    assert!(matches!(
        close_present.commands.as_slice(),
        [BackendCommand::CloseWindow(u64::MAX)]
    ));

    // Explicit Close when absent falls back to CloseStudio.
    let close_absent = plan_studio_visibility(
        SurfaceAction::Close,
        None,
        false,
        true,
        true,
        None,
        true,
    );
    assert!(!close_absent.target_open);
    assert!(!close_absent.close_siblings_and_flush);
    assert!(matches!(
        close_absent.commands.as_slice(),
        [BackendCommand::CloseStudio]
    ));
}

#[test]
fn plan_studio_visibility_fallback_matrix_when_ephemeral_disconnected_or_no_spawn() {
    let win = make_win(9, Some(STUDIO_APP_ID), true);

    // Every combination where `!(!ephemeral && niri_connected && spawn_studio_process)` must
    // ignore `studio_win` and use `currently_open` for Toggle.
    for (ephemeral, niri_connected, spawn) in [
        (false, false, true),
        (true, true, true),
        (true, false, true),
        (false, true, false),
        (false, false, false),
        (true, true, false),
        (true, false, false),
    ] {
        let toggle_open = plan_studio_visibility(
            SurfaceAction::Toggle,
            Some(StudioTab::Home),
            ephemeral,
            niri_connected,
            spawn,
            Some(&win),
            false,
        );
        assert!(toggle_open.target_open);
        assert!(toggle_open.close_siblings_and_flush);
        if spawn {
            assert!(matches!(
                toggle_open.commands.as_slice(),
                [BackendCommand::OpenStudio(Some(StudioTab::Home))]
            ));
        } else {
            assert!(toggle_open.commands.is_empty());
        }

        let toggle_close = plan_studio_visibility(
            SurfaceAction::Toggle,
            None,
            ephemeral,
            niri_connected,
            spawn,
            Some(&win),
            true,
        );
        assert!(!toggle_close.target_open);
        assert!(!toggle_close.close_siblings_and_flush);
        assert!(matches!(
            toggle_close.commands.as_slice(),
            [BackendCommand::CloseStudio]
        ));

        let explicit_open = plan_studio_visibility(
            SurfaceAction::Open,
            None,
            ephemeral,
            niri_connected,
            spawn,
            Some(&win),
            true,
        );
        assert!(explicit_open.target_open);
        assert_eq!(explicit_open.commands.len(), usize::from(spawn));

        let explicit_close = plan_studio_visibility(
            SurfaceAction::Close,
            None,
            ephemeral,
            niri_connected,
            spawn,
            Some(&win),
            false,
        );
        assert!(!explicit_close.target_open);
        assert!(matches!(
            explicit_close.commands.as_slice(),
            [BackendCommand::CloseStudio]
        ));
    }

    assert!(should_flush_external_focus_sync(true, false));
    assert!(!should_flush_external_focus_sync(false, false));
    assert!(!should_flush_external_focus_sync(true, true));
    assert!(!should_flush_external_focus_sync(false, true));
}

#[test]
fn unmap_delay_and_sibling_exclusion_rules_match_contract() {
    for normal_ms in [
        0,
        FAST_UNMAP_DELAY_MS,
        OMNIRAY_UNMAP_DELAY_MS,
        QUICK_DECK_UNMAP_DELAY_MS,
        ISLAND_UNMAP_DELAY_MS,
        DRAWER_UNMAP_DELAY_MS,
        u64::MAX,
    ] {
        assert_eq!(
            unmap_delay_for(true, normal_ms),
            Duration::from_millis(FAST_UNMAP_DELAY_MS)
        );
        assert_eq!(
            unmap_delay_for(false, normal_ms),
            Duration::from_millis(normal_ms)
        );
    }

    for excl in [
        ShellSurface::Launcher,
        ShellSurface::Clipboard,
        ShellSurface::QuickDeck,
        ShellSurface::DynamicIsland,
        ShellSurface::AiDrawer,
        ShellSurface::Notifications,
        ShellSurface::PowerMenu,
    ] {
        assert!(is_sibling_exclusion_surface(&excl));
    }

    for non_excl in [
        ShellSurface::Studio(None),
        ShellSurface::Studio(Some(StudioTab::Home)),
        ShellSurface::Osd(OsdPayload::IdleInhibit { active: true }),
        ShellSurface::Osd(OsdPayload::Volume {
            percent: 50,
            muted: false,
            device_label: None,
        }),
    ] {
        assert!(!is_sibling_exclusion_surface(&non_excl));
    }
}
