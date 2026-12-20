//! Curated 32-App Everyday Arch Linux Store Catalog & Fast Local Pacman DB Probe (`niridesk-sys`).
//!
//! - **What this file owns**:
//!   - `CuratedAppCategory` (6 localized categories) and `CuratedAppEntry` metadata models.
//!   - The 32 curated everyday GUI & gaming/system official Arch Linux packages (`CURATED_APP_SPECS`).
//!   - Zero-subprocess `<5ms` installed-package scanning from `/var/lib/pacman/local`
//!     (`probe_installed_package_names_in`, `probe_curated_app_store_in`, `probe_curated_app_store`).
//! - **Explicitly does NOT touch**: Live network/repo searches (`repo_upgrade`), package install/removal
//!   commands, `pkexec` privilege elevation, or Studio GTK4 widgets.
//! - **Safety & fault-isolation boundaries**:
//!   - Never spawns `pacman` or any subprocess for status detection.
//!   - Missing or unreadable local DB directories degrade cleanly to an empty `HashSet` with all
//!     entries marked `installed: false`.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

const PACMAN_LOCAL_DB_DIR: &str = "/var/lib/pacman/local";

/// Category taxonomy for the curated everyday Arch Linux graphical software store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CuratedAppCategory {
    BrowsersChat,
    FilesOffice,
    MediaGraphics,
    GamingCompat,
    DevProductivity,
    SystemTools,
}

impl CuratedAppCategory {
    pub const ALL: [Self; 6] = [
        Self::BrowsersChat,
        Self::FilesOffice,
        Self::MediaGraphics,
        Self::GamingCompat,
        Self::DevProductivity,
        Self::SystemTools,
    ];

    /// Pure single-language category label (`zh_CN` or `en_US`).
    pub const fn label(self, is_zh: bool) -> &'static str {
        match self {
            Self::BrowsersChat => {
                if is_zh {
                    "浏览器与通讯"
                } else {
                    "Browsers & Chat"
                }
            }
            Self::FilesOffice => {
                if is_zh {
                    "文件与办公"
                } else {
                    "Files & Office"
                }
            }
            Self::MediaGraphics => {
                if is_zh {
                    "影音与图像"
                } else {
                    "Media & Graphics"
                }
            }
            Self::GamingCompat => {
                if is_zh {
                    "游戏与兼容层"
                } else {
                    "Gaming & Compat"
                }
            }
            Self::DevProductivity => {
                if is_zh {
                    "开发与效率"
                } else {
                    "Dev & Productivity"
                }
            }
            Self::SystemTools => {
                if is_zh {
                    "系统维护工具"
                } else {
                    "System Tools"
                }
            }
        }
    }
}

/// Curated everyday official Arch package entry with localized metadata and installation status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CuratedAppEntry {
    pub package_name: String,
    pub category: CuratedAppCategory,
    pub title_zh: String,
    pub title_en: String,
    pub desc_zh: String,
    pub desc_en: String,
    pub icon_name: String,
    pub is_aur: bool,
    pub installed: bool,
}

impl CuratedAppEntry {
    pub fn title(&self, is_zh: bool) -> &str {
        if is_zh {
            &self.title_zh
        } else {
            &self.title_en
        }
    }

    pub fn desc(&self, is_zh: bool) -> &str {
        if is_zh {
            &self.desc_zh
        } else {
            &self.desc_en
        }
    }
}

struct CuratedAppSpec {
    package_name: &'static str,
    category: CuratedAppCategory,
    title_zh: &'static str,
    title_en: &'static str,
    desc_zh: &'static str,
    desc_en: &'static str,
    icon_name: &'static str,
    is_aur: bool,
}

const CURATED_APP_SPECS: &[CuratedAppSpec] = &[
    // Browsers & Chat
    CuratedAppSpec {
        package_name: "firefox",
        category: CuratedAppCategory::BrowsersChat,
        title_zh: "火狐浏览器",
        title_en: "Firefox",
        desc_zh: "开源网页浏览器，注重隐私保护与扩展生态",
        desc_en: "Open-source web browser focused on privacy and extensions",
        icon_name: "firefox",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "chromium",
        category: CuratedAppCategory::BrowsersChat,
        title_zh: "铬核开源浏览器",
        title_en: "Chromium",
        desc_zh: "轻量高速开源网页浏览器，支持硬件视频解码",
        desc_en: "Fast open-source web browser with hardware video decoding",
        icon_name: "chromium",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "telegram-desktop",
        category: CuratedAppCategory::BrowsersChat,
        title_zh: "纸飞机即时通讯",
        title_en: "Telegram Desktop",
        desc_zh: "跨平台加密即时通讯与频道桌面客户端",
        desc_en: "Cross-platform encrypted messaging desktop client",
        icon_name: "telegram",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "discord",
        category: CuratedAppCategory::BrowsersChat,
        title_zh: "语音社区聊天",
        title_en: "Discord",
        desc_zh: "面向玩家与开发者的语音频道和社群通讯软件",
        desc_en: "Voice channels, screen sharing, and community chat client",
        icon_name: "discord",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "thunderbird",
        category: CuratedAppCategory::BrowsersChat,
        title_zh: "雷鸟邮件客户端",
        title_en: "Thunderbird",
        desc_zh: "开源桌面电子邮件、日历与信息聚合管理器",
        desc_en: "Open-source desktop email, calendar, and feed client",
        icon_name: "thunderbird",
        is_aur: false,
    },
    // Files & Office
    CuratedAppSpec {
        package_name: "nautilus",
        category: CuratedAppCategory::FilesOffice,
        title_zh: "Nautilus 文件管理器",
        title_en: "Files (Nautilus)",
        desc_zh: "图形化文件管理器，支持远程挂载与压缩包浏览",
        desc_en: "Graphical file manager with archive and remote mount support",
        icon_name: "org.gnome.Nautilus",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "loupe",
        category: CuratedAppCategory::FilesOffice,
        title_zh: "轻快看图",
        title_en: "Loupe Image Viewer",
        desc_zh: "基于 GTK4 的现代硬件加速图像浏览与查看器",
        desc_en: "Modern GTK4 hardware-accelerated image viewer",
        icon_name: "org.gnome.Loupe",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "evince",
        category: CuratedAppCategory::FilesOffice,
        title_zh: "文档阅读器",
        title_en: "Document Viewer (Evince)",
        desc_zh: "轻量级多格式电子文档阅读与批注工具",
        desc_en: "Lightweight PDF, DjVu, and PostScript document reader",
        icon_name: "org.gnome.Evince",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "file-roller",
        category: CuratedAppCategory::FilesOffice,
        title_zh: "归档压缩管理器",
        title_en: "Archive Manager (File Roller)",
        desc_zh: "图形化压缩与解压工具，支持多种常见归档格式",
        desc_en: "Graphical archive manager for zip, tar, 7z, and xz bundles",
        icon_name: "org.gnome.FileRoller",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "libreoffice-fresh",
        category: CuratedAppCategory::FilesOffice,
        title_zh: "开源办公套件",
        title_en: "LibreOffice Fresh",
        desc_zh: "完整桌面办公软件套件，涵盖文档、表格与演示文稿",
        desc_en: "Full desktop office suite for documents, spreadsheets, and slides",
        icon_name: "libreoffice-startcenter",
        is_aur: false,
    },
    // Media & Graphics
    CuratedAppSpec {
        package_name: "mpv",
        category: CuratedAppCategory::MediaGraphics,
        title_zh: "mpv 影音播放器",
        title_en: "mpv Media Player",
        desc_zh: "全能影音播放器，支持 VA-API 硬解与高质量画质渲染",
        desc_en: "Minimalist high-performance media player with VA-API hardware decode",
        icon_name: "mpv",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "vlc",
        category: CuratedAppCategory::MediaGraphics,
        title_zh: "全格式媒体播放器",
        title_en: "VLC Media Player",
        desc_zh: "全能影音播放器，内置丰富解码器与网络串流支持",
        desc_en: "Versatile multimedia player with broad codec and network stream support",
        icon_name: "vlc",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "gimp",
        category: CuratedAppCategory::MediaGraphics,
        title_zh: "开源位图编辑",
        title_en: "GIMP Image Editor",
        desc_zh: "图像编辑软件，支持专业图层合成、修图与色彩调校",
        desc_en: "Open-source raster image editor for photo retouching and compositing",
        icon_name: "gimp",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "obs-studio",
        category: CuratedAppCategory::MediaGraphics,
        title_zh: "专业录屏与推流工作台",
        title_en: "OBS Studio",
        desc_zh: "录屏与直播推流工具，支持多场景混流与硬件编码",
        desc_en: "Video recording and live streaming studio with hardware encoding",
        icon_name: "com.obsproject.Studio",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "inkscape",
        category: CuratedAppCategory::MediaGraphics,
        title_zh: "矢量图形设计",
        title_en: "Inkscape Vector Editor",
        desc_zh: "专业 SVG 矢量绘图与图标排版设计软件",
        desc_en: "Professional SVG vector graphics editor for icons and illustrations",
        icon_name: "org.inkscape.Inkscape",
        is_aur: false,
    },
    // Gaming & Compat
    CuratedAppSpec {
        package_name: "steam",
        category: CuratedAppCategory::GamingCompat,
        title_zh: "Steam 游戏平台",
        title_en: "Steam",
        desc_zh: "主流游戏库与 Proton 兼容层启动平台",
        desc_en: "PC game storefront and Proton compatibility launcher",
        icon_name: "steam",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "lutris",
        category: CuratedAppCategory::GamingCompat,
        title_zh: "Lutris 游戏库管理器",
        title_en: "Lutris",
        desc_zh: "统一管理开源与跨平台游戏启动脚本的游戏库",
        desc_en: "Open gaming library manager for Wine, emulators, and native titles",
        icon_name: "lutris",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "mangohud",
        category: CuratedAppCategory::GamingCompat,
        title_zh: "MangoHud 游戏性能浮层",
        title_en: "MangoHud",
        desc_zh: "Vulkan 与 OpenGL 游戏实时帧率、温度及硬件监控浮层",
        desc_en: "Real-time Vulkan and OpenGL FPS, frame-time, and thermal overlay",
        icon_name: "utilities-system-monitor",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "gamemode",
        category: CuratedAppCategory::GamingCompat,
        title_zh: "GameMode 游戏性能守护",
        title_en: "GameMode",
        desc_zh: "游戏运行时自动优化 CPU 调度策略与进程优先级",
        desc_en: "Daemon optimizing CPU governor, niceness, and I/O priority during games",
        icon_name: "applications-games",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "scx-scheds",
        category: CuratedAppCategory::GamingCompat,
        title_zh: "scx-scheds 内核调度器",
        title_en: "sched_ext Schedulers (scx-scheds)",
        desc_zh: "面向低延迟桌面与游戏的 sched_ext 内核调度器套件",
        desc_en: "sched_ext kernel schedulers for low-latency gaming and desktop responsiveness",
        icon_name: "preferences-system",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "wine-staging",
        category: CuratedAppCategory::GamingCompat,
        title_zh: "Wine 兼容运行层",
        title_en: "Wine Staging",
        desc_zh: "带有前沿补丁的桌面软件与游戏跨平台兼容运行环境",
        desc_en: "Compatibility layer with staging patches for Windows apps and games",
        icon_name: "wine",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "gpu-screen-recorder",
        category: CuratedAppCategory::GamingCompat,
        title_zh: "gpu-screen-recorder 硬件录屏",
        title_en: "GPU Screen Recorder",
        desc_zh: "基于 GPU 硬编与低开销抓屏的高帧率录像与即时回放工具",
        desc_en: "Low-overhead hardware-accelerated screen recorder and instant replay utility",
        icon_name: "media-record",
        is_aur: false,
    },
    // Dev & Productivity
    CuratedAppSpec {
        package_name: "zed",
        category: CuratedAppCategory::DevProductivity,
        title_zh: "Zed 原生代码编辑器",
        title_en: "Zed Editor",
        desc_zh: "GPU 加速的高性能现代化原生代码编辑器",
        desc_en: "High-performance GPU-accelerated native code editor",
        icon_name: "zed",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "neovim",
        category: CuratedAppCategory::DevProductivity,
        title_zh: "Neovim 终端编辑器",
        title_en: "Neovim",
        desc_zh: "可扩展超高速终端文本编辑器，适合现代开发工作流",
        desc_en: "Hyperextensible Vim-based terminal editor for modern workflows",
        icon_name: "nvim",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "yazi",
        category: CuratedAppCategory::DevProductivity,
        title_zh: "Yazi 终端文件管理器",
        title_en: "Yazi",
        desc_zh: "极速异步终端文件管理器，支持图像与文件实时预览",
        desc_en: "Blazing fast async terminal file manager with rich media previews",
        icon_name: "utilities-terminal",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "code",
        category: CuratedAppCategory::DevProductivity,
        title_zh: "开源代码编辑器",
        title_en: "Code - OSS",
        desc_zh: "功能丰富的开源代码工作台，内置调试与海量扩展生态",
        desc_en: "Open-source code editor build with integrated debugging and extensions",
        icon_name: "visual-studio-code",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "alacritty",
        category: CuratedAppCategory::DevProductivity,
        title_zh: "Alacritty 终端模拟器",
        title_en: "Alacritty",
        desc_zh: "基于 OpenGL 的超低延迟硬件加速终端模拟器",
        desc_en: "GPU-accelerated low-latency OpenGL terminal emulator",
        icon_name: "Alacritty",
        is_aur: false,
    },
    // System Tools
    CuratedAppSpec {
        package_name: "gparted",
        category: CuratedAppCategory::SystemTools,
        title_zh: "磁盘分区工具",
        title_en: "GParted",
        desc_zh: "磁盘分区管理工具，支持分区调整、格式化与卷标管理",
        desc_en: "Graphical partition editor for resizing, formatting, and checking disks",
        icon_name: "gparted",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "btop",
        category: CuratedAppCategory::SystemTools,
        title_zh: "btop 系统资源监视器",
        title_en: "btop",
        desc_zh: "直观美观的终端 CPU、内存、磁盘与网络实时监控面板",
        desc_en: "Rich terminal monitor for CPU, memory, disks, network, and processes",
        icon_name: "utilities-system-monitor",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "nvtop",
        category: CuratedAppCategory::SystemTools,
        title_zh: "nvtop 显卡进程监视器",
        title_en: "nvtop",
        desc_zh: "跨厂商 GPU 占用、显存消耗与硬件进程实时监视器",
        desc_en: "Interactive GPU process and VRAM monitor for Intel, AMD, and NVIDIA",
        icon_name: "utilities-system-monitor",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "timeshift",
        category: CuratedAppCategory::SystemTools,
        title_zh: "系统快照还原工具",
        title_en: "Timeshift",
        desc_zh: "系统快照与一键回滚保护工具，降低系统升级风险",
        desc_en: "System snapshot and restore utility for safe Arch Linux upgrades",
        icon_name: "timeshift",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "baobab",
        category: CuratedAppCategory::SystemTools,
        title_zh: "磁盘空间分析器",
        title_en: "Disk Usage Analyzer (Baobab)",
        desc_zh: "可视化扫描目录空间占用，快速定位大文件与缓存",
        desc_en: "Graphical directory tree map analyzer for spotting large files",
        icon_name: "org.gnome.baobab",
        is_aur: false,
    },
];

/// Build the curated everyday software catalog using a caller-provided set of installed package names.
pub fn curated_app_store_catalog(installed_set: &HashSet<String>) -> Vec<CuratedAppEntry> {
    CURATED_APP_SPECS
        .iter()
        .map(|spec| CuratedAppEntry {
            package_name: spec.package_name.to_string(),
            category: spec.category,
            title_zh: spec.title_zh.to_string(),
            title_en: spec.title_en.to_string(),
            desc_zh: spec.desc_zh.to_string(),
            desc_en: spec.desc_en.to_string(),
            icon_name: spec.icon_name.to_string(),
            is_aur: spec.is_aur,
            installed: installed_set.contains(spec.package_name),
        })
        .collect()
}

/// Fast `<5ms`, zero-subprocess scan of installed package names from a pacman local DB directory
/// (e.g. `/var/lib/pacman/local`).
///
/// Why directory-name splitting instead of opening every `desc` file: pacman names every package
/// directory `<pkgname>-<pkgver>-<pkgrel>`, and neither `<pkgver>` nor `<pkgrel>` may contain `-`.
/// Splitting from the right twice extracts `<pkgname>` in a single `readdir` pass without 1000+ file opens.
pub fn probe_installed_package_names_in(local_db_root: &Path) -> HashSet<String> {
    let Ok(entries) = fs::read_dir(local_db_root) else {
        return HashSet::new();
    };
    let mut installed = HashSet::with_capacity(1400);
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|ft| ft.is_dir()) {
            continue;
        }
        let fname = entry.file_name();
        let Some(name_str) = fname.to_str() else {
            continue;
        };
        if let Some((prefix, _pkgrel)) = name_str.rsplit_once('-')
            && let Some((pkgname, _pkgver)) = prefix.rsplit_once('-')
            && !pkgname.is_empty()
        {
            installed.insert(pkgname.to_string());
        }
    }
    installed
}

/// Probe the curated everyday software catalog against an explicit pacman local DB directory.
pub fn probe_curated_app_store_in(local_db_root: &Path) -> Vec<CuratedAppEntry> {
    let installed = probe_installed_package_names_in(local_db_root);
    curated_app_store_catalog(&installed)
}

/// Probe the curated everyday software catalog against `/var/lib/pacman/local` in `<5ms` with
/// zero subprocess spawning.
pub fn probe_curated_app_store() -> Vec<CuratedAppEntry> {
    probe_curated_app_store_in(Path::new(PACMAN_LOCAL_DB_DIR))
}
