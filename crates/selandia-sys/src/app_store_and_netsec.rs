//! Universal `x86_64` Arch Linux Curated Everyday App Store, Live Repository & AUR Search,
//! Safe Pre-Snapshot System Upgrade, Live Listening Port Inspector, Real Host Firewall Rules,
//! User Account / Login Shell Management, and Login Greeter Wallpaper Sync (`selandia-sys`).
//!
//! - **Managed paths & protocols**:
//!   - Local pacman DB fast-scan (`/var/lib/pacman/local`) for `<5ms` zero-spawn installed checks.
//!   - Read-only `pacman -Ss`, `paru -Ss`, or `yay -Ss` search (`--color never`, strict flag-injection guard).
//!   - Privileged package operations via Polkit (`pkexec pacman -Syu --needed --noconfirm -- ...`,
//!     `pkexec pacman -Rn --noconfirm -- ...`, and optional `pkexec snapper -c root create` pre-upgrade).
//!   - Live socket inspection (`ss -H -tulpn`), unprivileged `/etc/ufw/{ufw.conf,user.rules,user6.rules}`
//!     & `firewall-cmd --list-ports` rule parsing, plus Polkit UFW/firewalld port mutations.
//!   - User account & greeter status (`/etc/passwd`, `/etc/shells`, `id -Gn`, `/etc/greetd/config.toml`,
//!     `/usr/share/backgrounds/selandia-greeter.jpg`), Polkit `chsh`, and `install -Dm0644`.
//! - **Explicitly does NOT touch**: GTK4/Libadwaita Studio UI files (`crates/selandia-studio/`),
//!   `crates/selandia-sys/src/system_ops/`, Niri KDL files, `/etc/sudoers`, or `/etc/shadow`.
//! - **Safety & fault-isolation boundaries**:
//!   - NEVER invokes `pacman -Sy <pkg>` partial upgrades or blind `pacman -Rns` cascade removals.
//!   - Blocks uninstallation of critical base/desktop packages (`is_protected_core_package`).
//!   - Never spawns `pkexec` during read-only probes; all subprocesses run with `LC_ALL=C`,
//!     `Stdin::null()`, `kill_on_drop(true)`, and strict bounded timeouts.
//!   - Degrades gracefully when `paru`, `yay`, `snapper`, `ss`, `ufw`, `firewall-cmd`, or `greetd`
//!     are absent or unprivileged on any `x86_64` Arch Linux derivative.

use std::collections::HashSet;
use std::env;
use std::ffi::CStr;
use std::fs;
use std::io::Read;
use std::net::IpAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::ptr;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::system_ops::{SystemOpsError, parse_ufw_conf_enabled, systemctl_is_active};
use crate::systemd_ctrl::parse_snapper_configs_json;

const PACMAN_LOCAL_DB_DIR: &str = "/var/lib/pacman/local";
const ETC_PASSWD_PATH: &str = "/etc/passwd";
const ETC_SHELLS_PATH: &str = "/etc/shells";
const UFW_CONF_PATH: &str = "/etc/ufw/ufw.conf";
const UFW_USER_RULES_V4_PATH: &str = "/etc/ufw/user.rules";
const UFW_USER_RULES_V6_PATH: &str = "/etc/ufw/user6.rules";
const SNAPPER_ROOT_CONFIG_PATH: &str = "/etc/snapper/configs/root";

/// Default `greetd` configuration file checked to detect whether `greetd` is configured.
pub const GREETD_CONFIG_PATH: &str = "/etc/greetd/config.toml";
/// Shared world-readable destination path for the synced login greeter wallpaper.
/// System-wide greeter backdrop destination readable by the unprivileged `greeter` user.
/// Matches `crates/selandia-greeter/src/config.rs::SYSTEM_WALLPAPER_BASES`
/// (`"/usr/share/backgrounds/selandia-greeter"` + `.jpg`).
pub const GREETER_BG_TARGET_PATH: &str = "/usr/share/backgrounds/selandia-greeter.jpg";
const LEGACY_GREETER_BG_TARGET_PATH: &str = "/usr/share/backgrounds/selandia-greeter-bg.jpg";

const SEARCH_TIMEOUT: Duration = Duration::from_secs(6);
const SS_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const SHORT_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const POLKIT_SHORT_TIMEOUT: Duration = Duration::from_secs(60);
const POLKIT_PACKAGE_OP_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_GREETER_WALLPAPER_BYTES: u64 = 128 * 1024 * 1024;
const MAX_OUTPUT_TAIL_LINES: usize = 32;
const MAX_OUTPUT_TAIL_BYTES: usize = 4096;

/// Critical base, kernel, desktop, and privilege packages protected from accidental uninstallation.
pub const PROTECTED_CORE_PACKAGES: &[&str] = &[
    "base",
    "linux",
    "linux-lts",
    "linux-zen",
    "glibc",
    "systemd",
    "systemd-libs",
    "pacman",
    "bash",
    "coreutils",
    "filesystem",
    "niri",
    "gtk4",
    "libadwaita",
    "polkit",
    "sudo",
    "grub",
    "networkmanager",
];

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

/// Result item returned by [`parse_pacman_ss_output`] and [`search_arch_packages`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoSearchResult {
    pub repo: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub installed: bool,
    pub is_aur: bool,
}

fn command_in_path(bin: &str) -> bool {
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| {
        let p = dir.join(bin);
        fs::metadata(&p).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
    })
}

fn strip_ansi_escapes(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for seq_ch in chars.by_ref() {
                if ('@'..='~').contains(&seq_ch) {
                    break;
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn is_valid_repo_prefix(repo: &str) -> bool {
    !repo.is_empty()
        && repo
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'_' | b'-'))
}

fn parse_pacman_ss_header_line(line: &str) -> Option<RepoSearchResult> {
    if line.is_empty() || line.starts_with(' ') || line.starts_with('\t') {
        return None;
    }
    let mut parts = line.split_whitespace();
    let repo_pkg = parts.next()?;
    let (repo, name) = repo_pkg.split_once('/')?;
    if !is_valid_repo_prefix(repo) || validate_arch_package_name(name).is_err() {
        return None;
    }

    let version = parts.next().unwrap_or("").to_string();
    let rest_lower = parts.collect::<Vec<_>>().join(" ").to_ascii_lowercase();
    let installed = rest_lower.contains("[installed]") || rest_lower.contains("[installed:");
    let is_aur = repo.eq_ignore_ascii_case("aur");

    Some(RepoSearchResult {
        repo: repo.to_string(),
        name: name.to_string(),
        version,
        description: String::new(),
        installed,
        is_aur,
    })
}

/// Parse standard 2-line `repo/name version [installed]\n    description` output produced by
/// `pacman -Ss`, `paru -Ss`, and `yay -Ss` (including size/vote brackets and `[Installed]` variants).
pub fn parse_pacman_ss_output(raw: &str) -> Vec<RepoSearchResult> {
    let cleaned = strip_ansi_escapes(raw);
    let mut results = Vec::new();
    let mut current: Option<RepoSearchResult> = None;

    for raw_line in cleaned.lines() {
        let line_no_cr = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line_no_cr.trim().is_empty() {
            if let Some(item) = current.take() {
                results.push(item);
            }
            continue;
        }
        if (line_no_cr.starts_with(' ') || line_no_cr.starts_with('\t'))
            && let Some(ref mut item) = current
        {
            let desc_piece = line_no_cr.trim();
            if !desc_piece.is_empty() {
                if !item.description.is_empty() {
                    item.description.push(' ');
                }
                item.description.push_str(desc_piece);
            }
            continue;
        }
        if let Some(header) = parse_pacman_ss_header_line(line_no_cr) {
            if let Some(prev) = current.take() {
                results.push(prev);
            }
            current = Some(header);
        } else if let Some(prev) = current.take() {
            results.push(prev);
        }
    }

    if let Some(last) = current.take() {
        results.push(last);
    }

    results
}

/// Validate a live package search query (non-empty, `<= 128` bytes, no leading `-` on any token,
/// and zero control characters).
pub fn validate_arch_search_query(query: &str) -> Result<Vec<String>, SystemOpsError> {
    let trimmed = query.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(SystemOpsError::Validation(
            "package search query must be between 1 and 128 characters".into(),
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(SystemOpsError::Validation(
            "package search query contains forbidden control characters".into(),
        ));
    }
    if trimmed.starts_with('-') {
        return Err(SystemOpsError::Validation(
            "package search query must not start with '-'".into(),
        ));
    }
    let terms: Vec<String> = trimmed
        .split_whitespace()
        .map(ToString::to_string)
        .collect();
    if terms.is_empty() || terms.iter().any(|t| t.starts_with('-')) {
        return Err(SystemOpsError::Validation(
            "package search terms must not start with '-'".into(),
        ));
    }
    Ok(terms)
}

async fn run_search_tool(
    bin: &str,
    terms: &[String],
) -> Result<(bool, i32, String, String), SystemOpsError> {
    let mut args = vec![
        "-Ss".to_string(),
        "--color".to_string(),
        "never".to_string(),
        "--".to_string(),
    ];
    args.extend(terms.iter().cloned());

    let mut cmd = Command::new(bin);
    cmd.args(&args)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .kill_on_drop(true);

    let out = tokio::time::timeout(SEARCH_TIMEOUT, cmd.output())
        .await
        .map_err(|_| {
            SystemOpsError::CommandFailed(format!("{bin} package search timed out after 6s"))
        })??;

    let code = out.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    Ok((out.status.success(), code, stdout, stderr))
}

/// Live Arch official repository & AUR package search (`6s` timeout).
///
/// Uses `paru -Ss` or `yay -Ss` when `include_aur` is true and an AUR helper is available,
/// falling back gracefully to `pacman -Ss` when no AUR helper is installed or AUR is unreachable.
pub async fn search_arch_packages(
    query: &str,
    include_aur: bool,
    limit: usize,
) -> Result<Vec<RepoSearchResult>, SystemOpsError> {
    let terms = validate_arch_search_query(query)?;
    if limit == 0 {
        return Ok(Vec::new());
    }

    let aur_bin = if include_aur {
        if command_in_path("paru") {
            Some("paru")
        } else if command_in_path("yay") {
            Some("yay")
        } else {
            None
        }
    } else {
        None
    };

    if let Some(helper) = aur_bin {
        match run_search_tool(helper, &terms).await {
            Ok((ok, code, stdout, stderr)) => {
                let mut parsed = parse_pacman_ss_output(&stdout);
                if !parsed.is_empty() {
                    parsed.truncate(limit);
                    return Ok(parsed);
                }
                // `pacman`/`paru`/`yay -Ss` exits with status 1 when 0 packages match.
                if ok || (code == 1 && stderr.is_empty()) {
                    return Ok(Vec::new());
                }
                // AUR helper failed (e.g. AUR offline): fall back gracefully to official `pacman -Ss`.
            }
            Err(_) => {
                // AUR helper timed out or errored: fall back gracefully to official `pacman -Ss`.
            }
        }
    }

    if !command_in_path("pacman") {
        return Err(SystemOpsError::CommandFailed(
            "pacman is not available in PATH".into(),
        ));
    }

    let (ok, code, stdout, stderr) = run_search_tool("pacman", &terms).await?;
    if !ok {
        if code == 1 && stderr.is_empty() {
            return Ok(Vec::new());
        }
        return Err(SystemOpsError::CommandFailed(if stderr.is_empty() {
            format!("pacman -Ss exited with status {code}")
        } else {
            stderr
        }));
    }

    let mut parsed = parse_pacman_ss_output(&stdout);
    parsed.truncate(limit);
    Ok(parsed)
}

/// Outcome returned after a privileged package installation, removal, or system upgrade.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageOpOutcome {
    pub success: bool,
    pub snapshot_created: Option<String>,
    pub summary: String,
    pub output_tail: String,
}

/// Strictly validate an Arch Linux package name (`[a-z0-9@._+-]`, non-empty, not starting with `-`,
/// length `<= 128`).
pub fn validate_arch_package_name(name: &str) -> Result<(), SystemOpsError> {
    if name.is_empty() || name.len() > 128 {
        return Err(SystemOpsError::Validation(format!(
            "invalid Arch package name '{name}': length must be 1..=128"
        )));
    }
    if name.starts_with('-') {
        return Err(SystemOpsError::Validation(format!(
            "invalid Arch package name '{name}': must not start with '-'"
        )));
    }
    if !name
        .bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'@' | b'.' | b'_' | b'+' | b'-'))
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid Arch package name '{name}': forbidden character (expected [a-z0-9@._+-])"
        )));
    }
    Ok(())
}

/// Return `true` if `name` is a protected core OS, kernel, desktop, or privilege package whose
/// uninstallation must be blocked to prevent rendering the Arch system unbootable or unusable.
pub fn is_protected_core_package(name: &str) -> bool {
    let trimmed = name.trim();
    PROTECTED_CORE_PACKAGES.contains(&trimmed)
}

fn validate_and_dedup_package_list(packages: &[String]) -> Result<Vec<String>, SystemOpsError> {
    let mut clean = Vec::with_capacity(packages.len());
    for raw in packages {
        validate_arch_package_name(raw)?;
        if !clean.iter().any(|existing| existing == raw) {
            clean.push(raw.clone());
        }
    }
    if clean.is_empty() {
        return Err(SystemOpsError::Validation(
            "at least one package name must be provided".into(),
        ));
    }
    Ok(clean)
}

/// Build the validated `pkexec` argument vector for official package installation:
/// `pacman -Syu --needed --noconfirm -- <pkgs...>` (never partial-upgrade `-Sy`).
pub fn build_polkit_install_packages_args(
    packages: &[String],
) -> Result<Vec<String>, SystemOpsError> {
    let clean = validate_and_dedup_package_list(packages)?;
    let mut args = vec![
        "pacman".to_string(),
        "-Syu".to_string(),
        "--needed".to_string(),
        "--noconfirm".to_string(),
        "--".to_string(),
    ];
    args.extend(clean);
    Ok(args)
}

/// Build the validated `pkexec` argument vector for safe package removal:
/// `pacman -Rn --noconfirm -- <pkgs...>` (strictly `-Rn`, never `-Rns`, blocking protected core packages).
pub fn build_polkit_uninstall_packages_args(
    packages: &[String],
) -> Result<Vec<String>, SystemOpsError> {
    let clean = validate_and_dedup_package_list(packages)?;
    for pkg in &clean {
        if is_protected_core_package(pkg) {
            return Err(SystemOpsError::PermissionDenied(format!(
                "refusing to uninstall protected core package '{pkg}'"
            )));
        }
    }
    let mut args = vec![
        "pacman".to_string(),
        "-Rn".to_string(),
        "--noconfirm".to_string(),
        "--".to_string(),
    ];
    args.extend(clean);
    Ok(args)
}

/// Build the `pkexec` argument vector for creating a pre-upgrade Snapper `root` snapshot.
pub fn build_polkit_snapper_pre_upgrade_args() -> Vec<String> {
    vec![
        "snapper".to_string(),
        "-c".to_string(),
        "root".to_string(),
        "create".to_string(),
        "--print-number".to_string(),
        "--description".to_string(),
        "Selandia Studio Pre-Upgrade".to_string(),
    ]
}

/// Build the `pkexec` argument vector for a full Arch system upgrade (`pacman -Syu --noconfirm`).
pub fn build_polkit_system_upgrade_args() -> Vec<String> {
    vec![
        "pacman".to_string(),
        "-Syu".to_string(),
        "--noconfirm".to_string(),
    ]
}

fn format_output_tail(stdout: &[u8], stderr: &[u8]) -> String {
    let out_s = strip_ansi_escapes(&String::from_utf8_lossy(stdout));
    let err_s = strip_ansi_escapes(&String::from_utf8_lossy(stderr));

    let mut combined = String::new();
    if !out_s.trim().is_empty() {
        combined.push_str(out_s.trim_end());
    }
    if !err_s.trim().is_empty() {
        if !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(err_s.trim_end());
    }

    let lines: Vec<&str> = combined.lines().collect();
    let start_idx = lines.len().saturating_sub(MAX_OUTPUT_TAIL_LINES);
    let tail_joined = lines[start_idx..].join("\n");
    if tail_joined.len() <= MAX_OUTPUT_TAIL_BYTES {
        return tail_joined;
    }

    // Clamp cleanly on a UTF-8 char boundary from the tail.
    let mut byte_start = tail_joined.len().saturating_sub(MAX_OUTPUT_TAIL_BYTES);
    while byte_start < tail_joined.len() && !tail_joined.is_char_boundary(byte_start) {
        byte_start += 1;
    }
    tail_joined[byte_start..].to_string()
}

fn is_polkit_auth_denial(code: i32, stderr: &str) -> bool {
    if matches!(code, 126 | 127) {
        return true;
    }
    let lower = stderr.to_ascii_lowercase();
    lower.contains("authentication cancelled")
        || lower.contains("authentication canceled")
        || lower.contains("authentication failed")
        || lower.contains("not authorized")
        || lower.contains("dismissed")
        || lower.contains("interactive authentication required")
}

struct CapturedCommandOutput {
    success: bool,
    code: i32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

async fn run_pkexec_captured(
    args: &[String],
    timeout: Duration,
    op_label: &str,
) -> Result<CapturedCommandOutput, SystemOpsError> {
    if !command_in_path("pkexec") {
        return Err(SystemOpsError::CommandFailed(
            "pkexec is not available for privileged system operations".into(),
        ));
    }

    let mut cmd = Command::new("pkexec");
    cmd.args(args)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .kill_on_drop(true);

    let out = tokio::time::timeout(timeout, cmd.output())
        .await
        .map_err(|_| {
            SystemOpsError::CommandFailed(format!(
                "timed out after {}s while running {op_label}",
                timeout.as_secs()
            ))
        })??;

    let code = out.status.code().unwrap_or(-1);
    let stderr_str = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() && is_polkit_auth_denial(code, &stderr_str) {
        return Err(SystemOpsError::PermissionDenied(
            "Polkit authentication cancelled or denied".into(),
        ));
    }

    Ok(CapturedCommandOutput {
        success: out.status.success(),
        code,
        stdout: out.stdout,
        stderr: out.stderr,
    })
}

async fn run_pkexec_strict(
    args: &[String],
    timeout: Duration,
    op_label: &str,
) -> Result<String, SystemOpsError> {
    let cap = run_pkexec_captured(args, timeout, op_label).await?;
    if !cap.success {
        let stderr = strip_ansi_escapes(&String::from_utf8_lossy(&cap.stderr))
            .trim()
            .to_string();
        let stdout = strip_ansi_escapes(&String::from_utf8_lossy(&cap.stdout))
            .trim()
            .to_string();
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("{op_label} exited with status {}", cap.code)
        };
        return Err(SystemOpsError::CommandFailed(detail));
    }
    Ok(String::from_utf8_lossy(&cap.stdout).trim().to_string())
}

/// Install official Arch packages via Polkit using `pkexec pacman -Syu --needed --noconfirm -- <pkgs>`
/// (never partial-upgrade `-Sy`), with a `600s` timeout.
pub async fn install_official_packages_via_polkit(
    packages: &[String],
) -> Result<PackageOpOutcome, SystemOpsError> {
    let args = build_polkit_install_packages_args(packages)?;
    if !command_in_path("pacman") {
        return Err(SystemOpsError::CommandFailed(
            "pacman is not available in PATH".into(),
        ));
    }
    let count = args.len().saturating_sub(5);
    let cap = run_pkexec_captured(
        &args,
        POLKIT_PACKAGE_OP_TIMEOUT,
        "pacman official package install",
    )
    .await?;
    let output_tail = format_output_tail(&cap.stdout, &cap.stderr);
    let summary = if cap.success {
        format!("Installed/synced {count} official package(s)")
    } else {
        format!("pacman install exited with status {}", cap.code)
    };
    Ok(PackageOpOutcome {
        success: cap.success,
        snapshot_created: None,
        summary,
        output_tail,
    })
}

/// Uninstall non-core Arch packages via Polkit using `pkexec pacman -Rn --noconfirm -- <pkgs>`
/// (strictly `-Rn`, never `-Rns`, and blocks all [`is_protected_core_package`] packages).
pub async fn uninstall_packages_via_polkit(
    packages: &[String],
) -> Result<PackageOpOutcome, SystemOpsError> {
    let args = build_polkit_uninstall_packages_args(packages)?;
    if !command_in_path("pacman") {
        return Err(SystemOpsError::CommandFailed(
            "pacman is not available in PATH".into(),
        ));
    }
    let count = args.len().saturating_sub(4);
    let cap = run_pkexec_captured(&args, POLKIT_PACKAGE_OP_TIMEOUT, "pacman package removal")
        .await?;
    let output_tail = format_output_tail(&cap.stdout, &cap.stderr);
    let summary = if cap.success {
        format!("Uninstalled {count} package(s) cleanly")
    } else {
        format!("pacman uninstall exited with status {}", cap.code)
    };
    Ok(PackageOpOutcome {
        success: cap.success,
        snapshot_created: None,
        summary,
        output_tail,
    })
}

async fn snapper_has_root_config() -> bool {
    if !command_in_path("snapper") {
        return false;
    }
    if let Ok(Ok(out)) = tokio::time::timeout(
        SHORT_PROBE_TIMEOUT,
        Command::new("snapper")
            .args(["--jsonout", "list-configs"])
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
        && out.status.success()
    {
        let configs = parse_snapper_configs_json(&String::from_utf8_lossy(&out.stdout));
        if configs.iter().any(|c| c == "root") {
            return true;
        }
    }
    // Fallback if `/etc/snapper/configs` requires root to read config contents but the file node exists.
    fs::metadata(SNAPPER_ROOT_CONFIG_PATH).is_ok()
}

/// Perform a full Arch Linux system upgrade (`pkexec pacman -Syu --noconfirm`), optionally creating
/// a Snapper `root` pre-upgrade snapshot first when `snapper` and a `root` config exist.
pub async fn run_safe_system_upgrade_via_polkit(
    create_snapper_snapshot: bool,
) -> Result<PackageOpOutcome, SystemOpsError> {
    if !command_in_path("pacman") {
        return Err(SystemOpsError::CommandFailed(
            "pacman is not available in PATH".into(),
        ));
    }

    let mut snapshot_created: Option<String> = None;
    if create_snapper_snapshot && snapper_has_root_config().await {
        let snap_args = build_polkit_snapper_pre_upgrade_args();
        let snap_num =
            run_pkexec_strict(&snap_args, POLKIT_SHORT_TIMEOUT, "snapper pre-upgrade snapshot")
                .await?;
        let trimmed = snap_num.trim();
        if !trimmed.is_empty() {
            snapshot_created = Some(trimmed.to_string());
        }
    }

    let upgrade_args = build_polkit_system_upgrade_args();
    let cap = run_pkexec_captured(
        &upgrade_args,
        POLKIT_PACKAGE_OP_TIMEOUT,
        "pacman full system upgrade",
    )
    .await?;
    let output_tail = format_output_tail(&cap.stdout, &cap.stderr);
    let summary = match (cap.success, snapshot_created.as_deref()) {
        (true, Some(id)) => {
            format!("Created Snapper root snapshot #{id} and completed system upgrade")
        }
        (true, None) => "Completed full system upgrade".to_string(),
        (false, Some(id)) => format!(
            "Created Snapper root snapshot #{id}, but system upgrade exited with status {}",
            cap.code
        ),
        (false, None) => format!("System upgrade exited with status {}", cap.code),
    };

    Ok(PackageOpOutcome {
        success: cap.success,
        snapshot_created,
        summary,
        output_tail,
    })
}

/// Active listening TCP/UDP socket parsed from `ss -H -tulpn`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListeningPortInfo {
    pub proto: String,
    pub local_addr: String,
    pub port: u16,
    pub process_name: String,
    pub pid: Option<u32>,
    pub is_public_bind: bool,
}

fn is_public_bind_addr(raw_addr: &str) -> bool {
    let trimmed = raw_addr.trim().trim_start_matches('[').trim_end_matches(']');
    let host = trimmed.split('%').next().unwrap_or(trimmed);
    if host.is_empty() || host == "*" || host == "0.0.0.0" || host == "::" {
        return true;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => !v4.is_loopback(),
            IpAddr::V6(v6) => {
                if v6.is_loopback() {
                    return false;
                }
                if let Some(mapped) = v6.to_ipv4_mapped() {
                    return !mapped.is_loopback();
                }
                true
            }
        };
    }
    !host.eq_ignore_ascii_case("localhost")
}

fn parse_ss_users_column(line: &str) -> (String, Option<u32>) {
    let Some(users_idx) = line.find("users:(") else {
        return (String::new(), None);
    };
    let tail = &line[users_idx + "users:(".len()..];

    let process_name = if let Some(q_start) = tail.find("(\"") {
        let after_q = &tail[q_start + 2..];
        if let Some(q_end) = after_q.find('"') {
            after_q[..q_end].to_string()
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    let pid = tail.find("pid=").and_then(|pid_pos| {
        let digits_start = &tail[pid_pos + 4..];
        let end = digits_start
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(digits_start.len());
        digits_start[..end].parse::<u32>().ok()
    });

    (process_name, pid)
}

/// Parse `ss -H -tulpn` (or headered `ss -tulpn`) output cleanly across IPv4, IPv6 (`[::]:22`,
/// `:::8080`), wildcard `*:<port>`, interface-scoped addresses (`0.0.0.0%waydroid0:67`), and
/// `users:(("sshd",pid=123,fd=4))` process metadata.
pub fn parse_ss_tulpn_output(raw: &str) -> Vec<ListeningPortInfo> {
    let mut out = Vec::new();
    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let mut cols = line.split_whitespace();
        let Some(netid) = cols.next() else {
            continue;
        };
        let proto = netid.to_ascii_lowercase();
        if proto != "tcp" && proto != "udp" {
            continue;
        }
        let _state = cols.next();
        let _recv_q = cols.next();
        let _send_q = cols.next();
        let Some(local_endpoint) = cols.next() else {
            continue;
        };
        let Some((addr_part, port_part)) = local_endpoint.rsplit_once(':') else {
            continue;
        };
        let Ok(port) = port_part.parse::<u16>() else {
            continue;
        };
        let local_addr = addr_part.to_string();
        let is_public_bind = is_public_bind_addr(&local_addr);
        let (process_name, pid) = parse_ss_users_column(line);

        out.push(ListeningPortInfo {
            proto,
            local_addr,
            port,
            process_name,
            pid,
            is_public_bind,
        });
    }
    out
}

/// Probe live listening TCP/UDP ports via `ss -H -tulpn` (`3s` timeout).
pub async fn probe_listening_ports() -> Vec<ListeningPortInfo> {
    if !command_in_path("ss") {
        return Vec::new();
    }
    let mut cmd = Command::new("ss");
    cmd.args(["-H", "-tulpn"])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .kill_on_drop(true);

    let Ok(Ok(out)) = tokio::time::timeout(SS_PROBE_TIMEOUT, cmd.output()).await else {
        return Vec::new();
    };
    if !out.status.success() && out.stdout.is_empty() {
        return Vec::new();
    }
    parse_ss_tulpn_output(&String::from_utf8_lossy(&out.stdout))
}

/// Host firewall implementation detected on the Arch Linux machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FirewallBackendKind {
    Ufw,
    Firewalld,
    None,
}

/// Individual host firewall port rule entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirewallPortRule {
    pub rule_num: Option<u32>,
    pub target: String,
    pub action: String,
    pub from: String,
}

/// Unified host firewall state and port rules snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirewallRulesSnapshot {
    pub backend: FirewallBackendKind,
    pub active: bool,
    pub rules: Vec<FirewallPortRule>,
}

fn split_ufw_rule_columns(rest: &str) -> Option<(String, String, String)> {
    const ACTIONS: &[&str] = &[
        "ALLOW IN",
        "DENY IN",
        "REJECT IN",
        "LIMIT IN",
        "ALLOW OUT",
        "DENY OUT",
        "REJECT OUT",
        "LIMIT OUT",
        "ALLOW FWD",
        "DENY FWD",
        "REJECT FWD",
        "LIMIT FWD",
        "ALLOW",
        "DENY",
        "REJECT",
        "LIMIT",
    ];

    // Strip optional trailing inline `# comment`.
    let clean = match rest.find(" #") {
        Some(idx) => rest[..idx].trim_end(),
        None => rest.trim(),
    };

    for &act in ACTIONS {
        let mut search_from = 0usize;
        while let Some(rel_idx) = clean[search_from..].find(act) {
            let idx = search_from + rel_idx;
            let after_idx = idx + act.len();
            let left_ok = idx > 0 && clean[..idx].ends_with(char::is_whitespace);
            let right_ok = after_idx == clean.len()
                || clean[after_idx..].starts_with(char::is_whitespace);
            if left_ok && right_ok {
                let target = clean[..idx].trim().to_string();
                let from = clean[after_idx..].trim().to_string();
                if !target.is_empty() {
                    return Some((target, act.to_string(), from));
                }
            }
            search_from = after_idx;
        }
    }

    // Fallback for uncommon actions (e.g. AUDIT) aligned by 2+ whitespace gaps.
    let cols: Vec<&str> = clean
        .split("  ")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if cols.len() >= 3 {
        return Some((
            cols[0].to_string(),
            cols[1].to_string(),
            cols[2..].join(" "),
        ));
    }
    None
}

/// Parse `ufw status numbered` output into a [`FirewallRulesSnapshot`].
pub fn parse_ufw_status_numbered(raw: &str) -> FirewallRulesSnapshot {
    let mut active = false;
    let mut rules = Vec::new();

    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(status_val) = line
            .strip_prefix("Status:")
            .or_else(|| line.strip_prefix("status:"))
        {
            let st = status_val.trim().to_ascii_lowercase();
            active = st == "active";
            continue;
        }
        if let Some(after_open) = line.strip_prefix('[')
            && let Some((num_str, rest)) = after_open.split_once(']')
            && let Ok(rule_num) = num_str.trim().parse::<u32>()
            && let Some((target, action, from)) = split_ufw_rule_columns(rest.trim())
        {
            rules.push(FirewallPortRule {
                rule_num: Some(rule_num),
                target,
                action,
                from,
            });
        }
    }

    FirewallRulesSnapshot {
        backend: FirewallBackendKind::Ufw,
        active,
        rules,
    }
}

fn parse_ufw_tuple_lines(raw: &str, is_v6: bool, next_num: &mut u32, out: &mut Vec<FirewallPortRule>) {
    for raw_line in raw.lines() {
        let line = raw_line.trim();
        let Some(tuple_body) = line.strip_prefix("### tuple ### ") else {
            continue;
        };
        let toks: Vec<&str> = tuple_body.split_whitespace().collect();
        if toks.len() < 6 {
            continue;
        }
        let action_spec = toks[0];
        let proto = toks[1];
        let dport = toks[2];
        let dst = toks[3];
        let _sport = toks[4];
        let src = toks[5];

        let mut iface_dir: Option<&str> = None;
        let mut iface_name: Option<&str> = None;
        for &tok in &toks[6..] {
            if tok.starts_with("comment=") {
                break;
            }
            if let Some(dev) = tok.strip_prefix("in_") {
                iface_dir = Some("IN");
                if !dev.is_empty() {
                    iface_name = Some(dev);
                }
            } else if let Some(dev) = tok.strip_prefix("out_") {
                iface_dir = Some("OUT");
                if !dev.is_empty() {
                    iface_name = Some(dev);
                }
            } else if tok == "in" {
                iface_dir = Some("IN");
            } else if tok == "out" {
                iface_dir = Some("OUT");
            }
        }

        let (base_action, is_route) = if let Some(rest) = action_spec.strip_prefix("route:") {
            (rest, true)
        } else {
            (action_spec, false)
        };
        let dir_label = if is_route {
            "FWD"
        } else {
            iface_dir.unwrap_or("IN")
        };
        let action = format!("{} {dir_label}", base_action.to_ascii_uppercase());

        let mut target = if dport == "any" {
            "Anywhere".to_string()
        } else if proto == "any" {
            dport.to_string()
        } else {
            format!("{dport}/{proto}")
        };
        if dst != "0.0.0.0/0" && dst != "::/0" && dst != "any" {
            if target == "Anywhere" {
                target = dst.to_string();
            } else {
                target = format!("{dst} {target}");
            }
        }
        if let Some(dev) = iface_name {
            target.push_str(&format!(" on {dev}"));
        }
        if is_v6 {
            target.push_str(" (v6)");
        }

        let from = if src == "0.0.0.0/0" || src == "::/0" || src == "any" {
            if is_v6 {
                "Anywhere (v6)".to_string()
            } else {
                "Anywhere".to_string()
            }
        } else {
            src.to_string()
        };

        out.push(FirewallPortRule {
            rule_num: Some(*next_num),
            target,
            action,
            from,
        });
        *next_num = next_num.saturating_add(1);
    }
}

/// Parse unprivileged world-readable `/etc/ufw/user.rules` and `/etc/ufw/user6.rules`
/// `### tuple ###` headers in exact `ufw status numbered` ordering (IPv4 first, then IPv6).
pub fn parse_ufw_user_rules(
    v4_raw: &str,
    v6_raw: &str,
    active: bool,
) -> FirewallRulesSnapshot {
    let mut rules = Vec::new();
    let mut next_num = 1_u32;
    parse_ufw_tuple_lines(v4_raw, false, &mut next_num, &mut rules);
    parse_ufw_tuple_lines(v6_raw, true, &mut next_num, &mut rules);
    FirewallRulesSnapshot {
        backend: FirewallBackendKind::Ufw,
        active,
        rules,
    }
}

/// Parse `firewall-cmd --list-ports` whitespace-separated output (e.g. `"22/tcp 443/tcp"`).
pub fn parse_firewalld_list_ports(raw: &str) -> Vec<FirewallPortRule> {
    raw.split_whitespace()
        .filter(|tok| {
            if let Some((port, proto)) = tok.split_once('/') {
                !port.is_empty() && !proto.is_empty()
            } else {
                false
            }
        })
        .map(|tok| FirewallPortRule {
            rule_num: None,
            target: tok.to_string(),
            action: "ALLOW".to_string(),
            from: "Anywhere".to_string(),
        })
        .collect()
}

fn detect_firewall_backend_sync(firewalld_active: bool) -> FirewallBackendKind {
    let has_ufw = command_in_path("ufw");
    let has_firewalld = command_in_path("firewalld")
        || command_in_path("firewall-cmd")
        || Path::new("/usr/lib/systemd/system/firewalld.service").is_file();

    if has_firewalld && firewalld_active {
        FirewallBackendKind::Firewalld
    } else if has_ufw {
        FirewallBackendKind::Ufw
    } else if has_firewalld && command_in_path("systemctl") {
        FirewallBackendKind::Firewalld
    } else {
        FirewallBackendKind::None
    }
}

/// Read-only probe of the host firewall backend (`UFW`, `firewalld`, or `None`), active state,
/// and configured port rules without ever triggering a Polkit elevation prompt.
pub async fn probe_firewall_rules() -> FirewallRulesSnapshot {
    let (ufw_svc, firewalld_svc) = tokio::join!(
        systemctl_is_active("ufw.service", false),
        systemctl_is_active("firewalld.service", false),
    );
    let backend = detect_firewall_backend_sync(firewalld_svc);

    match backend {
        FirewallBackendKind::None => FirewallRulesSnapshot {
            backend: FirewallBackendKind::None,
            active: false,
            rules: Vec::new(),
        },
        FirewallBackendKind::Firewalld => {
            let mut rules = Vec::new();
            if firewalld_svc
                && command_in_path("firewall-cmd")
                && let Ok(Ok(out)) = tokio::time::timeout(
                    SHORT_PROBE_TIMEOUT,
                    Command::new("firewall-cmd")
                        .arg("--list-ports")
                        .env("LC_ALL", "C")
                        .stdin(Stdio::null())
                        .kill_on_drop(true)
                        .output(),
                )
                .await
                && out.status.success()
            {
                rules = parse_firewalld_list_ports(&String::from_utf8_lossy(&out.stdout));
            }
            FirewallRulesSnapshot {
                backend: FirewallBackendKind::Firewalld,
                active: firewalld_svc,
                rules,
            }
        }
        FirewallBackendKind::Ufw => {
            // SAFETY: `geteuid()` is thread-safe and infallible.
            let is_root = unsafe { libc::geteuid() } == 0;
            if is_root
                && command_in_path("ufw")
                && let Ok(Ok(out)) = tokio::time::timeout(
                    SHORT_PROBE_TIMEOUT,
                    Command::new("ufw")
                        .args(["status", "numbered"])
                        .env("LC_ALL", "C")
                        .stdin(Stdio::null())
                        .kill_on_drop(true)
                        .output(),
                )
                .await
                && out.status.success()
            {
                return parse_ufw_status_numbered(&String::from_utf8_lossy(&out.stdout));
            }

            // Unprivileged path: read world-readable `/etc/ufw/ufw.conf` + `user.rules`/`user6.rules`.
            tokio::task::spawn_blocking(move || {
                let conf_enabled = parse_ufw_conf_enabled(Path::new(UFW_CONF_PATH));
                let active = ufw_svc && conf_enabled.unwrap_or(true);
                let v4_raw = fs::read_to_string(UFW_USER_RULES_V4_PATH).unwrap_or_default();
                let v6_raw = fs::read_to_string(UFW_USER_RULES_V6_PATH).unwrap_or_default();
                parse_ufw_user_rules(&v4_raw, &v6_raw, active)
            })
            .await
            .unwrap_or(FirewallRulesSnapshot {
                backend: FirewallBackendKind::Ufw,
                active: ufw_svc,
                rules: Vec::new(),
            })
        }
    }
}

/// Validate firewall port/protocol and build exact `pkexec` arguments for the target backend.
pub fn build_apply_firewall_port_rule_args(
    backend: FirewallBackendKind,
    port: u16,
    proto: &str,
    allow: bool,
) -> Result<Vec<String>, SystemOpsError> {
    if port == 0 {
        return Err(SystemOpsError::Validation(
            "firewall port must be between 1 and 65535".into(),
        ));
    }
    if !matches!(proto, "tcp" | "udp") {
        return Err(SystemOpsError::Validation(format!(
            "invalid firewall protocol '{proto}' (expected 'tcp' or 'udp')"
        )));
    }

    let spec = format!("{port}/{proto}");
    match backend {
        FirewallBackendKind::Ufw => Ok(vec![
            "ufw".to_string(),
            if allow { "allow" } else { "deny" }.to_string(),
            spec,
        ]),
        FirewallBackendKind::Firewalld => {
            let flag = if allow {
                format!("--add-port={spec}")
            } else {
                format!("--remove-port={spec}")
            };
            Ok(vec![
                "/usr/bin/sh".to_string(),
                "-ec".to_string(),
                "firewall-cmd --permanent \"$1\" && firewall-cmd --reload".to_string(),
                "selandia-firewalld".to_string(),
                flag,
            ])
        }
        FirewallBackendKind::None => Err(SystemOpsError::CommandFailed(
            "neither ufw nor firewalld is installed on this system".into(),
        )),
    }
}

/// Build validated `pkexec` arguments for deleting a numbered UFW firewall rule.
pub fn build_delete_ufw_rule_args(rule_num: u32) -> Result<Vec<String>, SystemOpsError> {
    if rule_num == 0 {
        return Err(SystemOpsError::Validation(
            "UFW rule number must be >= 1".into(),
        ));
    }
    Ok(vec![
        "ufw".to_string(),
        "--force".to_string(),
        "delete".to_string(),
        rule_num.to_string(),
    ])
}

/// Apply or deny a host firewall port rule (`port >= 1`, `proto` in `["tcp", "udp"]`) via Polkit,
/// supporting both `ufw` and `firewalld` dynamically.
pub async fn apply_firewall_port_rule_via_polkit(
    port: u16,
    proto: &str,
    allow: bool,
) -> Result<(), SystemOpsError> {
    let firewalld_svc = systemctl_is_active("firewalld.service", false).await;
    let backend = detect_firewall_backend_sync(firewalld_svc);
    let args = build_apply_firewall_port_rule_args(backend, port, proto, allow)?;
    run_pkexec_strict(&args, POLKIT_SHORT_TIMEOUT, "firewall port rule update").await?;
    Ok(())
}

/// Delete a numbered UFW firewall rule (`pkexec ufw --force delete <rule_num>`).
pub async fn delete_ufw_rule_via_polkit(rule_num: u32) -> Result<(), SystemOpsError> {
    let args = build_delete_ufw_rule_args(rule_num)?;
    if !command_in_path("ufw") {
        return Err(SystemOpsError::CommandFailed(
            "ufw is not installed on this system".into(),
        ));
    }
    run_pkexec_strict(&args, POLKIT_SHORT_TIMEOUT, "ufw delete rule").await?;
    Ok(())
}

/// Active desktop user account, shell, group membership, and login greeter sync summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserAccountInfo {
    pub username: String,
    pub uid: u32,
    pub real_name: String,
    pub login_shell: String,
    pub available_shells: Vec<String>,
    pub groups: Vec<String>,
    pub is_admin_wheel: bool,
    pub greetd_installed: bool,
    pub greeter_bg_synced: bool,
}

/// Parse `/etc/shells` into deduplicated absolute shell executable paths, ignoring comments and
/// blank lines.
pub fn parse_etc_shells(raw: &str) -> Vec<String> {
    let mut shells = Vec::new();
    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if !line.starts_with('/')
            || line.chars().any(char::is_whitespace)
            || line.chars().any(char::is_control)
        {
            continue;
        }
        if !shells.iter().any(|existing| existing == line) {
            shells.push(line.to_string());
        }
    }
    shells
}

/// Parse `(username, real_name, login_shell)` for `target_uid` from `/etc/passwd` text.
pub fn parse_etc_passwd_for_uid(raw: &str, target_uid: u32) -> Option<(String, String, String)> {
    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split(':').collect();
        if fields.len() < 7 {
            continue;
        }
        let Ok(uid) = fields[2].trim().parse::<u32>() else {
            continue;
        };
        if uid != target_uid {
            continue;
        }
        let username = fields[0].trim().to_string();
        let gecos = fields[4].split(',').next().unwrap_or("").trim();
        let real_name = if gecos.is_empty() {
            username.clone()
        } else {
            gecos.to_string()
        };
        let login_shell = fields[6].trim().to_string();
        return Some((username, real_name, login_shell));
    }
    None
}

fn lookup_pwuid_libc(target_uid: u32) -> Option<(String, String, String)> {
    let mut pwd = libc::passwd {
        pw_name: ptr::null_mut(),
        pw_passwd: ptr::null_mut(),
        pw_uid: 0,
        pw_gid: 0,
        pw_gecos: ptr::null_mut(),
        pw_dir: ptr::null_mut(),
        pw_shell: ptr::null_mut(),
    };
    let mut result: *mut libc::passwd = ptr::null_mut();
    let mut buf = vec![0_u8; 4096];

    // SAFETY: `pwd`, `buf`, and `result` are valid writable buffers for `libc::getpwuid_r`.
    let rc = unsafe {
        libc::getpwuid_r(
            target_uid,
            &raw mut pwd,
            buf.as_mut_ptr().cast::<libc::c_char>(),
            buf.len(),
            &raw mut result,
        )
    };
    if rc != 0 || result.is_null() || pwd.pw_name.is_null() {
        return None;
    }

    // SAFETY: Non-null pointers inside `pwd` point into `buf` as NUL-terminated C strings.
    let username = unsafe { CStr::from_ptr(pwd.pw_name) }
        .to_string_lossy()
        .into_owned();
    let gecos = if pwd.pw_gecos.is_null() {
        String::new()
    } else {
        // SAFETY: Non-null `pw_gecos` is NUL-terminated in `buf`.
        unsafe { CStr::from_ptr(pwd.pw_gecos) }
            .to_string_lossy()
            .split(',')
            .next()
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let login_shell = if pwd.pw_shell.is_null() {
        String::new()
    } else {
        // SAFETY: Non-null `pw_shell` is NUL-terminated in `buf`.
        unsafe { CStr::from_ptr(pwd.pw_shell) }
            .to_string_lossy()
            .into_owned()
    };

    let real_name = if gecos.is_empty() {
        username.clone()
    } else {
        gecos
    };
    Some((username, real_name, login_shell))
}

/// Read-only probe of current user account metadata, login shell, `/etc/shells`, groups (`id -Gn`),
/// `greetd` presence, and greeter wallpaper sync status.
pub async fn probe_user_account_info() -> UserAccountInfo {
    let fs_fut = tokio::task::spawn_blocking(|| {
        // SAFETY: `getuid()` is thread-safe and infallible.
        let uid = unsafe { libc::getuid() };
        let passwd_info = fs::read_to_string(ETC_PASSWD_PATH)
            .ok()
            .and_then(|raw| parse_etc_passwd_for_uid(&raw, uid))
            .or_else(|| lookup_pwuid_libc(uid))
            .unwrap_or_else(|| {
                let fallback_user = env::var("USER").unwrap_or_else(|_| "user".to_string());
                let fallback_shell = env::var("SHELL").unwrap_or_else(|_| "/bin/bash".to_string());
                (fallback_user.clone(), fallback_user, fallback_shell)
            });

        let available_shells: Vec<String> = fs::read_to_string(ETC_SHELLS_PATH)
            .map(|raw| parse_etc_shells(&raw))
            .unwrap_or_default()
            .into_iter()
            .filter(|s| Path::new(s).is_file())
            .collect();

        let greetd_installed =
            Path::new(GREETD_CONFIG_PATH).is_file() || command_in_path("greetd");
        let greeter_bg_synced = [GREETER_BG_TARGET_PATH, LEGACY_GREETER_BG_TARGET_PATH]
            .iter()
            .any(|p| fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() > 0));

        (
            uid,
            passwd_info,
            available_shells,
            greetd_installed,
            greeter_bg_synced,
        )
    });

    let groups_fut = async {
        if !command_in_path("id") {
            return Vec::new();
        }
        let Ok(Ok(out)) = tokio::time::timeout(
            SHORT_PROBE_TIMEOUT,
            Command::new("id")
                .arg("-Gn")
                .env("LC_ALL", "C")
                .stdin(Stdio::null())
                .kill_on_drop(true)
                .output(),
        )
        .await
        else {
            return Vec::new();
        };
        if !out.status.success() {
            return Vec::new();
        }
        String::from_utf8_lossy(&out.stdout)
            .split_whitespace()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
    };

    let (fs_res, groups) = tokio::join!(fs_fut, groups_fut);
    let (uid, (username, real_name, login_shell), available_shells, greetd_installed, greeter_bg_synced) =
        fs_res.unwrap_or_else(|_| {
            (
                1000,
                ("user".to_string(), "user".to_string(), "/bin/bash".to_string()),
                Vec::new(),
                false,
                false,
            )
        });
    let is_admin_wheel = groups.iter().any(|g| g == "wheel" || g == "sudo");

    UserAccountInfo {
        username,
        uid,
        real_name,
        login_shell,
        available_shells,
        groups,
        is_admin_wheel,
        greetd_installed,
        greeter_bg_synced,
    }
}

/// Strictly validate a POSIX Unix account username.
pub fn validate_posix_username(username: &str) -> Result<(), SystemOpsError> {
    if username.is_empty() || username.len() > 32 {
        return Err(SystemOpsError::Validation(
            "username must be between 1 and 32 characters".into(),
        ));
    }
    if username.starts_with('-') || username == "." || username == ".." {
        return Err(SystemOpsError::Validation(format!(
            "invalid username '{username}'"
        )));
    }
    if !username
        .bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-' | b'.'))
    {
        return Err(SystemOpsError::Validation(format!(
            "username '{username}' contains forbidden characters"
        )));
    }
    Ok(())
}

/// Validate `(username, shell_path)` against `allowed_shells` and build the `chsh` argument list.
pub fn build_chsh_args_with_shells(
    username: &str,
    shell_path: &str,
    allowed_shells: &[String],
    require_shell_file: bool,
) -> Result<Vec<String>, SystemOpsError> {
    validate_posix_username(username)?;
    if shell_path.is_empty()
        || shell_path.len() > 256
        || !shell_path.starts_with('/')
        || shell_path.chars().any(char::is_whitespace)
        || shell_path.chars().any(char::is_control)
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid login shell path '{shell_path}'"
        )));
    }
    if !allowed_shells.iter().any(|s| s == shell_path) {
        return Err(SystemOpsError::Validation(format!(
            "shell '{shell_path}' is not listed in /etc/shells"
        )));
    }
    if require_shell_file {
        let meta = fs::metadata(shell_path).map_err(|_| {
            SystemOpsError::Validation(format!("login shell '{shell_path}' does not exist"))
        })?;
        if !meta.is_file() || (meta.permissions().mode() & 0o111) == 0 {
            return Err(SystemOpsError::Validation(format!(
                "login shell '{shell_path}' is not an executable file"
            )));
        }
    }
    Ok(vec![
        "chsh".to_string(),
        "-s".to_string(),
        shell_path.to_string(),
        username.to_string(),
    ])
}

/// Switch `username`'s login shell via `pkexec chsh -s <shell_path> <username>`, validating both
/// the username and that `shell_path` exists and is listed in `/etc/shells`.
pub async fn set_user_login_shell_via_polkit(
    username: &str,
    shell_path: &str,
) -> Result<(), SystemOpsError> {
    let shells_raw = fs::read_to_string(ETC_SHELLS_PATH)?;
    let allowed = parse_etc_shells(&shells_raw);
    let args = build_chsh_args_with_shells(username, shell_path, &allowed, true)?;
    if !command_in_path("chsh") {
        return Err(SystemOpsError::CommandFailed(
            "chsh is not available in PATH".into(),
        ));
    }
    run_pkexec_strict(&args, POLKIT_SHORT_TIMEOUT, "chsh login shell").await?;
    Ok(())
}

/// Validate that `image_path` is a regular, readable image file (`png`, `jpg`, `jpeg`, `webp`).
pub fn validate_greeter_wallpaper_source(image_path: &Path) -> Result<PathBuf, SystemOpsError> {
    let raw_str = image_path.to_string_lossy();
    if raw_str.is_empty() || raw_str.chars().any(char::is_control) {
        return Err(SystemOpsError::Validation(
            "greeter wallpaper path is empty or contains control characters".into(),
        ));
    }
    let ext = image_path
        .extension()
        .and_then(|e| e.to_str())
        .ok_or_else(|| {
            SystemOpsError::Validation("greeter wallpaper must have a png/jpg/jpeg/webp extension".into())
        })?;
    if !matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp"
    ) {
        return Err(SystemOpsError::Validation(format!(
            "unsupported greeter wallpaper format '.{ext}' (expected png, jpg, jpeg, or webp)"
        )));
    }

    let meta = fs::metadata(image_path).map_err(|e| {
        SystemOpsError::Validation(format!(
            "greeter wallpaper '{}' is not accessible: {e}",
            image_path.display()
        ))
    })?;
    if !meta.is_file() {
        return Err(SystemOpsError::Validation(format!(
            "greeter wallpaper '{}' is not a regular file",
            image_path.display()
        )));
    }
    if meta.len() == 0 || meta.len() > MAX_GREETER_WALLPAPER_BYTES {
        return Err(SystemOpsError::Validation(format!(
            "greeter wallpaper '{}' has invalid size ({} bytes)",
            image_path.display(),
            meta.len()
        )));
    }

    let mut f = fs::File::open(image_path).map_err(|e| {
        SystemOpsError::Validation(format!(
            "greeter wallpaper '{}' is not readable: {e}",
            image_path.display()
        ))
    })?;
    let mut probe = [0_u8; 16];
    let n = f.read(&mut probe).map_err(|e| {
        SystemOpsError::Validation(format!(
            "failed reading greeter wallpaper '{}': {e}",
            image_path.display()
        ))
    })?;
    if n == 0 {
        return Err(SystemOpsError::Validation(
            "greeter wallpaper file is empty".into(),
        ));
    }

    let canonical = fs::canonicalize(image_path).unwrap_or_else(|_| image_path.to_path_buf());
    Ok(canonical)
}

/// Build the `pkexec` `install -Dm0644` argument list targeting [`GREETER_BG_TARGET_PATH`].
pub fn build_greeter_wallpaper_install_args(validated_src: &Path) -> Vec<String> {
    vec![
        "install".to_string(),
        "-Dm0644".to_string(),
        validated_src.to_string_lossy().into_owned(),
        GREETER_BG_TARGET_PATH.to_string(),
    ]
}

/// Sync a user wallpaper image (`png`/`jpg`/`jpeg`/`webp`) to the world-readable system greeter
/// backdrop [`GREETER_BG_TARGET_PATH`] via `pkexec install -Dm0644`.
pub async fn sync_wallpaper_to_greeter_via_polkit(
    image_path: &Path,
) -> Result<PathBuf, SystemOpsError> {
    let validated_src = validate_greeter_wallpaper_source(image_path)?;
    if !command_in_path("install") {
        return Err(SystemOpsError::CommandFailed(
            "install binary is not available in PATH".into(),
        ));
    }
    let args = build_greeter_wallpaper_install_args(&validated_src);
    run_pkexec_strict(&args, POLKIT_SHORT_TIMEOUT, "sync greeter wallpaper").await?;
    Ok(PathBuf::from(GREETER_BG_TARGET_PATH))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(label: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(1);
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let dir = env::temp_dir().join(format!(
                "selandia-appstore-netsec-{label}-{}-{nanos}-{seq}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn curated_app_store_catalog_and_local_pacman_dir_probe_work() {
        // Every category has non-empty pure labels and curated apps populate all 6 categories.
        for cat in CuratedAppCategory::ALL {
            assert!(!cat.label(true).is_empty());
            assert!(!cat.label(false).is_empty());
        }

        let installed = HashSet::from([
            "firefox".to_string(),
            "gpu-screen-recorder".to_string(),
            "libreoffice-fresh".to_string(),
        ]);
        let catalog = curated_app_store_catalog(&installed);
        assert!(catalog.len() >= 28);
        for cat in CuratedAppCategory::ALL {
            assert!(
                catalog.iter().any(|e| e.category == cat),
                "missing curated apps for category {cat:?}"
            );
        }
        assert!(catalog.iter().find(|e| e.package_name == "firefox").unwrap().installed);
        assert!(
            catalog
                .iter()
                .find(|e| e.package_name == "gpu-screen-recorder")
                .unwrap()
                .installed
        );
        assert!(!catalog.iter().find(|e| e.package_name == "gimp").unwrap().installed);

        // Verify zero-spawn `/var/lib/pacman/local` directory scanner parses hyphenated names cleanly.
        let tmp = TempDirGuard::new("pacman-local");
        fs::create_dir_all(tmp.0.join("firefox-162.0.1-2")).unwrap();
        fs::create_dir_all(tmp.0.join("gpu-screen-recorder-r1329.ab12-1")).unwrap();
        fs::create_dir_all(tmp.0.join("libreoffice-fresh-26.2.1-1")).unwrap();
        fs::write(tmp.0.join("ALPM_DB_VERSION"), "9\n").unwrap();

        let probed = probe_curated_app_store_in(&tmp.0);
        assert!(probed.iter().find(|e| e.package_name == "firefox").unwrap().installed);
        assert!(
            probed
                .iter()
                .find(|e| e.package_name == "gpu-screen-recorder")
                .unwrap()
                .installed
        );
        assert!(
            probed
                .iter()
                .find(|e| e.package_name == "libreoffice-fresh")
                .unwrap()
                .installed
        );
        assert!(!probed.iter().find(|e| e.package_name == "steam").unwrap().installed);
    }

    #[test]
    fn parse_pacman_ss_output_handles_pacman_paru_and_yay_formats() {
        let sample = "\
\x1b[1;35mextra/\x1b[0m\x1b[1mniri\x1b[0m \x1b[32m26.04-1\x1b[0m [6.37 MiB 24.87 MiB] [installed]
    A scrollable-tiling Wayland compositor
extra/firefox 162.0.1-2
    Fast, Private & Safe Web Browser
extra/oniri 1.3.11-1 (wayland-tools) [installed: 1.3.10-1]
    Automatically maximizes the only window
aur/ashell 0.12.1-1 [+21 ~1.45]
    A ready to go Wayland status bar
aur/zen-browser-bin 1.12b-1 [+300 ~4.10] [Installed]
    Performance oriented Firefox fork
";
        let parsed = parse_pacman_ss_output(sample);
        assert_eq!(parsed.len(), 5);

        assert_eq!(parsed[0].repo, "extra");
        assert_eq!(parsed[0].name, "niri");
        assert_eq!(parsed[0].version, "26.04-1");
        assert!(parsed[0].installed);
        assert!(!parsed[0].is_aur);
        assert_eq!(parsed[0].description, "A scrollable-tiling Wayland compositor");

        assert_eq!(parsed[1].name, "firefox");
        assert!(!parsed[1].installed);
        assert!(!parsed[1].is_aur);

        assert_eq!(parsed[2].name, "oniri");
        assert!(parsed[2].installed);

        assert_eq!(parsed[3].repo, "aur");
        assert_eq!(parsed[3].name, "ashell");
        assert!(parsed[3].is_aur);
        assert!(!parsed[3].installed);

        assert_eq!(parsed[4].repo, "aur");
        assert_eq!(parsed[4].name, "zen-browser-bin");
        assert!(parsed[4].is_aur);
        assert!(parsed[4].installed);
    }

    #[test]
    fn package_validation_protected_core_and_polkit_arg_builders_enforce_guards() {
        assert!(validate_arch_package_name("firefox").is_ok());
        assert!(validate_arch_package_name("gtk4").is_ok());
        assert!(validate_arch_package_name("ttf-noto-cjk+extra_1.0@test").is_ok());

        for bad in ["", "-Syu", "--noconfirm", "Firefox", "foo;rm", "foo/bar", "a b"] {
            assert!(
                validate_arch_package_name(bad).is_err(),
                "expected invalid package name rejection for {bad:?}"
            );
        }
        assert!(validate_arch_package_name(&"a".repeat(129)).is_err());

        for bad_q in ["", "   ", "-Ss", "--help", "foo -x", "foo\nbar", "bad\0"] {
            assert!(
                validate_arch_search_query(bad_q).is_err(),
                "expected search query rejection for {bad_q:?}"
            );
        }
        assert_eq!(
            validate_arch_search_query("screen recorder").unwrap(),
            vec!["screen", "recorder"]
        );

        for core in [
            "base",
            "linux",
            "linux-lts",
            "linux-zen",
            "glibc",
            "systemd",
            "systemd-libs",
            "pacman",
            "bash",
            "coreutils",
            "filesystem",
            "niri",
            "gtk4",
            "libadwaita",
            "polkit",
            "sudo",
            "grub",
            "networkmanager",
        ] {
            assert!(is_protected_core_package(core), "{core} must be protected");
        }
        assert!(!is_protected_core_package("firefox"));
        assert!(!is_protected_core_package("gimp"));

        let install_args =
            build_polkit_install_packages_args(&["firefox".into(), "gimp".into(), "firefox".into()])
                .unwrap();
        assert_eq!(
            install_args,
            vec!["pacman", "-Syu", "--needed", "--noconfirm", "--", "firefox", "gimp"]
        );
        assert!(!install_args.iter().any(|a| a == "-Sy"));

        assert!(build_polkit_uninstall_packages_args(&["linux-zen".into()]).is_err());
        assert!(build_polkit_uninstall_packages_args(&["niri".into()]).is_err());
        let rm_args = build_polkit_uninstall_packages_args(&["gimp".into()]).unwrap();
        assert_eq!(rm_args, vec!["pacman", "-Rn", "--noconfirm", "--", "gimp"]);
        assert!(!rm_args.iter().any(|a| a.contains("-Rns")));

        assert_eq!(
            build_polkit_snapper_pre_upgrade_args(),
            vec![
                "snapper",
                "-c",
                "root",
                "create",
                "--print-number",
                "--description",
                "Selandia Studio Pre-Upgrade"
            ]
        );
        assert_eq!(
            build_polkit_system_upgrade_args(),
            vec!["pacman", "-Syu", "--noconfirm"]
        );
    }

    #[test]
    fn parse_ss_tulpn_output_handles_ipv4_ipv6_wildcard_and_process_metadata() {
        let sample = "\
Netid State  Recv-Q Send-Q Local Address:Port Peer Address:Port Process
tcp   LISTEN 0      128    [::]:22            [::]:*            users:((\"sshd\",pid=123,fd=4))
tcp   LISTEN 0      512    127.0.0.1:39277    0.0.0.0:*         users:((\"Web Content\",pid=999,fd=3))
tcp   LISTEN 0      128    [::1]:631          [::]:*            users:((\"cupsd\",pid=456,fd=7))
udp   UNCONN 0      0      *:27036            *:*               users:((\"steam\",pid=370220,fd=130))
udp   UNCONN 0      0      0.0.0.0%waydroid0:67 0.0.0.0:*
tcp   LISTEN 0      128    :::8080            :::*
";
        let ports = parse_ss_tulpn_output(sample);
        assert_eq!(ports.len(), 6);

        assert_eq!(ports[0].proto, "tcp");
        assert_eq!(ports[0].local_addr, "[::]");
        assert_eq!(ports[0].port, 22);
        assert_eq!(ports[0].process_name, "sshd");
        assert_eq!(ports[0].pid, Some(123));
        assert!(ports[0].is_public_bind);

        assert_eq!(ports[1].local_addr, "127.0.0.1");
        assert_eq!(ports[1].port, 39277);
        assert_eq!(ports[1].process_name, "Web Content");
        assert_eq!(ports[1].pid, Some(999));
        assert!(!ports[1].is_public_bind);

        assert_eq!(ports[2].local_addr, "[::1]");
        assert_eq!(ports[2].port, 631);
        assert!(!ports[2].is_public_bind);

        assert_eq!(ports[3].proto, "udp");
        assert_eq!(ports[3].local_addr, "*");
        assert_eq!(ports[3].port, 27036);
        assert!(ports[3].is_public_bind);

        assert_eq!(ports[4].port, 67);
        assert_eq!(ports[4].process_name, "");
        assert_eq!(ports[4].pid, None);
        assert!(ports[4].is_public_bind);

        assert_eq!(ports[5].local_addr, "::");
        assert_eq!(ports[5].port, 8080);
        assert!(ports[5].is_public_bind);
    }

    #[test]
    fn firewall_parsers_and_polkit_rule_builders_work_for_ufw_and_firewalld() {
        let inactive = parse_ufw_status_numbered("Status: inactive\n");
        assert_eq!(inactive.backend, FirewallBackendKind::Ufw);
        assert!(!inactive.active);
        assert!(inactive.rules.is_empty());

        let ufw_raw = "\
Status: active

     To                         Action      From
     --                         ------      ----
[ 1] 22/tcp                     ALLOW IN    Anywhere
[ 2] 5353/udp                   DENY IN     192.168.1.0/24             # block mDNS
[ 3] 22/tcp (v6)                ALLOW IN    Anywhere (v6)
[ 4] 8080/tcp                   LIMIT IN    10.0.0.0/8
";
        let snap = parse_ufw_status_numbered(ufw_raw);
        assert_eq!(snap.backend, FirewallBackendKind::Ufw);
        assert!(snap.active);
        assert_eq!(snap.rules.len(), 4);
        assert_eq!(snap.rules[0].rule_num, Some(1));
        assert_eq!(snap.rules[0].target, "22/tcp");
        assert_eq!(snap.rules[0].action, "ALLOW IN");
        assert_eq!(snap.rules[0].from, "Anywhere");
        assert_eq!(snap.rules[1].from, "192.168.1.0/24");
        assert_eq!(snap.rules[2].target, "22/tcp (v6)");
        assert_eq!(snap.rules[3].action, "LIMIT IN");

        let v4_rules = "\
### tuple ### allow udp 67 0.0.0.0/0 any 0.0.0.0/0 in_waydroid0 comment=abc
### tuple ### route:allow any any 0.0.0.0/0 any 0.0.0.0/0 in_docker0
";
        let v6_rules = "\
### tuple ### allow tcp 22 ::/0 any ::/0 in
";
        let tuple_snap = parse_ufw_user_rules(v4_rules, v6_rules, true);
        assert!(tuple_snap.active);
        assert_eq!(tuple_snap.rules.len(), 3);
        assert_eq!(tuple_snap.rules[0].rule_num, Some(1));
        assert_eq!(tuple_snap.rules[0].target, "67/udp on waydroid0");
        assert_eq!(tuple_snap.rules[1].action, "ALLOW FWD");
        assert_eq!(tuple_snap.rules[2].rule_num, Some(3));
        assert_eq!(tuple_snap.rules[2].target, "22/tcp (v6)");

        let fwd_rules = parse_firewalld_list_ports("22/tcp 443/tcp 5353/udp\n8000-8010/tcp");
        assert_eq!(fwd_rules.len(), 4);
        assert_eq!(fwd_rules[0].target, "22/tcp");
        assert_eq!(fwd_rules[0].action, "ALLOW");
        assert_eq!(fwd_rules[2].target, "5353/udp");
        assert_eq!(fwd_rules[3].target, "8000-8010/tcp");

        assert!(build_apply_firewall_port_rule_args(FirewallBackendKind::Ufw, 0, "tcp", true).is_err());
        assert!(
            build_apply_firewall_port_rule_args(FirewallBackendKind::Ufw, 22, "icmp", true).is_err()
        );
        assert!(
            build_apply_firewall_port_rule_args(FirewallBackendKind::None, 22, "tcp", true).is_err()
        );
        assert_eq!(
            build_apply_firewall_port_rule_args(FirewallBackendKind::Ufw, 443, "tcp", true)
                .unwrap(),
            vec!["ufw", "allow", "443/tcp"]
        );
        assert_eq!(
            build_apply_firewall_port_rule_args(FirewallBackendKind::Ufw, 22, "tcp", false)
                .unwrap(),
            vec!["ufw", "deny", "22/tcp"]
        );
        let fwd_add =
            build_apply_firewall_port_rule_args(FirewallBackendKind::Firewalld, 8080, "udp", true)
                .unwrap();
        assert!(fwd_add.contains(&"--add-port=8080/udp".to_string()));
        let fwd_rm =
            build_apply_firewall_port_rule_args(FirewallBackendKind::Firewalld, 8080, "udp", false)
                .unwrap();
        assert!(fwd_rm.contains(&"--remove-port=8080/udp".to_string()));

        assert!(build_delete_ufw_rule_args(0).is_err());
        assert_eq!(
            build_delete_ufw_rule_args(3).unwrap(),
            vec!["ufw", "--force", "delete", "3"]
        );
    }

    #[test]
    fn user_account_shells_passwd_and_greeter_wallpaper_validation_work() {
        let shells_raw = "\
# Pathnames of valid login shells.

/bin/sh
/bin/bash
/usr/bin/fish
/bin/bash
invalid-relative
/usr/bin/bad shell
";
        let shells = parse_etc_shells(shells_raw);
        assert_eq!(shells, vec!["/bin/sh", "/bin/bash", "/usr/bin/fish"]);

        let passwd_raw = "\
root:x:0:0::/root:/usr/bin/bash
SelandiaNyx:x:1000:1000:Selandia Nyx,Room 42:/home/SelandiaNyx:/usr/bin/fish
";
        let parsed_pw = parse_etc_passwd_for_uid(passwd_raw, 1000).unwrap();
        assert_eq!(parsed_pw.0, "SelandiaNyx");
        assert_eq!(parsed_pw.1, "Selandia Nyx");
        assert_eq!(parsed_pw.2, "/usr/bin/fish");
        assert!(parse_etc_passwd_for_uid(passwd_raw, 9999).is_none());

        assert!(validate_posix_username("SelandiaNyx").is_ok());
        assert!(validate_posix_username("-evil").is_err());
        assert!(validate_posix_username("bad user").is_err());
        assert!(validate_posix_username("..").is_err());

        // Reject shell not in /etc/shells or invalid syntax without invoking pkexec.
        assert!(
            build_chsh_args_with_shells("SelandiaNyx", "/usr/bin/zsh", &shells, false).is_err()
        );
        assert_eq!(
            build_chsh_args_with_shells("SelandiaNyx", "/usr/bin/fish", &shells, false).unwrap(),
            vec!["chsh", "-s", "/usr/bin/fish", "SelandiaNyx"]
        );

        let tmp = TempDirGuard::new("greeter-wp");
        let bad_ext = tmp.0.join("script.sh");
        fs::write(&bad_ext, b"#!/bin/sh\necho hi\n").unwrap();
        assert!(validate_greeter_wallpaper_source(&bad_ext).is_err());

        let empty_png = tmp.0.join("empty.png");
        fs::write(&empty_png, b"").unwrap();
        assert!(validate_greeter_wallpaper_source(&empty_png).is_err());

        assert!(validate_greeter_wallpaper_source(&tmp.0).is_err());

        let good_webp = tmp.0.join("backdrop.WEBP");
        fs::write(&good_webp, b"RIFF\x00\x00\x00\x00WEBP").unwrap();
        let validated = validate_greeter_wallpaper_source(&good_webp).unwrap();
        assert_eq!(
            build_greeter_wallpaper_install_args(&validated),
            vec![
                "install",
                "-Dm0644",
                validated.to_string_lossy().as_ref(),
                GREETER_BG_TARGET_PATH
            ]
        );
    }

    #[tokio::test]
    async fn async_api_guards_reject_unsafe_inputs_without_invoking_polkit() {
        assert!(matches!(
            search_arch_packages("--noconfirm", false, 10).await,
            Err(SystemOpsError::Validation(_))
        ));
        assert!(matches!(
            search_arch_packages("bad\x07query", true, 10).await,
            Err(SystemOpsError::Validation(_))
        ));
        assert_eq!(search_arch_packages("firefox", false, 0).await.unwrap(), Vec::new());

        assert!(matches!(
            install_official_packages_via_polkit(&[]).await,
            Err(SystemOpsError::Validation(_))
        ));
        assert!(matches!(
            uninstall_packages_via_polkit(&["systemd".to_string()]).await,
            Err(SystemOpsError::PermissionDenied(_))
        ));
        assert!(matches!(
            apply_firewall_port_rule_via_polkit(0, "tcp", true).await,
            Err(SystemOpsError::Validation(_))
        ));
        assert!(matches!(
            apply_firewall_port_rule_via_polkit(22, "sctp", true).await,
            Err(SystemOpsError::Validation(_))
        ));
        assert!(matches!(
            delete_ufw_rule_via_polkit(0).await,
            Err(SystemOpsError::Validation(_))
        ));
        assert!(matches!(
            set_user_login_shell_via_polkit("-evil", "/bin/bash").await,
            Err(SystemOpsError::Validation(_))
        ));
        assert!(matches!(
            set_user_login_shell_via_polkit("nobody", "/tmp/nonexistent-evil-shell").await,
            Err(SystemOpsError::Validation(_))
        ));
        assert!(matches!(
            sync_wallpaper_to_greeter_via_polkit(Path::new("/tmp/not-an-image.txt")).await,
            Err(SystemOpsError::Validation(_))
        ));

        // Read-only probes run cleanly without modifying live system or invoking pkexec.
        let store = probe_curated_app_store();
        assert!(store.len() >= 28);
        let acct = probe_user_account_info().await;
        assert!(!acct.username.is_empty());
    }
}
