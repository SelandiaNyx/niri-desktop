//! UI process residence and GTK4 renderer preference policy enums.
//!
//! - **What this file owns**: [`StageUiResidencePolicy`] and [`UiGtkRendererPreference`]
//!   slugs, serde codecs, and pure single-language `zh_CN`/`en_US` labels & descriptions.
//! - **Does NOT own**: Uniform block math (`ubo`, `oklch`) or live process lifecycle.

use serde::{Deserialize, Serialize};

use crate::i18n::{IntoUiLocale, UiLocale};

/// Process residence policy for the GTK UI host (`niridesk-shell`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageUiResidencePolicy {
    /// Keep the UI host resident in memory for sub-2 ms Omni-Ray summoning (default).
    #[default]
    BalancedResident,
    /// Opt-in deep reclaim of hidden overlay surfaces and CSS caches after 30 s idle while
    /// keeping hotkeys, IPC, and notifications live.
    EcoOnDemand,
    /// Opt-in pre-realized overlay windows and pipelines for minimum summon latency.
    UltraLowLatency,
}

impl StageUiResidencePolicy {
    pub const ALL: [Self; 3] = [
        Self::BalancedResident,
        Self::EcoOnDemand,
        Self::UltraLowLatency,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BalancedResident => "balanced_resident",
            Self::EcoOnDemand => "eco_on_demand",
            Self::UltraLowLatency => "ultra_low_latency",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "balanced_resident" | "balanced-resident" | "balanced" | "resident" => {
                Some(Self::BalancedResident)
            }
            "eco_on_demand" | "eco-on-demand" | "eco" | "on_demand" | "on-demand" => {
                Some(Self::EcoOnDemand)
            }
            "ultra_low_latency" | "ultra-low-latency" | "ultra" | "prewarm" => {
                Some(Self::UltraLowLatency)
            }
            _ => None,
        }
    }

    pub fn label(self, locale: impl IntoUiLocale) -> &'static str {
        match (self, locale.into_ui_locale()) {
            (Self::BalancedResident, UiLocale::ZhCn) => "常驻均衡",
            (Self::EcoOnDemand, UiLocale::ZhCn) => "按需节能",
            (Self::UltraLowLatency, UiLocale::ZhCn) => "极速预热",
            (Self::BalancedResident, UiLocale::EnUs) => "Balanced Resident",
            (Self::EcoOnDemand, UiLocale::EnUs) => "Eco On-Demand",
            (Self::UltraLowLatency, UiLocale::EnUs) => "Ultra-Low Latency",
        }
    }

    pub fn description(self, locale: impl IntoUiLocale) -> &'static str {
        match (self, locale.into_ui_locale()) {
            (Self::BalancedResident, UiLocale::ZhCn) => {
                "保持面板进程常驻内存，确保瞬时呼出与极低延迟交互。"
            }
            (Self::EcoOnDemand, UiLocale::ZhCn) => {
                "面板闲置三十秒后深度释放隐藏窗口与样式缓存以节省内存，同时保持快捷键与通知即时响应。"
            }
            (Self::UltraLowLatency, UiLocale::ZhCn) => {
                "预先初始化面板窗口与渲染管线，优先保障最快响应速度。"
            }
            (Self::BalancedResident, UiLocale::EnUs) => {
                "Keep the panel process resident in memory for instant sub-2 ms Omni-Ray summoning."
            }
            (Self::EcoOnDemand, UiLocale::EnUs) => {
                "Release hidden panel surfaces and style caches after 30 seconds idle to save memory while keeping hotkeys and notifications live."
            }
            (Self::UltraLowLatency, UiLocale::EnUs) => {
                "Pre-realize panel windows and render pipelines to prioritize minimum summon latency."
            }
        }
    }
}

/// GTK4 renderer backend preference for `niridesk-shell`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiGtkRendererPreference {
    /// Prefer Vulkan with automatic OpenGL fallback when unavailable (default).
    #[default]
    VulkanFirst,
    /// Force the OpenGL backend for driver compatibility troubleshooting.
    GlForced,
    /// Defer renderer selection to GTK defaults for the active GPU driver.
    Auto,
}

impl UiGtkRendererPreference {
    pub const ALL: [Self; 3] = [Self::VulkanFirst, Self::GlForced, Self::Auto];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::VulkanFirst => "vulkan_first",
            Self::GlForced => "gl_forced",
            Self::Auto => "auto",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "vulkan_first" | "vulkan-first" | "vulkan" => Some(Self::VulkanFirst),
            "gl_forced" | "gl-forced" | "gl" | "opengl" => Some(Self::GlForced),
            "auto" | "automatic" => Some(Self::Auto),
            _ => None,
        }
    }

    pub fn label(self, locale: impl IntoUiLocale) -> &'static str {
        match (self, locale.into_ui_locale()) {
            (Self::VulkanFirst, UiLocale::ZhCn) => "Vulkan 优先",
            (Self::GlForced, UiLocale::ZhCn) => "强制 OpenGL",
            (Self::Auto, UiLocale::ZhCn) => "自动探测",
            (Self::VulkanFirst, UiLocale::EnUs) => "Vulkan First",
            (Self::GlForced, UiLocale::EnUs) => "Force OpenGL",
            (Self::Auto, UiLocale::EnUs) => "Automatic",
        }
    }

    pub fn description(self, locale: impl IntoUiLocale) -> &'static str {
        match (self, locale.into_ui_locale()) {
            (Self::VulkanFirst, UiLocale::ZhCn) => {
                "默认优先使用 Vulkan 渲染器，驱动不支持时自动平滑回退至 OpenGL。"
            }
            (Self::GlForced, UiLocale::ZhCn) => {
                "始终使用 OpenGL 渲染器，适用于特定驱动兼容性排查场景。"
            }
            (Self::Auto, UiLocale::ZhCn) => {
                "交由 GTK 根据当前显卡驱动与环境自动选择渲染后端。"
            }
            (Self::VulkanFirst, UiLocale::EnUs) => {
                "Prefer the Vulkan renderer by default with automatic OpenGL fallback when unavailable."
            }
            (Self::GlForced, UiLocale::EnUs) => {
                "Always use the OpenGL renderer for driver compatibility troubleshooting."
            }
            (Self::Auto, UiLocale::EnUs) => {
                "Let GTK automatically select the rendering backend for the current GPU driver."
            }
        }
    }
}
