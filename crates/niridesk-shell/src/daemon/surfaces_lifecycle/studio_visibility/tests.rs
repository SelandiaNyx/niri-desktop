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
use super::studio_window::{find_studio_window_in, plan_studio_visibility};

fn make_win(id: u64, app_id: Option<&str>, is_focused: bool) -> NiriWindow {
    NiriWindow {
        id,
        title: Some("Window".to_string()),
        app_id: app_id.map(str::to_string),
        pid: Some(1000 + id as i32),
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
    windows.insert(10, make_win(10, Some("firefox"), true));
    windows.insert(40, make_win(40, Some("org.niridesk.studio"), false));
    windows.insert(20, make_win(20, Some(STUDIO_APP_ID), false));

    let chosen = find_studio_window_in(&windows);
    assert_eq!(chosen.as_ref().map(|w| w.id), Some(20));

    windows.insert(50, make_win(50, Some("ORG.NIRIDESK.STUDIO"), true));
    let chosen_focused = find_studio_window_in(&windows);
    assert_eq!(chosen_focused.as_ref().map(|w| w.id), Some(50));
}

#[test]
fn plan_studio_visibility_niri_live_toggle_focus_tab_and_close() {
    let unfocused = make_win(7, Some(STUDIO_APP_ID), false);
    let focused = make_win(7, Some(STUDIO_APP_ID), true);

    // Absent -> Toggle opens immediately and closes siblings.
    let open_plan =
        plan_studio_visibility(SurfaceAction::Toggle, None, false, true, true, None, false);
    assert!(open_plan.target_open);
    assert!(open_plan.close_siblings_and_flush);
    assert!(matches!(
        open_plan.commands.as_slice(),
        [BackendCommand::OpenStudio(None)]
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
fn plan_studio_visibility_fallback_when_ephemeral_or_disconnected() {
    // Disconnected Niri toggles based on `currently_open`.
    let plan_open =
        plan_studio_visibility(SurfaceAction::Toggle, None, false, false, true, None, false);
    assert!(plan_open.target_open);
    assert!(matches!(
        plan_open.commands.as_slice(),
        [BackendCommand::OpenStudio(None)]
    ));

    let plan_close =
        plan_studio_visibility(SurfaceAction::Toggle, None, false, false, true, None, true);
    assert!(!plan_close.target_open);
    assert!(matches!(
        plan_close.commands.as_slice(),
        [BackendCommand::CloseStudio]
    ));

    // With `spawn_studio_process = false`, opening emits no spawn command, closing sends CloseStudio.
    let no_spawn_open =
        plan_studio_visibility(SurfaceAction::Open, None, true, true, false, None, false);
    assert!(no_spawn_open.target_open);
    assert!(no_spawn_open.commands.is_empty());

    let no_spawn_close =
        plan_studio_visibility(SurfaceAction::Close, None, true, true, false, None, true);
    assert!(!no_spawn_close.target_open);
    assert!(matches!(
        no_spawn_close.commands.as_slice(),
        [BackendCommand::CloseStudio]
    ));
}

#[test]
fn unmap_delay_and_sibling_exclusion_rules_match_contract() {
    for normal_ms in [
        OMNIRAY_UNMAP_DELAY_MS,
        QUICK_DECK_UNMAP_DELAY_MS,
        ISLAND_UNMAP_DELAY_MS,
        DRAWER_UNMAP_DELAY_MS,
    ] {
        assert_eq!(unmap_delay_for(true, normal_ms), Duration::from_millis(FAST_UNMAP_DELAY_MS));
        assert_eq!(unmap_delay_for(false, normal_ms), Duration::from_millis(normal_ms));
    }

    assert!(is_sibling_exclusion_surface(&ShellSurface::Launcher));
    assert!(is_sibling_exclusion_surface(&ShellSurface::Clipboard));
    assert!(is_sibling_exclusion_surface(&ShellSurface::QuickDeck));
    assert!(is_sibling_exclusion_surface(&ShellSurface::DynamicIsland));
    assert!(is_sibling_exclusion_surface(&ShellSurface::AiDrawer));
    assert!(is_sibling_exclusion_surface(&ShellSurface::Notifications));
    assert!(is_sibling_exclusion_surface(&ShellSurface::PowerMenu));
    assert!(!is_sibling_exclusion_surface(&ShellSurface::Studio(None)));
    assert!(!is_sibling_exclusion_surface(&ShellSurface::Osd(
        OsdPayload::IdleInhibit { active: true }
    )));
}
