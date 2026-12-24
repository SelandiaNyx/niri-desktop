//! Unified OS Command & All-in-One Studio Settings Catalog for Omni-Ray (`Super+Space`).
//!
//! ## What This Module Owns
//! - Static definitions of **21 Instant OS Actions** ([`OS_ACTIONS`]) executable directly over the
//!   existing `niridesk-shell` [`UiEvent`] bus, including 5 direct Desktop Mode actions (`Focus`,
//!   `Gaming`, `Presentation`, `Eco`, `Restore Previous Mode`) with live runtime state badges (`DND`,
//!   `Night Light`, `Dark/Light`, `Perf Mode`, `Audio Mute`, `Rail Style`, active Desktop Mode).
//! - Static definitions of **96 Deep Studio Settings Entries** ([`STUDIO_SETTINGS`]) covering `Home`
//!   plus all 10 Studio control domains, Wave 1–6 subtab cards, and All-in-One beginner onboarding,
//!   terminal, Fcitx5 IME, and deprecated package migration cards (`card_id` anchors verified 1:1
//!   against `niridesk-studio::search_jump`).
//! - Strict single-language copy accessors (`zh_CN` pure Chinese vs `en_US` pure English) and
//!   [`audit_command_catalog_copy`] invoked by `niridesk-shell --self-test` and unit tests.
//!
//! ## What This Module Does NOT Own
//! - Fuzzy query scoring & result merging (`query_engine.rs`).
//! - GTK4 row or preview pane widget rendering (`list_rendering.rs`).
//! - Layer-Shell surface lifecycle or keyboard controllers (`mod.rs`).
//!
//! ## Single-Language Purity Invariant
//! - Every `title_zh`, `subtitle_zh`, and `badge_zh` MUST pass
//!   `niridesk_design::validate_single_language_copy(UiLocale::ZhCn, ...)`.
//! - Every `title_en`, `subtitle_en`, and `badge_en` MUST pass
//!   `niridesk_design::validate_single_language_copy(UiLocale::EnUs, ...)`.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{PerfMode, RailStyle, ShellSurface, StudioTab, SurfaceAction, UiLocale, is_valid_studio_card_id};
use niridesk_sys::desktop_modes::{DesktopModeProfile, load_desktop_mode_snapshot};

use crate::state::{PowerActionKind, ShellModel, UiEvent};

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
    pub const fn title(&self, locale: UiLocale) -> &'static str {
        match locale {
            UiLocale::ZhCn => self.title_zh,
            UiLocale::EnUs => self.title_en,
        }
    }

    pub const fn subtitle(&self, locale: UiLocale) -> &'static str {
        match locale {
            UiLocale::ZhCn => self.subtitle_zh,
            UiLocale::EnUs => self.subtitle_en,
        }
    }

    pub const fn badge(&self, locale: UiLocale) -> &'static str {
        match locale {
            UiLocale::ZhCn => "快捷动作",
            UiLocale::EnUs => "Action",
        }
    }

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
            OsActionKind::CastSetFocusedWindow => UiEvent::CastSetWindow(None),
            OsActionKind::CastSetFocusedMonitor => UiEvent::CastSetMonitor(None),
            OsActionKind::CastClearTarget => UiEvent::CastClearTarget,
            OsActionKind::CastStopAll => UiEvent::CastStopAll,
        }
    }

    /// Return a concise, pure single-language live state badge derived from `&ShellModel`.
    pub fn live_state_badge(&self, model: &ShellModel, locale: UiLocale) -> Option<&'static str> {
        match (self.kind, locale) {
            (OsActionKind::ToggleDarkLight, UiLocale::ZhCn) => {
                Some(if model.theme.mode.is_dark() { "当前深色" } else { "当前浅色" })
            }
            (OsActionKind::ToggleDarkLight, UiLocale::EnUs) => {
                Some(if model.theme.mode.is_dark() { "Dark" } else { "Light" })
            }
            (OsActionKind::CyclePerfMode, UiLocale::ZhCn) => Some(match model.snapshot.perf_mode {
                PerfMode::Eco => "节能",
                PerfMode::Balanced => "均衡",
                PerfMode::Performance => "性能",
                PerfMode::Gaming => "游戏",
            }),
            (OsActionKind::CyclePerfMode, UiLocale::EnUs) => Some(match model.snapshot.perf_mode {
                PerfMode::Eco => "Eco",
                PerfMode::Balanced => "Balanced",
                PerfMode::Performance => "Perf",
                PerfMode::Gaming => "Gaming",
            }),
            (OsActionKind::ToggleDnd, UiLocale::ZhCn) => {
                Some(if model.snapshot.dnd_enabled { "已开启" } else { "已关闭" })
            }
            (OsActionKind::ToggleDnd, UiLocale::EnUs) => {
                Some(if model.snapshot.dnd_enabled { "ON" } else { "OFF" })
            }
            (OsActionKind::ToggleNightLight, UiLocale::ZhCn) => {
                Some(if model.night_light_enabled { "已开启" } else { "已关闭" })
            }
            (OsActionKind::ToggleNightLight, UiLocale::EnUs) => {
                Some(if model.night_light_enabled { "ON" } else { "OFF" })
            }
            (OsActionKind::ToggleIdleInhibit, UiLocale::ZhCn) => {
                Some(if model.snapshot.idle_inhibited { "已唤醒" } else { "自动息屏" })
            }
            (OsActionKind::ToggleIdleInhibit, UiLocale::EnUs) => {
                Some(if model.snapshot.idle_inhibited { "Awake" } else { "Auto" })
            }
            (OsActionKind::ToggleScreenRecord, UiLocale::ZhCn) => {
                Some(if model.snapshot.recording_active { "录制中" } else { "待机" })
            }
            (OsActionKind::ToggleScreenRecord, UiLocale::EnUs) => {
                Some(if model.snapshot.recording_active { "REC" } else { "Idle" })
            }
            (OsActionKind::ToggleLanguage, UiLocale::ZhCn) => Some("简体中文"),
            (OsActionKind::ToggleLanguage, UiLocale::EnUs) => Some("English"),
            (OsActionKind::ToggleAudioMute, UiLocale::ZhCn) => {
                Some(if model.snapshot.audio_muted { "已静音" } else { "正常发声" })
            }
            (OsActionKind::ToggleAudioMute, UiLocale::EnUs) => {
                Some(if model.snapshot.audio_muted { "Muted" } else { "Live" })
            }
            (OsActionKind::ToggleRailStyle, UiLocale::ZhCn) => Some(match model.snapshot.rail_style {
                RailStyle::FloatingIslands => "浮岛",
                RailStyle::UnifiedSpine => "脊柱",
            }),
            (OsActionKind::ToggleRailStyle, UiLocale::EnUs) => Some(match model.snapshot.rail_style {
                RailStyle::FloatingIslands => "Islands",
                RailStyle::UnifiedSpine => "Spine",
            }),
            (OsActionKind::ToggleOverview, UiLocale::ZhCn) => {
                Some(if model.niri.overview_open { "已打开" } else { "未打开" })
            }
            (OsActionKind::ToggleOverview, UiLocale::EnUs) => {
                Some(if model.niri.overview_open { "Open" } else { "Closed" })
            }
            (OsActionKind::CastStopAll, UiLocale::ZhCn) => {
                Some(if model.niri.casts.is_empty() { "无投屏" } else { "投屏中" })
            }
            (OsActionKind::CastStopAll, UiLocale::EnUs) => {
                Some(if model.niri.casts.is_empty() { "Idle" } else { "Active" })
            }
            (
                OsActionKind::FocusMode
                | OsActionKind::GamingMode
                | OsActionKind::PresentationMode
                | OsActionKind::EcoMode
                | OsActionKind::UndoDesktopMode,
                _,
            ) => {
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
        return (active == Some(profile)).then_some(match locale {
            UiLocale::ZhCn => "当前启用",
            UiLocale::EnUs => "Active",
        });
    }
    if kind == OsActionKind::UndoDesktopMode {
        let active = active?;
        return Some(match (active, locale) {
            (DesktopModeProfile::Focus, UiLocale::ZhCn) => "撤销专注",
            (DesktopModeProfile::Gaming, UiLocale::ZhCn) => "撤销游戏",
            (DesktopModeProfile::Presentation, UiLocale::ZhCn) => "撤销演示",
            (DesktopModeProfile::Eco, UiLocale::ZhCn) => "撤销省电",
            (DesktopModeProfile::Focus, UiLocale::EnUs) => "Undo Focus",
            (DesktopModeProfile::Gaming, UiLocale::EnUs) => "Undo Gaming",
            (DesktopModeProfile::Presentation, UiLocale::EnUs) => "Undo Present",
            (DesktopModeProfile::Eco, UiLocale::EnUs) => "Undo Eco",
        });
    }
    None
}

/// Static descriptor for a deep-jump All-in-One Studio setting card entry in Omni-Ray.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StudioSettingEntry {
    pub tab: StudioTab,
    pub card_id: &'static str,
    pub icon_name: &'static str,
    pub title_zh: &'static str,
    pub title_en: &'static str,
    pub subtitle_zh: &'static str,
    pub subtitle_en: &'static str,
    pub keywords: &'static str,
}

impl StudioSettingEntry {
    pub const fn title(&self, locale: UiLocale) -> &'static str {
        match locale {
            UiLocale::ZhCn => self.title_zh,
            UiLocale::EnUs => self.title_en,
        }
    }

    pub const fn subtitle(&self, locale: UiLocale) -> &'static str {
        match locale {
            UiLocale::ZhCn => self.subtitle_zh,
            UiLocale::EnUs => self.subtitle_en,
        }
    }

    pub const fn badge(&self, locale: UiLocale) -> &'static str {
        self.tab.label(locale)
    }
}

/// 21 Instant OS Actions executable directly from Omni-Ray (`>` or normal search).
pub(crate) const OS_ACTIONS: &[OsActionEntry] = &[
    OsActionEntry {
        id: "action-lock-screen",
        kind: OsActionKind::LockScreen,
        icon_name: "system-lock-screen-symbolic",
        shortcut_hint: Some("Mod+L"),
        title_zh: "锁定屏幕",
        title_en: "Lock Screen",
        subtitle_zh: "立即激活原生锁屏并保护当前桌面会话",
        subtitle_en: "Immediately lock the Wayland session with niridesk-lock",
        keywords: "lock screen lockscreen sleep session 锁屏 锁定屏幕 锁",
    },
    OsActionEntry {
        id: "action-reload-theme",
        kind: OsActionKind::ReloadTheme,
        icon_name: "view-refresh-symbolic",
        shortcut_hint: None,
        title_zh: "热重载桌面主题",
        title_en: "Reload Theme",
        subtitle_zh: "重新加载当前主题配色预设、外观与通知规则",
        subtitle_en: "Hot-reload active theme tokens, styling, and notification rules",
        keywords: "reload theme refresh css preset appearance 热重载 主题 重载 刷新",
    },
    OsActionEntry {
        id: "action-toggle-dark-light",
        kind: OsActionKind::ToggleDarkLight,
        icon_name: "weather-clear-night-symbolic",
        shortcut_hint: None,
        title_zh: "切换深浅色模式",
        title_en: "Toggle Dark / Light Mode",
        subtitle_zh: "在深色与浅色外观极性之间即时切换全桌面主题",
        subtitle_en: "Switch desktop theme polarity live between Dark and Light",
        keywords: "dark light mode theme polarity toggle 深色 浅色 夜间 白天 切换外观",
    },
    OsActionEntry {
        id: "action-cycle-perf",
        kind: OsActionKind::CyclePerfMode,
        icon_name: "speedometer-symbolic",
        shortcut_hint: Some("Mod+Ctrl+P"),
        title_zh: "循环切换性能模式",
        title_en: "Cycle Perf Mode",
        subtitle_zh: "依次切换节能、均衡、性能与游戏四档硬件调度策略",
        subtitle_en: "Cycle through Eco, Balanced, Performance, and Gaming profiles",
        keywords: "perf performance cycle eco balanced gaming mode 性能模式 切换性能 节能 游戏",
    },
    OsActionEntry {
        id: "action-mode-focus",
        kind: OsActionKind::FocusMode,
        icon_name: "weather-clear-night-symbolic",
        shortcut_hint: None,
        title_zh: "专注模式",
        title_en: "Focus Mode",
        subtitle_zh: "开启勿扰与暖光护眼，收起侧栏遥测并保持均衡性能",
        subtitle_en: "Enable DND and warm Night Light, hide rail telemetry, and use Balanced power",
        keywords: "focus mode work study scene dnd 专注 专注模式 工作 学习 场景模式 勿扰",
    },
    OsActionEntry {
        id: "action-mode-gaming",
        kind: OsActionKind::GamingMode,
        icon_name: "input-gaming-symbolic",
        shortcut_hint: None,
        title_zh: "游戏模式",
        title_en: "Gaming Mode",
        subtitle_zh: "切换游戏性能档位，开启勿扰与防休眠并自动隐藏侧栏",
        subtitle_en: "Switch to Gaming power, enable DND and idle inhibit, and hide the rail",
        keywords: "gaming mode game scene perf dnd 游戏 游戏模式 电竞 场景模式",
    },
    OsActionEntry {
        id: "action-mode-presentation",
        kind: OsActionKind::PresentationMode,
        icon_name: "video-display-symbolic",
        shortcut_hint: None,
        title_zh: "演示模式",
        title_en: "Presentation Mode",
        subtitle_zh: "开启勿扰与保持唤醒，关闭暖光并隐藏遥测便于投屏分享",
        subtitle_en: "Enable DND and idle inhibit, turn off Night Light, and hide telemetry for sharing",
        keywords: "presentation mode present meeting screen share scene 演示 演示模式 投屏 会议 场景模式",
    },
    OsActionEntry {
        id: "action-mode-eco",
        kind: OsActionKind::EcoMode,
        icon_name: "power-profile-power-saver-symbolic",
        shortcut_hint: None,
        title_zh: "节能模式",
        title_en: "Eco Mode",
        subtitle_zh: "切换节能性能档位，开启暖光护眼并允许自动休眠延长续航",
        subtitle_en: "Switch to Eco power, enable warm Night Light, and allow auto-sleep for battery",
        keywords: "eco mode saver battery power scene 节能 节能模式 省电 省电模式 续航 场景模式",
    },
    OsActionEntry {
        id: "action-mode-undo",
        kind: OsActionKind::UndoDesktopMode,
        icon_name: "edit-undo-symbolic",
        shortcut_hint: None,
        title_zh: "恢复先前场景模式",
        title_en: "Restore Previous Mode",
        subtitle_zh: "回退当前桌面场景，恢复切换前的勿扰、夜览与性能状态",
        subtitle_en: "Undo active scene mode and restore previous DND, Night Light, and power state",
        keywords: "undo restore previous mode reset scene 恢复 恢复先前 撤销 撤销模式 场景模式 还原",
    },
    OsActionEntry {
        id: "action-toggle-dnd",
        kind: OsActionKind::ToggleDnd,
        icon_name: "notifications-disabled-symbolic",
        shortcut_hint: None,
        title_zh: "切换勿扰模式",
        title_en: "Toggle Do Not Disturb",
        subtitle_zh: "静音或恢复桌面弹窗通知横幅，同时保留抽屉归档",
        subtitle_en: "Mute or restore desktop notification popups while keeping history",
        keywords: "dnd do not disturb mute notifications focus 勿扰 勿扰模式 静音通知",
    },
    OsActionEntry {
        id: "action-toggle-night-light",
        kind: OsActionKind::ToggleNightLight,
        icon_name: "night-light-symbolic",
        shortcut_hint: None,
        title_zh: "切换护眼夜览",
        title_en: "Toggle Night Light",
        subtitle_zh: "开启或关闭 Wayland 暖色护眼夜览色温调节",
        subtitle_en: "Toggle warm Wayland color-temperature eye comfort night light",
        keywords: "night light nightlight kelvin warm eye care 护眼 夜灯 夜览 色温",
    },
    OsActionEntry {
        id: "action-toggle-idle-inhibit",
        kind: OsActionKind::ToggleIdleInhibit,
        icon_name: "preferences-desktop-screensaver-symbolic",
        shortcut_hint: Some("Mod+Ctrl+I"),
        title_zh: "切换保持唤醒",
        title_en: "Toggle Idle Inhibit",
        subtitle_zh: "阻止或恢复 Wayland 空闲自动息屏与系统休眠",
        subtitle_en: "Prevent or allow Wayland idle screen-off and auto-suspend",
        keywords: "idle inhibit awake caffeine screensaver sleep 保持唤醒 防息屏 常亮",
    },
    OsActionEntry {
        id: "action-toggle-screen-record",
        kind: OsActionKind::ToggleScreenRecord,
        icon_name: "media-record-symbolic",
        shortcut_hint: Some("Mod+Shift+R"),
        title_zh: "启停硬件录屏",
        title_en: "Toggle Screen Record",
        subtitle_zh: "开始或停止 GPU VA-API 硬件加速屏幕录制",
        subtitle_en: "Start or stop GPU VA-API hardware-accelerated screen recording",
        keywords: "screen record recording video vaapi mp4 录屏 屏幕录制 开始录屏 停止录屏",
    },
    OsActionEntry {
        id: "action-ocr-capture",
        kind: OsActionKind::OcrCapture,
        icon_name: "edit-find-symbolic",
        shortcut_hint: Some("Mod+Shift+O"),
        title_zh: "离线屏幕识字 OCR",
        title_en: "Offline OCR Capture",
        subtitle_zh: "框选屏幕区域进行离线文字识别并写入剪贴板",
        subtitle_en: "Select a screen region for offline OCR and copy text to clipboard",
        keywords: "ocr capture screen text recognize copy 识字 屏幕识字 文字识别",
    },
    OsActionEntry {
        id: "action-pixel-color-pick",
        kind: OsActionKind::PixelColorPick,
        icon_name: "color-select-symbolic",
        shortcut_hint: Some("Mod+Shift+C"),
        title_zh: "屏幕像素吸管取色",
        title_en: "Pixel Color Pick",
        subtitle_zh: "通过 Niri 原生拾取屏幕像素颜色并复制色值与色板",
        subtitle_en: "Sample any screen pixel via Niri, save swatch, and copy hex",
        keywords: "color pick picker eyedropper hex rgb pixel 取色 吸管 屏幕取色 颜色",
    },
    OsActionEntry {
        id: "action-toggle-language",
        kind: OsActionKind::ToggleLanguage,
        icon_name: "preferences-desktop-locale-symbolic",
        shortcut_hint: None,
        title_zh: "切换界面语言（简体中文与英文）",
        title_en: "Toggle Language (zh_CN / en_US)",
        subtitle_zh: "在纯简体中文与纯英文之间即时切换全桌面单语界面",
        subtitle_en: "Switch all desktop surfaces live between Chinese and English",
        keywords: "language locale zh_cn en_us chinese english i18n 语言 切换语言 中文 英文",
    },
    OsActionEntry {
        id: "action-open-studio-home",
        kind: OsActionKind::OpenStudioHome,
        icon_name: "go-home-symbolic",
        shortcut_hint: Some("Mod+I"),
        title_zh: "打开系统总览控制中心",
        title_en: "Open All-in-One Studio Home",
        subtitle_zh: "启动或聚焦 NiriDesk Studio 全系统统一控制中心首页",
        subtitle_en: "Launch or focus NiriDesk Studio Overview control center",
        keywords: "studio settings control center home overview 设置中心 控制中心 总览",
    },
    OsActionEntry {
        id: "action-cycle-wallpaper",
        kind: OsActionKind::CycleWallpaper,
        icon_name: "folder-pictures-symbolic",
        shortcut_hint: Some("Mod+Ctrl+T"),
        title_zh: "切换下一张壁纸",
        title_en: "Cycle Next Wallpaper",
        subtitle_zh: "按播放列表或壁纸库顺序柔和淡入切换下一张桌面壁纸",
        subtitle_en: "Crossfade to the next wallpaper in your playlist or library",
        keywords: "wallpaper cycle next backdrop 切换壁纸 下一张壁纸 壁纸",
    },
    OsActionEntry {
        id: "action-cycle-archetype",
        kind: OsActionKind::CycleArchetype,
        icon_name: "applications-graphics-symbolic",
        shortcut_hint: None,
        title_zh: "轮换空间几何结构原型",
        title_en: "Cycle Structural Archetype",
        subtitle_zh: "在建筑锐角、温润触感与工程切角三种桌面骨架间切换",
        subtitle_en: "Cycle Architectural Crisp, Soft Tactile, and Technical Chamfer archetypes",
        keywords: "archetype geometry corner radius crisp tactile chamfer 结构原型 圆角",
    },
    OsActionEntry {
        id: "action-toggle-audio-mute",
        kind: OsActionKind::ToggleAudioMute,
        icon_name: "audio-volume-muted-symbolic",
        shortcut_hint: None,
        title_zh: "切换系统主输出静音",
        title_en: "Toggle Audio Mute",
        subtitle_zh: "即时静音或恢复当前默认音频输出设备音量",
        subtitle_en: "Mute or unmute the active default audio output sink",
        keywords: "mute unmute audio volume sound speaker 静音 取消静音 声音 音量",
    },
    OsActionEntry {
        id: "action-toggle-rail-style",
        kind: OsActionKind::ToggleRailStyle,
        icon_name: "view-list-symbolic",
        shortcut_hint: None,
        title_zh: "切换侧边栏浮岛与统一脊柱",
        title_en: "Toggle Rail Style (Islands / Spine)",
        subtitle_zh: "在悬浮岛屿与统一侧边脊柱两种导轨排版风格间即时切换",
        subtitle_en: "Switch Rail layout live between Floating Islands and Unified Spine",
        keywords: "rail bar style islands spine floating unified 侧边栏 导轨 浮岛 脊柱",
    },
    OsActionEntry {
        id: "action-toggle-overview",
        kind: OsActionKind::ToggleOverview,
        icon_name: "view-grid-symbolic",
        shortcut_hint: None,
        title_zh: "切换工作区总览视图",
        title_en: "Toggle Workspace Overview",
        subtitle_zh: "展开或收起原生工作区缩放总览界面",
        subtitle_en: "Open or close Niri native workspace overview mode",
        keywords: "overview workspaces zoom expose 总览 工作区总览 缩放",
    },
    OsActionEntry {
        id: "action-cast-window",
        kind: OsActionKind::CastSetFocusedWindow,
        icon_name: "video-display-symbolic",
        shortcut_hint: None,
        title_zh: "动态投屏切至当前窗口",
        title_en: "Switch Dynamic Cast to Window",
        subtitle_zh: "将活跃的动态投屏目标切换至最近聚焦的业务窗口",
        subtitle_en: "Retarget active dynamic screencast to the last focused window",
        keywords: "cast screencast dynamic window share 投屏 屏幕共享 窗口",
    },
    OsActionEntry {
        id: "action-cast-monitor",
        kind: OsActionKind::CastSetFocusedMonitor,
        icon_name: "video-display-symbolic",
        shortcut_hint: None,
        title_zh: "动态投屏切至当前显示器",
        title_en: "Switch Dynamic Cast to Monitor",
        subtitle_zh: "将活跃的动态投屏目标切换至当前焦点显示器输出",
        subtitle_en: "Retarget active dynamic screencast to the focused monitor",
        keywords: "cast screencast dynamic monitor output share 投屏 显示器 屏幕共享",
    },
    OsActionEntry {
        id: "action-cast-clear",
        kind: OsActionKind::CastClearTarget,
        icon_name: "action-unavailable-symbolic",
        shortcut_hint: None,
        title_zh: "清空动态投屏画面",
        title_en: "Clear Dynamic Cast Target",
        subtitle_zh: "暂时将活跃的动态投屏画面置空以保护隐私",
        subtitle_en: "Temporarily clear active dynamic screencast output for privacy",
        keywords: "cast clear blank privacy hide 投屏 清空 隐私 黑屏",
    },
    OsActionEntry {
        id: "action-cast-stop-all",
        kind: OsActionKind::CastStopAll,
        icon_name: "media-playback-stop-symbolic",
        shortcut_hint: None,
        title_zh: "停止全部投屏会话",
        title_en: "Stop All Screencast Sessions",
        subtitle_zh: "一键终止所有支持停止控制的投屏会话",
        subtitle_en: "Stop every active stoppable PipeWire screencast session",
        keywords: "cast stop end screencast share 投屏 停止 结束共享",
    },
];

/// 96 Deep Studio Settings Entries covering Home + all 10 domains & All-in-One Studio cards.
/// Every `card_id` matches a real registered anchor in `niridesk-studio::search_jump`.
pub(crate) const STUDIO_SETTINGS: &[StudioSettingEntry] = &[
    // Home Overview (6 cards)
    StudioSettingEntry {
        tab: StudioTab::Home,
        card_id: "home-onboarding",
        icon_name: "emblem-default-symbolic",
        title_zh: "新手就绪引导清单",
        title_en: "Beginner Readiness Checklist",
        subtitle_zh: "检查 AUR 助手、镜像源、Fcitx5 输入法、默认终端与过期软件包状态",
        subtitle_en: "Check AUR helper, mirrorlist, Fcitx5 IME, default terminal, and deprecated packages",
        keywords: "home-onboarding onboarding readiness checklist beginner aur mirror fcitx5 terminal deprecated 新手引导 就绪检查",
    },
    StudioSettingEntry {
        tab: StudioTab::Home,
        card_id: "home-overview",
        icon_name: "go-home-symbolic",
        title_zh: "系统总览与整机状态",
        title_en: "System Overview & Machine Status",
        subtitle_zh: "查看内核、处理器、显卡、内存、磁盘占用与桌面会话状态",
        subtitle_en: "Inspect kernel, CPU, GPU, memory, disk usage, and session health",
        keywords: "home overview dashboard status machine cpu gpu ram 系统总览 总览 首页 整机状态",
    },
    StudioSettingEntry {
        tab: StudioTab::Home,
        card_id: "home-autofix",
        icon_name: "emblem-ok-symbolic",
        title_zh: "一键修复与整机体检",
        title_en: "One-Click Fix & Health Check",
        subtitle_zh: "自动发现透明大页、防爆音缓冲与防火墙问题并直接修复",
        subtitle_en: "Detect THP, audio crackle, and firewall issues and fix in one click",
        keywords: "autofix fix repair health thp firewall 一键修复 修复 体检",
    },
    StudioSettingEntry {
        tab: StudioTab::Home,
        card_id: "home-quick",
        icon_name: "preferences-system-symbolic",
        title_zh: "总览页快捷控制开关",
        title_en: "Overview Quick Controls",
        subtitle_zh: "深色外观、护眼夜灯、游戏模式、无线网络、蓝牙与勿扰开关",
        subtitle_en: "Quick toggles for dark mode, night light, gaming, Wi-Fi, and DND",
        keywords: "home quick controls toggles switches 快捷开关 总览开关",
    },
    StudioSettingEntry {
        tab: StudioTab::Home,
        card_id: "home-modes",
        icon_name: "starred-symbolic",
        title_zh: "一键场景模式",
        title_en: "Quick Scene Modes",
        subtitle_zh: "一键切换专注、游戏、演示与省电桌面场景并支持恢复先前状态",
        subtitle_en: "Switch Focus, Gaming, Presentation, and Eco desktop scenes with instant undo",
        keywords: "home-modes desktop modes scene profile focus gaming presentation eco undo 场景模式 一键场景 专注 游戏 演示 省电 恢复",
    },
    StudioSettingEntry {
        tab: StudioTab::Home,
        card_id: "home-launchpad",
        icon_name: "view-grid-symbolic",
        title_zh: "快速直达工作台导航",
        title_en: "Studio Domain Launchpad",
        subtitle_zh: "按使用场景直达软件、显示、性能与系统配置工作台",
        subtitle_en: "Jump directly to apps, displays, performance, or config domains",
        keywords: "launchpad navigation domains 快速直达 工作台 导航",
    },
    // Domain 1: Appearance (12 cards)
    StudioSettingEntry {
        tab: StudioTab::Appearance,
        card_id: "appearance-preview",
        icon_name: "video-display-symbolic",
        title_zh: "实时桌面与锁屏双联预览",
        title_en: "Live Desktop & Lock Screen Preview",
        subtitle_zh: "实时预览当前配色、圆角原型与透明度在桌面及锁屏界面的空间表现",
        subtitle_en: "Preview active palette, corner profile, and opacity on desktop and lock surfaces",
        keywords: "appearance-preview preview desktop lock screen miniature stage 预览 双联 锁屏预览",
    },
    StudioSettingEntry {
        tab: StudioTab::Appearance,
        card_id: "appearance-archetypes",
        icon_name: "applications-graphics-symbolic",
        title_zh: "空间结构原型切换",
        title_en: "Structural Geometry Archetypes",
        subtitle_zh: "切换建筑锐角、温润触感与工程切角三种桌面几何骨架",
        subtitle_en: "Switch Architectural Crisp, Soft Tactile, and Technical Chamfer",
        keywords: "archetype geometry corner radius crisp tactile chamfer 结构 原型 圆角",
    },
    StudioSettingEntry {
        tab: StudioTab::Appearance,
        card_id: "appearance-dynamic-remix",
        icon_name: "applications-graphics-symbolic",
        title_zh: "壁纸动态取色与光学霜环",
        title_en: "Dynamic Wallpaper Remix & Frost Ring",
        subtitle_zh: "从壁纸自动提取种子色、切换八种情绪变体并启用光学中性霜环",
        subtitle_en: "Extract wallpaper seeds, switch 8 OKLCH mood variants, and toggle Optical Neutral Frost Ring",
        keywords: "dynamic wallpaper color seed variant mood oklch apca frost ring focus 动态 取色 壁纸 种子 变体 霜环 光学",
    },
    StudioSettingEntry {
        tab: StudioTab::Appearance,
        card_id: "appearance-presets",
        icon_name: "applications-graphics-symbolic",
        title_zh: "十九款主题预设与实时排版预览",
        title_en: "19 Theme Presets, Eye Comfort & Live Typography",
        subtitle_zh: "配置配色预设、深浅极性、护眼色温、表面不透明度与字号缩放",
        subtitle_en: "Configure theme presets, polarity, eye comfort, opacity, and font scale",
        keywords: "theme palette preset dark light eye care opacity font scale 主题 配色 预设 护眼 透明度",
    },
    StudioSettingEntry {
        tab: StudioTab::Appearance,
        card_id: "appearance-theme-packs",
        icon_name: "package-x-generic-symbolic",
        title_zh: "便携主题包与昼夜自动极性",
        title_en: "Portable Theme Packs & Day/Night Schedule",
        subtitle_zh: "导入导出便携主题包并按日出日落时间自动切换深浅色外观",
        subtitle_en: "Import or export portable theme packs and schedule automatic polarity switching",
        keywords: "appearance-theme-packs theme pack import export schedule sunrise sunset day night 主题包 昼夜 自动切换",
    },
    StudioSettingEntry {
        tab: StudioTab::Appearance,
        card_id: "appearance-shell-layout",
        icon_name: "applications-graphics-symbolic",
        title_zh: "侧栏停靠方向、悬浮岛样式、语言与动效",
        title_en: "Rail Dock Edge, Island Style, Language & Motion",
        subtitle_zh: "设置四向停靠、多段悬浮岛或连续侧栏、独立遥测岛、单语界面与毛玻璃模糊",
        subtitle_en: "Configure 4-way dock, FloatingIslands vs UnifiedSpine, telemetry island, language, and blur",
        keywords: "dock edge rail left right top bottom rail_style floating islands unified spine telemetry island blur motion language 侧栏 停靠 悬浮岛 多段悬浮岛 连续侧栏 经典连续侧栏 独立遥测岛 语言 模糊 动效",
    },
    StudioSettingEntry {
        tab: StudioTab::Appearance,
        card_id: "appearance-stage-policy",
        icon_name: "preferences-system-symbolic",
        title_zh: "渲染引擎与常驻内存策略",
        title_en: "Stage Engine & UI Residence Policy",
        subtitle_zh: "配置面板常驻均衡、按需节能、极速预热与 Vulkan 或 OpenGL 渲染后端优先级",
        subtitle_en: "Configure Balanced Resident, Eco On-Demand, Ultra-Low Latency, and Vulkan/OpenGL GTK4 renderer",
        keywords: "stage residence balanced eco ultra low latency memory vulkan opengl gl gtk renderer 渲染 引擎 常驻 内存 节能 极速 预热 后端",
    },
    StudioSettingEntry {
        tab: StudioTab::Appearance,
        card_id: "appearance-fonts-themes",
        icon_name: "font-x-generic-symbolic",
        title_zh: "系统字体、图标与指针主题",
        title_en: "System Fonts, Icons & Cursor Theme",
        subtitle_zh: "管理 Fontconfig 界面与等宽字体、XDG 图标包与鼠标指针主题大小",
        subtitle_en: "Configure Fontconfig UI/mono fonts, XDG icon themes, and cursor size",
        keywords: "appearance-fonts-themes fonts sans monospace nerd fontconfig icon cursor 字体 等宽 图标 指针 光标",
    },
    StudioSettingEntry {
        tab: StudioTab::Appearance,
        card_id: "appearance-timezone",
        icon_name: "preferences-system-time-symbolic",
        title_zh: "系统身份、主机名、时区与校时",
        title_en: "System Identity, Hostname, Timezone & NTP",
        subtitle_zh: "查看发行版与内核信息、修改主机名、开关网络校时与独立时钟时区",
        subtitle_en: "Inspect OS identity, set hostname, toggle NTP sync, and set clock timezone",
        keywords: "timezone clock ntp hostname timedatectl 时区 时钟 主机名 网络校时",
    },
    StudioSettingEntry {
        tab: StudioTab::Appearance,
        card_id: "appearance-user-account",
        icon_name: "avatar-default-symbolic",
        title_zh: "用户账户、登录终端与登录壁纸",
        title_en: "User Account, Login Shell & Greeter Wallpaper",
        subtitle_zh: "查看账户 UID 与用户组，切换 Fish/Bash/Zsh 终端并同步 greetd 壁纸",
        subtitle_en: "Inspect user UID/groups, switch login shell, and sync greetd wallpaper",
        keywords: "user account chsh fish bash zsh greetd greeter wallpaper 账户 登录终端 登录壁纸",
    },
    StudioSettingEntry {
        tab: StudioTab::Appearance,
        card_id: "appearance-ecosystem",
        icon_name: "emblem-synchronizing-symbolic",
        title_zh: "跨生态十一大应用主题同步",
        title_en: "11-App Cross-Ecosystem Theme Sync (31 Files)",
        subtitle_zh: "同步 Niri、GTK3/GTK4、Qt6/KDE、Alacritty、Fcitx5、btop、cava、mpv、Fish、Neovim 与 Yazi",
        subtitle_en: "Sync Niri, GTK, Qt6, Alacritty, Fcitx5, btop, cava, mpv, Fish, Neovim, and Yazi themes",
        keywords: "ecosystem sync niri gtk qt6 kde alacritty fcitx5 btop cava mpv fish nvim neovim yazi 跨生态 主题同步 31",
    },
    StudioSettingEntry {
        tab: StudioTab::Appearance,
        card_id: "appearance-terminal",
        icon_name: "utilities-terminal-symbolic",
        title_zh: "终端模拟器与命令行环境配置",
        title_en: "Terminal Emulator & Shell Studio",
        subtitle_zh: "切换默认终端并可视化调节字体、透明度、内边距、光标、回滚、主题同步与 Starship",
        subtitle_en: "Switch default terminal and tune font, opacity, padding, cursor, scrollback, theme sync, and Starship",
        keywords: "appearance-terminal terminal alacritty foot kitty ghostty wezterm konsole starship font opacity padding cursor 终端 终端配置 默认终端",
    },
    // Domain 2: Wallpapers (6 cards)
    StudioSettingEntry {
        tab: StudioTab::Wallpapers,
        card_id: "wallpapers-gallery",
        icon_name: "folder-pictures-symbolic",
        title_zh: "壁纸画廊与 Steam 创意工坊",
        title_en: "Wallpaper Gallery & Steam Workshop",
        subtitle_zh: "浏览静态图片、GPU 动态视频与创意工坊壁纸并加入播放列表",
        subtitle_en: "Browse static backdrops, GPU video, and Steam Workshop 431960 items",
        keywords: "wallpapers gallery steam workshop 431960 video scene 壁纸 画廊 创意工坊 动态壁纸",
    },
    StudioSettingEntry {
        tab: StudioTab::Wallpapers,
        card_id: "wallpapers-display-fit",
        icon_name: "folder-pictures-symbolic",
        title_zh: "多屏壁纸适配与裁切缩放",
        title_en: "Multi-Display Wallpaper Fit & Zoom",
        subtitle_zh: "配置智能适配、完整包含、铺满裁切及横竖屏对齐偏移",
        subtitle_en: "Configure Auto, Fit, Fill scaling plus alignment and zoom offsets",
        keywords: "wallpaper display fit cover contain crop zoom 壁纸适配 裁切 缩放",
    },
    StudioSettingEntry {
        tab: StudioTab::Wallpapers,
        card_id: "wallpapers-scene",
        icon_name: "folder-pictures-symbolic",
        title_zh: "动态场景引擎与 X-Ray 交互属性",
        title_en: "Dynamic Scene Engine & X-Ray Properties",
        subtitle_zh: "配置底层交互、视差粒子、帧率限制与创意工坊场景属性",
        subtitle_en: "Configure interactive bottom layer, parallax, FPS cap, and scene properties",
        keywords: "wallpaper scene xray parallax fps speed 动态场景 粒子 帧率",
    },
    StudioSettingEntry {
        tab: StudioTab::Wallpapers,
        card_id: "wallpapers-playlist",
        icon_name: "media-playlist-shuffle-symbolic",
        title_zh: "壁纸播放列表、轮播与音频控制",
        title_en: "Wallpaper Playlist, Rotation & Audio",
        subtitle_zh: "设置播完切换、定时轮播、随机顺序与壁纸背景音量静音",
        subtitle_en: "Configure switch-on-finish, rotation intervals, shuffle, and wallpaper audio",
        keywords: "wallpaper playlist shuffle timer rotation volume mute 壁纸轮播 播放列表 静音",
    },
    StudioSettingEntry {
        tab: StudioTab::Wallpapers,
        card_id: "wallpapers-output-assign",
        icon_name: "video-display-symbolic",
        title_zh: "多屏显示器独立壁纸分配",
        title_en: "Per-Output Display Wallpaper Assignment",
        subtitle_zh: "为每个已连接显示器单独指派独立壁纸与适配裁切模式",
        subtitle_en: "Assign distinct wallpapers and fit modes per connected display output",
        keywords: "wallpapers-output-assign per output multi monitor display 多屏壁纸 独立壁纸 显示器分配",
    },
    StudioSettingEntry {
        tab: StudioTab::Wallpapers,
        card_id: "wallpapers-smart-policies",
        icon_name: "folder-pictures-symbolic",
        title_zh: "智能遮挡暂停与游戏自动静音",
        title_en: "Smart Occlusion Pause & Gaming Mute",
        subtitle_zh: "全屏遮挡暂停动态壁纸、媒体播放自动静音及游戏节能策略",
        subtitle_en: "Configure fullscreen pause, media playback smart mute, and GameMode policies",
        keywords: "wallpaper smart pause occlusion mute gamemode 智能遮挡暂停 全屏暂停 智能静音",
    },
    // Domain 3: Display & Input (9 cards)
    StudioSettingEntry {
        tab: StudioTab::DisplayInput,
        card_id: "display-canvas",
        icon_name: "computer-symbolic",
        title_zh: "多显示器画布、分辨率与 VRR",
        title_en: "Display Canvas, Scale, Refresh & VRR",
        subtitle_zh: "调整多屏空间排布、分辨率、刷新率、分数缩放、VRR 与防黑屏回退",
        subtitle_en: "Arrange multi-monitor canvas, mode, refresh rate, scale, VRR, and safety revert",
        keywords: "display-canvas monitor resolution refresh rate scale vrr 显示器 分辨率 刷新率 缩放 可变刷新率",
    },
    StudioSettingEntry {
        tab: StudioTab::DisplayInput,
        card_id: "display-luminance",
        icon_name: "display-brightness-symbolic",
        title_zh: "硬件背光亮度与护眼夜灯",
        title_en: "Hardware Brightness & Night Light",
        subtitle_zh: "调节显示器 DDC/CI 硬件背光与 2500K–6500K 暖色夜灯",
        subtitle_en: "Adjust DDC/CI or backlight brightness and 2500K-6500K night light",
        keywords: "brightness backlight ddc night light kelvin 亮度 背光 夜灯 色温",
    },
    StudioSettingEntry {
        tab: StudioTab::DisplayInput,
        card_id: "display-tiling",
        icon_name: "view-column-symbolic",
        title_zh: "Niri 滚动平铺、间距与过渡动效",
        title_en: "Niri Scrolling Layout, Gaps & Motion",
        subtitle_zh: "调整默认列宽比例、窗口间距、焦点环与过渡动画速度",
        subtitle_en: "Configure column widths, window gaps, focus ring, and animation speed",
        keywords: "niri tiling layout column gaps focus ring 平铺 滚动 列宽 间距",
    },
    StudioSettingEntry {
        tab: StudioTab::DisplayInput,
        card_id: "input-devices",
        icon_name: "input-mouse-symbolic",
        title_zh: "键鼠、触控板与聚焦跟随光标",
        title_en: "Keyboard, XKB, Mouse, Touchpad & Warp Focus",
        subtitle_zh: "设置按键延迟速率、鼠标加速、聚焦跟随及触控板手势",
        subtitle_en: "Configure key repeat, pointer accel, warp-mouse-to-focus, and touchpad",
        keywords: "keyboard xkb mouse touchpad warp focus 键盘 鼠标 触控板 聚焦跟随",
    },
    StudioSettingEntry {
        tab: StudioTab::DisplayInput,
        card_id: "input-hardware-inspector",
        icon_name: "input-gaming-symbolic",
        title_zh: "已连接输入硬件设备检视",
        title_en: "Connected Input Hardware Inspector",
        subtitle_zh: "从内核总线实时识别物理键盘、鼠标、触控板、手柄与数位板",
        subtitle_en: "Inspect physical and virtual keyboards, mice, touchpads, gamepads, and tablets",
        keywords: "input-hardware-inspector evdev devices mouse keyboard gamepad tablet 输入硬件 手柄 数位板",
    },
    StudioSettingEntry {
        tab: StudioTab::DisplayInput,
        card_id: "input-fcitx5",
        icon_name: "input-keyboard-symbolic",
        title_zh: "Fcitx5 输入法一键配置与精细控制中心",
        title_en: "Fcitx5 Input Method Studio & One-Click Setup",
        subtitle_zh: "一键安装中文拼音或 Rime，精细调节输入方案、热键、候选框、云拼音与 Wayland 集成",
        subtitle_en: "One-click install Pinyin or Rime, plus IM ordering, hotkeys, candidate layout, Cloud Pinyin, and Wayland flags",
        keywords: "input-fcitx5 fcitx5 ime pinyin rime cloud candidate hotkey wayland electron restart 输入法 拼音 候选框 热键 诊断 重启",
    },
    StudioSettingEntry {
        tab: StudioTab::DisplayInput,
        card_id: "hardware-rgb-peripherals",
        icon_name: "input-mouse-symbolic",
        title_zh: "主板 ARGB 灯效与 Razer 外设",
        title_en: "Motherboard ARGB & Razer Peripherals",
        subtitle_zh: "控制主板 ARGB 主题同步灯效与 Razer 鼠标 DPI、回报率与休眠",
        subtitle_en: "Control motherboard ARGB theme sync and Razer mouse DPI, polling, and sleep",
        keywords: "rgb argb razer mouse dpi polling rate battery 灯效 主板 鼠标 回报率",
    },
    StudioSettingEntry {
        tab: StudioTab::DisplayInput,
        card_id: "default-apps",
        icon_name: "preferences-desktop-default-applications-symbolic",
        title_zh: "核心默认应用程序关联",
        title_en: "Core Default Applications (XDG MIME)",
        subtitle_zh: "设置默认网页浏览器、文件管理器、终端模拟器与文本编辑器",
        subtitle_en: "Assign default browser, file manager, terminal emulator, and editor",
        keywords: "default apps xdg-mime browser terminal files editor 默认应用 浏览器 终端",
    },
    StudioSettingEntry {
        tab: StudioTab::DisplayInput,
        card_id: "default-apps-media",
        icon_name: "folder-videos-symbolic",
        title_zh: "媒体、PDF 与压缩包默认应用",
        title_en: "Media, PDF & Archive Default Apps",
        subtitle_zh: "关联图片查看器、音视频播放器、PDF 阅读器及压缩归档工具",
        subtitle_en: "Assign default handlers for images, video, audio, PDF, and ZIP archives",
        keywords: "default-apps-media mime image video audio pdf zip 默认应用 图片 视频 压缩包",
    },
    // Domain 4: Audio & Capture (7 cards)
    StudioSettingEntry {
        tab: StudioTab::AudioCapture,
        card_id: "audio-master",
        icon_name: "audio-speakers-symbolic",
        title_zh: "PipeWire 音频路由与 150% 增益",
        title_en: "PipeWire Routing & 150% Over-Amp",
        subtitle_zh: "切换默认输出扬声器与麦克风，调节主音量及 150% 音量上限",
        subtitle_en: "Switch default sinks and mics, adjust master volume, and toggle 150% boost",
        keywords: "audio master speaker mic sink source volume overamp 音频 扬声器 麦克风 音量",
    },
    StudioSettingEntry {
        tab: StudioTab::AudioCapture,
        card_id: "audio-card-profiles",
        icon_name: "audio-headphones-symbolic",
        title_zh: "声卡工作模式与蓝牙编码器",
        title_en: "Audio Card Profiles & Bluetooth Codecs",
        subtitle_zh: "切换蓝牙 LDAC、aptX、AAC、SBC-XQ 编码器及专业多声道配置",
        subtitle_en: "Switch Bluetooth LDAC, aptX, AAC, SBC-XQ codecs and Pro/HDMI profiles",
        keywords: "audio-card-profiles ldac aptx aac sbc-xq a2dp bluetooth codec hdmi 声卡 蓝牙 编码器",
    },
    StudioSettingEntry {
        tab: StudioTab::AudioCapture,
        card_id: "audio-echo-cancel",
        icon_name: "audio-input-microphone-symbolic",
        title_zh: "PipeWire WebRTC 降噪与回声消除",
        title_en: "PipeWire WebRTC Echo Cancel & Denoise",
        subtitle_zh: "开关 PipeWire 原生 WebRTC 麦克风降噪回声消除并检测 EasyEffects",
        subtitle_en: "Toggle built-in PipeWire WebRTC echo-cancel and noise suppression",
        keywords: "audio-echo-cancel webrtc aec noise suppression mic easyeffects 降噪 回声消除",
    },
    StudioSettingEntry {
        tab: StudioTab::AudioCapture,
        card_id: "audio-input-quantum",
        icon_name: "audio-card-symbolic",
        title_zh: "PipeWire 采样缓冲帧与防爆音护盾",
        title_en: "PipeWire Quantum & Anti-Crackle Guard",
        subtitle_zh: "切换游戏低延迟缓冲帧并开启高采样率 USB 防爆音保护",
        subtitle_en: "Configure PipeWire quantum presets and USB anti-crackle headroom guard",
        keywords: "pipewire quantum latency xrun usb anti crackle 延迟 缓冲帧 防爆音",
    },
    StudioSettingEntry {
        tab: StudioTab::AudioCapture,
        card_id: "audio-mixer",
        icon_name: "multimedia-volume-control-symbolic",
        title_zh: "应用独立混音与音频流路由",
        title_en: "Per-App Audio Stream Mixer",
        subtitle_zh: "独立调节每个应用的播放音量、静音状态与目标输出声卡",
        subtitle_en: "Control per-application volume, mute state, and target audio sink",
        keywords: "audio mixer per app stream routing 混音 应用音量 音频流",
    },
    StudioSettingEntry {
        tab: StudioTab::AudioCapture,
        card_id: "capture-center",
        icon_name: "camera-photo-symbolic",
        title_zh: "区域截图、标注与 VA-API 硬件录屏",
        title_en: "Screenshots, Annotation & VA-API Recorder",
        subtitle_zh: "区域截图标注及原生硬件加速录屏配置",
        subtitle_en: "Manage region screenshots, annotation, and VA-API MP4 screen recording",
        keywords: "screenshot capture record vaapi av1 hevc h264 截图 标注 录屏",
    },
    StudioSettingEntry {
        tab: StudioTab::AudioCapture,
        card_id: "capture-ocr-swatches",
        icon_name: "color-select-symbolic",
        title_zh: "离线屏幕识字 OCR 与 24 色取色盘",
        title_en: "Offline Screen OCR & Color Swatches",
        subtitle_zh: "触发离线中英文 OCR 识字并复制最近 24 个屏幕取色历史",
        subtitle_en: "Run offline OCR capture and copy from 24 recent screen color swatches",
        keywords: "ocr color picker swatch hex rgb oklch 识字 取色 色板",
    },
    // Domain 5: Network & Remote (7 cards)
    StudioSettingEntry {
        tab: StudioTab::NetworkRemote,
        card_id: "net-wifi",
        icon_name: "network-wireless-symbolic",
        title_zh: "Wi-Fi、活跃网卡 IP 与 DNS 预设",
        title_en: "Wi-Fi, Active NICs & DNS Presets",
        subtitle_zh: "管理无线热点、查看网卡 IPv4 与网关并一键切换公共 DNS 预设",
        subtitle_en: "Manage Wi-Fi networks, inspect active interface IPs, and switch DNS",
        keywords: "wifi wlan network ip dns dhcp gateway 无线 网络 网卡 解析",
    },
    StudioSettingEntry {
        tab: StudioTab::NetworkRemote,
        card_id: "net-profiles",
        icon_name: "network-wired-symbolic",
        title_zh: "已保存的 NetworkManager 网络配置",
        title_en: "Saved NetworkManager Profiles",
        subtitle_zh: "连接、断开、切换自动连接或安全删除已保存的网络配置文件",
        subtitle_en: "Connect, toggle autoconnect, or delete saved NetworkManager profiles",
        keywords: "net-profiles nmcli saved connection autoconnect 网络配置 自动连接",
    },
    StudioSettingEntry {
        tab: StudioTab::NetworkRemote,
        card_id: "net-vpn",
        icon_name: "network-vpn-symbolic",
        title_zh: "VPN 与 WireGuard 加密隧道",
        title_en: "VPN & WireGuard Tunnels",
        subtitle_zh: "查看 WireGuard 接口与对端流量，一键启停 WireGuard 或 OpenVPN",
        subtitle_en: "Inspect WireGuard peers and toggle WireGuard or OpenVPN tunnels",
        keywords: "net-vpn vpn wireguard openvpn wg tunnel peer 隧道 虚拟专网",
    },
    StudioSettingEntry {
        tab: StudioTab::NetworkRemote,
        card_id: "net-proxy",
        icon_name: "network-server-symbolic",
        title_zh: "系统代理与免代理规则配置",
        title_en: "Isolated System Proxy Configuration",
        subtitle_zh: "配置隔离的 HTTP、HTTPS、SOCKS5 代理地址与直连免代理列表",
        subtitle_en: "Configure HTTP, HTTPS, SOCKS5, and NO_PROXY rules in environment.d",
        keywords: "net-proxy proxy http https socks5 no_proxy 代理 系统代理 免代理",
    },
    StudioSettingEntry {
        tab: StudioTab::NetworkRemote,
        card_id: "net-hosts",
        icon_name: "text-x-generic-symbolic",
        title_zh: "/etc/hosts 自定义本地域名映射",
        title_en: "/etc/hosts Custom Domain Entries",
        subtitle_zh: "可视化增删 /etc/hosts 隔离区块内的本地域名映射并自动备份",
        subtitle_en: "Visually manage isolated custom /etc/hosts entries with Polkit backups",
        keywords: "net-hosts /etc/hosts dns hosts domain localhost 域名映射 自定义映射",
    },
    StudioSettingEntry {
        tab: StudioTab::NetworkRemote,
        card_id: "net-bluetooth",
        icon_name: "bluetooth-active-symbolic",
        title_zh: "Bluetooth 蓝牙配对与外设电量",
        title_en: "Bluetooth Adapter, Pairing & Battery",
        subtitle_zh: "扫描、配对、连接或移除蓝牙设备并监控外设实时电量",
        subtitle_en: "Toggle Bluetooth, scan, pair/forget devices, and monitor battery levels",
        keywords: "bluetooth bluez pair forget connect headset 蓝牙 配对 外设",
    },
    StudioSettingEntry {
        tab: StudioTab::NetworkRemote,
        card_id: "net-remote",
        icon_name: "network-workgroup-symbolic",
        title_zh: "SSH、Tailscale 组网与桌面门户",
        title_en: "SSH, Tailscale Mesh & Desktop Portal",
        subtitle_zh: "一键启停 SSH 与 Tailscale 服务并重启 Wayland 屏幕共享门户",
        subtitle_en: "Control SSH and Tailscale services via Polkit and restart Wayland portal",
        keywords: "remote ssh sshd tailscale portal screencast 远程 组网 屏幕共享",
    },
    // Domain 6: Performance & Gaming (13 cards)
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-modes",
        icon_name: "speedometer-symbolic",
        title_zh: "四档性能模式与自动游戏识别",
        title_en: "4-Stage Perf Modes & Auto-Gaming",
        subtitle_zh: "切换节能、均衡、性能与游戏策略并联动 GameMode 与勿扰状态",
        subtitle_en: "Switch Eco, Balanced, Performance, and Gaming profiles with Auto-Gaming",
        keywords: "perf-modes eco balanced performance gaming gamemode 性能模式 自动游戏",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-scx-silicon",
        icon_name: "cpu-symbolic",
        title_zh: "sched_ext 内核调度器与 CPU 睿频",
        title_en: "sched_ext Scheduler & CPU Silicon Control",
        subtitle_zh: "切换 EEVDF 与 scx 调度器，调节 CPU 调速器、EPP 与睿频开关",
        subtitle_en: "Switch EEVDF and scx BPF schedulers, governor, EPP, and Turbo Boost",
        keywords: "perf-scx perf-scx-silicon sched_ext scx eevdf scx_lavd scx_bpfland cpu governor epp turbo 内核调度 调度器 睿频",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-hwmon-matrix",
        icon_name: "sensors-temperature-symbolic",
        title_zh: "全系统 hwmon 温度与风扇矩阵",
        title_en: "Full-System hwmon Sensors & Fan RPM",
        subtitle_zh: "分类监控处理器、显卡、NVMe 存储与主板温度及风扇转速",
        subtitle_en: "Monitor CPU, GPU, NVMe, and motherboard hwmon thermals and fan RPM",
        keywords: "perf-sensors perf-hwmon-matrix hwmon temp thermal fan rpm sensors 温度 风扇 传感器",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-device-tree",
        icon_name: "computer-symbolic",
        title_zh: "PCIe/IOMMU/USB 硬件设备树",
        title_en: "PCIe/IOMMU/USB Hardware Device Tree",
        subtitle_zh: "查看全机 PCIe 链路、内核驱动与 IOMMU 分组，检查 USB 速率并复制脱敏诊断报告",
        subtitle_en: "Inspect PCIe links, drivers, IOMMU groups, and USB speeds with sanitized diagnostics",
        keywords: "perf-device-tree pcie pci iommu vfio usb speed mbps driver lspci lsusb diagnostic report sanitize 设备树 拓扑 诊断报告 脱敏",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-wireless-battery",
        icon_name: "battery-good-symbolic",
        title_zh: "无线外设电量中心",
        title_en: "Wireless Device Batteries Hub",
        subtitle_zh: "汇总 UPower、HID、BlueZ 蓝牙与 Razer 无线鼠标耳机实时电量",
        subtitle_en: "Track wireless mouse, keyboard, headset, and gamepad batteries across backends",
        keywords: "perf-wireless-battery wireless battery upower hid bluez razer 无线电量 外设电量",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-usb-power",
        icon_name: "battery-symbolic",
        title_zh: "USB 防断连、充电上限与电源策略",
        title_en: "USB Anti-Autosuspend & Power/Lid Policy",
        subtitle_zh: "禁用外设 USB 自动休眠防断连，设置充电上限与合盖电源动作",
        subtitle_en: "Disable USB autosuspend, set battery charge threshold, and logind lid policy",
        keywords: "usb autosuspend battery threshold charge limit power lid logind USB防断连 充电上限 合盖",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-mangohud",
        icon_name: "applications-games-symbolic",
        title_zh: "MangoHud 游戏性能浮层四档预设",
        title_en: "MangoHud 4-Preset Gaming HUD Overlay",
        subtitle_zh: "切换极简帧率、横条基础、详细监控与完整四种 MangoHud 样式",
        subtitle_en: "Switch Minimal FPS, Horizontal Bar, Detailed, and Full MangoHud HUD presets",
        keywords: "mangohud hud fps overlay gaming frametime 帧率 浮层",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-cockpit",
        icon_name: "utilities-system-monitor-symbolic",
        title_zh: "处理器与显卡实时监控曲线",
        title_en: "Processor & GPU Live Telemetry",
        subtitle_zh: "实时查看 CPU 负载频率与显卡显存占用、整板功耗及温度",
        subtitle_en: "Watch live CPU utilization/clocks alongside GPU VRAM, watts, and thermals",
        keywords: "cpu gpu vram telemetry monitor curve 处理器 显卡 显存 功耗",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-net-disk-io",
        icon_name: "utilities-system-monitor-symbolic",
        title_zh: "实时网络与磁盘读写波形",
        title_en: "Live Network & Disk I/O Monitor",
        subtitle_zh: "实时采样活跃网卡收发速率、物理硬盘读写 MB/s 与 IOPS 波形",
        subtitle_en: "Stream real-time network RX/TX, physical disk read/write MB/s, and IOPS waveforms",
        keywords: "perf-net-disk-io network disk io throughput waveform mb/s kb/s iops nvme nic rx tx packets 网络吞吐 磁盘读写 波形 网卡 硬盘 流量 速率",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-gpu-routing",
        icon_name: "video-display-symbolic",
        title_zh: "应用级显卡路由与 CPU 核心绑定",
        title_en: "Per-App GPU Routing & CPU Core Affinity",
        subtitle_zh: "为软件分配独显或核显启动策略，并绑定 P 核、E 核或超线程",
        subtitle_en: "Assign dGPU/iGPU launch policy and pin apps to P-Cores, E-Cores, or SMT",
        keywords: "gpu routing dgpu igpu cpu affinity core pin p-core e-core 独显 核显 绑核",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-app-profiles",
        icon_name: "applications-games-symbolic",
        title_zh: "应用启动配方",
        title_en: "Per-App Launch Profiles",
        subtitle_zh: "为单个应用定制 GameMode、MangoHud、强制 Wayland 与自定义环境变量启动配方",
        subtitle_en: "Configure per-app GameMode, MangoHud, Force Wayland, and custom environment recipes",
        keywords: "perf-app-profiles app launch profiles gamemode gamemoderun mangohud force wayland proton sdl electron custom env app_launch_profiles.json 启动配方 游戏模式 环境变量",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-processes",
        icon_name: "utilities-system-monitor-symbolic",
        title_zh: "实时进程与 GPU 任务管理器",
        title_en: "Live Process & GPU Task Manager",
        subtitle_zh: "实时调节进程优先级、即时 CPU 绑核、暂停恢复与安全结束进程",
        subtitle_en: "Live task manager with nice priority, CPU affinity, suspend, and kill",
        keywords: "perf-task-manager perf-processes process task manager pid kill renice affinity 任务管理器 进程 优先级",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-power-timers",
        icon_name: "preferences-system-power-symbolic",
        title_zh: "空闲自动锁屏、息屏与休眠计时器",
        title_en: "Idle Auto-Lock, Screen-Off & Suspend Timers",
        subtitle_zh: "配置无操作自动锁屏、关闭背光及系统待机休眠超时时间",
        subtitle_en: "Configure idle durations for session lock, DPMS off, and suspend",
        keywords: "idle power timer lock screen off suspend 空闲 锁屏 息屏 休眠",
    },
    // Domain 7: Storage & Services (10 cards)
    StudioSettingEntry {
        tab: StudioTab::StorageServices,
        card_id: "storage-mounts",
        icon_name: "drive-harddisk-symbolic",
        title_zh: "磁盘分区、NVMe 温度与移动存储",
        title_en: "Disk Partitions, NVMe & Removable Drives",
        subtitle_zh: "查看挂载点空间占用、NVMe 固态温度并安全挂载或弹出移动盘",
        subtitle_en: "Monitor filesystem usage, NVMe temps, and mount/eject UDisks2 drives",
        keywords: "storage disk mounts nvme usb udisks2 eject 磁盘 分区 挂载 弹出",
    },
    StudioSettingEntry {
        tab: StudioTab::StorageServices,
        card_id: "storage-smart-fstab",
        icon_name: "drive-harddisk-symbolic",
        title_zh: "物理硬盘健康、SMART 与 fstab",
        title_en: "Block SMART Health & fstab Inspector",
        subtitle_zh: "查看物理硬盘型号、磨损损耗、SMART 健康状态与 /etc/fstab 条目",
        subtitle_en: "Inspect drive serials, wear, SMART health, and /etc/fstab mount table",
        keywords: "storage-smart-fstab smart smartctl fstab /etc/fstab disk health wear 硬盘健康 磨损 挂载表",
    },
    StudioSettingEntry {
        tab: StudioTab::StorageServices,
        card_id: "storage-zram-maint",
        icon_name: "media-memory-symbolic",
        title_zh: "ZRAM 内存压缩与后台维护保护",
        title_en: "ZRAM Swap & Maintenance Guards",
        subtitle_zh: "配置 ZRAM 容量与 zstd/lz4 压缩算法，开关 systemd-oomd 与 fstrim",
        subtitle_en: "Configure ZRAM swap size/algorithm plus systemd-oomd and weekly fstrim",
        keywords: "zram zstd lz4 swap systemd-oomd fstrim trim 内存压缩 防卡死",
    },
    StudioSettingEntry {
        tab: StudioTab::StorageServices,
        card_id: "boot-kernels",
        icon_name: "system-run-symbolic",
        title_zh: "内核引导器与默认启动内核切换",
        title_en: "Bootloader & Default Boot Kernel",
        subtitle_zh: "自动识别 GRUB 或 systemd-boot 并安全切换默认启动 Arch 内核",
        subtitle_en: "Detect GRUB or systemd-boot and switch default boot Arch kernel",
        keywords: "boot-kernels grub systemd-boot kernel linux linux-zen linux-lts 内核 引导 启动项",
    },
    StudioSettingEntry {
        tab: StudioTab::StorageServices,
        card_id: "storage-cleaner",
        icon_name: "user-trash-symbolic",
        title_zh: "缩略图缓存与回收站安全清理",
        title_en: "Thumbnail Cache & Trash Cleaner",
        subtitle_zh: "统计并一键清理用户缩略图缓存与桌面回收站占用空间",
        subtitle_en: "Inspect and safely clear thumbnail cache and trash directories",
        keywords: "clean cache trash thumbnails free space 清理 缓存 回收站",
    },
    StudioSettingEntry {
        tab: StudioTab::StorageServices,
        card_id: "services-systemd",
        icon_name: "system-run-symbolic",
        title_zh: "systemd 用户与系统服务管理",
        title_en: "Systemd User & System Service Manager",
        subtitle_zh: "搜索启停 systemd 服务、开关自启、查看单元定义与直达日志",
        subtitle_en: "Search, start/stop/restart, enable/disable systemd units, and view logs",
        keywords: "systemd service unit start stop enable disable 服务 单元 启停",
    },
    StudioSettingEntry {
        tab: StudioTab::StorageServices,
        card_id: "services-timers",
        icon_name: "alarm-symbolic",
        title_zh: "systemd 定时任务与计划调度",
        title_en: "Systemd Timers & Scheduled Tasks",
        subtitle_zh: "查看定时器下次与上次触发时间，一键启停或立即执行定时任务",
        subtitle_en: "Inspect systemd timer schedules, toggle activation, and trigger runs",
        keywords: "services-timers timer schedule cron systemd fstrim snapper 定时器 定时任务",
    },
    StudioSettingEntry {
        tab: StudioTab::StorageServices,
        card_id: "services-boot-profile",
        icon_name: "utilities-system-monitor-symbolic",
        title_zh: "开机启动耗时与服务影响分析",
        title_en: "Boot Timing & Startup Profiler",
        subtitle_zh: "分析固件、内核与用户空间启动耗时，定位拖慢开机的服务单元",
        subtitle_en: "Inspect firmware/kernel/userspace boot times and slowest startup units",
        keywords: "systemd-analyze boot blame startup 启动分析 开机耗时",
    },
    StudioSettingEntry {
        tab: StudioTab::StorageServices,
        card_id: "storage-snapper",
        icon_name: "drive-multidisk-symbolic",
        title_zh: "Btrfs 系统快照只读概览",
        title_en: "Btrfs Snapper Snapshot Overview",
        subtitle_zh: "浏览 Btrfs 系统与用户卷 Snapper 快照记录",
        subtitle_en: "Browse read-only Snapper snapshots across Btrfs subvolumes",
        keywords: "snapper btrfs snapshot 系统快照 快照",
    },
    StudioSettingEntry {
        tab: StudioTab::StorageServices,
        card_id: "services-journal",
        icon_name: "utilities-terminal-symbolic",
        title_zh: "journalctl 实时系统日志检视器",
        title_en: "Live journalctl Structured Log Viewer",
        subtitle_zh: "按服务单元、严重级别与关键词实时筛选系统与会话日志",
        subtitle_en: "Filter system and user journalctl logs by unit, priority, and keyword",
        keywords: "journalctl logs journal error warning syslog 日志 报错",
    },
    // Domain 8: Packages & Security (12 cards)
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-app-store",
        icon_name: "system-software-install-symbolic",
        title_zh: "精选软件商店与一键安装",
        title_en: "Curated App Store & One-Click Install",
        subtitle_zh: "按分类浏览常用 GUI 软件并通过 Polkit 一键安全安装",
        subtitle_en: "Browse curated Arch GUI apps by category and install via Polkit",
        keywords: "pkg-app-store app store install gui software 软件商店 精选软件 安装",
    },
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-aur-onboarding",
        icon_name: "system-software-install-symbolic",
        title_zh: "AUR 社区软件源助手与镜像配置",
        title_en: "AUR Helper Onboarding & Config",
        subtitle_zh: "一键引导安装 paru-bin 或 yay-bin，可视化调节 AUR 镜像与辅助选项",
        subtitle_en: "One-click install paru-bin or yay-bin and configure AUR mirrors and helper behavior",
        keywords: "pkg-aur-onboarding aur helper paru paru-bin yay yay-bin aururl mirror config AUR 助手 社区软件源 镜像",
    },
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-repo-search",
        icon_name: "system-search-symbolic",
        title_zh: "Arch 仓库与 AUR 搜索及安全更新",
        title_en: "Arch Repo / AUR Search & Safe Upgrade",
        subtitle_zh: "搜索官方仓库与 AUR 软件包，并在 Snapper 快照保护下安全更新系统",
        subtitle_en: "Search Arch repos and AUR via paru/pacman with Snapper-guarded upgrades",
        keywords: "pkg-repo-search arch repo aur paru pacman upgrade snapper 仓库搜索 系统更新",
    },
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-deprecated-migration",
        icon_name: "view-refresh-symbolic",
        title_zh: "过期与移出 AUR 软件包迁移助手",
        title_en: "Deprecated & Orphaned Package Migration",
        subtitle_zh: "识别已下架、无维护者或过时 AUR 包，推荐替代包并一键终端安全迁移",
        subtitle_en: "Detect dropped, orphaned, or out-of-date AUR packages and migrate to active replacements",
        keywords: "pkg-deprecated-migration deprecated orphan dropped out-of-date aur migrate replace 过期包 弃用 移出 迁移 替代包",
    },
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-mirrorlist",
        icon_name: "emblem-synchronizing-symbolic",
        title_zh: "Arch 地区镜像预设与 Mirrorlist 测速",
        title_en: "Arch Regional Mirror Presets & Speed Benchmarker",
        subtitle_zh: "一键加载地区 HTTPS 镜像预设，异步检测 RTT 延迟并按最快优先保存",
        subtitle_en: "Load regional HTTPS mirror presets, benchmark live RTT latency, and save fastest-first",
        keywords: "pkg-mirrorlist arch mirrorlist pacman region preset china speed latency rtt benchmark sort server 镜像源 镜像预设 镜像测速 测速 排序 延迟",
    },
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-ports-rules",
        icon_name: "network-firewall-symbolic",
        title_zh: "监听端口审计与防火墙规则管理",
        title_en: "Listening Ports & Firewall Rules",
        subtitle_zh: "查看本机 TCP/UDP 监听端口及进程，管理 UFW 或 firewalld 规则",
        subtitle_en: "Audit live TCP/UDP listening ports and manage UFW or firewalld rules",
        keywords: "pkg-ports-rules ports ss tcp udp firewall ufw firewalld allow 监听端口 防火墙规则",
    },
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-inventory",
        icon_name: "package-x-generic-symbolic",
        title_zh: "Arch 软件包统计与可选组件安装",
        title_en: "Arch Package Summary & Optional Tools",
        subtitle_zh: "查看已安装与孤立包统计并一键安装可选桌面生态工具",
        subtitle_en: "View pacman package inventory and install optional desktop components",
        keywords: "pacman inventory orphans optional tools 软件包 孤立包",
    },
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-browser",
        icon_name: "view-app-grid-symbolic",
        title_zh: "已安装软件浏览与开机自启管理",
        title_en: "Installed Apps, Packages & Autostart",
        subtitle_zh: "浏览桌面应用与 Arch 软件包，管理登录开机自启项与卸载操作",
        subtitle_en: "Browse installed apps/packages and manage XDG desktop autostart entries",
        keywords: "apps packages autostart startup uninstall launch 应用 软件包 开机自启 自启管理",
    },
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-flatpak-sandbox",
        icon_name: "security-high-symbolic",
        title_zh: "Flatpak 沙盒权限",
        title_en: "Flatpak Sandbox Permissions",
        subtitle_zh: "可视化切换 Flatpak 应用的网络、Wayland、X11、GPU、音频与文件系统沙盒权限覆写",
        subtitle_en: "Visually toggle Flatpak network, Wayland, X11, GPU, audio, and filesystem sandbox overrides",
        keywords: "pkg-flatpak-sandbox flatpak flatseal sandbox permissions override network wayland x11 dri gpu bluetooth home host reset update uninstall 沙盒 权限 覆写 沙盒权限 卸载 更新",
    },
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-containers",
        icon_name: "utilities-terminal-symbolic",
        title_zh: "容器与虚拟化引擎控制",
        title_en: "Containers & Virtualization Engines",
        subtitle_zh: "查看并一键启停 Docker、Podman、Waydroid 与 Libvirt/KVM 服务",
        subtitle_en: "Monitor and start or stop Docker, Podman, Waydroid, and Libvirt/KVM",
        keywords: "docker podman waydroid libvirt kvm containers 容器 虚拟机",
    },
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-live-containers",
        icon_name: "utilities-terminal-symbolic",
        title_zh: "实时容器与 Android 应用",
        title_en: "Live Containers & Waydroid Apps",
        subtitle_zh: "启停或重启 Docker 与 Podman 容器、查看最近运行日志，并启动 Waydroid 应用",
        subtitle_en: "Start, stop, or restart Docker/Podman containers, read logs, and launch Waydroid apps",
        keywords: "pkg-live-containers docker podman container live logs start stop restart waydroid android apps launcher 容器 日志 启动 停止 重启 安卓 应用",
    },
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-security",
        icon_name: "security-high-symbolic",
        title_zh: "防火墙开关、Polkit 与密钥环安全",
        title_en: "Host Firewall, Polkit & Keyring Security",
        subtitle_zh: "开关 UFW/firewalld 主机防火墙并检查 Polkit 与密钥环保护状态",
        subtitle_en: "Toggle host firewall via Polkit and check keyring and privacy guards",
        keywords: "security firewall ufw polkit keyring privacy 安全 防火墙 密钥环",
    },
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-passkey-vault",
        icon_name: "dialog-password-symbolic",
        title_zh: "通行密钥与 SSH 密钥保险箱",
        title_en: "Passkeys & SSH Key Vault",
        subtitle_zh: "管理本地加密 WebAuthn 通行密钥、SSH 代理开关与离线加密备份",
        subtitle_en: "Manage encrypted WebAuthn passkeys, SSH agent drop-in, and offline backups",
        keywords: "passkey fido2 ctap2 webauthn ssh ed25519 tpm2 vault backup 通行密钥 密钥 保险箱 备份",
    },
    // Domain 9: Notifications & Keybinds (4 cards)
    StudioSettingEntry {
        tab: StudioTab::NotificationsKeybinds,
        card_id: "notif-rules",
        icon_name: "preferences-system-notifications-symbolic",
        title_zh: "应用级通知过滤与紧急度规则",
        title_en: "Per-App Notification Filtering Rules",
        subtitle_zh: "增删按应用与标题正则匹配的通知静音、忽略与紧急度覆写规则",
        subtitle_en: "Create and toggle regex rules for muting or overriding notification urgency",
        keywords: "notifications rules regex urgency dnd 通知规则 过滤",
    },
    StudioSettingEntry {
        tab: StudioTab::NotificationsKeybinds,
        card_id: "notif-history",
        icon_name: "document-open-recent-symbolic",
        title_zh: "最近通知历史与规则测试器",
        title_en: "Notification History & Rule Tester",
        subtitle_zh: "查看 SQLite 通知历史归档并发送测试通知验证过滤规则",
        subtitle_en: "Browse SQLite notification archive and dispatch test notifications",
        keywords: "notif-history notification history test notify 通知历史 测试通知",
    },
    StudioSettingEntry {
        tab: StudioTab::NotificationsKeybinds,
        card_id: "keybinds-table",
        icon_name: "input-keyboard-symbolic",
        title_zh: "全局快捷键矩阵与自定义热键",
        title_en: "Global Keybind Matrix & Custom Shortcuts",
        subtitle_zh: "检索全部 Niri 全局快捷键并可视化新增或移除自定义热键",
        subtitle_en: "Search all Niri shortcuts and add or delete conflict-checked keybinds",
        keywords: "keybinds shortcuts hotkeys bindings custom 快捷键 热键 键位",
    },
    StudioSettingEntry {
        tab: StudioTab::NotificationsKeybinds,
        card_id: "niri-window-rules",
        icon_name: "preferences-system-windows-symbolic",
        title_zh: "Niri 应用窗口规则与防录屏隐私",
        title_en: "Niri Window Rules & Screencast Privacy",
        subtitle_zh: "可视化配置应用默认悬浮、最大化、透明度、工作区与防录屏屏蔽",
        subtitle_en: "Configure per-app floating, opacity, width, workspace, and block-out rules",
        keywords: "niri-window-rules window rules floating opacity screencast privacy 窗口规则 防录屏",
    },
    StudioSettingEntry {
        tab: StudioTab::NotificationsKeybinds,
        card_id: "niri-live-windows",
        icon_name: "preferences-system-windows-symbolic",
        title_zh: "运行中窗口快速提取规则",
        title_en: "Live Running Window Rule Picker",
        subtitle_zh: "从当前打开的窗口列表一键抓取应用标识并填充到窗口规则表单",
        subtitle_en: "Pick any open window to populate its app identifier into the rule editor",
        keywords: "niri-live-windows live windows picker rule app_id 运行中窗口 窗口拾取",
    },
    // Domain 10: Configs & Audit (9 cards)
    StudioSettingEntry {
        tab: StudioTab::ConfigsAudit,
        card_id: "kernel-tunables",
        icon_name: "preferences-other-symbolic",
        title_zh: "内核参数、透明大页与 pacman 调优",
        title_en: "Kernel Tunables, THP & Pacman Controls",
        subtitle_zh: "切换透明大页按需模式、游戏内存映射预设与 pacman 并行下载",
        subtitle_en: "Configure THP madvise, VM game presets, and pacman parallel downloads",
        keywords: "sysctl thp hugepage max_map_count pacman parallel 透明大页 内核调优 并行下载",
    },
    StudioSettingEntry {
        tab: StudioTab::ConfigsAudit,
        card_id: "kernel-modules",
        icon_name: "application-x-addon-symbolic",
        title_zh: "内核模块监控、自启与黑名单策略",
        title_en: "Kernel Modules, Auto-Load & Blacklist",
        subtitle_zh: "查看运行中内核模块并管理开机自动加载与 modprobe 黑名单独立规则",
        subtitle_en: "Inspect live kernel modules and manage boot auto-load or modprobe blacklists",
        keywords: "kernel-modules lsmod modprobe modules-load blacklist 内核模块 黑名单 模块",
    },
    StudioSettingEntry {
        tab: StudioTab::ConfigsAudit,
        card_id: "configs-user-env",
        icon_name: "preferences-other-symbolic",
        title_zh: "用户会话环境变量",
        title_en: "Session Environment Variables",
        subtitle_zh: "通过 ~/.config/environment.d/61-niridesk-user-env.conf 独立管理会话环境变量与 Wayland 预设",
        subtitle_en: "Manage isolated session environment variables in 61-niridesk-user-env.conf",
        keywords: "configs-user-env env environment.d 61-niridesk-user-env editor proton electron wayland sdl qt 会话环境变量 环境变量 变量 预设",
    },
    StudioSettingEntry {
        tab: StudioTab::ConfigsAudit,
        card_id: "configs-editor",
        icon_name: "accessories-text-editor-symbolic",
        title_zh: "全系统配置文件编辑器与差异撤销",
        title_en: "Full-OS Config Editor, Diff & Undo",
        subtitle_zh: "搜索并安全编辑 Niri、桌面与系统配置文件，支持校验、差异预览与撤销",
        subtitle_en: "Search and edit Niri, desktop, and /etc configs with validation, diff, and undo",
        keywords: "configs-editor kdl conf editor diff undo backup polkit 配置编辑器 配置文件 差异 撤销",
    },
    StudioSettingEntry {
        tab: StudioTab::ConfigsAudit,
        card_id: "system-audit",
        icon_name: "dialog-information-symbolic",
        title_zh: "七层系统健康诊断中心",
        title_en: "7-Layer System Health Audit",
        subtitle_zh: "全面检查合成器、显卡编解码、PipeWire、桌面门户、输入法与安全",
        subtitle_en: "Run 7-layer diagnostics across compositor, GPU, PipeWire, portals, and security",
        keywords: "system audit health diagnostic check 体检 健康诊断",
    },
    StudioSettingEntry {
        tab: StudioTab::ConfigsAudit,
        card_id: "pacnew-resolver",
        icon_name: "document-revert-symbolic",
        title_zh: "Arch pacnew 与 pacsave 更新残留合并",
        title_en: "Arch .pacnew & .pacsave Diff Resolver",
        subtitle_zh: "扫描 /etc 下的 pacnew 与 pacsave 文件并对比差异安全合并清理",
        subtitle_en: "Scan /etc for .pacnew/.pacsave files, inspect diffs, and resolve safely",
        keywords: "pacnew-resolver pacnew pacsave pacdiff merge diff 更新残留 配置合并",
    },
    StudioSettingEntry {
        tab: StudioTab::ConfigsAudit,
        card_id: "kdl-snapshots",
        icon_name: "drive-harddisk-symbolic",
        title_zh: "配置快照管理与恢复出厂设置",
        title_en: "Config Snapshots & Factory Defaults",
        subtitle_zh: "创建恢复配置时间点快照，或在保留显示器护栏下恢复出厂默认",
        subtitle_en: "Create/restore config snapshots or reset defaults with monitor guards",
        keywords: "kdl snapshots backup restore factory reset 配置快照 出厂设置 恢复",
    },
    StudioSettingEntry {
        tab: StudioTab::ConfigsAudit,
        card_id: "config-backups-history",
        icon_name: "document-open-recent-symbolic",
        title_zh: "单文件配置历史备份归档浏览",
        title_en: "Config Backup History Archive",
        subtitle_zh: "浏览编辑、内核调优与配置合并前自动留存的历史备份文件",
        subtitle_en: "Inspect and manage .bak backups saved before config edits and merges",
        keywords: "config backups history archive bak 历史备份 配置备份 归档",
    },
    StudioSettingEntry {
        tab: StudioTab::ConfigsAudit,
        card_id: "configs-portable-bundle",
        icon_name: "package-x-generic-symbolic",
        title_zh: "整机可移植配置迁移包",
        title_en: "Portable Machine Migration Bundle",
        subtitle_zh: "导出可移植配置的 tar.gz 迁移包，支持防穿越预览、KDL 语法校验与事务导入",
        subtitle_en: "Export portable configs as a .tar.gz bundle with tar-slip-safe preview and KDL import",
        keywords: "configs-portable-bundle portable bundle migrate export import tar.gz backup migration 迁移包 导出 导入 跨机迁移 打包",
    },
    StudioSettingEntry {
        tab: StudioTab::DisplayInput,
        card_id: "display-overview-gestures",
        icon_name: "view-grid-symbolic",
        title_zh: "总览视图与边缘手势",
        title_en: "Overview & Edge Gestures",
        subtitle_zh: "配置总览缩放、背景色、工作区阴影以及热角和拖拽边缘滚动手势",
        subtitle_en: "Configure overview zoom, backdrop color, shadows, hot corners, and drag edge scroll",
        keywords: "display-overview-gestures overview gestures hot-corners dnd edge scroll zoom 总览 手势 热角 边缘滚动",
    },
    StudioSettingEntry {
        tab: StudioTab::DisplayInput,
        card_id: "display-named-workspaces",
        icon_name: "view-paged-symbolic",
        title_zh: "命名工作区管理",
        title_en: "Named Workspaces",
        subtitle_zh: "区分持久化固定命名工作区与当前会话临时重命名",
        subtitle_en: "Manage persistent named workspaces separately from temporary session renames",
        keywords: "display-named-workspaces workspace name persistent rename 命名工作区 工作区 重命名",
    },
    StudioSettingEntry {
        tab: StudioTab::AudioCapture,
        card_id: "capture-dynamic-cast",
        icon_name: "video-display-symbolic",
        title_zh: "动态投屏与共享管理",
        title_en: "Dynamic Cast & Screen Sharing",
        subtitle_zh: "查看活跃投屏会话、切换动态共享目标并检查隐私屏蔽规则",
        subtitle_en: "Inspect active casts, switch dynamic targets, and review privacy shield rules",
        keywords: "capture-dynamic-cast cast screencast pipewire share privacy 动态投屏 投屏 屏幕共享 隐私",
    },
    StudioSettingEntry {
        tab: StudioTab::StorageServices,
        card_id: "storage-snapper-coredump",
        icon_name: "document-revert-symbolic",
        title_zh: "快照差异恢复与崩溃记录",
        title_en: "Snapshot Diff Restore & Crash Inspector",
        subtitle_zh: "对比 Btrfs Snapper 快照差异并安全恢复单文件，审阅与清理 systemd-coredump 记录",
        subtitle_en: "Diff Btrfs Snapper snapshots for single-file restore and inspect or vacuum systemd-coredump records",
        keywords: "storage-snapper-coredump snapper diff restore coredump coredumpctl 快照差异 崩溃记录",
    },
    StudioSettingEntry {
        tab: StudioTab::Appearance,
        card_id: "appearance-users-bio-locale",
        icon_name: "system-users-symbolic",
        title_zh: "多用户权限、指纹 PAM 与系统语言",
        title_en: "Accounts, Biometric PAM & System Locale",
        subtitle_zh: "管理本机账户桌面用户组、fprintd 指纹认证服务以及 locale.conf 与 vconsole.conf",
        subtitle_en: "Manage local desktop user groups, fprintd biometric PAM services, and /etc/locale.conf & /etc/vconsole.conf",
        keywords: "appearance-users-bio-locale users wheel fprintd pam locale vconsole 多用户 指纹 系统语言",
    },
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-firmware-trust",
        icon_name: "computer-symbolic",
        title_zh: "固件健康与外设信任状态",
        title_en: "Firmware Health & Bus Trust",
        subtitle_zh: "查询 fwupd 与 LVFS 固件更新状态，审阅 Thunderbolt 与 USB 外设授权",
        subtitle_en: "Inspect fwupd/LVFS firmware health and review Thunderbolt & USB device authorization",
        keywords: "pkg-firmware-trust fwupd lvfs thunderbolt usb trust 固件 外设信任",
    },
    StudioSettingEntry {
        tab: StudioTab::AudioCapture,
        card_id: "audio-privacy-shield",
        icon_name: "camera-disabled-symbolic",
        title_zh: "麦克风与摄像头隐私护盾",
        title_en: "Mic & Camera Privacy Shield",
        subtitle_zh: "审阅占用摄像头与麦克风的进程，提供一键静音与 uvcvideo 驱动级屏蔽",
        subtitle_en: "Audit active camera and microphone holders, toggle global mic mute, and block uvcvideo",
        keywords: "audio-privacy-shield privacy camera mic uvcvideo v4l2 隐私护盾 摄像头 麦克风",
    },
    StudioSettingEntry {
        tab: StudioTab::NetworkRemote,
        card_id: "net-cups-printers",
        icon_name: "printer-symbolic",
        title_zh: "CUPS 打印机与队列",
        title_en: "CUPS Printers & Queue",
        subtitle_zh: "通过原生 IPP 协议管理本机 CUPS 默认打印机、暂停状态与待打印任务",
        subtitle_en: "Manage local CUPS printers, default destination, pause/resume, and print jobs over IPP 2.0",
        keywords: "net-cups-printers cups ipp printer queue 打印机 打印队列",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-wakeup-sources",
        icon_name: "system-shutdown-symbolic",
        title_zh: "USB 与 ACPI 睡眠唤醒源",
        title_en: "USB & ACPI Wakeup Sources",
        subtitle_zh: "防止外设或主板事件误唤醒休眠系统，独立持久化至 udev 与 tmpfiles.d",
        subtitle_en: "Prevent unwanted wake-from-suspend events via isolated udev and tmpfiles.d rules",
        keywords: "perf-wakeup-sources wakeup acpi usb udev tmpfiles 唤醒源 睡眠唤醒",
    },
    StudioSettingEntry {
        tab: StudioTab::Appearance,
        card_id: "appearance-rail-modules",
        icon_name: "view-list-symbolic",
        title_zh: "空间侧栏模块编排与声明式胶囊",
        title_en: "Spatial Rail Modules & Status Capsules",
        subtitle_zh: "自定义时钟与农历格式、五岛模块启停、控制按钮顺序与零脚本状态胶囊",
        subtitle_en: "Configure clock and lunar formats, island modules, control order, and declarative capsules",
        keywords: "appearance-rail-modules rail modules clock lunar capsules ordering 侧栏模块 农历 声明式胶囊 按钮排序",
    },
    StudioSettingEntry {
        tab: StudioTab::Appearance,
        card_id: "appearance-accessibility",
        icon_name: "preferences-desktop-accessibility-symbolic",
        title_zh: "无障碍与视觉舒适度",
        title_en: "Accessibility & Visual Comfort",
        subtitle_zh: "一键联动高对比度、大号指针、全局字号缩放与减弱动效",
        subtitle_en: "Coordinate high contrast, large cursors, text scaling, and reduced motion",
        keywords: "appearance-accessibility accessibility high contrast cursor motion 无障碍 高对比度 减弱动效",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-power-endurance",
        icon_name: "battery-good-symbolic",
        title_zh: "功耗估算与精细续航策略",
        title_en: "Power Telemetry & Endurance",
        subtitle_zh: "读取内核 sysfs 估算整机功耗、电池健康与剩余续航并持久化节能策略",
        subtitle_en: "Read kernel sysfs wattage, battery health, and runtime estimates with power tuning",
        keywords: "perf-power-endurance power battery endurance aspm alpm epp 功耗 续航 电池健康",
    },
];

/// Audit every [`OS_ACTIONS`] and [`STUDIO_SETTINGS`] entry for valid `card_id` format and strict
/// single-language UI copy in both `UiLocale::ZhCn` and `UiLocale::EnUs`.
pub fn audit_command_catalog_copy() -> Result<usize, String> {
    let mut checked = 0usize;

    for action in OS_ACTIONS {
        for loc in UiLocale::ALL {
            validate_single_language_copy(loc, action.title(loc)).map_err(|e| {
                format!("OS action '{}' title ({loc}): {e}", action.id)
            })?;
            validate_single_language_copy(loc, action.subtitle(loc)).map_err(|e| {
                format!("OS action '{}' subtitle ({loc}): {e}", action.id)
            })?;
            validate_single_language_copy(loc, action.badge(loc)).map_err(|e| {
                format!("OS action '{}' badge ({loc}): {e}", action.id)
            })?;
            checked += 3;
        }
    }

    for entry in STUDIO_SETTINGS {
        if !is_valid_studio_card_id(entry.card_id) {
            return Err(format!(
                "invalid Studio card_id '{}' in STUDIO_SETTINGS",
                entry.card_id
            ));
        }
        for loc in UiLocale::ALL {
            validate_single_language_copy(loc, entry.title(loc)).map_err(|e| {
                format!("Studio setting '{}' title ({loc}): {e}", entry.card_id)
            })?;
            validate_single_language_copy(loc, entry.subtitle(loc)).map_err(|e| {
                format!("Studio setting '{}' subtitle ({loc}): {e}", entry.card_id)
            })?;
            validate_single_language_copy(loc, entry.badge(loc)).map_err(|e| {
                format!("Studio setting '{}' badge ({loc}): {e}", entry.card_id)
            })?;
            checked += 3;
        }
    }

    Ok(checked)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_catalog_meets_counts_valid_ids_and_strict_single_language_copy() {
        assert!(
            OS_ACTIONS.len() >= 12,
            "expected >= 12 instant OS actions, found {}",
            OS_ACTIONS.len()
        );
        assert!(
            STUDIO_SETTINGS.len() >= 32,
            "expected >= 32 Studio setting entries, found {}",
            STUDIO_SETTINGS.len()
        );

        let checked = audit_command_catalog_copy().expect("command catalog copy audit");
        assert!(checked >= (12 + 32) * 6);

        // Verify Home + all 10 Studio domains are represented.
        for tab in StudioTab::ALL {
            assert!(
                STUDIO_SETTINGS.iter().any(|s| s.tab == tab),
                "STUDIO_SETTINGS missing coverage for {tab:?}"
            );
        }
    }

    #[test]
    fn studio_settings_have_no_duplicate_card_ids_and_include_all_wave5_to_6_cards() {
        use std::collections::HashSet;

        let mut seen_action_ids = HashSet::new();
        for action in OS_ACTIONS {
            assert!(
                seen_action_ids.insert(action.id),
                "duplicate OS action id '{}' in OS_ACTIONS",
                action.id
            );
        }

        let mut seen_card_ids = HashSet::new();
        for entry in STUDIO_SETTINGS {
            assert!(
                is_valid_studio_card_id(entry.card_id),
                "card_id '{}' failed is_valid_studio_card_id",
                entry.card_id
            );
            assert!(
                seen_card_ids.insert(entry.card_id),
                "duplicate card_id '{}' in STUDIO_SETTINGS",
                entry.card_id
            );
        }

        let expected_wave5_6 = [
            ("home-onboarding", StudioTab::Home),
            ("home-modes", StudioTab::Home),
            ("appearance-stage-policy", StudioTab::Appearance),
            ("appearance-terminal", StudioTab::Appearance),
            ("pkg-aur-onboarding", StudioTab::PackagesSecurity),
            ("pkg-deprecated-migration", StudioTab::PackagesSecurity),
            ("pkg-flatpak-sandbox", StudioTab::PackagesSecurity),
            ("pkg-live-containers", StudioTab::PackagesSecurity),
            ("pkg-mirrorlist", StudioTab::PackagesSecurity),
            ("perf-device-tree", StudioTab::PerformanceGaming),
            ("perf-app-profiles", StudioTab::PerformanceGaming),
            ("perf-net-disk-io", StudioTab::PerformanceGaming),
            ("configs-user-env", StudioTab::ConfigsAudit),
            ("configs-portable-bundle", StudioTab::ConfigsAudit),
            ("storage-snapper-coredump", StudioTab::StorageServices),
            ("appearance-users-bio-locale", StudioTab::Appearance),
            ("pkg-firmware-trust", StudioTab::PackagesSecurity),
            ("audio-privacy-shield", StudioTab::AudioCapture),
            ("net-cups-printers", StudioTab::NetworkRemote),
            ("perf-wakeup-sources", StudioTab::PerformanceGaming),
            ("appearance-accessibility", StudioTab::Appearance),
            ("appearance-rail-modules", StudioTab::Appearance),
            ("perf-power-endurance", StudioTab::PerformanceGaming),
        ];

        for (expected_id, expected_tab) in expected_wave5_6 {
            assert!(
                is_valid_studio_card_id(expected_id),
                "new card_id '{expected_id}' must match is_valid_studio_card_id"
            );
            let found = STUDIO_SETTINGS
                .iter()
                .find(|s| s.card_id == expected_id)
                .unwrap_or_else(|| panic!("missing Studio parity card_id '{expected_id}'"));
            assert_eq!(
                found.tab, expected_tab,
                "unexpected StudioTab for '{expected_id}'"
            );
        }

        assert_eq!(
            STUDIO_SETTINGS.len(),
            109,
            "expected full 100% parity (109 unique Studio cards) in STUDIO_SETTINGS"
        );
    }

    #[test]
    fn omniray_catalog_registers_home_modes_parity_entry() {
        let entry = STUDIO_SETTINGS
            .iter()
            .find(|s| s.card_id == "home-modes")
            .expect("expected home-modes in Omni-Ray STUDIO_SETTINGS");
        assert_eq!(entry.tab, StudioTab::Home);
        assert_eq!(entry.title(UiLocale::ZhCn), "一键场景模式");
        assert_eq!(entry.title(UiLocale::EnUs), "Quick Scene Modes");
        for loc in UiLocale::ALL {
            assert_eq!(validate_single_language_copy(loc, entry.title(loc)), Ok(()));
            assert_eq!(validate_single_language_copy(loc, entry.subtitle(loc)), Ok(()));
        }
    }

    #[test]
    fn desktop_mode_os_actions_count_titles_and_ui_events_match_spec() {
        assert_eq!(
            OS_ACTIONS.len(),
            26,
            "expected 26 OS actions (21 existing + 5 Niri 26.04 overview/cast actions)"
        );

        let expected = [
            (
                OsActionKind::FocusMode,
                "action-mode-focus",
                "专注模式",
                "Focus Mode",
                "focus",
            ),
            (
                OsActionKind::GamingMode,
                "action-mode-gaming",
                "游戏模式",
                "Gaming Mode",
                "gaming",
            ),
            (
                OsActionKind::PresentationMode,
                "action-mode-presentation",
                "演示模式",
                "Presentation Mode",
                "presentation",
            ),
            (
                OsActionKind::EcoMode,
                "action-mode-eco",
                "节能模式",
                "Eco Mode",
                "eco",
            ),
            (
                OsActionKind::UndoDesktopMode,
                "action-mode-undo",
                "恢复先前场景模式",
                "Restore Previous Mode",
                "undo",
            ),
        ];

        for (kind, id, title_zh, title_en, action_slug) in expected {
            let entry = OS_ACTIONS
                .iter()
                .find(|a| a.kind == kind)
                .unwrap_or_else(|| panic!("missing OS_ACTIONS entry for {kind:?}"));
            assert_eq!(entry.id, id);
            assert_eq!(entry.title(UiLocale::ZhCn), title_zh);
            assert_eq!(entry.title(UiLocale::EnUs), title_en);
            match entry.to_ui_event(UiLocale::ZhCn, RailStyle::FloatingIslands) {
                UiEvent::ApplyDesktopMode(got) => assert_eq!(got, action_slug),
                _ => panic!("expected UiEvent::ApplyDesktopMode({action_slug}) for {kind:?}"),
            }
        }
    }

    #[test]
    fn desktop_mode_actions_are_found_by_bilingual_palette_queries() {
        use crate::surfaces::omniray::query_engine::{OmniItem, query_command_palette_only};

        let cases = [
            ("focus", OsActionKind::FocusMode),
            ("gaming", OsActionKind::GamingMode),
            ("presentation", OsActionKind::PresentationMode),
            ("eco", OsActionKind::EcoMode),
            ("undo", OsActionKind::UndoDesktopMode),
            ("专注", OsActionKind::FocusMode),
            ("游戏", OsActionKind::GamingMode),
            ("演示", OsActionKind::PresentationMode),
            ("节能", OsActionKind::EcoMode),
            ("恢复", OsActionKind::UndoDesktopMode),
        ];

        for (query, expected_kind) in cases {
            let hits = query_command_palette_only(query);
            assert!(
                hits.iter().any(|item| matches!(
                    item,
                    OmniItem::OsAction(a, _) if a.kind == expected_kind
                )),
                "palette query '{query}' failed to surface {expected_kind:?}"
            );
        }
    }

    #[test]
    fn desktop_mode_actions_enforce_strict_single_language_copy_and_live_badges() {
        let mode_kinds = [
            OsActionKind::FocusMode,
            OsActionKind::GamingMode,
            OsActionKind::PresentationMode,
            OsActionKind::EcoMode,
            OsActionKind::UndoDesktopMode,
        ];

        for kind in mode_kinds {
            let entry = OS_ACTIONS.iter().find(|a| a.kind == kind).unwrap();
            for loc in UiLocale::ALL {
                assert_eq!(validate_single_language_copy(loc, entry.title(loc)), Ok(()));
                assert_eq!(validate_single_language_copy(loc, entry.subtitle(loc)), Ok(()));
                assert_eq!(validate_single_language_copy(loc, entry.badge(loc)), Ok(()));
            }
        }

        let active_states = [
            None,
            Some(DesktopModeProfile::Focus),
            Some(DesktopModeProfile::Gaming),
            Some(DesktopModeProfile::Presentation),
            Some(DesktopModeProfile::Eco),
        ];
        for active in active_states {
            for kind in mode_kinds {
                for loc in UiLocale::ALL {
                    if let Some(badge) = desktop_mode_live_badge_for_active(kind, active, loc) {
                        assert_eq!(
                            validate_single_language_copy(loc, badge),
                            Ok(()),
                            "live badge '{badge}' failed purity for {kind:?} active={active:?} loc={loc:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn desktop_mode_live_badge_highlights_active_mode_and_undo_label() {
        assert_eq!(
            desktop_mode_live_badge_for_active(OsActionKind::FocusMode, None, UiLocale::ZhCn),
            None
        );
        assert_eq!(
            desktop_mode_live_badge_for_active(
                OsActionKind::UndoDesktopMode,
                None,
                UiLocale::EnUs
            ),
            None
        );

        assert_eq!(
            desktop_mode_live_badge_for_active(
                OsActionKind::GamingMode,
                Some(DesktopModeProfile::Gaming),
                UiLocale::ZhCn
            ),
            Some("当前启用")
        );
        assert_eq!(
            desktop_mode_live_badge_for_active(
                OsActionKind::GamingMode,
                Some(DesktopModeProfile::Gaming),
                UiLocale::EnUs
            ),
            Some("Active")
        );
        assert_eq!(
            desktop_mode_live_badge_for_active(
                OsActionKind::FocusMode,
                Some(DesktopModeProfile::Gaming),
                UiLocale::EnUs
            ),
            None
        );
        assert_eq!(
            desktop_mode_live_badge_for_active(
                OsActionKind::UndoDesktopMode,
                Some(DesktopModeProfile::Presentation),
                UiLocale::ZhCn
            ),
            Some("撤销演示")
        );
        assert_eq!(
            desktop_mode_live_badge_for_active(
                OsActionKind::UndoDesktopMode,
                Some(DesktopModeProfile::Presentation),
                UiLocale::EnUs
            ),
            Some("Undo Present")
        );
    }

    #[test]
    fn desktop_mode_live_state_badge_skips_host_disk_in_ephemeral_models() {
        use niridesk_sys::{StateStore, UserDesktopState};

        let store = StateStore::open_in_memory().unwrap();
        let model = ShellModel::new(true, store, UserDesktopState::default());
        assert!(model.ephemeral);
        for kind in [
            OsActionKind::FocusMode,
            OsActionKind::GamingMode,
            OsActionKind::PresentationMode,
            OsActionKind::EcoMode,
            OsActionKind::UndoDesktopMode,
        ] {
            let entry = OS_ACTIONS.iter().find(|a| a.kind == kind).unwrap();
            for loc in UiLocale::ALL {
                assert_eq!(entry.live_state_badge(&model, loc), None);
            }
        }
    }
}
