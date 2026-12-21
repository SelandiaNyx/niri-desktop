//! Curated 77-App Everyday Arch Linux Store Catalog & Fast Local Pacman DB Probe (`niridesk-sys`).
//!
//! - **What this file owns**:
//!   - `CuratedAppCategory` (6 localized categories) and `CuratedAppEntry` metadata models.
//!   - The 77 curated everyday Arch Linux desktop, creative, gaming, dev, and system packages
//!     (`CURATED_APP_SPECS`: 67 official `extra`/`multilib` packages + 10 verified AUR packages),
//!     preserving canonical upstream software brand names as titles with localized descriptions.
//!   - Zero-subprocess `<5ms` installed-package scanning from `/var/lib/pacman/local`
//!     (`probe_installed_package_names_in`, `probe_curated_app_store_in`, `probe_curated_app_store`).
//! - **Explicitly does NOT touch**: Live network/repo searches (`repo_upgrade`), package install/removal
//!   commands, `pkexec` privilege elevation, or Studio GTK4 widgets.
//! - **Safety & fault-isolation boundaries**:
//!   - Never spawns `pacman` or any subprocess for status detection.
//!   - Only official Arch `core`/`extra`/`multilib` packages carry `is_aur: false`; third-party
//!     packages carry `is_aur: true` so machines without extra repos or AUR helpers degrade cleanly.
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

/// Curated everyday Arch package entry with canonical brand title, localized description,
/// repository origin flag (`is_aur`), and local installation status.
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
    // =========================================================================
    // 1. Browsers & Chat (13 apps)
    // =========================================================================
    CuratedAppSpec {
        package_name: "firefox",
        category: CuratedAppCategory::BrowsersChat,
        title_zh: "Firefox",
        title_en: "Firefox",
        desc_zh: "火狐开源网页浏览器，注重隐私保护、标准兼容与扩展生态",
        desc_en: "Open-source web browser focused on privacy and extensions",
        icon_name: "firefox",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "chromium",
        category: CuratedAppCategory::BrowsersChat,
        title_zh: "Chromium",
        title_en: "Chromium",
        desc_zh: "轻量高速开源网页浏览器，原生支持 Wayland 与硬件视频解码",
        desc_en: "Fast open-source web browser with Wayland and hardware video decoding",
        icon_name: "chromium",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "google-chrome",
        category: CuratedAppCategory::BrowsersChat,
        title_zh: "Google Chrome",
        title_en: "Google Chrome",
        desc_zh: "谷歌主流网页浏览器，内置完整媒体解码与账号云同步",
        desc_en: "Mainstream web browser with built-in media codecs and cloud sync",
        icon_name: "google-chrome",
        is_aur: true,
    },
    CuratedAppSpec {
        package_name: "brave-bin",
        category: CuratedAppCategory::BrowsersChat,
        title_zh: "Brave",
        title_en: "Brave",
        desc_zh: "内置广告拦截与隐私防护的高速网页浏览器",
        desc_en: "Privacy-first web browser with built-in ad and tracker blocking",
        icon_name: "brave-desktop",
        is_aur: true,
    },
    CuratedAppSpec {
        package_name: "zen-browser-bin",
        category: CuratedAppCategory::BrowsersChat,
        title_zh: "Zen Browser",
        title_en: "Zen Browser",
        desc_zh: "支持侧边标签、工作区与分屏浏览的现代隐私浏览器",
        desc_en: "Modern privacy-focused browser with vertical tabs, workspaces, and split view",
        icon_name: "zen-browser",
        is_aur: true,
    },
    CuratedAppSpec {
        package_name: "vivaldi",
        category: CuratedAppCategory::BrowsersChat,
        title_zh: "Vivaldi",
        title_en: "Vivaldi",
        desc_zh: "高度可定制的效率型浏览器，内置标签平铺、笔记与邮件面板",
        desc_en: "Highly customizable browser with tab tiling, notes, and side panels",
        icon_name: "vivaldi",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "telegram-desktop",
        category: CuratedAppCategory::BrowsersChat,
        title_zh: "Telegram Desktop",
        title_en: "Telegram Desktop",
        desc_zh: "跨平台高速即时通讯、群组与频道桌面客户端",
        desc_en: "Fast cross-platform messaging, groups, and channels desktop client",
        icon_name: "telegram",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "discord",
        category: CuratedAppCategory::BrowsersChat,
        title_zh: "Discord",
        title_en: "Discord",
        desc_zh: "面向玩家与开发者的语音频道、屏幕共享与社群通讯客户端",
        desc_en: "Voice channels, screen sharing, and community chat client",
        icon_name: "discord",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "signal-desktop",
        category: CuratedAppCategory::BrowsersChat,
        title_zh: "Signal",
        title_en: "Signal",
        desc_zh: "注重端到端加密通信的开源隐私即时通讯客户端",
        desc_en: "Open-source end-to-end encrypted private messaging desktop client",
        icon_name: "signal-desktop",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "element-desktop",
        category: CuratedAppCategory::BrowsersChat,
        title_zh: "Element",
        title_en: "Element",
        desc_zh: "去中心化开源加密群聊与团队协作桌面客户端",
        desc_en: "Decentralized Matrix encrypted team chat and collaboration client",
        icon_name: "io.element.Element",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "wechat-bin",
        category: CuratedAppCategory::BrowsersChat,
        title_zh: "WeChat",
        title_en: "WeChat",
        desc_zh: "微信原生 Linux 桌面客户端，支持日常聊天与文件传输",
        desc_en: "Native Linux desktop client for WeChat messaging and file transfers",
        icon_name: "wechat",
        is_aur: true,
    },
    CuratedAppSpec {
        package_name: "linuxqq",
        category: CuratedAppCategory::BrowsersChat,
        title_zh: "QQ",
        title_en: "QQ",
        desc_zh: "腾讯官方原生 Linux 桌面即时通讯客户端",
        desc_en: "Official native Linux desktop client for Tencent QQ",
        icon_name: "qq",
        is_aur: true,
    },
    CuratedAppSpec {
        package_name: "thunderbird",
        category: CuratedAppCategory::BrowsersChat,
        title_zh: "Thunderbird",
        title_en: "Thunderbird",
        desc_zh: "开源桌面电子邮件、日历、通讯录与订阅聚合客户端",
        desc_en: "Open-source desktop email, calendar, contacts, and feed client",
        icon_name: "thunderbird",
        is_aur: false,
    },
    // =========================================================================
    // 2. Files & Office (16 apps — all popular GUI/TUI file managers + office)
    // =========================================================================
    CuratedAppSpec {
        package_name: "nautilus",
        category: CuratedAppCategory::FilesOffice,
        title_zh: "Nautilus",
        title_en: "Nautilus",
        desc_zh: "简洁现代的 GTK4 图形文件管理器，支持远程挂载与归档浏览",
        desc_en: "Clean GTK4 graphical file manager with remote mount and archive support",
        icon_name: "org.gnome.Nautilus",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "dolphin",
        category: CuratedAppCategory::FilesOffice,
        title_zh: "Dolphin",
        title_en: "Dolphin",
        desc_zh: "KDE 全功能图形文件管理器，支持分屏面板、内嵌终端与标签页",
        desc_en: "Feature-rich KDE file manager with split view, tabs, and embedded terminal",
        icon_name: "org.kde.dolphin",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "thunar",
        category: CuratedAppCategory::FilesOffice,
        title_zh: "Thunar",
        title_en: "Thunar",
        desc_zh: "轻量高速的图形文件管理器，支持批量重命名与自定义右键动作",
        desc_en: "Fast, lightweight graphical file manager with bulk rename and custom actions",
        icon_name: "org.xfce.thunar",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "pcmanfm-qt",
        category: CuratedAppCategory::FilesOffice,
        title_zh: "PCManFM-Qt",
        title_en: "PCManFM-Qt",
        desc_zh: "极速轻量的 Qt 图形文件管理器，内存占用极低且响应迅捷",
        desc_en: "Ultra-fast, lightweight Qt graphical file manager with low memory usage",
        icon_name: "system-file-manager",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "yazi",
        category: CuratedAppCategory::FilesOffice,
        title_zh: "Yazi",
        title_en: "Yazi",
        desc_zh: "极速异步 TUI 终端文件管理器，支持终端内图像、视频与代码预览",
        desc_en: "Blazing-fast async terminal file manager with rich image and code previews",
        icon_name: "utilities-terminal",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "libreoffice-fresh",
        category: CuratedAppCategory::FilesOffice,
        title_zh: "LibreOffice",
        title_en: "LibreOffice",
        desc_zh: "完整开源办公套件，涵盖文字文档、电子表格、演示文稿与绘图",
        desc_en: "Complete open-source office suite for documents, spreadsheets, and slides",
        icon_name: "libreoffice-startcenter",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "onlyoffice-bin",
        category: CuratedAppCategory::FilesOffice,
        title_zh: "ONLYOFFICE",
        title_en: "ONLYOFFICE",
        desc_zh: "高度兼容主流办公文档排版的现代桌面办公软件套件",
        desc_en: "Modern desktop office suite with high compatibility for OOXML documents",
        icon_name: "onlyoffice-desktopeditors",
        is_aur: true,
    },
    CuratedAppSpec {
        package_name: "obsidian",
        category: CuratedAppCategory::FilesOffice,
        title_zh: "Obsidian",
        title_en: "Obsidian",
        desc_zh: "本地优先的双链笔记与个人知识库工具，支持丰富插件与关系图谱",
        desc_en: "Local-first linked knowledge base and Markdown note-taking workspace",
        icon_name: "obsidian",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "okular",
        category: CuratedAppCategory::FilesOffice,
        title_zh: "Okular",
        title_en: "Okular",
        desc_zh: "功能全面的多格式文档阅读器，支持 PDF 批注、高亮与电子书阅读",
        desc_en: "Universal document viewer supporting PDF annotations, e-books, and comics",
        icon_name: "okular",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "evince",
        category: CuratedAppCategory::FilesOffice,
        title_zh: "Evince",
        title_en: "Evince",
        desc_zh: "轻量简洁的多格式 PDF 文档阅读与批注工具",
        desc_en: "Lightweight PDF, DjVu, and PostScript document reader",
        icon_name: "org.gnome.Evince",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "loupe",
        category: CuratedAppCategory::FilesOffice,
        title_zh: "Loupe",
        title_en: "Loupe",
        desc_zh: "基于 GTK4 的现代硬件加速图像查看器，支持手势缩放与高色深显示",
        desc_en: "Modern GTK4 hardware-accelerated image viewer with smooth zoom gestures",
        icon_name: "org.gnome.Loupe",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "file-roller",
        category: CuratedAppCategory::FilesOffice,
        title_zh: "File Roller",
        title_en: "File Roller",
        desc_zh: "图形化压缩与解压管理器，支持多种常见归档与分卷格式",
        desc_en: "Graphical archive manager for zip, tar, 7z, and xz bundles",
        icon_name: "org.gnome.FileRoller",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "calibre",
        category: CuratedAppCategory::FilesOffice,
        title_zh: "Calibre",
        title_en: "Calibre",
        desc_zh: "全能电子书库管理、格式转换、元数据编辑与阅读器套件",
        desc_en: "Comprehensive e-book library manager, converter, and reader suite",
        icon_name: "calibre-gui",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "qbittorrent",
        category: CuratedAppCategory::FilesOffice,
        title_zh: "qBittorrent",
        title_en: "qBittorrent",
        desc_zh: "开源无广告的轻量磁力与种子高速下载客户端",
        desc_en: "Open-source ad-free BitTorrent client with search and RSS support",
        icon_name: "qbittorrent",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "filezilla",
        category: CuratedAppCategory::FilesOffice,
        title_zh: "FileZilla",
        title_en: "FileZilla",
        desc_zh: "跨平台可视化远程文件传输客户端，支持加密传输与站点管理",
        desc_en: "Cross-platform FTP, FTPS, and SFTP graphical file transfer client",
        icon_name: "filezilla",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "localsend-bin",
        category: CuratedAppCategory::FilesOffice,
        title_zh: "LocalSend",
        title_en: "LocalSend",
        desc_zh: "跨平台免服务器 LAN 局域网隔空传文件工具，兼容手机与电脑",
        desc_en: "Cross-platform local-network file sharing app for phones and desktops",
        icon_name: "org.localsend.localsend_app",
        is_aur: true,
    },
    // =========================================================================
    // 3. Media & Graphics (12 apps)
    // =========================================================================
    CuratedAppSpec {
        package_name: "mpv",
        category: CuratedAppCategory::MediaGraphics,
        title_zh: "mpv",
        title_en: "mpv",
        desc_zh: "极简高性能影音播放器，支持 VA-API 硬解与高质量画质渲染",
        desc_en: "Minimalist high-performance media player with VA-API hardware decode",
        icon_name: "mpv",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "vlc",
        category: CuratedAppCategory::MediaGraphics,
        title_zh: "VLC",
        title_en: "VLC",
        desc_zh: "全格式跨平台影音播放器，内置丰富解码器、光盘播放与网络串流",
        desc_en: "Versatile multimedia player with broad codec and network stream support",
        icon_name: "vlc",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "gimp",
        category: CuratedAppCategory::MediaGraphics,
        title_zh: "GIMP",
        title_en: "GIMP",
        desc_zh: "专业开源位图图像编辑软件，支持图层合成、精修与色彩调校",
        desc_en: "Open-source raster image editor for photo retouching and compositing",
        icon_name: "gimp",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "krita",
        category: CuratedAppCategory::MediaGraphics,
        title_zh: "Krita",
        title_en: "Krita",
        desc_zh: "面向数字绘画、插画创作与逐帧动画的专业开源绘图软件",
        desc_en: "Professional open-source digital painting, illustration, and animation studio",
        icon_name: "krita",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "inkscape",
        category: CuratedAppCategory::MediaGraphics,
        title_zh: "Inkscape",
        title_en: "Inkscape",
        desc_zh: "专业 SVG 矢量图形、图标绘制与平面排版设计软件",
        desc_en: "Professional SVG vector graphics editor for icons and illustrations",
        icon_name: "org.inkscape.Inkscape",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "blender",
        category: CuratedAppCategory::MediaGraphics,
        title_zh: "Blender",
        title_en: "Blender",
        desc_zh: "全流程开源三维建模、雕刻、渲染、视觉特效与动画创作套件",
        desc_en: "Full-pipeline open-source 3D modeling, sculpting, rendering, and animation suite",
        icon_name: "blender",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "darktable",
        category: CuratedAppCategory::MediaGraphics,
        title_zh: "Darktable",
        title_en: "Darktable",
        desc_zh: "开源无损摄影后期暗房与原始底片调色管理工作台",
        desc_en: "Open-source photography workflow application and RAW developer",
        icon_name: "darktable",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "obs-studio",
        category: CuratedAppCategory::MediaGraphics,
        title_zh: "OBS Studio",
        title_en: "OBS Studio",
        desc_zh: "专业录屏与直播推流工作台，支持多场景混流与 GPU 硬件编码",
        desc_en: "Video recording and live streaming studio with GPU hardware encoding",
        icon_name: "com.obsproject.Studio",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "kdenlive",
        category: CuratedAppCategory::MediaGraphics,
        title_zh: "Kdenlive",
        title_en: "Kdenlive",
        desc_zh: "功能强大的开源多轨非线性视频剪辑、调色与字幕制作软件",
        desc_en: "Feature-rich open-source multi-track non-linear video editor",
        icon_name: "kdenlive",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "audacity",
        category: CuratedAppCategory::MediaGraphics,
        title_zh: "Audacity",
        title_en: "Audacity",
        desc_zh: "经典开源多轨录音、波形剪辑与音频降噪后期编辑软件",
        desc_en: "Classic open-source multi-track audio recorder and waveform editor",
        icon_name: "audacity",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "easyeffects",
        category: CuratedAppCategory::MediaGraphics,
        title_zh: "EasyEffects",
        title_en: "EasyEffects",
        desc_zh: "基于 PipeWire 的实时均衡器、低音增强与麦克风降噪音效器",
        desc_en: "Real-time PipeWire audio effects, equalizer, and microphone noise suppression",
        icon_name: "com.github.wwmm.easyeffects",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "spotify",
        category: CuratedAppCategory::MediaGraphics,
        title_zh: "Spotify",
        title_en: "Spotify",
        desc_zh: "主流在线流媒体音乐、歌单与播客桌面客户端",
        desc_en: "Official music, playlist, and podcast streaming desktop client",
        icon_name: "spotify-client",
        is_aur: true,
    },
    // =========================================================================
    // 4. Gaming & Compat (12 apps)
    // =========================================================================
    CuratedAppSpec {
        package_name: "steam",
        category: CuratedAppCategory::GamingCompat,
        title_zh: "Steam",
        title_en: "Steam",
        desc_zh: "主流游戏平台与 Proton 兼容层启动器，支持创意工坊与云存档",
        desc_en: "PC game storefront and Proton compatibility launcher with cloud saves",
        icon_name: "steam",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "lutris",
        category: CuratedAppCategory::GamingCompat,
        title_zh: "Lutris",
        title_en: "Lutris",
        desc_zh: "开源游戏库整合管理器，统一管理 Wine、模拟器与本地游戏启动项",
        desc_en: "Open gaming library manager for Wine, emulators, and native titles",
        icon_name: "lutris",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "heroic-games-launcher-bin",
        category: CuratedAppCategory::GamingCompat,
        title_zh: "Heroic Games Launcher",
        title_en: "Heroic Games Launcher",
        desc_zh: "开源跨商店游戏启动器，方便在 Linux 下安装运行第三方游戏库",
        desc_en: "Open-source launcher for Epic Games, GOG, and Amazon Prime Gaming libraries",
        icon_name: "heroic",
        is_aur: true,
    },
    CuratedAppSpec {
        package_name: "prismlauncher",
        category: CuratedAppCategory::GamingCompat,
        title_zh: "Prism Launcher",
        title_en: "Prism Launcher",
        desc_zh: "轻量开源多实例沙盒方块游戏启动器，内置模组与整合包下载",
        desc_en: "Open-source multi-instance Minecraft launcher with built-in mod management",
        icon_name: "org.prismlauncher.PrismLauncher",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "retroarch",
        category: CuratedAppCategory::GamingCompat,
        title_zh: "RetroArch",
        title_en: "RetroArch",
        desc_zh: "跨平台经典主机与街机模拟器统一前端，支持着色器与手柄即插即用",
        desc_en: "Unified frontend for classic console emulators with shaders and gamepad support",
        icon_name: "retroarch",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "protonup-qt",
        category: CuratedAppCategory::GamingCompat,
        title_zh: "ProtonUp-Qt",
        title_en: "ProtonUp-Qt",
        desc_zh: "图形化安装与更新 Steam、Lutris 社区定制 Proton/Wine 兼容层工具",
        desc_en: "Graphical installer for GE-Proton and custom Wine compatibility tools",
        icon_name: "net.davidotek.pupgui2",
        is_aur: true,
    },
    CuratedAppSpec {
        package_name: "mangohud",
        category: CuratedAppCategory::GamingCompat,
        title_zh: "MangoHud",
        title_en: "MangoHud",
        desc_zh: "Vulkan 与 OpenGL 游戏实时帧率、帧时间曲线与硬件温度监控浮层",
        desc_en: "Real-time Vulkan and OpenGL FPS, frame-time, and thermal overlay",
        icon_name: "utilities-system-monitor",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "gamemode",
        category: CuratedAppCategory::GamingCompat,
        title_zh: "GameMode",
        title_en: "GameMode",
        desc_zh: "游戏运行时自动切换性能调频与提高进程优先级的后台守护程序",
        desc_en: "Daemon optimizing CPU governor, niceness, and I/O priority during games",
        icon_name: "applications-games",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "gamescope",
        category: CuratedAppCategory::GamingCompat,
        title_zh: "Gamescope",
        title_en: "Gamescope",
        desc_zh: "轻量游戏微合成器，支持分辨率超分缩放、帧率上限与 HDR 直通",
        desc_en: "Micro-compositor for games supporting upscaling, frame pacing, and HDR",
        icon_name: "applications-games",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "scx-scheds",
        category: CuratedAppCategory::GamingCompat,
        title_zh: "scx-scheds",
        title_en: "scx-scheds",
        desc_zh: "面向低延迟桌面与高帧率游戏的 sched_ext 内核调度器套件",
        desc_en: "sched_ext kernel schedulers for low-latency gaming and desktop responsiveness",
        icon_name: "preferences-system",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "wine-staging",
        category: CuratedAppCategory::GamingCompat,
        title_zh: "Wine Staging",
        title_en: "Wine Staging",
        desc_zh: "带有前沿补丁的跨平台软件与游戏兼容运行环境",
        desc_en: "Compatibility layer with staging patches for Windows apps and games",
        icon_name: "wine",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "gpu-screen-recorder",
        category: CuratedAppCategory::GamingCompat,
        title_zh: "GPU Screen Recorder",
        title_en: "GPU Screen Recorder",
        desc_zh: "基于 GPU 硬编与极低开销抓屏的高帧率录像与即时回放工具",
        desc_en: "Low-overhead hardware-accelerated screen recorder and instant replay utility",
        icon_name: "media-record",
        is_aur: false,
    },
    // =========================================================================
    // 5. Dev & Productivity (13 apps)
    // =========================================================================
    CuratedAppSpec {
        package_name: "code",
        category: CuratedAppCategory::DevProductivity,
        title_zh: "Code - OSS",
        title_en: "Code - OSS",
        desc_zh: "主流开源代码编辑器，内置集成调试、终端与海量语言扩展生态",
        desc_en: "Open-source code editor build with integrated debugging and extensions",
        icon_name: "visual-studio-code",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "zed",
        category: CuratedAppCategory::DevProductivity,
        title_zh: "Zed",
        title_en: "Zed",
        desc_zh: "GPU 硬件加速的现代化高性能原生代码编辑器，启动极快",
        desc_en: "High-performance GPU-accelerated native code editor with instant startup",
        icon_name: "zed",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "neovim",
        category: CuratedAppCategory::DevProductivity,
        title_zh: "Neovim",
        title_en: "Neovim",
        desc_zh: "高可扩展超高速终端文本编辑器，适合现代键盘流开发工作流",
        desc_en: "Hyperextensible Vim-based terminal editor for modern workflows",
        icon_name: "nvim",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "alacritty",
        category: CuratedAppCategory::DevProductivity,
        title_zh: "Alacritty",
        title_en: "Alacritty",
        desc_zh: "基于 OpenGL 的超低延迟硬件加速终端模拟器",
        desc_en: "GPU-accelerated low-latency OpenGL terminal emulator",
        icon_name: "Alacritty",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "kitty",
        category: CuratedAppCategory::DevProductivity,
        title_zh: "Kitty",
        title_en: "Kitty",
        desc_zh: "支持原生图像协议、分屏与连字渲染的 GPU 加速终端模拟器",
        desc_en: "GPU-accelerated terminal emulator with native image protocol and splits",
        icon_name: "kitty",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "ghostty",
        category: CuratedAppCategory::DevProductivity,
        title_zh: "Ghostty",
        title_en: "Ghostty",
        desc_zh: "原生平台界面与高性能硬件渲染兼顾的新一代现代终端模拟器",
        desc_en: "Fast, native, feature-rich modern GPU-accelerated terminal emulator",
        icon_name: "com.mitchellh.ghostty",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "git",
        category: CuratedAppCategory::DevProductivity,
        title_zh: "Git",
        title_en: "Git",
        desc_zh: "行业标准分布式版本控制核心 CLI 工具",
        desc_en: "Industry-standard distributed version control command-line tool",
        icon_name: "utilities-terminal",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "lazygit",
        category: CuratedAppCategory::DevProductivity,
        title_zh: "Lazygit",
        title_en: "Lazygit",
        desc_zh: "高效直观的 TUI 交互式代码仓库提交、分支与变基工作台",
        desc_en: "Fast, intuitive terminal UI for staging, branching, and rebasing Git repos",
        icon_name: "utilities-terminal",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "docker",
        category: CuratedAppCategory::DevProductivity,
        title_zh: "Docker",
        title_en: "Docker",
        desc_zh: "主流容器化镜像构建、编排与隔离运行引擎",
        desc_en: "Industry-standard container build, packaging, and runtime engine",
        icon_name: "utilities-terminal",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "podman",
        category: CuratedAppCategory::DevProductivity,
        title_zh: "Podman",
        title_en: "Podman",
        desc_zh: "无守护进程、默认普通用户安全运行的现代容器引擎",
        desc_en: "Daemonless, rootless OCI container engine compatible with Docker workflows",
        icon_name: "utilities-terminal",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "dbeaver",
        category: CuratedAppCategory::DevProductivity,
        title_zh: "DBeaver",
        title_en: "DBeaver",
        desc_zh: "跨平台开源通用数据库客户端，支持多种 SQL 与关系型数据库管理",
        desc_en: "Universal open-source SQL and relational database graphical client",
        icon_name: "dbeaver",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "keepassxc",
        category: CuratedAppCategory::DevProductivity,
        title_zh: "KeePassXC",
        title_en: "KeePassXC",
        desc_zh: "开源离线本地加密密码库管理器，支持浏览器自动填充与硬件密钥",
        desc_en: "Open-source offline encrypted password vault with browser integration",
        icon_name: "keepassxc",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "bitwarden",
        category: CuratedAppCategory::DevProductivity,
        title_zh: "Bitwarden",
        title_en: "Bitwarden",
        desc_zh: "开源跨平台云同步密码管理器桌面客户端，支持自托管服务端",
        desc_en: "Open-source cross-platform cloud and self-hostable password manager",
        icon_name: "bitwarden",
        is_aur: false,
    },
    // =========================================================================
    // 6. System Tools (11 apps)
    // =========================================================================
    CuratedAppSpec {
        package_name: "gparted",
        category: CuratedAppCategory::SystemTools,
        title_zh: "GParted",
        title_en: "GParted",
        desc_zh: "图形化磁盘分区编辑器，支持无损调整分区大小、格式化与检查修复",
        desc_en: "Graphical partition editor for resizing, formatting, and checking disks",
        icon_name: "gparted",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "baobab",
        category: CuratedAppCategory::SystemTools,
        title_zh: "Baobab",
        title_en: "Baobab",
        desc_zh: "可视化磁盘空间占用分析器，直观定位大文件与冗余缓存目录",
        desc_en: "Graphical directory tree map analyzer for spotting large files and caches",
        icon_name: "org.gnome.baobab",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "btop",
        category: CuratedAppCategory::SystemTools,
        title_zh: "btop",
        title_en: "btop",
        desc_zh: "直观美观的终端 CPU、内存、磁盘、网络与进程实时资源监视器",
        desc_en: "Rich terminal monitor for CPU, memory, disks, network, and processes",
        icon_name: "utilities-system-monitor",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "nvtop",
        category: CuratedAppCategory::SystemTools,
        title_zh: "nvtop",
        title_en: "nvtop",
        desc_zh: "跨厂商 GPU 占用、显存消耗与硬件进程实时监视器",
        desc_en: "Interactive GPU process and VRAM monitor for Intel, AMD, and NVIDIA",
        icon_name: "utilities-system-monitor",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "timeshift",
        category: CuratedAppCategory::SystemTools,
        title_zh: "Timeshift",
        title_en: "Timeshift",
        desc_zh: "图形化系统快照与一键回滚保护工具，降低 Arch 滚更升级风险",
        desc_en: "Graphical system snapshot and restore utility for safe Arch Linux upgrades",
        icon_name: "timeshift",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "snapper",
        category: CuratedAppCategory::SystemTools,
        title_zh: "Snapper",
        title_en: "Snapper",
        desc_zh: "面向 Btrfs 文件系统的自动快照创建、差异对比与回滚工具",
        desc_en: "Automated Btrfs snapshot creation, diffing, and rollback management tool",
        icon_name: "drive-harddisk-symbolic",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "flatseal",
        category: CuratedAppCategory::SystemTools,
        title_zh: "Flatseal",
        title_en: "Flatseal",
        desc_zh: "图形化管理 Flatpak 应用沙盒文件系统、网络与设备访问权限",
        desc_en: "Graphical manager for reviewing and modifying Flatpak sandbox permissions",
        icon_name: "com.github.tchx84.Flatseal",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "bleachbit",
        category: CuratedAppCategory::SystemTools,
        title_zh: "BleachBit",
        title_en: "BleachBit",
        desc_zh: "开源系统缓存清理与隐私痕迹安全擦除工具",
        desc_en: "Open-source disk space cleaner and privacy shredder utility",
        icon_name: "bleachbit",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "virt-manager",
        category: CuratedAppCategory::SystemTools,
        title_zh: "Virt-Manager",
        title_en: "Virt-Manager",
        desc_zh: "基于 QEMU/KVM 的原生图形化高性能虚拟机创建与控制台管理器",
        desc_en: "Graphical QEMU/KVM virtual machine creation and console manager",
        icon_name: "virt-manager",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "wireshark-qt",
        category: CuratedAppCategory::SystemTools,
        title_zh: "Wireshark",
        title_en: "Wireshark",
        desc_zh: "行业标准网络抓包与协议深度分析诊断工具",
        desc_en: "Industry-standard network packet capture and protocol analyzer",
        icon_name: "org.wireshark.Wireshark",
        is_aur: false,
    },
    CuratedAppSpec {
        package_name: "rclone",
        category: CuratedAppCategory::SystemTools,
        title_zh: "Rclone",
        title_en: "Rclone",
        desc_zh: "支持数十种云存储与远程服务器加密同步、挂载与备份的 CLI 利器",
        desc_en: "Fast cloud storage sync, encryption, and mount utility for remote drives",
        icon_name: "network-server-symbolic",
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
