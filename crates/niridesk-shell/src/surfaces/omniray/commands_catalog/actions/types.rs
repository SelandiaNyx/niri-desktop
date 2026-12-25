//! Core schema types and `const fn` localized accessors for Omni-Ray Instant OS Actions.
//!
//! # Responsibilities
//! - Defines [`OsActionKind`] (27 keyboard-first OS actions) and [`OsActionEntry`].
//! - Provides compile-time `const fn` accessors for `title`, `subtitle`, and category `badge`.
//!
//! # Boundaries & Fallbacks
//! - Pure static types with zero runtime I/O or heap allocation.
//! - `title`, `subtitle`, and `badge` stay `const fn` using exhaustive `match` on `UiLocale`
//!   (matching `studio_core::StudioSettingEntry`) so callers can evaluate copy in `const` contexts.

use niridesk_ipc::UiLocale;

/// Instant OS-level desktop action executable directly from Omni-Ray without leaving the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OsActionKind {
    LockScreen,
    ReloadTheme,
    ToggleDarkLight,
    CyclePerfMode,
    FocusMode,
    GamingMode,
    PresentationMode,
    EcoMode,
    UndoDesktopMode,
    ToggleDnd,
    ToggleNightLight,
    ToggleIdleInhibit,
    ToggleScreenRecord,
    OcrCapture,
    PixelColorPick,
    ToggleLanguage,
    OpenStudioHome,
    OpenWelcomeGuide,
    CycleWallpaper,
    CycleArchetype,
    ToggleAudioMute,
    ToggleRailStyle,
    ToggleOverview,
    CastSetFocusedWindow,
    CastSetFocusedMonitor,
    CastClearTarget,
    CastStopAll,
}

/// Static descriptor for an Instant OS Action item in Omni-Ray.
#[derive(Debug, Clone, Copy)]
pub(crate) struct OsActionEntry {
    pub id: &'static str,
    pub kind: OsActionKind,
    pub icon_name: &'static str,
    pub shortcut_hint: Option<&'static str>,
    pub title_zh: &'static str,
    pub title_en: &'static str,
    pub subtitle_zh: &'static str,
    pub subtitle_en: &'static str,
    pub keywords: &'static str,
}

impl OsActionEntry {
    /// Return the pure single-language title for `locale`.
    pub const fn title(&self, locale: UiLocale) -> &'static str {
        match locale {
            UiLocale::ZhCn => self.title_zh,
            UiLocale::EnUs => self.title_en,
        }
    }

    /// Return the pure single-language subtitle description for `locale`.
    pub const fn subtitle(&self, locale: UiLocale) -> &'static str {
        match locale {
            UiLocale::ZhCn => self.subtitle_zh,
            UiLocale::EnUs => self.subtitle_en,
        }
    }

    /// Return the pure single-language category badge label for `locale`.
    pub const fn badge(&self, locale: UiLocale) -> &'static str {
        match locale {
            UiLocale::ZhCn => "快捷动作",
            UiLocale::EnUs => "Action",
        }
    }
}
