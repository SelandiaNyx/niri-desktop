//! Read-only detection of optional Arch Linux desktop and diagnostic tools.
//!
//! - **What this file owns**: `OptionalToolInfo` and `detect_optional_tools`.
//! - **Explicitly does NOT do**: Never installs, removes, or mutates system packages or state.
//! - **Safety boundaries**: Probes `PATH` binaries, `/usr/share/tessdata/chi_sim.traineddata`, and
//!   `/var/lib/pacman/local` directory names read-only; gracefully reports `installed: false` when
//!   paths or directories are absent.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::system_ops::command_in_path;

/// Metadata and installation status for a single optional desktop utility package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionalToolInfo {
    pub package_name: String,
    pub binary_or_asset: String,
    pub installed: bool,
    pub is_aur: bool,
    pub label_zh: String,
    pub label_en: String,
}

impl OptionalToolInfo {
    /// Return the localized display label for the active UI locale.
    pub fn label(&self, is_zh: bool) -> &str {
        if is_zh {
            &self.label_zh
        } else {
            &self.label_en
        }
    }
}

/// Detect optional desktop tools (`btop`, `nvtop`, `yazi`, `zed`, `lazygit`, `doggo`, `scx-scheds`,
/// `ffmpeg`, `tesseract`, `tesseract-data-chi_sim`) read-only without modifying system state.
pub fn detect_optional_tools() -> Vec<OptionalToolInfo> {
    let has_chi_sim = Path::new("/usr/share/tessdata/chi_sim.traineddata").is_file();
    let has_scx = command_in_path("scx_lavd")
        || command_in_path("scx_bpfland")
        || (Path::new("/var/lib/pacman/local").is_dir()
            && fs::read_dir("/var/lib/pacman/local")
                .ok()
                .is_some_and(|it| {
                    it.take(20_000).any(|e| {
                        e.ok().is_some_and(|d| {
                            d.file_name().to_string_lossy().starts_with("scx-scheds-")
                        })
                    })
                }));

    vec![
        OptionalToolInfo {
            package_name: "yazi".to_string(),
            binary_or_asset: "yazi".to_string(),
            installed: command_in_path("yazi"),
            is_aur: false,
            label_zh: "极速终端文件管理器".to_string(),
            label_en: "Fast Terminal File Manager".to_string(),
        },
        OptionalToolInfo {
            package_name: "zed".to_string(),
            binary_or_asset: "zeditor".to_string(),
            installed: command_in_path("zeditor") || command_in_path("zed"),
            is_aur: false,
            label_zh: "GPU 加速原生代码编辑器".to_string(),
            label_en: "GPU-Accelerated Code Editor".to_string(),
        },
        OptionalToolInfo {
            package_name: "btop".to_string(),
            binary_or_asset: "btop".to_string(),
            installed: command_in_path("btop"),
            is_aur: false,
            label_zh: "终端硬件资源监视器".to_string(),
            label_en: "Terminal Hardware Monitor".to_string(),
        },
        OptionalToolInfo {
            package_name: "nvtop".to_string(),
            binary_or_asset: "nvtop".to_string(),
            installed: command_in_path("nvtop"),
            is_aur: false,
            label_zh: "统一显卡进程与显存监控".to_string(),
            label_en: "Unified GPU Process Monitor".to_string(),
        },
        OptionalToolInfo {
            package_name: "lazygit".to_string(),
            binary_or_asset: "lazygit".to_string(),
            installed: command_in_path("lazygit"),
            is_aur: false,
            label_zh: "终端交互式代码仓库工作台".to_string(),
            label_en: "Interactive Terminal Git UI".to_string(),
        },
        OptionalToolInfo {
            package_name: "scx-scheds".to_string(),
            binary_or_asset: "scx_lavd".to_string(),
            installed: has_scx,
            is_aur: false,
            label_zh: "内核 sched_ext 低延迟调度套件".to_string(),
            label_en: "Kernel sched_ext Low-Latency Schedulers".to_string(),
        },
        OptionalToolInfo {
            package_name: "ffmpeg".to_string(),
            binary_or_asset: "ffmpeg".to_string(),
            installed: command_in_path("ffmpeg"),
            is_aur: false,
            label_zh: "硬件录屏与媒体编码引擎".to_string(),
            label_en: "Hardware Recording & Media Encoder".to_string(),
        },
        OptionalToolInfo {
            package_name: "tesseract".to_string(),
            binary_or_asset: "tesseract".to_string(),
            installed: command_in_path("tesseract"),
            is_aur: false,
            label_zh: "本地离线屏幕文字识别引擎".to_string(),
            label_en: "Offline Screen OCR Engine".to_string(),
        },
        OptionalToolInfo {
            package_name: "tesseract-data-chi_sim".to_string(),
            binary_or_asset: "/usr/share/tessdata/chi_sim.traineddata".to_string(),
            installed: has_chi_sim,
            is_aur: false,
            label_zh: "简体中文离线识字语言包".to_string(),
            label_en: "Simplified Chinese OCR Language Data".to_string(),
        },
        OptionalToolInfo {
            package_name: "doggo".to_string(),
            binary_or_asset: "doggo".to_string(),
            installed: command_in_path("doggo"),
            is_aur: false,
            label_zh: "现代彩色 DNS 诊断客户端".to_string(),
            label_en: "Modern DNS Lookup Client".to_string(),
        },
    ]
}
