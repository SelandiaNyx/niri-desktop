//! Pure single-language live state badges for Omni-Ray Instant OS Actions.
//!
//! # Responsibilities
//! - Resolves [`OsActionEntry::live_state_badge`] from `&ShellModel` using `niridesk_design::tr`.
//! - Exposes [`desktop_mode_live_badge_for_active`] for disk-free badge formatting and unit tests.
//!
//! # Boundaries & Fallbacks
//! - Desktop-mode badges skip host state-file I/O whenever `model.ephemeral` is `true` so
//!   unit tests and Chaos Monkey runs stay strictly isolated from host state.
//! - Zero `unsafe`, zero `.unwrap()`/`.expect()`, pure single-language output per locale.

use niridesk_design::tr;
use niridesk_ipc::{PerfMode, RailStyle, UiLocale};
use niridesk_sys::desktop_modes::{DesktopModeProfile, load_desktop_mode_snapshot};

use crate::state::ShellModel;

use super::types::{OsActionEntry, OsActionKind};

impl OsActionEntry {
    /// Return a concise, pure single-language live state badge derived from `&ShellModel`.
    pub fn live_state_badge(&self, model: &ShellModel, locale: UiLocale) -> Option<&'static str> {
        match self.kind {
            OsActionKind::ToggleDarkLight => Some(if model.theme.mode.is_dark() {
                tr(locale, "当前深色", "Dark")
            } else {
                tr(locale, "当前浅色", "Light")
            }),
            OsActionKind::CyclePerfMode => Some(match model.snapshot.perf_mode {
                PerfMode::Eco => tr(locale, "节能", "Eco"),
                PerfMode::Balanced => tr(locale, "均衡", "Balanced"),
                PerfMode::Performance => tr(locale, "性能", "Perf"),
                PerfMode::Gaming => tr(locale, "游戏", "Gaming"),
            }),
            OsActionKind::ToggleDnd => Some(if model.snapshot.dnd_enabled {
                tr(locale, "已开启", "ON")
            } else {
                tr(locale, "已关闭", "OFF")
            }),
            OsActionKind::ToggleNightLight => Some(if model.night_light_enabled {
                tr(locale, "已开启", "ON")
            } else {
                tr(locale, "已关闭", "OFF")
            }),
            OsActionKind::ToggleIdleInhibit => Some(if model.snapshot.idle_inhibited {
                tr(locale, "已唤醒", "Awake")
            } else {
                tr(locale, "自动息屏", "Auto")
            }),
            OsActionKind::ToggleScreenRecord => Some(if model.snapshot.recording_active {
                tr(locale, "录制中", "REC")
            } else {
                tr(locale, "待机", "Idle")
            }),
            OsActionKind::ToggleLanguage => Some(tr(locale, "简体中文", "English")),
            OsActionKind::ToggleAudioMute => Some(if model.snapshot.audio_muted {
                tr(locale, "已静音", "Muted")
            } else {
                tr(locale, "正常发声", "Live")
            }),
            OsActionKind::ToggleRailStyle => Some(match model.snapshot.rail_style {
                RailStyle::FloatingIslands => tr(locale, "浮岛", "Islands"),
                RailStyle::UnifiedSpine => tr(locale, "脊柱", "Spine"),
            }),
            OsActionKind::ToggleOverview => Some(if model.niri.overview_open {
                tr(locale, "已打开", "Open")
            } else {
                tr(locale, "未打开", "Closed")
            }),
            OsActionKind::CastStopAll => Some(if model.niri.casts.values().any(|c| c.is_active) {
                tr(locale, "投屏中", "Active")
            } else {
                tr(locale, "无投屏", "Idle")
            }),
            OsActionKind::FocusMode
            | OsActionKind::GamingMode
            | OsActionKind::PresentationMode
            | OsActionKind::EcoMode
            | OsActionKind::UndoDesktopMode => {
                // Keep ephemeral unit tests and Chaos Monkey runs free of host state-file I/O.
                if model.ephemeral {
                    return None;
                }
                let active = load_desktop_mode_snapshot().map(|s| s.active_mode);
                desktop_mode_live_badge_for_active(self.kind, active, locale)
            }
            _ => None,
        }
    }
}

/// Map a Desktop Mode OS action and persisted snapshot profile to a strict single-language live
/// state badge without touching the filesystem directly (shared by live queries and unit tests).
pub(crate) fn desktop_mode_live_badge_for_active(
    kind: OsActionKind,
    active: Option<DesktopModeProfile>,
    locale: UiLocale,
) -> Option<&'static str> {
    let target_profile = match kind {
        OsActionKind::FocusMode => Some(DesktopModeProfile::Focus),
        OsActionKind::GamingMode => Some(DesktopModeProfile::Gaming),
        OsActionKind::PresentationMode => Some(DesktopModeProfile::Presentation),
        OsActionKind::EcoMode => Some(DesktopModeProfile::Eco),
        _ => None,
    };
    if let Some(profile) = target_profile {
        return (active == Some(profile)).then_some(tr(locale, "当前启用", "Active"));
    }
    if kind == OsActionKind::UndoDesktopMode {
        let active = active?;
        return Some(match active {
            DesktopModeProfile::Focus => tr(locale, "撤销专注", "Undo Focus"),
            DesktopModeProfile::Gaming => tr(locale, "撤销游戏", "Undo Gaming"),
            DesktopModeProfile::Presentation => tr(locale, "撤销演示", "Undo Present"),
            DesktopModeProfile::Eco => tr(locale, "撤销省电", "Undo Eco"),
        });
    }
    None
}
