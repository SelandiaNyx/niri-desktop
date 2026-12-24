//! Instant OS-level desktop actions (`OS_ACTIONS`) executable directly from Omni-Ray.

use niridesk_ipc::{PerfMode, RailStyle, ShellSurface, StudioTab, SurfaceAction, UiLocale};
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
        id: "action-welcome-guide",
        kind: OsActionKind::OpenWelcomeGuide,
        icon_name: "star-new-symbolic",
        shortcut_hint: None,
        title_zh: "打开首次欢迎向导",
        title_en: "Open Welcome Guide",
        subtitle_zh: "打开可跳过的欢迎向导，快速配置语言、风格与核心快捷键",
        subtitle_en: "Open the skippable welcome wizard for language, look, and shortcuts",
        keywords: "welcome oobe wizard guide first run 欢迎向导 新手引导 首次设置",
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
