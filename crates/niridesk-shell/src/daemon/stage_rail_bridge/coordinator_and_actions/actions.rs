//! Exhaustive routing of interactive [`StageRailAction`] events received from
//! `niridesk-stage --role full` into `ShellCoordinator`'s existing `handle_ui_event` pipeline.
//!
//! # Responsibilities
//! - Map every [`StageRailAction`] variant exhaustively (no wildcard arm) to `UiEvent` dispatches.
//! - Handle Quick Deck `"wireless"` battery-refresh toggling and section slug parsing.
//! - Record the Stage tray click anchor and dispatch SNI activate vs. DBusMenu vs. context menu.
//!
//! # Safety & Invariants
//! - `rc_coord` borrows are strictly scoped and dropped before calling `handle_ui_event` to avoid
//!   re-entrant `RefCell` borrow panics.

use std::cell::RefCell;
use std::rc::Rc;

use niridesk_ipc::stage::StageRailAction;
use niridesk_ipc::{MediaCommand, ShellSurface, StudioTab, SurfaceAction};

use super::super::super::ShellCoordinator;
use super::super::super::ui_events::handle_ui_event;
use crate::state::{QuickDeckSection, UiEvent};

/// Map a Stage Quick Deck section slug (other than `"wireless"`) to [`QuickDeckSection`].
pub(super) fn quick_deck_section_from_slug(section: &str) -> QuickDeckSection {
    match section {
        "audio" => QuickDeckSection::Audio,
        "wifi" => QuickDeckSection::Wifi,
        "bluetooth" => QuickDeckSection::Bluetooth,
        _ => QuickDeckSection::None,
    }
}

/// Resolve the `UiEvent` for activating or opening the context menu on an SNI tray item.
pub(super) fn resolve_tray_action_event(
    item_id: String,
    x: i32,
    y: i32,
    item_is_menu: bool,
    menu_path: Option<String>,
    force_context_menu: bool,
) -> UiEvent {
    if force_context_menu || item_is_menu {
        if let Some(path) = menu_path {
            UiEvent::TrayFetchMenu {
                registered_id: item_id,
                menu_path: path,
                x,
                y,
            }
        } else {
            UiEvent::TrayContextMenu {
                registered_id: item_id,
                x,
                y,
            }
        }
    } else {
        UiEvent::TrayActivate {
            registered_id: item_id,
            x,
            y,
        }
    }
}

/// Route an interactive [`StageRailAction`] received from `niridesk-stage --role full` into
/// `ShellCoordinator`'s existing UI event pipeline.
pub(crate) fn handle_stage_rail_action(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    action: StageRailAction,
) {
    match action {
        StageRailAction::OpenLauncher => {
            handle_ui_event(
                rc_coord,
                UiEvent::Surface {
                    surface: ShellSurface::Launcher,
                    action: SurfaceAction::Toggle,
                },
            );
        }
        StageRailAction::OpenStudioAppearance => {
            handle_ui_event(
                rc_coord,
                UiEvent::Surface {
                    surface: ShellSurface::Studio(Some(StudioTab::Appearance)),
                    action: SurfaceAction::Open,
                },
            );
        }
        StageRailAction::BarToggle => {
            handle_ui_event(rc_coord, UiEvent::BarToggle);
        }
        StageRailAction::FocusWorkspace { idx } => {
            handle_ui_event(rc_coord, UiEvent::FocusWorkspaceIndex(idx));
        }
        StageRailAction::StepWorkspace { delta } => {
            handle_ui_event(rc_coord, UiEvent::StepWorkspace(delta));
        }
        StageRailAction::FocusWindow { window_id } => {
            handle_ui_event(rc_coord, UiEvent::FocusWindow(window_id));
        }
        StageRailAction::CloseWindow { window_id } => {
            handle_ui_event(rc_coord, UiEvent::CloseWindow(window_id));
        }
        StageRailAction::ToggleClockDrawer | StageRailAction::OpenNotifications => {
            handle_ui_event(
                rc_coord,
                UiEvent::Surface {
                    surface: ShellSurface::Notifications,
                    action: SurfaceAction::Toggle,
                },
            );
        }
        StageRailAction::ToggleDnd => {
            handle_ui_event(rc_coord, UiEvent::ToggleDnd);
        }
        StageRailAction::ToggleRecording => {
            handle_ui_event(rc_coord, UiEvent::ToggleScreenRecord);
        }
        StageRailAction::OpenCastMenu => {
            handle_ui_event(rc_coord, UiEvent::OpenCastMenu);
        }
        StageRailAction::ToggleOverview => {
            handle_ui_event(rc_coord, UiEvent::ToggleOverview);
        }
        StageRailAction::MediaPlayPause => {
            handle_ui_event(rc_coord, UiEvent::MediaControl(MediaCommand::PlayPause));
        }
        StageRailAction::ToggleMediaIsland => {
            handle_ui_event(rc_coord, UiEvent::DynamicIslandRailClick);
        }
        StageRailAction::HoverMediaIsland { entered } => {
            handle_ui_event(rc_coord, UiEvent::DynamicIslandRailHover(entered));
        }
        StageRailAction::HoverTargetChanged {
            target,
            anchor_x,
            anchor_y,
        } => {
            handle_ui_event(
                rc_coord,
                UiEvent::StageRailHoverChanged {
                    target,
                    anchor_x,
                    anchor_y,
                },
            );
        }
        StageRailAction::OpenQuickDeck => {
            handle_ui_event(rc_coord, UiEvent::OpenQuickDeck(QuickDeckSection::None));
        }
        StageRailAction::OpenQuickDeckSection { section } => {
            if section == "wireless" {
                let (already_open, expanded_other) = {
                    let guard = rc_coord.borrow();
                    (
                        guard.is_quick_deck_open(),
                        guard.quick_deck.expanded_section() != QuickDeckSection::None,
                    )
                };
                if already_open && expanded_other {
                    {
                        let guard = rc_coord.borrow();
                        guard.quick_deck.collapse_expanders();
                        guard.quick_deck.grab_initial_focus();
                    }
                    handle_ui_event(rc_coord, UiEvent::RefreshWirelessBatteries);
                } else {
                    handle_ui_event(rc_coord, UiEvent::OpenQuickDeck(QuickDeckSection::None));
                    if rc_coord.borrow().is_quick_deck_open() {
                        handle_ui_event(rc_coord, UiEvent::RefreshWirelessBatteries);
                    }
                }
            } else {
                handle_ui_event(
                    rc_coord,
                    UiEvent::OpenQuickDeck(quick_deck_section_from_slug(&section)),
                );
            }
        }
        StageRailAction::OpenAiDrawer => {
            handle_ui_event(
                rc_coord,
                UiEvent::Surface {
                    surface: ShellSurface::AiDrawer,
                    action: SurfaceAction::Toggle,
                },
            );
        }
        StageRailAction::OpenPowerMenu => {
            handle_ui_event(
                rc_coord,
                UiEvent::Surface {
                    surface: ShellSurface::PowerMenu,
                    action: SurfaceAction::Toggle,
                },
            );
        }
        StageRailAction::OpenStudioCard { tab, card_id } => {
            if let Some(parsed_tab) = StudioTab::from_slug(&tab) {
                handle_ui_event(
                    rc_coord,
                    UiEvent::OpenStudioCard {
                        tab: parsed_tab,
                        card_id,
                    },
                );
            }
        }
        StageRailAction::StepVolume { delta_pct } => {
            handle_ui_event(rc_coord, UiEvent::StepVolume(i16::from(delta_pct)));
        }
        StageRailAction::StepBrightness { delta_pct } => {
            let key = rc_coord.borrow().model.brightness_live.target;
            handle_ui_event(rc_coord, UiEvent::StepBrightness(key, i16::from(delta_pct)));
        }
        StageRailAction::ToggleMute => {
            handle_ui_event(rc_coord, UiEvent::ToggleMute);
        }
        StageRailAction::CyclePerfMode => {
            handle_ui_event(rc_coord, UiEvent::CyclePerfMode);
        }
        StageRailAction::ActivateTrayItem { item_id, x, y } => {
            let (item_is_menu, menu_path) = {
                let mut guard = rc_coord.borrow_mut();
                guard.last_stage_tray_anchor = Some((x, y));
                guard
                    .model
                    .tray_items
                    .iter()
                    .find(|it| it.registered_id == item_id)
                    .map_or((false, None), |it| (it.item_is_menu, it.menu_path.clone()))
            };
            handle_ui_event(
                rc_coord,
                resolve_tray_action_event(item_id, x, y, item_is_menu, menu_path, false),
            );
        }
        StageRailAction::ContextMenuTrayItem { item_id, x, y } => {
            let menu_path = {
                let mut guard = rc_coord.borrow_mut();
                guard.last_stage_tray_anchor = Some((x, y));
                guard
                    .model
                    .tray_items
                    .iter()
                    .find(|it| it.registered_id == item_id)
                    .and_then(|it| it.menu_path.clone())
            };
            handle_ui_event(
                rc_coord,
                resolve_tray_action_event(item_id, x, y, false, menu_path, true),
            );
        }
    }
}
