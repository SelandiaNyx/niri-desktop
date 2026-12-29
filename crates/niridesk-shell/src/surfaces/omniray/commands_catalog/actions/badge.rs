//! Pure single-language live state badges for Omni-Ray Instant OS Actions.
//!
//! # Responsibilities
//! - Resolves [`OsActionEntry::live_state_badge`] from `&ShellModel` using `niridesk_design::tr`.
//! - Scene badges point to Studio review. No state file I/O on any path.
//! - Zero `unsafe`, zero `.unwrap()`/`.expect()`, pure single-language output per locale.

use niridesk_design::tr;
use niridesk_ipc::{PerfMode, RailStyle, UiLocale};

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
            _ if !model.ephemeral => desktop_mode_review_badge(self.kind, locale),
            _ => None,
        }
    }
}

/// A catalog query does not read a file or claim a scene is active.
pub(crate) fn desktop_mode_review_badge(
    kind: OsActionKind,
    locale: UiLocale,
) -> Option<&'static str> {
    matches!(
        kind,
        OsActionKind::FocusMode
            | OsActionKind::GamingMode
            | OsActionKind::PresentationMode
            | OsActionKind::EcoMode
            | OsActionKind::UndoDesktopMode
    )
    .then(|| tr(locale, "审阅", "Review"))
}
