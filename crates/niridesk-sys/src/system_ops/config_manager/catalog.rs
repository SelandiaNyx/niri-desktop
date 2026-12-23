//! Three-category dynamic configuration file catalog (`NiriModules`, `DesktopApps`, `ReadOnlySystemEtc`).
//!
//! - **Managed scope**: Discovers Niri modular KDL files, XDG desktop dotfiles, isolated NiriDesk
//!   drop-ins, and safe `/etc` system configs without hardcoding host-specific hardware paths.
//! - **Explicitly does NOT touch**: File validation (`validators.rs`), backups (`backups.rs`), or writes (`mod.rs`).

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

use crate::arch_mirrors_bundle::USER_ENV_DROPIN_REL_PATH;
use crate::audio_profiles::PIPEWIRE_ECHO_CANCEL_REL;
use crate::net_advanced::PROXY_DROPIN_REL_PATH;

use super::backups::{
    has_parent_dir_traversal, is_safe_etc_dropin_filename, is_sensitive_etc_path,
};
use super::{ConfigCatalogEntry, ConfigCategory, ConfigFilesManager, ConfigSyntaxKind};

impl ConfigFilesManager {
    /// Return the categorized config catalog (`NiriModules`, `DesktopApps`, `ReadOnlySystemEtc`),
    /// dynamically discovering user dotfiles and universal `/etc` drop-in configurations.
    pub fn catalog(&self) -> Vec<ConfigCatalogEntry> {
        let mk = |id: &str,
                  category: ConfigCategory,
                  syntax: ConfigSyntaxKind,
                  path: PathBuf,
                  read_only: bool,
                  requires_polkit: bool,
                  title_zh: &str,
                  title_en: &str,
                  desc_zh: &str,
                  desc_en: &str| {
            let exists = path.is_file();
            ConfigCatalogEntry {
                id: id.to_string(),
                category,
                syntax,
                path,
                read_only,
                requires_polkit,
                exists,
                title_zh: title_zh.to_string(),
                title_en: title_en.to_string(),
                description_zh: desc_zh.to_string(),
                description_en: desc_en.to_string(),
            }
        };

        let mut entries = vec![
            // 1. Niri Modules
            mk(
                "niri.config",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("config.kdl"),
                false,
                false,
                "Niri 主配置入口",
                "Niri Main Config",
                "顶层模块加载顺序与覆盖优先级",
                "Top-level modular include order and override precedence",
            ),
            mk(
                "niri.environment",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/00-environment.kdl"),
                false,
                false,
                "会话环境变量",
                "Session Environment",
                "Wayland、输入法与图形渲染环境变量",
                "Wayland, Fcitx5, and graphics runtime environment variables",
            ),
            mk(
                "niri.startup",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/01-startup.kdl"),
                false,
                false,
                "启动项与截图路径",
                "Startup and Screenshot Path",
                "会话初始化命令与原生截图保存目录",
                "Session autostart commands and native screenshot directory",
            ),
            mk(
                "niri.input",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/input.kdl"),
                false,
                false,
                "键盘与指针设备",
                "Keyboard and Pointer Input",
                "XKB 布局、按键连发速率、鼠标加速与触控板手势",
                "XKB layout, key repeat, mouse acceleration, and touchpad gestures",
            ),
            mk(
                "niri.layout",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/layout.kdl"),
                false,
                false,
                "滚动平铺布局",
                "Scrolling Tiling Layout",
                "窗口间距、预设列宽、焦点环与阴影几何参数",
                "Window gaps, preset column widths, focus ring, and shadow geometry",
            ),
            mk(
                "niri.desktop_settings",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/desktop-settings.kdl"),
                false,
                false,
                "托管桌面覆盖项",
                "Managed Desktop Overrides",
                "由设置中心实时维护的布局、动效与焦点跟随规则",
                "Studio-managed layout, motion, and focus-follows-mouse overrides",
            ),
            mk(
                "niri.displays",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/display-settings.kdl"),
                false,
                false,
                "显示器分辨率与 VRR",
                "Display Outputs and VRR",
                "输出分辨率、刷新率、缩放比例与可变刷新率配置",
                "Monitor resolution, refresh rate, scale, and variable refresh rate",
            ),
            mk(
                "niri.binds",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/binds.kdl"),
                false,
                false,
                "全局快捷键绑定",
                "Global Keybindings",
                "桌面功能面、工作区切换与窗口管理快捷键",
                "Shell surfaces, workspace navigation, and window management shortcuts",
            ),
            mk(
                "niri.games",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/window-rules-games.kdl"),
                false,
                false,
                "游戏窗口与 VRR 规则",
                "Game Window and VRR Rules",
                "全屏游戏自动可变刷新率与窗口匹配规则",
                "Per-game fullscreen and variable refresh rate matching rules",
            ),
            mk(
                "niri.render_guard",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/render-guard.kdl"),
                false,
                false,
                "GPU 渲染守护与驱动规避",
                "GPU Render Guard & Driver Quirks",
                "主渲染节点动态选择、显卡驱动规避与显示稳定规则",
                "Dynamic primary GPU render node selection and driver workaround rules",
            ),
            mk(
                "niri.custom_binds",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/custom-binds.kdl"),
                false,
                false,
                "Studio 自定义快捷键",
                "Studio Custom Keybinds",
                "由 Studio 独立托管的用户自定义全局快捷键规则",
                "Studio-managed custom global keybindings isolated from core binds",
            ),
            mk(
                "niri.custom_window_rules",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/custom-window-rules.kdl"),
                false,
                false,
                "Studio 自定义窗口规则",
                "Studio Custom Window Rules",
                "由 Studio 独立托管的桌面应用窗口行为、透明度与隐私规则",
                "Studio-managed per-application window behavior, opacity, and privacy rules",
            ),
            mk(
                "niri.workspaces",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/workspaces.kdl"),
                false,
                false,
                "持久化命名工作区",
                "Persistent Named Workspaces",
                "由 Studio 独立托管的静态命名工作区声明（与会话临时重命名分离）",
                "Studio-managed static named workspace declarations (separate from temporary renames)",
            ),
            mk(
                "niri.local",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/local.kdl"),
                false,
                false,
                "本机硬件与局部覆盖",
                "Machine-Local Overrides",
                "主渲染节点守护、特定驱动规避策略与本机覆盖配置",
                "Local render node guard, driver workarounds, and machine overrides",
            ),
            // 2. Desktop Apps & User Dotfiles
            mk(
                "app.alacritty",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::Toml,
                self.xdg_config_dir.join("alacritty/alacritty.toml"),
                false,
                false,
                "Alacritty 终端配置",
                "Alacritty Terminal Config",
                "硬件加速终端字体、内边距与主题引用",
                "GPU terminal font, padding, and color theme imports",
            ),
            mk(
                "app.gtk4",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::IniOrConf,
                self.xdg_config_dir.join("gtk-4.0/settings.ini"),
                false,
                false,
                "GTK4 外观设置",
                "GTK4 Settings",
                "GTK4 应用字体、光标与深浅色偏好",
                "GTK4 application font, cursor theme, and dark mode preference",
            ),
            mk(
                "app.gtk3",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::IniOrConf,
                self.xdg_config_dir.join("gtk-3.0/settings.ini"),
                false,
                false,
                "GTK3 外观设置",
                "GTK3 Settings",
                "GTK3 应用字体、图标主题与控件样式偏好",
                "GTK3 application font, icon theme, and widget style preference",
            ),
            mk(
                "app.qt6ct",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::IniOrConf,
                self.xdg_config_dir.join("qt6ct/qt6ct.conf"),
                false,
                false,
                "Qt6ct 外观配置",
                "Qt6ct Appearance Config",
                "Qt6 应用配色方案、字体与图标主题桥接设置",
                "Qt6 application color scheme, fonts, and icon theme settings",
            ),
            mk(
                "app.fish",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::PlainText,
                self.xdg_config_dir.join("fish/config.fish"),
                false,
                false,
                "Fish 交互终端配置",
                "Fish Shell Config",
                "Fish 终端环境变量、别名与交互式启动脚本",
                "Fish shell environment variables, aliases, and interactive startup script",
            ),
            mk(
                "app.bashrc",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::PlainText,
                self.home_dir.join(".bashrc"),
                false,
                false,
                "Bash 终端配置",
                "Bash Shell Config",
                "Bash 交互式会话别名、提示符与环境变量 (~/.bashrc)",
                "Bash interactive session aliases, prompt, and environment (~/.bashrc)",
            ),
            mk(
                "app.nvim",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::PlainText,
                self.xdg_config_dir.join("nvim/init.lua"),
                false,
                false,
                "Neovim 编辑器配置",
                "Neovim Config (init.lua)",
                "Neovim 入口脚本 init.lua 与插件模块化配置",
                "Neovim entry script (init.lua) and modular plugin configuration",
            ),
            mk(
                "app.mangohud",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::IniOrConf,
                self.xdg_config_dir.join("MangoHud/MangoHud.conf"),
                false,
                false,
                "MangoHud 游戏浮层配置",
                "MangoHud Overlay Config",
                "游戏性能浮层布局、指标项、字体与显卡监控参数",
                "Gaming HUD layout, metrics, font, and GPU telemetry settings",
            ),
            mk(
                "app.yazi",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::Toml,
                self.xdg_config_dir.join("yazi/yazi.toml"),
                false,
                false,
                "Yazi 文件管理器配置",
                "Yazi File Manager Config",
                "Yazi 终端文件管理器分栏比例、排序与预览管线",
                "Yazi terminal file manager pane ratios, sorting, and preview pipeline",
            ),
            mk(
                "app.zed",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::Json,
                self.xdg_config_dir.join("zed/settings.json"),
                false,
                false,
                "Zed 编辑器配置",
                "Zed Editor Settings",
                "Zed 编辑器主题、字体字号与工作区 JSON 选项",
                "Zed editor theme, typography, and workspace JSON settings",
            ),
            mk(
                "app.mpv",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::IniOrConf,
                self.xdg_config_dir.join("mpv/mpv.conf"),
                false,
                false,
                "mpv 播放器配置",
                "mpv Media Player Config",
                "mpv 硬件解码、色彩管线与字幕外观设置",
                "mpv hardware decoding, video pipeline, and OSD/subtitle settings",
            ),
            mk(
                "app.fcitx5",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::IniOrConf,
                self.xdg_config_dir.join("fcitx5/config"),
                false,
                false,
                "Fcitx5 输入法配置",
                "Fcitx5 Input Method Config",
                "Fcitx5 全局快捷键、翻页行为与输入切换设置",
                "Fcitx5 global hotkeys, paging behavior, and input switching",
            ),
            mk(
                "app.portals",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::IniOrConf,
                self.xdg_config_dir.join("xdg-desktop-portal/niri-portals.conf"),
                false,
                false,
                "XDG Portal 桌面路由",
                "XDG Desktop Portal Routing",
                "文件选择器、屏幕共享与密钥环后端路由",
                "File chooser, screencast, and secret keyring portal routing",
            ),
            mk(
                "app.wireplumber_usb_guard",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::PlainText,
                self.xdg_config_dir
                    .join(crate::audio_guard::WIREPLUMBER_USB_GUARD_REL),
                false,
                false,
                "WirePlumber 高采样率 USB 防爆音规则",
                "WirePlumber High-Rate USB Audio Guard",
                "按 USB 硬件采样率等比扩展 ALSA 缓冲余量的受管规则",
                "Rate-proportional ALSA headroom rules for >= 96 kHz USB audio sinks",
            ),
            mk(
                "app.pipewire_pulse_wine_guard",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::PlainText,
                self.xdg_config_dir
                    .join(crate::audio_guard::PIPEWIRE_PULSE_WINE_GUARD_REL),
                false,
                false,
                "PipeWire 游戏音频缓冲底线",
                "PipeWire-Pulse Wine/Game Audio Floor",
                "为 Wine 与游戏音频流设定 512/48000 安全缓冲下限",
                "Minimum 512/48000 (10.67 ms) PipeWire-Pulse buffer floor for Wine and games",
            ),
            mk(
                "app.pipewire_echo_cancel",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::PlainText,
                self.xdg_config_dir.join(PIPEWIRE_ECHO_CANCEL_REL),
                false,
                false,
                "PipeWire 回声消除与降噪",
                "PipeWire Echo Cancel & Denoise",
                "基于 PipeWire 内置 WebRTC AEC 声学回声消除与语音降噪的独立音频规则，零额外守护进程",
                "PipeWire built-in WebRTC AEC echo cancellation and noise suppression drop-in (zero external daemon)",
            ),
            mk(
                "app.niridesk_proxy",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::IniOrConf,
                self.xdg_config_dir.join(PROXY_DROPIN_REL_PATH),
                false,
                false,
                "会话网络代理环境",
                "Session Proxy Environment",
                "由 Studio 独立托管的代理环境变量配置，写入 ~/.config/environment.d/60-niridesk-proxy.conf 并采用 0600 权限隔离",
                "Studio-managed HTTP/HTTPS/SOCKS5/NO_PROXY session drop-in (0600, isolated from sibling environment.d files)",
            ),
            mk(
                "app.niridesk_user_env",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::IniOrConf,
                self.xdg_config_dir.join(USER_ENV_DROPIN_REL_PATH),
                false,
                false,
                "用户会话环境变量",
                "User Session Environment",
                "由 Studio 独立托管的会话级环境变量配置，写入 ~/.config/environment.d/61-niridesk-user-env.conf 且与代理配置互不干扰",
                "Studio-managed user session environment variables drop-in (0600, isolated from proxy drop-in)",
            ),
            // 3. System /etc Configurations (Polkit Admin-Authorized or Read-Only Guard)
            mk(
                "etc.pacman",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::IniOrConf,
                self.etc_dir.join("pacman.conf"),
                false,
                true,
                "Pacman 软件源配置",
                "Pacman Package Manager Config",
                "Arch 官方软件源、彩色输出与并行下载配置（需管理员鉴权）",
                "Arch repositories, color output, and parallel downloads (Polkit auth)",
            ),
            mk(
                "etc.makepkg",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::PlainText,
                self.etc_dir.join("makepkg.conf"),
                false,
                true,
                "AUR 源码编译打包配置",
                "Makepkg Build Config",
                "Arch 与 AUR 源码编译标志、并行线程与打包参数（需管理员鉴权）",
                "Compiler flags, parallel build threads, and packaging options (Polkit auth)",
            ),
            mk(
                "etc.mkinitcpio",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::PlainText,
                self.etc_dir.join("mkinitcpio.conf"),
                false,
                true,
                "内核启动镜像配置",
                "Mkinitcpio Initramfs Config",
                "Arch 内核启动模块、钩子顺序与固件打包规则（需管理员鉴权）",
                "Initial ramdisk kernel modules, hooks, and embedded firmware (Polkit auth)",
            ),
            mk(
                "etc.zram",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::IniOrConf,
                self.etc_dir.join("systemd/zram-generator.conf"),
                false,
                true,
                "ZRAM 压缩交换配置",
                "ZRAM Swap Generator",
                "内存压缩交换设备容量与压缩算法设置（需管理员鉴权）",
                "Compressed RAM swap capacity and algorithm (Polkit auth)",
            ),
            mk(
                "etc.thp_madvise",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::IniOrConf,
                self.etc_dir.join("tmpfiles.d/99-niridesk-thp-madvise.conf"),
                false,
                true,
                "透明大页内核守护配置",
                "THP Madvise Tmpfiles Guard",
                "开机自动将透明大页设置为按需模式，避免游戏跨核页表抖动（需管理员鉴权）",
                "Boot-time tmpfiles rule setting Transparent Huge Pages to madvise (Polkit auth)",
            ),
            mk(
                "etc.sysctl_studio",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::IniOrConf,
                self.etc_dir.join("sysctl.d/99-niridesk-studio.conf"),
                false,
                true,
                "Studio 托管内核调优参数",
                "Studio Managed Sysctl Tunables",
                "由系统设置中心托管的虚拟内存与游戏映射内核参数（需管理员鉴权）",
                "Studio-managed virtual memory and gaming sysctl parameters (Polkit auth)",
            ),
            mk(
                "etc.modules_load_niridesk",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::IniOrConf,
                self.etc_dir.join("modules-load.d/99-niridesk-studio.conf"),
                false,
                true,
                "开机自动加载内核模块",
                "Boot Auto-Load Kernel Modules",
                "由 Studio 独立托管的开机自动加载内核模块配置 /etc/modules-load.d/99-niridesk-studio.conf（需管理员鉴权）",
                "Studio-managed boot kernel module auto-load drop-in /etc/modules-load.d/99-niridesk-studio.conf (Polkit auth)",
            ),
            mk(
                "etc.modprobe_blacklist_niridesk",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::IniOrConf,
                self.etc_dir.join("modprobe.d/99-niridesk-blacklist.conf"),
                false,
                true,
                "内核模块黑名单规则",
                "Kernel Module Blacklist Drop-In",
                "由 Studio 独立托管的内核驱动黑名单规则 /etc/modprobe.d/99-niridesk-blacklist.conf，受关键引导模块安全保护（需管理员鉴权）",
                "Studio-managed kernel module blacklist drop-in /etc/modprobe.d/99-niridesk-blacklist.conf with critical-module protection (Polkit auth)",
            ),
            mk(
                "etc.greetd",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::Toml,
                self.etc_dir.join("greetd/config.toml"),
                false,
                true,
                "greetd 登录管理器配置",
                "greetd Display Manager Config",
                "系统开机图形登录会话命令与虚拟终端配置（需管理员鉴权）",
                "Display manager default session command and VT settings (Polkit auth)",
            ),
            mk(
                "etc.hosts",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::PlainText,
                self.etc_dir.join("hosts"),
                false,
                true,
                "静态主机名映射 /etc/hosts",
                "Static Hosts Table (/etc/hosts)",
                "本机局域网主机名与回环地址静态解析映射（需管理员鉴权）",
                "Static hostname-to-IP address mappings (Polkit auth)",
            ),
            mk(
                "etc.environment",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::PlainText,
                self.etc_dir.join("environment"),
                false,
                true,
                "全局环境变量 /etc/environment",
                "System Environment (/etc/environment)",
                "所有登录会话共享的全局系统级环境变量（需管理员鉴权）",
                "System-wide PAM environment variables across all sessions (Polkit auth)",
            ),
            mk(
                "etc.fstab",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::PlainText,
                self.etc_dir.join("fstab"),
                true,
                false,
                "文件系统挂载表",
                "Filesystem Mount Table",
                "磁盘分区 UUID 与文件系统挂载参数（只读保护）",
                "Partition UUIDs and filesystem mount options (read-only guard)",
            ),
        ];

        // Conditional Intel Xe modprobe guard: only shown if actually present on this machine.
        let xe_psr_path = self.etc_dir.join("modprobe.d/xe-display-stability.conf");
        if xe_psr_path.is_file() {
            entries.push(mk(
                "etc.xe_psr",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::IniOrConf,
                xe_psr_path,
                false,
                true,
                "Intel Xe 独显防闪烁参数",
                "Intel Xe Display Stability Guard",
                "内核模块 xe 面板自刷新稳定参数（需管理员鉴权）",
                "Kernel module xe PSR stability parameters (Polkit auth)",
            ));
        }

        // Dynamic /etc drop-in discovery across universal Arch directories.
        let mut seen_paths: HashSet<PathBuf> = HashSet::new();
        for e in &entries {
            if e.category == ConfigCategory::ReadOnlySystemEtc {
                seen_paths.insert(e.path.clone());
                if let Ok(canon) = fs::canonicalize(&e.path) {
                    seen_paths.insert(canon);
                }
            }
        }

        let etc_canon = fs::canonicalize(&self.etc_dir).ok();
        let scan_specs = [
            (
                "sysctl.d",
                "conf",
                ConfigSyntaxKind::IniOrConf,
                "etc.sysctl.",
                "内核参数",
                "Sysctl Config",
                "动态发现的内核运行时参数配置文件（需管理员鉴权）",
                "Dynamically discovered kernel sysctl drop-in config (Polkit auth)",
            ),
            (
                "tmpfiles.d",
                "conf",
                ConfigSyntaxKind::IniOrConf,
                "etc.tmpfiles.",
                "临时文件规则",
                "Tmpfiles Rule",
                "动态发现的开机临时文件与内核参数写回规则（需管理员鉴权）",
                "Dynamically discovered systemd-tmpfiles drop-in rule (Polkit auth)",
            ),
            (
                "modprobe.d",
                "conf",
                ConfigSyntaxKind::IniOrConf,
                "etc.modprobe.",
                "内核模块配置",
                "Modprobe Config",
                "动态发现的内核驱动模块加载与参数配置（需管理员鉴权）",
                "Dynamically discovered kernel module modprobe config (Polkit auth)",
            ),
            (
                "udev/rules.d",
                "rules",
                ConfigSyntaxKind::PlainText,
                "etc.udev.",
                "设备规则",
                "Udev Rule",
                "动态发现的硬件设备权限与热插拔规则（需管理员鉴权）",
                "Dynamically discovered hardware udev rules file (Polkit auth)",
            ),
        ];

        for (subdir, ext, syntax, id_prefix, zh_prefix, en_prefix, desc_zh, desc_en) in scan_specs {
            let dir_path = self.etc_dir.join(subdir);
            let Ok(read_dir) = fs::read_dir(&dir_path) else {
                continue;
            };
            let mut found_files: Vec<(String, PathBuf)> = Vec::new();
            for item in read_dir.flatten() {
                let path = item.path();
                if has_parent_dir_traversal(&path) || is_sensitive_etc_path(&path) {
                    continue;
                }
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if path.extension().and_then(|e| e.to_str()) != Some(ext) {
                    continue;
                }
                let fname = item.file_name().to_string_lossy().into_owned();
                if !is_safe_etc_dropin_filename(&fname) {
                    continue;
                }
                if meta.file_type().is_symlink() {
                    let (Some(canon_etc), Ok(canon_target)) =
                        (etc_canon.as_ref(), fs::canonicalize(&path))
                    else {
                        continue;
                    };
                    if !canon_target.starts_with(canon_etc)
                        || !canon_target.is_file()
                        || is_sensitive_etc_path(&canon_target)
                        || seen_paths.contains(&canon_target)
                    {
                        continue;
                    }
                } else if !meta.is_file() {
                    continue;
                }

                if seen_paths.contains(&path) {
                    continue;
                }
                if let Ok(canon) = fs::canonicalize(&path)
                    && seen_paths.contains(&canon)
                {
                    continue;
                }
                found_files.push((fname, path));
            }
            found_files.sort_by(|a, b| a.0.cmp(&b.0));

            for (fname, path) in found_files {
                seen_paths.insert(path.clone());
                if let Ok(canon) = fs::canonicalize(&path) {
                    seen_paths.insert(canon);
                }
                let spec_id = format!("{id_prefix}{fname}");
                let title_zh = format!("{zh_prefix} {fname}");
                let title_en = format!("{en_prefix}: {fname}");
                entries.push(mk(
                    &spec_id,
                    ConfigCategory::ReadOnlySystemEtc,
                    syntax,
                    path,
                    false,
                    true,
                    &title_zh,
                    &title_en,
                    desc_zh,
                    desc_en,
                ));
            }
        }

        entries
    }
}
