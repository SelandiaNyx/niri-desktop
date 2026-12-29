//! Execution dispatch mapping Omni-Ray Instant OS Actions to concrete `UiEvent` values.
//!
//! # Responsibilities
//! - Implements [`OsActionEntry::to_ui_event`] covering all 27 [`OsActionKind`] variants.
//!
//! # Boundaries & Fallbacks
//! - Pure mapping with no side effects, IPC calls, or filesystem I/O.
//! - Stateful toggles (`ToggleLanguage`, `ToggleRailStyle`) derive their target from the
//!   caller-supplied `locale` and `current_rail_style` snapshot.

use niridesk_ipc::{RailStyle, ShellSurface, StudioTab, SurfaceAction, UiLocale};

use crate::state::{PowerActionKind, UiEvent};

use super::types::{OsActionEntry, OsActionKind};

impl OsActionEntry {
    /// Build the concrete `UiEvent` executed when this OS Action is activated.
    pub fn to_ui_event(self, locale: UiLocale, current_rail_style: RailStyle) -> UiEvent {
        match self.kind {
            OsActionKind::LockScreen => UiEvent::ExecutePowerAction(PowerActionKind::Lock),
            OsActionKind::ReloadTheme => UiEvent::ReloadTheme {
                preset: None,
                dark: None,
            },
            OsActionKind::ToggleDarkLight => UiEvent::ToggleDarkLight,
            OsActionKind::CyclePerfMode => UiEvent::CyclePerfMode,
            OsActionKind::FocusMode => UiEvent::ApplyDesktopMode("focus".to_string()),
            OsActionKind::GamingMode => UiEvent::ApplyDesktopMode("gaming".to_string()),
            OsActionKind::PresentationMode => UiEvent::ApplyDesktopMode("presentation".to_string()),
            OsActionKind::EcoMode => UiEvent::ApplyDesktopMode("eco".to_string()),
            OsActionKind::UndoDesktopMode => UiEvent::ApplyDesktopMode("undo".to_string()),
            OsActionKind::ToggleDnd => UiEvent::ToggleDnd,
            OsActionKind::ToggleNightLight => UiEvent::ToggleNightLight,
            OsActionKind::ToggleIdleInhibit => UiEvent::ToggleIdleInhibit,
            OsActionKind::ToggleScreenRecord => UiEvent::ToggleScreenRecord,
            OsActionKind::OcrCapture => UiEvent::TriggerOcrCapture,
            OsActionKind::PixelColorPick => UiEvent::TriggerColorPick,
            OsActionKind::ToggleLanguage => UiEvent::SetLocale(locale.toggle()),
            OsActionKind::OpenStudioHome => UiEvent::Surface {
                surface: ShellSurface::Studio(Some(StudioTab::Home)),
                action: SurfaceAction::Open,
            },
            OsActionKind::OpenWelcomeGuide => UiEvent::OpenStudioWelcome,
            OsActionKind::CycleWallpaper => UiEvent::CycleWallpaper,
            OsActionKind::CycleArchetype => UiEvent::CycleArchetypeTheme,
            OsActionKind::ToggleAudioMute => UiEvent::ToggleMute,
            OsActionKind::ToggleRailStyle => {
                let next = match current_rail_style {
                    RailStyle::FloatingIslands => RailStyle::UnifiedSpine,
                    RailStyle::UnifiedSpine => RailStyle::FloatingIslands,
                };
                UiEvent::SetRailStyle {
                    style: next,
                    show_telemetry: None,
                }
            }
            OsActionKind::ToggleOverview => UiEvent::ToggleOverview,
            OsActionKind::CastSetFocusedWindow | OsActionKind::CastSetFocusedMonitor => {
                UiEvent::OpenStudioCard {
                    tab: StudioTab::AudioCapture,
                    card_id: "capture-dynamic-cast".to_owned(),
                }
            }
            OsActionKind::CastClearTarget => UiEvent::CastClearTarget,
            OsActionKind::CastStopAll => UiEvent::CastStopAll,
        }
    }
}
