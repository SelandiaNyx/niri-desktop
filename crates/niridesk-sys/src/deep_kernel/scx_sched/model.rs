//! Data model and bilingual metadata for `sched_ext` (`scx`) BPF schedulers.
//!
//! # Responsibilities
//! - Defines [`ScxSchedulerChoice`] with canonical slugs, binary names, alias parsing, and
//!   pure single-language labels/descriptions for `zh_CN` and `en_US`.
//! - Defines [`ScxRuntimeStatus`] representing live kernel and package availability state.
//!
//! # Non-Responsibilities
//! - Performs no filesystem, process, or Polkit I/O.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScxSchedulerChoice {
    DefaultEevdf,
    ScxLavd,
    ScxBpfland,
    ScxRusty,
    ScxFlash,
}

impl ScxSchedulerChoice {
    pub const ALL: [Self; 5] = [
        Self::DefaultEevdf,
        Self::ScxLavd,
        Self::ScxBpfland,
        Self::ScxRusty,
        Self::ScxFlash,
    ];

    /// Return the corresponding userspace BPF scheduler binary name, or `None` for built-in EEVDF.
    pub const fn binary_name(self) -> Option<&'static str> {
        match self {
            Self::DefaultEevdf => None,
            Self::ScxLavd => Some("scx_lavd"),
            Self::ScxBpfland => Some("scx_bpfland"),
            Self::ScxRusty => Some("scx_rusty"),
            Self::ScxFlash => Some("scx_flash"),
        }
    }

    /// Return the canonical machine-stable identifier slug.
    pub const fn slug(self) -> &'static str {
        match self {
            Self::DefaultEevdf => "default_eevdf",
            Self::ScxLavd => "scx_lavd",
            Self::ScxBpfland => "scx_bpfland",
            Self::ScxRusty => "scx_rusty",
            Self::ScxFlash => "scx_flash",
        }
    }

    /// Parse a slug or binary alias into [`ScxSchedulerChoice`].
    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "default_eevdf" | "eevdf" | "default" => Some(Self::DefaultEevdf),
            "scx_lavd" | "lavd" => Some(Self::ScxLavd),
            "scx_bpfland" | "bpfland" => Some(Self::ScxBpfland),
            "scx_rusty" | "rusty" => Some(Self::ScxRusty),
            "scx_flash" | "flash" => Some(Self::ScxFlash),
            _ => None,
        }
    }

    /// Pure single-language human label (`is_zh = true` passes strict `zh_CN` i18n copy audits).
    pub const fn label(self, is_zh: bool) -> &'static str {
        if is_zh {
            match self {
                Self::DefaultEevdf => "Linux 默认内核调度",
                Self::ScxLavd => "scx_lavd · 游戏与延迟优先",
                Self::ScxBpfland => "scx_bpfland · 桌面交互响应",
                Self::ScxRusty => "scx_rusty · 多核吞吐均衡",
                Self::ScxFlash => "scx · 极速实时调度",
            }
        } else {
            match self {
                Self::DefaultEevdf => "Default Kernel (EEVDF)",
                Self::ScxLavd => "scx_lavd (Gaming & Latency)",
                Self::ScxBpfland => "scx_bpfland (Interactive Desktop)",
                Self::ScxRusty => "scx_rusty (Multi-Core Throughput)",
                Self::ScxFlash => "scx_flash (Ultra-Low Latency)",
            }
        }
    }

    /// Pure single-language concise description explaining scheduler behavior.
    pub const fn desc(self, is_zh: bool) -> &'static str {
        if is_zh {
            match self {
                Self::DefaultEevdf => "系统原生调度策略，全场景稳定且无需额外后台服务。",
                Self::ScxLavd => "基于虚拟截止时间的智能调度器，优先保障游戏帧率与低延迟响应。",
                Self::ScxBpfland => "轻量交互式 sched_ext 调度器，优先调度桌面交互与低延迟唤醒任务。",
                Self::ScxRusty => "面向多核并行编译与高吞吐负载的域感知 sched_ext 调度器。",
                Self::ScxFlash => "面向高实时音频与竞速低抖动场景优化的 sched_ext 调度器。",
            }
        } else {
            match self {
                Self::DefaultEevdf => {
                    "Built-in Linux kernel EEVDF scheduler; reliable across all workloads without a daemon."
                }
                Self::ScxLavd => {
                    "Latency-criticality aware virtual deadline scheduler tuned for gaming frame pacing."
                }
                Self::ScxBpfland => {
                    "vruntime-based sched_ext scheduler prioritizing interactive desktop responsiveness."
                }
                Self::ScxRusty => {
                    "Multi-domain load-balancing sched_ext scheduler tuned for parallel build throughput."
                }
                Self::ScxFlash => {
                    "Ultra-low scheduling jitter sched_ext scheduler suited for real-time audio and gaming."
                }
            }
        }
    }
}

/// Live `sched_ext` kernel runtime state and installed scheduler availability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScxRuntimeStatus {
    pub kernel_supported: bool,
    pub state: String,
    pub active_ops: Option<String>,
    pub active_choice: ScxSchedulerChoice,
    pub installed_schedulers: Vec<ScxSchedulerChoice>,
    pub scx_service_enabled: bool,
}
