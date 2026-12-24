//! Instant `Ctrl+K` Command & Setting Jump Bar catalog and fuzzy ranker.
//!
//! - **Owns**: `build_jump_catalog` and `search_jump_catalog`, indexing the `Home` overview,
//!   all 10 Studio Domains (every setting card including Wave B deep hardware, ZRAM/boot,
//!   App Store/ports, and user account cards across `zh_CN` + `en_US`), all 18 WCAG AAA
//!   `DesignPreset`s, and all live-parsed `NiriKeybind` chords.
//! - **Does NOT own**: UI overlay rendering (`window.rs`) or sub-tab card scroll routing
//!   (`DomainCoordinator::register_card_in_subtab` in `domains/mod.rs`).
//! - **Purity invariant**: All `title`, `subtitle`, and `badge` strings MUST pass
//!   `niridesk_design::validate_single_language_copy` for both `UiLocale::ZhCn` and `UiLocale::EnUs`.

use niridesk_design::all_presets;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::NiriKeybind;

use crate::i18n_helpers::{
    localize_keybind_category, localize_keybind_title, localize_keychord_badge,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JumpAction {
    /// Switch to `tab` and scroll/flash `card_id`.
    NavigateCard {
        tab: StudioTab,
        card_id: &'static str,
    },
    /// Jump to `Appearance` and immediately apply `preset_id`.
    ApplyThemePreset {
        preset_id: &'static str,
    },
    /// Jump to `NotificationsKeybinds` and pre-fill the keybind search filter with `chord`.
    InspectKeybind {
        chord: String,
    },
}

#[derive(Debug, Clone)]
pub struct JumpItem {
    pub title_zh: String,
    pub title_en: String,
    pub subtitle_zh: String,
    pub subtitle_en: String,
    pub badge_zh: String,
    pub badge_en: String,
    pub keywords: String,
    pub tab: StudioTab,
    pub action: JumpAction,
}

impl JumpItem {
    pub fn title(&self, locale: UiLocale) -> &str {
        match locale {
            UiLocale::ZhCn => &self.title_zh,
            UiLocale::EnUs => &self.title_en,
        }
    }

    pub fn subtitle(&self, locale: UiLocale) -> &str {
        match locale {
            UiLocale::ZhCn => &self.subtitle_zh,
            UiLocale::EnUs => &self.subtitle_en,
        }
    }

    pub fn badge(&self, locale: UiLocale) -> &str {
        match locale {
            UiLocale::ZhCn => &self.badge_zh,
            UiLocale::EnUs => &self.badge_en,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ScoredJumpItem {
    pub item: JumpItem,
    pub score: i64,
}

struct StaticCardSpec {
    tab: StudioTab,
    card_id: &'static str,
    zh: &'static str,
    en: &'static str,
    sub_zh: &'static str,
    sub_en: &'static str,
    kw: &'static str,
}

/// Build the full searchable catalog for `Ctrl+K` across Home, all 10 domains, and 18 presets.
pub fn build_jump_catalog(keybinds: &[NiriKeybind]) -> Vec<JumpItem> {
    let mut catalog = Vec::with_capacity(96 + keybinds.len());

    let static_cards: &[StaticCardSpec] = &[
        // Home: Overview dashboard (listed first so an empty query surfaces it on top)
        StaticCardSpec {
            tab: StudioTab::Home,
            card_id: "home-onboarding",
            zh: "新手就绪引导清单",
            en: "Beginner Readiness Checklist",
            sub_zh: "一站式检查 AUR 助手、镜像源、Fcitx5 输入法、默认终端与过期软件包状态，全部就绪后自动收起",
            sub_en: "Check AUR helper, mirrorlist, Fcitx5 IME, default terminal, and deprecated packages at a glance",
            kw: "home-onboarding onboarding readiness checklist beginner setup aur mirror fcitx5 ime terminal deprecated welcome wizard oobe 新手引导 新手就绪 就绪检查 引导清单 欢迎向导 首次设置",
        },
        StaticCardSpec {
            tab: StudioTab::Home,
            card_id: "home-overview",
            zh: "系统总览",
            en: "System Overview",
            sub_zh: "一眼看懂本机系统版本、内核、处理器、显卡、内存与系统盘占用",
            sub_en: "See your OS, kernel, CPU, GPU, memory, and system disk usage at a glance",
            kw: "home overview dashboard start summary welcome 系统总览 总览 首页 主页 概览",
        },
        StaticCardSpec {
            tab: StudioTab::Home,
            card_id: "home-autofix",
            zh: "一键修复与整机体检",
            en: "One-Click Fix & Health Check",
            sub_zh: "自动发现透明大页、防爆音缓冲与防火墙等问题，并在总览页直接修复",
            sub_en: "Spot THP, audio crackle, and firewall issues and fix them right from the overview",
            kw: "fix autofix repair one click health check problem thp firewall crackle xrun 一键修复 修复 体检 问题 防火墙 透明大页 爆音",
        },
        StaticCardSpec {
            tab: StudioTab::Home,
            card_id: "home-modes",
            zh: "一键场景模式",
            en: "Quick Scene Modes",
            sub_zh: "一键联动勿扰、护眼暖光、防休眠、性能档位与侧栏，并支持恢复先前状态",
            sub_en: "Switch DND, Night Light, idle inhibit, power profile, and rail together in one click with instant undo",
            kw: "home-modes desktop modes scene profile focus gaming presentation eco restore undo 场景模式 一键场景 专注 游戏 演示 省电 恢复",
        },
        StaticCardSpec {
            tab: StudioTab::Home,
            card_id: "home-quick",
            zh: "快捷开关",
            en: "Quick Controls",
            sub_zh: "深色外观、护眼夜灯、游戏性能、无线网络、蓝牙、防爆音与勿扰模式一键切换",
            sub_en: "Toggle dark mode, night light, gaming mode, Wi-Fi, Bluetooth, anti-crackle, and Do Not Disturb",
            kw: "quick toggle switch controls dark light night gaming wifi bluetooth dnd 快捷开关 快捷控制 开关 深色 浅色 夜灯 游戏模式 勿扰",
        },
        StaticCardSpec {
            tab: StudioTab::Home,
            card_id: "home-overview",
            zh: "整机状态",
            en: "Machine Status",
            sub_zh: "查看内存与磁盘占用、运行时长和桌面会话是否在线",
            sub_en: "Check memory and disk usage, uptime, and whether the desktop session is online",
            kw: "machine status hardware memory ram disk uptime session 整机状态 硬件信息 内存 磁盘 运行时长",
        },
        StaticCardSpec {
            tab: StudioTab::Home,
            card_id: "home-launchpad",
            zh: "快速直达工作台",
            en: "Launchpad",
            sub_zh: "按用途直接进入软件、显示、性能与系统配置工作台",
            sub_en: "Jump straight to apps, displays, performance, or system configuration by purpose",
            kw: "launchpad shortcuts where find 快速直达 工作台 入口 导航",
        },
        // Domain 1: Appearance (4 sub-tabs)
        StaticCardSpec {
            tab: StudioTab::Appearance,
            card_id: "appearance-preview",
            zh: "桌面与锁屏实时预览",
            en: "Desktop & Lock Screen Preview",
            sub_zh: "实时联动预览当前壁纸、侧栏停靠、主题焦点环与锁屏磨砂时钟效果",
            sub_en: "Live miniature preview of wallpaper, Spatial Rail, focus ring, and frosted lock screen",
            kw: "preview desktop lockscreen wallpaper focus ring theme dusk 预览 桌面 锁屏 壁纸 实时",
        },
        StaticCardSpec {
            tab: StudioTab::Appearance,
            card_id: "appearance-archetypes",
            zh: "空间结构原型切换",
            en: "Structural Geometry Archetypes",
            sub_zh: "切换建筑锐角、温润触感与工程切角三种桌面几何骨架",
            sub_en: "Switch between Architectural Crisp, Soft Tactile, and Technical Chamfer",
            kw: "archetype crisp soft tactile chamfer geometry corner radius 结构 原型 圆角 侧栏",
        },
        StaticCardSpec {
            tab: StudioTab::Appearance,
            card_id: "appearance-dynamic-remix",
            zh: "壁纸动态取色与光学霜环",
            en: "Dynamic Wallpaper Remix & Frost Ring",
            sub_zh: "自动提取壁纸五组候选种子色、切换八种 OKLCH 情绪变体并开关光学中性霜环",
            sub_en: "Extract five wallpaper seed swatches, switch 8 OKLCH mood variants, and toggle Optical Neutral Frost Ring",
            kw: "dynamic wallpaper color seed variant mood oklch apca frost ring focus 动态 取色 壁纸 种子 变体 霜环 光学",
        },
        StaticCardSpec {
            tab: StudioTab::Appearance,
            card_id: "appearance-presets",
            zh: "十九款主题预设、护眼与实时排版预览",
            en: "19 WCAG AAA Presets, Eye Comfort & Live Typography Preview",
            sub_zh: "切换深浅色、暮岚星蓝等预设、护眼色温、表面不透明度、字号缩放与实时层级预览",
            sub_en: "Configure dark/light polarity, Dusk Material and curated presets, eye comfort, surface opacity, font scale, and live typography preview",
            kw: "theme palette dusk material dms periwinkle dark light eye care opacity font scale typography elevation preview 主题 配色 暮岚星蓝 深色 浅色 护眼 透明度 字体 实时排版 层级预览",
        },
        StaticCardSpec {
            tab: StudioTab::Appearance,
            card_id: "appearance-theme-packs",
            zh: "便携主题包与昼夜自动极性",
            en: "Portable Theme Packs & Day/Night Schedule",
            sub_zh: "导入导出便携主题包并按定时或太阳高度角自动切换深浅外观",
            sub_en: "Import/export portable theme packs and schedule automatic dark/light switching",
            kw: "appearance-theme-packs theme pack ndtheme import export schedule sunrise sunset day night 主题包 导出 导入 昼夜 自动切换",
        },
        StaticCardSpec {
            tab: StudioTab::Appearance,
            card_id: "appearance-shell-layout",
            zh: "侧栏形态、停靠、语言与动效",
            en: "Rail Islands, Dock, Language & Motion",
            sub_zh: "切换多段悬浮岛与经典连续侧栏、独立硬件遥测岛、四向停靠、单语切换、几何圆角、Niri 动画与毛玻璃模糊",
            sub_en: "Switch floating multi-islands vs classic spine rail, telemetry island, 4-way dock, language, corners, Niri animations, and frosted blur",
            kw: "rail style floating islands unified spine telemetry dock edge left right top bottom language locale reduced motion blur animations corner profile 侧栏 悬浮岛 多段 连续 遥测 停靠 方向 语言 动效 动画 模糊 圆角",
        },
        StaticCardSpec {
            tab: StudioTab::Appearance,
            card_id: "appearance-stage-policy",
            zh: "渲染引擎与常驻内存策略",
            en: "Stage Engine & UI Residence Policy",
            sub_zh: "调节桌面面板常驻均衡、按需节能、极速预热策略以及 Vulkan 或 OpenGL 渲染后端优先级",
            sub_en: "Configure Balanced Resident, Eco On-Demand, Ultra-Low Latency, and Vulkan or OpenGL renderer preference",
            kw: "stage rail residence balanced eco ultra low latency memory vram vulkan opengl gl gtk renderer 渲染 引擎 常驻 内存 显存 节能 极速 预热 后端",
        },
        StaticCardSpec {
            tab: StudioTab::Appearance,
            card_id: "appearance-fonts-themes",
            zh: "系统字体、图标与指针主题",
            en: "System Fonts, Icons & Cursor Theme",
            sub_zh: "动态枚举 Fontconfig 界面与等宽字体（含 Nerd Font 检测）、XDG 图标包与鼠标指针主题大小",
            sub_en: "Manage Fontconfig UI/monospace fonts (with Nerd Font detection), XDG icon themes, and cursor theme/size",
            kw: "font fonts sans monospace nerd fontconfig fc-list icon theme cursor size xcursor settings.ini gsettings input.kdl 字体 等宽 图标 主题 指针 光标 大小",
        },
        StaticCardSpec {
            tab: StudioTab::Appearance,
            card_id: "appearance-timezone",
            zh: "系统身份、主机名、时区与网络校时",
            en: "System Identity, Hostname, Timezone & NTP Sync",
            sub_zh: "查看发行版与内核信息、修改主机名、开关网络自动校时并独立设置系统与状态栏时区",
            sub_en: "Inspect OS and kernel identity, change hostname, toggle NTP sync, and configure system and bar timezones",
            kw: "timezone time clock ntp hostname hostnamectl timedatectl os kernel utc sync 时区 时钟 主机名 网络校时 自动校时 同步 状态栏",
        },
        StaticCardSpec {
            tab: StudioTab::Appearance,
            card_id: "appearance-user-account",
            zh: "账户、登录终端与登录界面壁纸",
            en: "User Account, Login Shell & Greeter Wallpaper",
            sub_zh: "查看当前账户 UID 与用户组，切换 Fish/Bash/Zsh 默认登录终端并同步 greetd 登录界面壁纸",
            sub_en: "Inspect account UID and groups, switch login shell (chsh), and sync wallpaper to greetd login screen",
            kw: "account user uid groups login shell chsh fish bash zsh greetd greeter wallpaper 账户 用户 登录终端 登录壁纸 同步壁纸",
        },
        StaticCardSpec {
            tab: StudioTab::Appearance,
            card_id: "appearance-ecosystem",
            zh: "跨生态九大应用主题同步",
            en: "9-App Cross-Ecosystem Theme Synchronization",
            sub_zh: "一键同步 Niri、GTK3/GTK4、Qt6/KDE、Alacritty、Fcitx5、btop、cava、mpv 与 Fish",
            sub_en: "Synchronize Niri, GTK 3/4, Qt6/KDE, Alacritty, Fcitx5, btop, cava, mpv, and Fish",
            kw: "niri gtk qt6 kde alacritty fcitx5 btop cava mpv fish sync 同步 终端 输入法",
        },
        StaticCardSpec {
            tab: StudioTab::Appearance,
            card_id: "appearance-terminal",
            zh: "终端模拟器与命令行环境配置",
            en: "Terminal Emulator & Shell Studio",
            sub_zh: "自动发现并切换默认终端（Alacritty / Foot / Kitty / Ghostty / WezTerm），可视化调节字体、透明度、内边距、光标、回滚、主题同步与 Starship",
            sub_en: "Discover and switch the default terminal (Alacritty / Foot / Kitty / Ghostty / WezTerm) and tune font, opacity, padding, cursor, scrollback, theme sync, and Starship",
            kw: "appearance-terminal terminal emulator shell alacritty foot kitty ghostty wezterm konsole starship font opacity padding cursor scrollback osc52 mod+return 终端 终端配置 默认终端 字体 透明度 内边距 光标 回滚 提示符",
        },
        // Domain 2: Wallpapers
        StaticCardSpec {
            tab: StudioTab::Wallpapers,
            card_id: "wallpapers-gallery",
            zh: "壁纸画廊、播放列表队列与 Steam 创意工坊",
            en: "Wallpaper Gallery, Playlist Queue & Steam Workshop 431960",
            sub_zh: "浏览静态图片、niridesk-wallpaperd 视频与工坊壁纸，加入播放列表队列或按收藏与队列筛选",
            sub_en: "Browse static backdrops, niridesk-wallpaperd GPU videos, and Workshop items; filter or curate the playlist queue",
            kw: "wallpaper workshop 431960 niridesk-wallpaperd niridesk-stage scene video favorite playlist queue add remove 壁纸 创意工坊 动态 视频 收藏 播放列表 加入播放列表 队列",
        },
        StaticCardSpec {
            tab: StudioTab::Wallpapers,
            card_id: "wallpapers-display-fit",
            zh: "多屏壁纸适配与裁切模式",
            en: "Multi-Display Fit, Position & Zoom",
            sub_zh: "配置智能适配、完整包含、铺满裁切及横竖屏居中缩放偏移",
            sub_en: "Configure Auto, Fit, Fill scaling modes plus X/Y alignment and zoom",
            kw: "fit cover contain auto zoom offset crop display wallpaper 适配 裁切 缩放 居中 对齐",
        },
        StaticCardSpec {
            tab: StudioTab::Wallpapers,
            card_id: "wallpapers-scene",
            zh: "动态场景引擎与 X-Ray 属性",
            en: "Dynamic Scene Engine & X-Ray Properties",
            sub_zh: "切换底部交互层以启用 X-Ray 鼠标透视、视差粒子、帧率及工坊自定义属性",
            sub_en: "Configure bottom interactive layer for X-Ray pointer input, parallax, particles, FPS, and project properties",
            kw: "scene xray x-ray layer bottom mouse parallax particles fps speed audio volume property 动态场景 透视 差分 眼动 倍速 音量 属性",
        },
        StaticCardSpec {
            tab: StudioTab::Wallpapers,
            card_id: "wallpapers-playlist",
            zh: "壁纸轮播、壁纸音量、全屏暂停与智能静音",
            en: "Wallpaper Playlist, Audio Volume/Mute & Smart Power",
            sub_zh: "配置播完切换、定时轮播、随机顺序、清空播放列表、壁纸音频音量与静音、全屏暂停及媒体发声自动静音",
            sub_en: "Configure switch-on-finish, rotation intervals, shuffle, clear playlist, wallpaper audio volume and mute, fullscreen pause, and smart mute",
            kw: "playlist clear playlist shuffle reorder timer finish finished eof pause fullscreen mute volume audio queue 轮播 播完切换 随机 排序 上移 下移 清空播放列表 全屏暂停 自动静音 壁纸音量 静音 队列",
        },
        StaticCardSpec {
            tab: StudioTab::Wallpapers,
            card_id: "wallpapers-output-assign",
            zh: "多屏显示器独立壁纸分配",
            en: "Per-Output Display Wallpaper Assignment",
            sub_zh: "为每个已连接显示器单独指派壁纸与适配裁切模式，单屏环境自动保留优雅降级提示",
            sub_en: "Assign distinct wallpapers and fit modes per connected display, with clean single-monitor fallback",
            kw: "output monitor display assignment multi display multi-monitor per-display fit override niri 多屏 显示器 独立壁纸 多屏壁纸分配 分配 适配 覆写",
        },
        StaticCardSpec {
            tab: StudioTab::Wallpapers,
            card_id: "wallpapers-smart-policies",
            zh: "智能遮挡暂停与游戏自动静音策略",
            en: "Smart Occlusion Pause & Gaming Mute Policies",
            sub_zh: "配置手动或全屏遮挡暂停动态壁纸、媒体发声自动静音及游戏模式节能静音联动",
            sub_en: "Configure manual or fullscreen pause, media playback smart mute, and GameMode pause/mute policies",
            kw: "pause resume sigstop sigcont fullscreen smart mute pipewire audio game gamemode 暂停 恢复 智能遮挡暂停 全屏暂停 智能静音 游戏模式",
        },
        // Domain 3: Display & Input
        StaticCardSpec {
            tab: StudioTab::DisplayInput,
            card_id: "display-canvas",
            zh: "多显示器画布、高刷缩放与防黑屏保护",
            en: "Multi-Monitor Spatial Canvas, Scale & VRR",
            sub_zh: "调整多屏分辨率、刷新率、缩放比例、VRR 可变刷新率与 10s 安全回退",
            sub_en: "Configure multi-monitor resolution, refresh rate, fractional scale, VRR, and 10s safety revert",
            kw: "display monitor resolution refresh rate scale vrr revert 显示器 分辨率 刷新率 缩放 可变刷新率",
        },
        StaticCardSpec {
            tab: StudioTab::DisplayInput,
            card_id: "display-luminance",
            zh: "硬件背光亮度与色温夜灯",
            en: "Hardware Brightness & Kelvin Night Light",
            sub_zh: "DDC/CI 硬件调光与 2500K 至 6500K 暖色护眼夜灯",
            sub_en: "DDC/CI hardware luminance and 2500K-6500K warm night light",
            kw: "brightness luminance ddc backlight night light kelvin 亮度 背光 夜灯 色温",
        },
        StaticCardSpec {
            tab: StudioTab::DisplayInput,
            card_id: "display-tiling",
            zh: "Niri 滚动布局、窗口间距与动效",
            en: "Niri Scrolling Layout, Gaps & Animations",
            sub_zh: "调整默认列宽比例、窗口间距、焦点环、焦点跟随鼠标与过渡动画速率",
            sub_en: "Configure default column proportions, window gaps, focus ring, and motion speed",
            kw: "niri scrolling column proportion gaps focus ring animations 平铺 滚动 列宽 间距 动画",
        },
        StaticCardSpec {
            tab: StudioTab::DisplayInput,
            card_id: "display-overview-gestures",
            zh: "总览视图与边缘手势",
            en: "Overview & Edge Gestures",
            sub_zh: "配置总览缩放、背景色、工作区阴影以及热角和拖拽边缘滚动手势",
            sub_en: "Configure overview zoom, backdrop color, shadows, hot corners, and drag edge scroll",
            kw: "display-overview-gestures overview gestures hot-corners dnd edge scroll zoom 总览 手势 热角 边缘滚动",
        },
        StaticCardSpec {
            tab: StudioTab::DisplayInput,
            card_id: "display-named-workspaces",
            zh: "命名工作区管理",
            en: "Named Workspaces",
            sub_zh: "区分持久化固定命名工作区与当前会话临时重命名",
            sub_en: "Manage persistent named workspaces separately from temporary session renames",
            kw: "display-named-workspaces workspace name persistent rename 命名工作区 工作区 重命名",
        },
        StaticCardSpec {
            tab: StudioTab::DisplayInput,
            card_id: "input-devices",
            zh: "键盘连发、XKB 布局、聚焦跟随光标、鼠标触控板与 Fcitx5",
            en: "Keyboard, XKB, Warp Mouse to Focus, Touchpad & Fcitx5",
            sub_zh: "配置按键延迟速率、鼠标加速与聚焦跟随、静止隐藏光标、触控板轻点映射及 Fcitx5",
            sub_en: "Configure key repeat, pointer accel, warp-mouse-to-focus, cursor auto-hide, touchpad tap map, and Fcitx5",
            kw: "keyboard xkb repeat mouse touchpad tap map dwt fcitx5 cursor hide warp focus center-xy 键盘 鼠标 触控板 输入法 光标 聚焦跟随 轻点映射",
        },
        StaticCardSpec {
            tab: StudioTab::DisplayInput,
            card_id: "input-hardware-inspector",
            zh: "已连接输入硬件设备",
            en: "Connected Input Hardware Devices",
            sub_zh: "从内核总线实时识别物理及虚拟键盘、鼠标、触控板、手柄与数位板",
            sub_en: "Inspect physical and virtual keyboards, mice, touchpads, gamepads, and drawing tablets from /proc/bus/input/devices",
            kw: "input hardware usb bluetooth ps2 i2c keyboard mouse touchpad gamepad tablet evdev 输入设备 硬件 键盘 鼠标 触控板 手柄 数位板",
        },
        StaticCardSpec {
            tab: StudioTab::DisplayInput,
            card_id: "input-fcitx5",
            zh: "Fcitx5 输入法一键配置与精细控制中心",
            en: "Fcitx5 Input Method Studio & One-Click Setup",
            sub_zh: "一键安装并配好中文拼音或 Rime 输入法，独立调节输入法顺序、切换热键、候选框方向、云拼音、主题同步与 Wayland/Electron 集成",
            sub_en: "One-click install and configure Chinese Pinyin or Rime, plus granular IM ordering, trigger hotkeys, candidate layout, Cloud Pinyin, theme sync, and Wayland/Electron IME flags",
            kw: "input-fcitx5 fcitx5 ime pinyin rime mozc hangul cloud pinyin fuzzy candidate hotkey classicui wayland electron input method restart pid profile 输入法 拼音 云拼音 模糊音 候选框 热键 诊断 重启 配置",
        },
        StaticCardSpec {
            tab: StudioTab::DisplayInput,
            card_id: "hardware-rgb-peripherals",
            zh: "硬件灯效与外设",
            en: "Hardware Lighting & Peripherals",
            sub_zh: "通过 niridesk-rgb 控制主板 ARGB 灯效与主题色同步，配置 Razer 鼠标 DPI、回报率、无线休眠与电量",
            sub_en: "Control motherboard ENE MS-ARGB lighting with NiriDesk theme sync and Razer DeathAdder V3 HyperSpeed DPI, polling rate, sleep, and battery",
            kw: "argb rgb led ene ms-argb 0cf2:7750 razer deathadder v3 hyperspeed 1532:00c5 mouse dpi polling hz sleep battery 65-niridesk-rgb.rules niridesk-rgb 灯效 主板 鼠标 电量 回报率 休眠 同步主题",
        },
        StaticCardSpec {
            tab: StudioTab::DisplayInput,
            card_id: "default-apps",
            zh: "核心默认应用程序关联",
            en: "Core Default Applications (XDG MIME)",
            sub_zh: "设置默认网页浏览器、文件管理器、终端模拟器与文本编辑器",
            sub_en: "Assign default browser, file manager, terminal emulator, and text editor",
            kw: "xdg-mime default browser terminal file manager editor 默认应用 浏览器 终端 文件管理器",
        },
        StaticCardSpec {
            tab: StudioTab::DisplayInput,
            card_id: "default-apps-media",
            zh: "媒体、PDF 与压缩包默认应用",
            en: "Media, PDF & Archive Default Applications",
            sub_zh: "通过 xdg-mime 关联图片查看器、视频与音频播放器、PDF 阅读器及压缩归档工具",
            sub_en: "Assign default handlers for images, videos, audio, PDF documents, and ZIP archives via xdg-mime",
            kw: "xdg-mime mime image video audio pdf zip archive default apps 默认应用 图片 视频 音频 音乐 压缩包",
        },
        // Domain 4: Audio & Capture
        StaticCardSpec {
            tab: StudioTab::AudioCapture,
            card_id: "audio-master",
            zh: "PipeWire 输出与麦克风路由及 150% 音量增益",
            en: "PipeWire Output & Mic Routing & 150% Over-Amplification",
            sub_zh: "切换默认扬声器、耳机输出与录音麦克风，调节主音量及 150% 音量上限开关",
            sub_en: "Switch default sinks and microphones, adjust master/mic levels, and toggle 150% over-amplification",
            kw: "audio speaker headphone microphone mic input sink source volume mute 150% overamp 音频 扬声器 耳机 麦克风 录音 音量 静音 增益",
        },
        StaticCardSpec {
            tab: StudioTab::AudioCapture,
            card_id: "audio-card-profiles",
            zh: "声卡工作模式与蓝牙编码器 (LDAC / AAC / SBC-XQ)",
            en: "Audio Card Profiles & Bluetooth Codecs (LDAC / AAC / SBC-XQ)",
            sub_zh: "切换蓝牙 A2DP 编码器、专业音频与 HDMI/DP 多声道配置文件",
            sub_en: "Switch Bluetooth LDAC, aptX, AAC, SBC-XQ, and HFP codecs plus Pro Audio and HDMI/DP card profiles",
            kw: "card profile bluetooth codec ldac aptx aptx-hd aac sbc sbc-xq a2dp hfp pro audio hdmi surround pactl 声卡 配置文件 蓝牙 编码器 专业音频 环绕声",
        },
        StaticCardSpec {
            tab: StudioTab::AudioCapture,
            card_id: "audio-echo-cancel",
            zh: "PipeWire 原生 WebRTC 降噪与回声消除",
            en: "PipeWire WebRTC Echo Cancellation & Noise Suppression",
            sub_zh: "启用 PipeWire 内置 WebRTC 降噪与回声消除模块并只读检测 EasyEffects",
            sub_en: "Toggle PipeWire's built-in WebRTC echo-cancel and noise-suppression drop-in with EasyEffects detection",
            kw: "echo cancel noise suppression webrtc aec microphone easyeffects pipewire 降噪 回声消除 麦克风降噪 噪声抑制",
        },
        StaticCardSpec {
            tab: StudioTab::AudioCapture,
            card_id: "audio-input-quantum",
            zh: "PipeWire 采样缓冲帧与 USB 防爆音护盾",
            en: "PipeWire Clock Quantum & USB Anti-Crackle Guard",
            sub_zh: "切换游戏与低延迟采样缓冲帧，并开启高采样率 USB 与游戏防爆音保护",
            sub_en: "Set PipeWire clock quantum presets and toggle high-rate USB/game anti-crackle guard",
            kw: "pipewire quantum latency 256 512 1024 usb 192khz headroom xrun crackle pop wine 延迟 采样帧 爆音 杂音 断流 缓冲 防爆音",
        },
        StaticCardSpec {
            tab: StudioTab::AudioCapture,
            card_id: "audio-mixer",
            zh: "应用独立混音与声卡路由",
            en: "Per-Application Audio Stream Mixer",
            sub_zh: "独立调节每个应用的播放音量、静音状态与目标输出设备",
            sub_en: "Control per-application playback volume, mute state, and target output device",
            kw: "mixer stream per-app routing 混音 应用音量 音频流 路由",
        },
        StaticCardSpec {
            tab: StudioTab::AudioCapture,
            card_id: "capture-center",
            zh: "区域截图、注解编辑与 VA-API 硬件录屏",
            en: "Screenshots, Annotation & VA-API Hardware Recorder",
            sub_zh: "niridesk-capture 原生区域截图、标注与硬件加速 MP4 录屏",
            sub_en: "Native niridesk-capture screenshots, annotation & hardware-accelerated MP4 recording",
            kw: "screenshot niridesk-capture annotate record ffmpeg vaapi nvenc av1 hevc h264 截图 标注 录屏",
        },
        StaticCardSpec {
            tab: StudioTab::AudioCapture,
            card_id: "capture-dynamic-cast",
            zh: "动态投屏与共享管理",
            en: "Dynamic Cast & Screen Sharing",
            sub_zh: "查看活跃投屏会话、切换动态共享目标并检查隐私屏蔽规则",
            sub_en: "Inspect active casts, switch dynamic targets, and review privacy shield rules",
            kw: "capture-dynamic-cast cast screencast pipewire share privacy 动态投屏 投屏 屏幕共享 隐私",
        },
        StaticCardSpec {
            tab: StudioTab::AudioCapture,
            card_id: "capture-ocr-swatches",
            zh: "离线屏幕识字 OCR 与 24 色取色盘",
            en: "Offline Screen OCR & 24-Color Swatch History",
            sub_zh: "使用离线 OCR 识字引擎识别屏幕文字，并管理最近 24 个屏幕吸管取色记录",
            sub_en: "Run offline Chinese/English screen OCR and copy from 24 recent screen color swatches",
            kw: "ocr tesseract color picker swatch hex 识字 取色 色板 颜色",
        },
        // Domain 5: Network & Remote
        StaticCardSpec {
            tab: StudioTab::NetworkRemote,
            card_id: "net-wifi",
            zh: "Wi-Fi、活跃网卡 IP、DNS 预设与网络接口",
            en: "Wi-Fi, Active NIC IPs & Quick DNS Presets",
            sub_zh: "管理无线网络、查看网卡 IPv4 与网关并一键切换公共 DNS 预设",
            sub_en: "Manage Wi-Fi, inspect active interface IPv4 and gateway, and switch DNS presets",
            kw: "network wifi wireless ssid scan ethernet ip ipv4 ipv6 gateway dns dhcp 1.1.1.1 8.8.8.8 网络 无线 热点 扫描 网卡 网关 解析 预设",
        },
        StaticCardSpec {
            tab: StudioTab::NetworkRemote,
            card_id: "net-profiles",
            zh: "已保存的网络配置",
            en: "Saved Network Profiles",
            sub_zh: "查看已保存的 NetworkManager 配置，一键连接断开、切换自动连接或安全删除",
            sub_en: "Manage saved NetworkManager profiles with connect/disconnect, autoconnect, and guarded delete",
            kw: "networkmanager nmcli saved profile connection autoconnect delete uuid wifi ethernet 网络配置 已保存 自动连接 删除",
        },
        StaticCardSpec {
            tab: StudioTab::NetworkRemote,
            card_id: "net-vpn",
            zh: "VPN 与 WireGuard 隧道",
            en: "VPN & WireGuard Tunnels",
            sub_zh: "查看 WireGuard 内核接口与节点流量，并一键启停 WireGuard 或 OpenVPN 隧道配置",
            sub_en: "Inspect WireGuard kernel interfaces and peers, and toggle WireGuard or OpenVPN profiles",
            kw: "vpn wireguard openvpn tunnel peer endpoint wg handshake rx tx 隧道 虚拟专网 节点 加密",
        },
        StaticCardSpec {
            tab: StudioTab::NetworkRemote,
            card_id: "net-proxy",
            zh: "系统代理配置",
            en: "Isolated System Proxy",
            sub_zh: "通过 ~/.config/environment.d/60-niridesk-proxy.conf 独立管理 HTTP、HTTPS、SOCKS5 与免代理规则",
            sub_en: "Manage HTTP, HTTPS, SOCKS5, and NO_PROXY variables in isolated 60-niridesk-proxy.conf",
            kw: "proxy http_proxy https_proxy all_proxy socks5 no_proxy environment.d 代理 系统代理 免代理 直连",
        },
        StaticCardSpec {
            tab: StudioTab::NetworkRemote,
            card_id: "net-hosts",
            zh: "/etc/hosts 自定义映射",
            en: "/etc/hosts Custom Entries",
            sub_zh: "可视化增删 /etc/hosts 隔离区块内的本地域名映射，保留系统条目并自动备份写入",
            sub_en: "Visually edit isolated custom /etc/hosts mappings with pre-write backup and Polkit",
            kw: "hosts /etc/hosts dns domain ip ipv4 ipv6 hostname localhost local dev 自定义映射 域名 本地域名",
        },
        StaticCardSpec {
            tab: StudioTab::NetworkRemote,
            card_id: "net-bluetooth",
            zh: "Bluetooth 蓝牙配对、设备管理与外设电量",
            en: "Bluetooth Adapter, Pair/Forget & Peripheral Battery",
            sub_zh: "开关蓝牙电源、发现并配对或取消配对移除周边外设，查看无线耳机与手柄实时电量",
            sub_en: "Toggle Bluetooth power, scan, pair, connect, unpair, or forget peripherals and monitor battery levels",
            kw: "bluetooth bluez pair unpair forget trust connect disconnect headphone controller battery 蓝牙 配对 取消配对 移除 耳机 手柄 电量",
        },
        StaticCardSpec {
            tab: StudioTab::NetworkRemote,
            card_id: "net-remote",
            zh: "SSH、Tailscale 组网与桌面门户控制",
            en: "SSH, Tailscale Mesh & Desktop Portal Control",
            sub_zh: "一键启停 SSH 与 Tailscale 系统服务，并快速重启 Wayland 屏幕共享门户",
            sub_en: "Start or stop SSH and Tailscale system services via Polkit and restart the Wayland portal",
            kw: "remote ssh sshd tailscale portal screencast sharing enable disable restart 远程 组网 屏幕共享 启停 重启门户",
        },
        // Domain 6: Performance & Gaming
        StaticCardSpec {
            tab: StudioTab::PerformanceGaming,
            card_id: "perf-modes",
            zh: "四档性能模式、自动游戏识别与内核调度",
            en: "4-Stage Performance Profiles, Auto-Gaming & Kernel Schedulers",
            sub_zh: "切换节能、均衡、性能与游戏四档策略，查看 sched_ext 与 GameMode 状态",
            sub_en: "Switch Eco, Balanced, Performance, and Gaming profiles with sched_ext and GameMode status",
            kw: "performance eco balanced gaming auto scx gamemode 性能 节能 均衡 游戏 调度",
        },
        StaticCardSpec {
            tab: StudioTab::PerformanceGaming,
            card_id: "perf-scx-silicon",
            zh: "sched_ext 内核调度器与 CPU 睿频调速",
            en: "sched_ext Kernel Scheduler & CPU Silicon Control",
            sub_zh: "切换 EEVDF 与 scx_lavd / scx_bpfland / scx_rusty / scx_flash 调度器，调节 CPU 调速器、EPP 与睿频",
            sub_en: "Switch EEVDF and sched_ext (scx) BPF schedulers, CPU governor, EPP, and Turbo Boost",
            kw: "sched_ext scx eevdf scx_lavd scx_bpfland scx_rusty scx_flash cpu governor epp turbo boost 内核调度 睿频 调速器 调度器",
        },
        StaticCardSpec {
            tab: StudioTab::PerformanceGaming,
            card_id: "perf-hwmon-matrix",
            zh: "全系统 hwmon 温度与风扇转速矩阵",
            en: "Full-System hwmon Thermal & Fan RPM Matrix",
            sub_zh: "按处理器、显卡、存储与主板分类监控全机传感器温度与风扇 RPM 转速",
            sub_en: "Monitor full-system hwmon temperatures and fan RPM sensors across CPU, GPU, storage, and motherboard",
            kw: "hwmon temperature thermal fan rpm sensors cpu gpu nvme motherboard 温度 风扇 转速 传感器 散热",
        },
        StaticCardSpec {
            tab: StudioTab::PerformanceGaming,
            card_id: "perf-device-tree",
            zh: "PCIe / IOMMU 与 USB 设备拓扑树及脱敏诊断",
            en: "PCIe / IOMMU & USB Device Tree and Diagnostic Export",
            sub_zh: "查看全机 PCIe 链路、内核驱动与 IOMMU 分组，检查 USB 速率并一键复制脱敏诊断报告",
            sub_en: "Inspect PCIe link speeds, drivers, IOMMU groups, and USB speeds with one-click sanitized diagnostics",
            kw: "pcie pci iommu vfio usb speed mbps driver lspci lsusb diagnostic report sanitize 设备树 拓扑 诊断报告 脱敏",
        },
        StaticCardSpec {
            tab: StudioTab::PerformanceGaming,
            card_id: "perf-wireless-battery",
            zh: "无线外设电量中心",
            en: "Wireless Device Batteries",
            sub_zh: "汇总 UPower、内核 HID、BlueZ 蓝牙与 Razer 无线外设实时电量，并提供一键权限与协议开启",
            sub_en: "Monitor live wireless mouse, keyboard, headset, and gamepad batteries across UPower, HID, BlueZ, and Razer with one-click fixes",
            kw: "wireless battery mouse keyboard headset gamepad bluetooth bluez upower razer udev uaccess 无线外设 无线设备 电量 鼠标 键盘 耳机 手柄 蓝牙电量 权限",
        },
        StaticCardSpec {
            tab: StudioTab::PerformanceGaming,
            card_id: "perf-usb-power",
            zh: "USB 外设防断连、充电上限与电源键策略",
            en: "USB Anti-Autosuspend, Battery Limit & Power/Lid Policy",
            sub_zh: "防止 USB 鼠标键盘与声卡自动休眠断连，设置笔记本充电上限并配置 logind 电源键与合盖动作",
            sub_en: "Prevent USB peripheral autosuspend disconnects, set laptop battery charge limit, and configure logind power/lid actions",
            kw: "usb autosuspend udev battery charge threshold limit power button lid logind USB防断连 防休眠 电池充电上限 合盖 电源键",
        },
        StaticCardSpec {
            tab: StudioTab::PerformanceGaming,
            card_id: "perf-mangohud",
            zh: "MangoHud 游戏性能浮层四档预设",
            en: "MangoHud 4-Preset Gaming HUD Overlay",
            sub_zh: "一键切换极简帧率、横条基础信息、详细监控与完整信息四种 MangoHud 样式与角落位置",
            sub_en: "Switch between Minimal FPS, Horizontal Bar, Detailed, and Full MangoHud presets and corner positions",
            kw: "mangohud hud fps overlay minimal horizontal detailed full frametime 帧率 浮层 监控 极简 横条 详细 完整",
        },
        StaticCardSpec {
            tab: StudioTab::PerformanceGaming,
            card_id: "perf-cockpit",
            zh: "处理器与显卡实时监控图表",
            en: "Processor & GPU Live Telemetry Curves",
            sub_zh: "实时查看 CPU 负载、温度频率及显卡显存占用、功耗与风扇转速",
            sub_en: "Monitor live CPU load, clocks, and GPU VRAM usage, board power, and thermals",
            kw: "cpu gpu processor graphics vram watts temp fan 处理器 显卡 显存 温度 功耗 风扇",
        },
        StaticCardSpec {
            tab: StudioTab::PerformanceGaming,
            card_id: "perf-net-disk-io",
            zh: "网络吞吐与物理磁盘读写实时波形",
            en: "Live Network & Physical Disk I/O Waveforms",
            sub_zh: "实时采样活跃网卡收发速率、物理硬盘读写 MB/s 与 IOPS 波形及设备状态",
            sub_en: "Stream real-time network RX/TX, physical disk read/write MB/s, and IOPS waveforms",
            kw: "network disk io throughput waveform mb/s kb/s iops nvme nic rx tx packets 网络吞吐 磁盘读写 波形 网卡 硬盘 流量 速率",
        },
        StaticCardSpec {
            tab: StudioTab::PerformanceGaming,
            card_id: "perf-gpu-routing",
            zh: "应用级显卡路由、CPU 绑核与启动配方",
            en: "Per-App GPU Routing, CPU Affinity & Launch Recipes",
            sub_zh: "为软件配置独显/核显策略、CPU 核心绑定、GameMode、MangoHud、强制 Wayland 与环境变量",
            sub_en: "Assign dGPU/iGPU policy, CPU core pinning, GameMode, MangoHud, Force Wayland, and custom env recipes",
            kw: "gpu routing dgpu igpu discrete integrated cpu affinity core pin p-core e-core ht smt taskset gamemode mangohud wayland proton env 独显 核显 显卡分配 核心绑定 绑核 P核 E核 超线程 启动配方 环境变量",
        },
        StaticCardSpec {
            tab: StudioTab::PerformanceGaming,
            card_id: "perf-app-profiles",
            zh: "应用启动配方 (GameMode / MangoHud / Wayland)",
            en: "Per-App Launch Profiles (GameMode / MangoHud / Wayland)",
            sub_zh: "定制单个应用的 GameMode、MangoHud、强制 Wayland 与自定义环境变量启动配方",
            sub_en: "Configure per-application GameMode, MangoHud, Force Wayland, and custom environment variables",
            kw: "app launch profiles gamemode gamemoderun mangohud force wayland proton sdl electron custom env app_launch_profiles.json 启动配方 游戏模式 环境变量",
        },
        StaticCardSpec {
            tab: StudioTab::PerformanceGaming,
            card_id: "perf-processes",
            zh: "实时进程、优先级、绑核与 GPU 任务管理器",
            en: "Live Process, Priority, Affinity & GPU Task Manager",
            sub_zh: "支持实时刷新、进程优先级调节、即时 CPU 绑核、暂停恢复、cgroup 详情与安全结束进程",
            sub_en: "Live auto-refresh task manager with nice priority, CPU affinity, suspend/resume, cgroup inspection, and kill",
            kw: "process task manager pid cpu ram kill terminate sigkill sigstop suspend resume nice renice priority affinity cgroup live 进程 任务管理器 内存 结束进程 优先级 绑核 暂停 恢复 实时刷新",
        },
        StaticCardSpec {
            tab: StudioTab::PerformanceGaming,
            card_id: "perf-power-timers",
            zh: "空闲自动锁屏、息屏与休眠计时器",
            en: "Idle Auto-Lock, Screen-Off & Suspend Power Timers",
            sub_zh: "配置无操作自动锁定会话、关闭显示器背光与系统待机休眠时间",
            sub_en: "Configure idle durations before locking session, turning off displays, and suspending",
            kw: "power idle lock screen suspend sleep timer 电源 锁屏 息屏 休眠 待机",
        },
        // Domain 7: Storage & Services
        StaticCardSpec {
            tab: StudioTab::StorageServices,
            card_id: "storage-mounts",
            zh: "磁盘分区、NVMe 温度与 UDisks2 移动存储",
            en: "Disk Partitions, NVMe Thermals & Removable Drives",
            sub_zh: "查看挂载点空间占用、固态硬盘温度并一键挂载或弹出移动设备",
            sub_en: "Monitor filesystem usage, NVMe temperatures, and mount or eject UDisks2 removable drives",
            kw: "storage disk mount nvme ssd usb udisks2 eject 存储 磁盘 分区 固态 挂载 弹出",
        },
        StaticCardSpec {
            tab: StudioTab::StorageServices,
            card_id: "storage-smart-fstab",
            zh: "物理硬盘健康、SMART 与 fstab 挂载表",
            en: "Block SMART Health & Read-Only fstab Inspector",
            sub_zh: "只读查看物理硬盘型号、序列号、NVMe 温度损耗、SMART 健康与 /etc/fstab 静态挂载状态",
            sub_en: "Inspect physical drive models, serials, NVMe thermals, unprivileged SMART health, and read-only /etc/fstab mounts",
            kw: "smart smartctl nvme ssd hdd health wear temperature fstab /etc/fstab mount uuid partuuid sysfs 磁盘健康 硬盘健康 寿命 损耗 挂载表 静态挂载",
        },
        StaticCardSpec {
            tab: StudioTab::StorageServices,
            card_id: "storage-zram-maint",
            zh: "ZRAM 内存压缩与后台维护保护",
            en: "ZRAM Memory Compression & Maintenance Guards",
            sub_zh: "可视化配置 ZRAM 容量与 zstd / lz4 压缩算法，开关 systemd-oomd 防卡死与每周 fstrim TRIM",
            sub_en: "Configure ZRAM swap size and zstd/lz4/lzo-rle compression plus systemd-oomd and weekly fstrim.timer TRIM",
            kw: "zram zstd lz4 lzo-rle swap compression systemd-oomd fstrim trim 内存压缩 防卡死 交换空间",
        },
        StaticCardSpec {
            tab: StudioTab::StorageServices,
            card_id: "boot-kernels",
            zh: "内核引导器与默认启动内核切换",
            en: "Bootloader & Default Boot Kernel Switcher",
            sub_zh: "识别 GRUB 或 systemd-boot 引导器并列出全部已安装 Arch 内核，安全切换默认启动项",
            sub_en: "Detect GRUB or systemd-boot, list all installed Arch kernels, and switch the default boot kernel",
            kw: "grub systemd-boot kernel vmlinuz default boot linux linux-zen linux-lts linux-cachyos 内核 引导 启动项 默认内核",
        },
        StaticCardSpec {
            tab: StudioTab::StorageServices,
            card_id: "storage-cleaner",
            zh: "缩略图缓存与回收站安全清理",
            en: "Thumbnail Cache & Trash Cleaner",
            sub_zh: "统计并一键清理用户缩略图缓存与回收站占用空间",
            sub_en: "Inspect and safely clean user thumbnail cache and trash directories",
            kw: "cache trash thumbnails clean free space 缓存 回收站 缩略图 清理",
        },
        StaticCardSpec {
            tab: StudioTab::StorageServices,
            card_id: "services-systemd",
            zh: "systemd 用户与系统服务管理",
            en: "Systemd User & System Service Manager",
            sub_zh: "搜索并启停用户与系统级 systemd 服务，管理开机自启、直达日志并检视单元定义",
            sub_en: "Search and manage user and system systemd units, toggle enablement, open logs, and inspect unit files",
            kw: "systemd service unit start stop restart enable disable polkit cat 服务 单元 启动 停止 重启 自启 定义",
        },
        StaticCardSpec {
            tab: StudioTab::StorageServices,
            card_id: "services-timers",
            zh: "systemd 定时任务与计划调度",
            en: "Systemd Timers & Scheduled Tasks",
            sub_zh: "查看用户与系统定时器下次和上次运行时间，一键启停或立即执行定时任务",
            sub_en: "View user and system systemd timer schedules, toggle activation, and trigger tasks immediately",
            kw: "timer timers schedule cron systemd fstrim paccache snapper trigger run now next last 定时任务 定时器 计划任务 调度 下次运行 立即运行",
        },
        StaticCardSpec {
            tab: StudioTab::StorageServices,
            card_id: "services-boot-profile",
            zh: "开机启动耗时与服务影响分析",
            en: "Boot Timing & Startup Impact Profiler",
            sub_zh: "展示固件、内核与用户空间启动耗时分解，定位最慢的开机服务并一键查日志",
            sub_en: "Inspect firmware, kernel, and userspace boot breakdown alongside slowest systemd startup units",
            kw: "systemd-analyze boot blame startup analyze time 启动分析 开机耗时 启动速度 启动项",
        },
        StaticCardSpec {
            tab: StudioTab::StorageServices,
            card_id: "storage-snapper",
            zh: "Btrfs 系统快照只读概览",
            en: "Btrfs Snapper Snapshot Overview",
            sub_zh: "只读浏览 Btrfs 系统与用户卷快照记录（非 Btrfs 环境自动静默降级）",
            sub_en: "Browse read-only Snapper snapshots across Btrfs subvolumes with graceful fallback when absent",
            kw: "snapper btrfs snapshot backup restore 系统快照 快照 备份",
        },
        StaticCardSpec {
            tab: StudioTab::StorageServices,
            card_id: "services-journal",
            zh: "journalctl 实时系统日志检视器",
            en: "Live journalctl Structured Log Viewer",
            sub_zh: "按服务单元、严重级别与关键词实时筛选查看系统与会话日志",
            sub_en: "Filter live system and session journal logs by unit, priority, and keyword",
            kw: "journalctl logs error warning syslog 日志 报错 排查",
        },
        // Domain 8: Packages & Security
        StaticCardSpec {
            tab: StudioTab::PackagesSecurity,
            card_id: "pkg-app-store",
            zh: "精选软件商店与一键安装",
            en: "Curated App Store & One-Click Install",
            sub_zh: "按分类浏览常用浏览器、办公、媒体、游戏与开发 GUI 软件，一键通过 Polkit 安装",
            sub_en: "Browse curated Arch GUI apps by category and install with one click via Polkit",
            kw: "app store curated apps install gui software 软件商店 精选软件 一键安装 应用商店",
        },
        StaticCardSpec {
            tab: StudioTab::PackagesSecurity,
            card_id: "pkg-aur-onboarding",
            zh: "AUR 社区软件源助手与镜像配置",
            en: "AUR Helper Onboarding & Config",
            sub_zh: "一键引导安装 paru-bin 或 yay-bin，可视化调节 AUR 镜像地址与 BottomUp、SudoLoop、编译后自动清理等行为",
            sub_en: "One-click install paru-bin or yay-bin and visually configure AUR URL mirrors and helper options (BottomUp, SudoLoop, CleanAfter)",
            kw: "pkg-aur-onboarding aur helper paru paru-bin yay yay-bin aururl mirror config bottomup sudoloop cleanafter beginner AUR 助手 社区软件源 镜像 安装 配置",
        },
        StaticCardSpec {
            tab: StudioTab::PackagesSecurity,
            card_id: "pkg-repo-search",
            zh: "Arch 仓库与 AUR 实时搜索及安全系统更新",
            en: "Arch Repo / AUR Live Search & Safe System Upgrade",
            sub_zh: "实时检索官方仓库与 AUR 软件包，并在创建 Snapper 系统快照后安全执行全系统更新",
            sub_en: "Search official Arch repos and AUR packages via paru/pacman and run Snapper-guarded safe system upgrades",
            kw: "arch repo aur search paru pacman system upgrade snapper 安全更新 仓库搜索 滚更 系统更新 软件包搜索",
        },
        StaticCardSpec {
            tab: StudioTab::PackagesSecurity,
            card_id: "pkg-deprecated-migration",
            zh: "过期与移出 AUR 软件包迁移助手",
            en: "Deprecated & Orphaned Package Migration",
            sub_zh: "自动扫描已从 AUR 下架、无维护者或标记过时的外部软件包，推荐官方仓库或活跃替代包并一键终端安全迁移",
            sub_en: "Detect dropped, orphaned, or out-of-date AUR packages, recommend official or active replacements, and migrate safely in terminal",
            kw: "pkg-deprecated-migration deprecated orphan dropped out-of-date aur migrate replace antigravity-latest-bin foreign packages 过期包 弃用 移出 迁移 替代包 无维护者 过时",
        },
        StaticCardSpec {
            tab: StudioTab::PackagesSecurity,
            card_id: "pkg-mirrorlist",
            zh: "Arch 地区镜像预设与 Mirrorlist 测速排序",
            en: "Arch Regional Mirror Presets & Speed Benchmarker",
            sub_zh: "按中国大陆、全球、亚太、欧洲、北美一键加载优质 HTTPS 镜像预设，异步检测 RTT 延迟并经 Polkit 备份保存",
            sub_en: "Load curated regional HTTPS mirror presets (China, Global, APAC, Europe, North America), benchmark RTT latency, and save via Polkit",
            kw: "pkg-mirrorlist arch mirrorlist pacman region preset china tuna ustc bfsu speed latency rtt benchmark sort server 镜像源 镜像预设 中国大陆 镜像测速 测速 排序 延迟",
        },
        StaticCardSpec {
            tab: StudioTab::PackagesSecurity,
            card_id: "pkg-ports-rules",
            zh: "监听端口审计与防火墙规则管理",
            en: "Listening Ports & Firewall Rules Manager",
            sub_zh: "实时查看本机 TCP 与 UDP 监听端口及对应进程，直接添加或删除 UFW 与 firewalld 放行规则",
            sub_en: "Inspect live TCP and UDP listening ports with owning processes and manage UFW or firewalld rules",
            kw: "listening ports ss tcp udp firewall rules ufw firewalld allow deny 监听端口 端口审计 防火墙规则",
        },
        StaticCardSpec {
            tab: StudioTab::PackagesSecurity,
            card_id: "pkg-inventory",
            zh: "Arch 软件包统计与可选组件一键安装",
            en: "Arch Package Summary & Optional Tool Installer",
            sub_zh: "查看 pacman 已装包与孤立包，一键在终端安装可选系统与录屏组件",
            sub_en: "Inspect pacman inventory and launch safe terminal installs for optional desktop tools",
            kw: "pacman paru aur packages updates optional install 软件包 更新 安装 孤立包",
        },
        StaticCardSpec {
            tab: StudioTab::PackagesSecurity,
            card_id: "pkg-browser",
            zh: "已安装桌面应用与软件包完整浏览",
            en: "Installed Applications & Packages Browser",
            sub_zh: "搜索全部带图标的桌面应用、显式安装、AUR 与孤立包，一键启动应用或在终端卸载",
            sub_en: "Search all installed desktop apps and Arch packages with icons, launch apps, or uninstall in terminal",
            kw: "apps software applications packages icon icons launch uninstall explicit foreign aur orphans 软件 应用 图标 软件包 卸载 启动 显式 列表",
        },
        StaticCardSpec {
            tab: StudioTab::PackagesSecurity,
            card_id: "pkg-browser",
            zh: "开机自启管理与软件统一控制",
            en: "Startup Autostart Manager & Unified Software Control",
            sub_zh: "管理桌面会话开机自启项、应用启动策略与已安装软件统一控制",
            sub_en: "Manage desktop session autostart entries, launch policies, and unified software control",
            kw: "autostart startup login xdg desktop software control 开机自启 自启管理 登录启动 软件控制",
        },
        StaticCardSpec {
            tab: StudioTab::PackagesSecurity,
            card_id: "pkg-flatpak-sandbox",
            zh: "Flatpak 应用与沙盒权限控制",
            en: "Flatpak Apps & Sandbox Permissions",
            sub_zh: "可视化切换 Flatpak 应用的网络、Wayland、X11、GPU DRI、音频、蓝牙与文件系统权限覆写",
            sub_en: "Visually toggle Flatpak network, Wayland, X11, GPU DRI, audio, Bluetooth, and filesystem sandbox overrides",
            kw: "flatpak flatseal sandbox permissions override network wayland x11 dri gpu bluetooth home host reset update uninstall 沙盒 权限 覆写 沙盒权限 卸载 更新",
        },
        StaticCardSpec {
            tab: StudioTab::PackagesSecurity,
            card_id: "pkg-containers",
            zh: "容器与虚拟化环境控制",
            en: "Containers & Virtualization Engines",
            sub_zh: "查看并一键启停 Docker、Podman、Waydroid 与 Libvirt/KVM 服务运行状态",
            sub_en: "Monitor and start or stop Docker, Podman, Waydroid, and Libvirt/KVM services via Polkit",
            kw: "docker podman waydroid libvirt kvm containers virtualization start stop 容器 虚拟机 启停",
        },
        StaticCardSpec {
            tab: StudioTab::PackagesSecurity,
            card_id: "pkg-live-containers",
            zh: "实时容器管理与 Waydroid 应用启动器",
            en: "Live Containers & Waydroid Apps Launcher",
            sub_zh: "启停或重启 Docker 与 Podman 容器、查看最近 80 行运行日志，并快速启动 Waydroid Android 应用",
            sub_en: "Start, stop, or restart Docker/Podman containers, inspect 80-line logs, and launch Waydroid Android apps",
            kw: "docker podman container live logs start stop restart waydroid android apps launcher 容器 日志 启动 停止 重启 安卓 应用",
        },
        StaticCardSpec {
            tab: StudioTab::PackagesSecurity,
            card_id: "pkg-security",
            zh: "防火墙开关、Polkit 鉴权、密钥环与录屏隐私",
            en: "Firewall Control, Polkit, Keyring & Screencast Privacy",
            sub_zh: "一键启停 UFW/firewalld 主机防火墙，检查 Polkit 权限代理与录屏隐身保护",
            sub_en: "Toggle UFW or firewalld host firewall via Polkit and verify secret keyring and screencast privacy",
            kw: "security firewall ufw firewalld polkit keyring privacy enable disable 安全 防火墙 密钥环 隐私",
        },
        StaticCardSpec {
            tab: StudioTab::PackagesSecurity,
            card_id: "pkg-passkey-vault",
            zh: "通行密钥与 SSH 密钥保险箱",
            en: "Passkeys & SSH Key Vault",
            sub_zh: "管理本地加密 WebAuthn 通行密钥、FIDO2 安全密钥状态、SSH 代理与离线备份",
            sub_en: "Manage local encrypted WebAuthn passkeys, FIDO2 status, SSH agent, and encrypted backups",
            kw: "passkey passkeys fido2 ctap2 webauthn ssh sk ed25519 es256 tpm2 vault ssh_auth_sock backup 通行密钥 密钥 保险箱 备份",
        },
        // Domain 9: Notifications, Keybinds & Window Rules
        StaticCardSpec {
            tab: StudioTab::NotificationsKeybinds,
            card_id: "notif-rules",
            zh: "应用级通知过滤、搜索与紧急度规则",
            en: "Per-App Notification Search, Regex & Urgency Rules",
            sub_zh: "添加、启用或删除按应用与标题匹配的通知规则，并在通知抽屉按 Ctrl+F 实时搜索筛选",
            sub_en: "Create, toggle, and delete regex notification rules and filter drawer notifications live with Ctrl+F",
            kw: "notifications rules dnd mute ignore urgency regex search filter ctrl+f 通知 勿扰 规则 过滤 紧急度 搜索 筛选",
        },
        StaticCardSpec {
            tab: StudioTab::NotificationsKeybinds,
            card_id: "notif-history",
            zh: "最近通知历史与测试触发器",
            en: "Recent Notification History & Rule Tester",
            sub_zh: "查看本地 SQLite 通知归档记录，并一键发送测试桌面通知验证过滤与紧急度规则",
            sub_en: "Inspect recent SQLite notification history and send live test notifications to verify filter rules",
            kw: "notification history sqlite archive test notification dbus notify-send 通知历史 历史记录 测试通知 发送通知",
        },
        StaticCardSpec {
            tab: StudioTab::NotificationsKeybinds,
            card_id: "keybinds-table",
            zh: "全局快捷键矩阵与自定义快捷键管理",
            en: "Global Keybind Matrix & Custom Shortcut Manager",
            sub_zh: "检索全部 Niri 快捷键组合，并可视化新增或删除带冲突提示的自定义快捷键",
            sub_en: "Search all Niri shortcuts and visually add or remove validated custom keybinds with live conflict hints",
            kw: "keybinds shortcuts hotkeys kbd mod bindings custom conflict add edit delete 快捷键 热键 键位 绑定 自定义快捷键 冲突提示 新增",
        },
        StaticCardSpec {
            tab: StudioTab::NotificationsKeybinds,
            card_id: "niri-window-rules",
            zh: "Niri 应用窗口规则与防录屏隐私",
            en: "Visual Niri Custom Window Rules & Screencast Privacy",
            sub_zh: "可视化定制应用默认悬浮、最大化、全屏、透明度、列宽比例、目标工作区与防录屏隐私屏蔽",
            sub_en: "Configure per-app floating, maximized, fullscreen, opacity, column width, workspace, and screencast privacy rules",
            kw: "window rules niri floating maximized fullscreen opacity screencast privacy block-out workspace kdl 窗口规则 应用窗口 悬浮 全屏 透明度 列宽 防录屏 隐私",
        },
        StaticCardSpec {
            tab: StudioTab::NotificationsKeybinds,
            card_id: "niri-live-windows",
            zh: "运行中窗口快速提取规则",
            en: "Live Running Window Rule Picker",
            sub_zh: "从当前打开的窗口一键抓取应用标识并填充到窗口规则编辑器",
            sub_en: "Pick any open window to fill its app ID into the window rule editor",
            kw: "niri-live-windows live windows picker rule app_id 运行中窗口 窗口拾取",
        },
        // Domain 10: Configs & System Audit
        StaticCardSpec {
            tab: StudioTab::ConfigsAudit,
            card_id: "kernel-tunables",
            zh: "内核参数、透明大页与 pacman 一键调优",
            en: "Kernel Tunables, THP & Pacman Quick Controls",
            sub_zh: "图形化切换透明大页按需模式、游戏内存映射预设与 pacman 并行下载",
            sub_en: "Configure THP madvise mode, VM game mapping presets, and pacman parallel downloads via Polkit",
            kw: "thp transparent hugepage madvise sysctl swappiness max_map_count pacman parallel downloads kernel tuning 透明大页 内核调优 内核参数 并行下载",
        },
        StaticCardSpec {
            tab: StudioTab::ConfigsAudit,
            card_id: "kernel-modules",
            zh: "内核模块监控、开机自启与黑名单策略",
            en: "Kernel Modules Inspector, Auto-Load & Blacklist",
            sub_zh: "实时查看 /proc/modules 运行中模块，管理开机自动加载与安全模块黑名单独立规则",
            sub_en: "Inspect live /proc/modules state and manage isolated boot auto-load and protected modprobe blacklist drop-ins",
            kw: "kernel modules lsmod proc modules-load modprobe blacklist driver dropin 内核模块 模块 自启 黑名单 驱动",
        },
        StaticCardSpec {
            tab: StudioTab::ConfigsAudit,
            card_id: "configs-user-env",
            zh: "用户会话环境变量",
            en: "Session Environment Variables",
            sub_zh: "通过 ~/.config/environment.d/61-niridesk-user-env.conf 独立管理会话环境变量与 Wayland 预设",
            sub_en: "Manage isolated session environment variables (EDITOR, PROTON_ENABLE_WAYLAND, etc.) in 61-niridesk-user-env.conf",
            kw: "env environment.d 61-niridesk-user-env editor proton electron wayland sdl qt 会话环境变量 环境变量 变量 预设",
        },
        StaticCardSpec {
            tab: StudioTab::ConfigsAudit,
            card_id: "configs-editor",
            zh: "全系统配置文件编辑器、搜索、差异预览与撤销",
            en: "Full-OS Config Editor, Search, Diff Preview & Undo",
            sub_zh: "统一搜索并安全编辑 Niri、桌面应用与 /etc 系统配置，支持 Polkit 备份写入与一键撤销",
            sub_en: "Search and safely edit Niri, desktop app, and /etc system configs with Polkit backups, diff preview, and undo",
            kw: "kdl config editor etc sysctl tmpfiles udev diff preview validate undo backup polkit 配置 编辑器 系统配置 差异 校验 撤销",
        },
        StaticCardSpec {
            tab: StudioTab::ConfigsAudit,
            card_id: "system-audit",
            zh: "七层系统健康诊断中心",
            en: "7-Layer System Health Audit",
            sub_zh: "一键全面体检合成器、显卡编解码、PipeWire、桌面门户、输入法、存储与安全",
            sub_en: "Run a 7-layer diagnostic across compositor, GPU VA-API, PipeWire, portals, IME, ZRAM, and security",
            kw: "audit health diagnostic check seven layer 诊断 体检 健康 检查",
        },
        StaticCardSpec {
            tab: StudioTab::ConfigsAudit,
            card_id: "pacnew-resolver",
            zh: "Arch pacnew 与 pacsave 更新残留合并",
            en: "Arch .pacnew & .pacsave Diff Resolver",
            sub_zh: "扫描 /etc 下的 pacnew 与 pacsave 文件，对比差异并经 Polkit 备份应用或清理",
            sub_en: "Scan /etc for .pacnew and .pacsave files, inspect unified diffs, and resolve safely via Polkit backups",
            kw: "pacnew pacsave pacdiff merge diff etc pacman update resolve 更新残留 配置合并 差异 清理",
        },
        StaticCardSpec {
            tab: StudioTab::ConfigsAudit,
            card_id: "kdl-snapshots",
            zh: "配置快照管理与恢复出厂默认设置",
            en: "Config Snapshots & Transactional Factory Defaults",
            sub_zh: "创建与恢复时间点配置快照，或在保留显示器与硬件参数前提下恢复出厂默认",
            sub_en: "Create or restore config snapshots and run transactional factory reset preserving monitor guards",
            kw: "snapshot backup restore rollback factory reset default 快照 备份 恢复 回滚 出厂设置",
        },
        StaticCardSpec {
            tab: StudioTab::ConfigsAudit,
            card_id: "config-backups-history",
            zh: "单文件配置历史备份归档浏览",
            en: "Config Backup History Archive",
            sub_zh: "查看编辑器、内核调优、模块策略与 pacnew 处理前自动留存的历史备份文件",
            sub_en: "Inspect and manage local .bak backups archived before config edits, tuning, and .pacnew actions",
            kw: "config backups history bak archive preview delete 配置备份 历史备份 归档 预览",
        },
        StaticCardSpec {
            tab: StudioTab::ConfigsAudit,
            card_id: "configs-portable-bundle",
            zh: "跨机便携迁移包与恢复",
            en: "Portable Machine Migration Bundle",
            sub_zh: "导出可移植配置的 tar.gz 迁移包，支持安全防穿越预览、KDL 语法校验与事务导入",
            sub_en: "Export portable configs into a .tar.gz migration bundle with tar-slip-safe preview and KDL-validated import",
            kw: "portable bundle migrate export import tar.gz backup migration 迁移包 导出 导入 跨机迁移 打包",
        },
        // Wave E — All-in-One OS Convergence cards
        StaticCardSpec {
            tab: StudioTab::StorageServices,
            card_id: "storage-snapper-coredump",
            zh: "快照差异恢复与崩溃记录",
            en: "Snapshot Diff Restore & Crash Inspector",
            sub_zh: "对比 Btrfs Snapper 快照差异并安全恢复单文件，审阅与清理 systemd-coredump 崩溃转储",
            sub_en: "Diff Btrfs Snapper snapshots for single-file restore and inspect or vacuum systemd-coredump records",
            kw: "snapper diff restore undochange coredump coredumpctl crash vacuum 快照差异 单文件恢复 崩溃记录 崩溃转储",
        },
        StaticCardSpec {
            tab: StudioTab::Appearance,
            card_id: "appearance-users-bio-locale",
            zh: "多用户权限、指纹 PAM 与系统语言",
            en: "Accounts, Biometric PAM & System Locale",
            sub_zh: "管理本机账户桌面用户组、fprintd 指纹认证服务以及 locale.conf 与 vconsole.conf",
            sub_en: "Manage local desktop user groups, fprintd biometric PAM services, and /etc/locale.conf & /etc/vconsole.conf",
            kw: "users groups wheel fprintd fingerprint pam locale vconsole keymap font 多用户 用户组 指纹 系统语言",
        },
        StaticCardSpec {
            tab: StudioTab::PackagesSecurity,
            card_id: "pkg-firmware-trust",
            zh: "固件健康与外设信任状态",
            en: "Firmware Health & Bus Trust",
            sub_zh: "查询 fwupd 与 LVFS 固件更新状态，并审阅 Thunderbolt 与 USB 外设授权情况",
            sub_en: "Inspect fwupd/LVFS firmware health and review Thunderbolt & USB device authorization",
            kw: "fwupd fwupdmgr lvfs firmware thunderbolt usb trust authorize 固件更新 固件 外设信任 授权",
        },
        StaticCardSpec {
            tab: StudioTab::AudioCapture,
            card_id: "audio-privacy-shield",
            zh: "麦克风与摄像头隐私护盾",
            en: "Mic & Camera Privacy Shield",
            sub_zh: "实时审阅占用摄像头与麦克风的进程，提供一键静音与 uvcvideo 驱动级屏蔽",
            sub_en: "Audit active camera and microphone holders, toggle global mic mute, and block uvcvideo via Polkit",
            kw: "privacy shield camera microphone uvcvideo v4l2 alsa mute 隐私护盾 摄像头 麦克风 静音",
        },
        StaticCardSpec {
            tab: StudioTab::NetworkRemote,
            card_id: "net-cups-printers",
            zh: "CUPS 打印机与队列",
            en: "CUPS Printers & Queue",
            sub_zh: "通过原生 IPP 协议直连本机 CUPS 服务，管理默认打印机、暂停状态与待打印任务",
            sub_en: "Manage local CUPS printers, default destination, pause/resume, and print jobs over native IPP 2.0",
            kw: "cups ipp printer queue default pause resume cancel job 打印机 打印队列 默认打印机",
        },
        StaticCardSpec {
            tab: StudioTab::PerformanceGaming,
            card_id: "perf-wakeup-sources",
            zh: "USB 与 ACPI 睡眠唤醒源",
            en: "USB & ACPI Wakeup Sources",
            sub_zh: "防止外设或主板事件误唤醒休眠系统，规则独立持久化至 udev 与 tmpfiles.d",
            sub_en: "Prevent unwanted wake-from-suspend events via isolated udev and tmpfiles.d rules",
            kw: "wakeup acpi usb suspend sleep udev tmpfiles 唤醒源 休眠唤醒 睡眠唤醒",
        },
        StaticCardSpec {
            tab: StudioTab::Appearance,
            card_id: "appearance-rail-modules",
            zh: "空间侧栏模块编排与声明式胶囊",
            en: "Spatial Rail Modules & Status Capsules",
            sub_zh: "自定义时钟与农历格式、五岛模块启停、控制按钮顺序与零脚本状态胶囊",
            sub_en: "Configure clock and lunar formats, five-island module visibility, control ordering, and zero-script status capsules",
            kw: "rail modules clock lunar capsules ordering declarative status 侧栏模块 时钟格式 农历 声明式胶囊 按钮排序",
        },
        StaticCardSpec {
            tab: StudioTab::Appearance,
            card_id: "appearance-accessibility",
            zh: "无障碍与视觉舒适度",
            en: "Accessibility & Visual Comfort",
            sub_zh: "一键联动高对比度、大号指针、全局字号缩放与减弱动效",
            sub_en: "Coordinate high contrast, large cursors, text scaling, and reduced motion across GTK, Niri, and portal settings",
            kw: "accessibility high contrast cursor size text scale reduced motion 无障碍 高对比度 大号指针 减弱动效",
        },
        StaticCardSpec {
            tab: StudioTab::PerformanceGaming,
            card_id: "perf-power-endurance",
            zh: "功耗估算与精细续航策略",
            en: "Power Telemetry & Endurance",
            sub_zh: "直接读取内核 sysfs 估算整机功耗、电池健康与剩余续航，并持久化节能策略",
            sub_en: "Read kernel sysfs directly for wattage, battery health, and runtime estimates, with persistent power tuning",
            kw: "power battery endurance wattage aspm alpm epp platform_profile 功耗 续航 电池健康 节能策略",
        },
    ];

    for spec in static_cards {
        catalog.push(JumpItem {
            title_zh: spec.zh.to_string(),
            title_en: spec.en.to_string(),
            subtitle_zh: spec.sub_zh.to_string(),
            subtitle_en: spec.sub_en.to_string(),
            badge_zh: spec.tab.label(UiLocale::ZhCn).to_string(),
            badge_en: spec.tab.label(UiLocale::EnUs).to_string(),
            keywords: spec.kw.to_string(),
            tab: spec.tab,
            action: JumpAction::NavigateCard {
                tab: spec.tab,
                card_id: spec.card_id,
            },
        });
    }

    // 2. All 18 Curated WCAG AAA Design Presets
    for preset in all_presets() {
        catalog.push(JumpItem {
            title_zh: format!("应用主题预设：{}", preset.label_zh),
            title_en: format!("Apply Theme Preset: {}", preset.label_en),
            subtitle_zh: preset.tagline_zh.to_string(),
            subtitle_en: preset.tagline_en.to_string(),
            badge_zh: "主题预设".to_string(),
            badge_en: "Theme Preset".to_string(),
            keywords: format!(
                "{} {} {} {:?} preset theme 主题 预设",
                preset.id, preset.label_zh, preset.label_en, preset.corner_profile
            ),
            tab: StudioTab::Appearance,
            action: JumpAction::ApplyThemePreset {
                preset_id: preset.id,
            },
        });
    }

    // 3. Live Niri Keybinds
    for kb in keybinds {
        let title_zh = localize_keybind_title(kb, UiLocale::ZhCn);
        let title_en = localize_keybind_title(kb, UiLocale::EnUs);
        let cat_zh = localize_keybind_category(&kb.category, UiLocale::ZhCn);
        let cat_en = localize_keybind_category(&kb.category, UiLocale::EnUs);
        let badge_zh = localize_keychord_badge(&kb.chord, UiLocale::ZhCn);
        let badge_en = localize_keychord_badge(&kb.chord, UiLocale::EnUs);

        catalog.push(JumpItem {
            title_zh,
            title_en,
            subtitle_zh: format!("快捷键组：{cat_zh}"),
            subtitle_en: format!("Category: {cat_en}"),
            badge_zh,
            badge_en,
            keywords: format!(
                "{} {} {} {} keybind shortcut 快捷键",
                kb.chord,
                kb.category,
                kb.action,
                kb.title.as_deref().unwrap_or("")
            ),
            tab: StudioTab::NotificationsKeybinds,
            action: JumpAction::InspectKeybind {
                chord: kb.chord.clone(),
            },
        });
    }

    catalog
}

/// Filter and rank `catalog` against a fuzzy query (`""` returns top curated cards).
/// Matches both Chinese and English queries regardless of the currently active UI language!
pub fn search_jump_catalog(catalog: &[JumpItem], query: &str, limit: usize) -> Vec<ScoredJumpItem> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return catalog
            .iter()
            .take(limit)
            .enumerate()
            .map(|(idx, item)| ScoredJumpItem {
                item: item.clone(),
                score: 1000 - (idx as i64),
            })
            .collect();
    }

    let tokens: Vec<&str> = q.split_whitespace().filter(|t| !t.is_empty()).collect();
    let mut results = Vec::new();

    for item in catalog {
        let mut total_score = 0_i64;
        let mut matched_all = true;

        for tok in &tokens {
            let s = best_token_score(item, tok);
            if s <= 0 {
                matched_all = false;
                break;
            }
            total_score += s;
        }

        if matched_all && total_score > 0 {
            if !matches!(item.action, JumpAction::InspectKeybind { .. }) {
                total_score += 25;
            }
            results.push(ScoredJumpItem {
                item: item.clone(),
                score: total_score,
            });
        }
    }

    results.sort_by_key(|a| std::cmp::Reverse(a.score));
    results.truncate(limit);
    results
}

fn best_token_score(item: &JumpItem, tok: &str) -> i64 {
    let fields = [
        (&item.title_zh, 150_i64),
        (&item.title_en, 145),
        (&item.badge_zh, 140),
        (&item.badge_en, 140),
        (&item.keywords, 115),
        (&item.subtitle_zh, 95),
        (&item.subtitle_en, 95),
    ];

    let mut best = 0_i64;
    for (field, weight) in fields {
        let lower = field.to_lowercase();
        if lower == tok {
            best = best.max(weight + 120);
        } else if lower.starts_with(tok) {
            best = best.max(weight + 80);
        } else if lower.contains(tok) {
            best = best.max(weight + 40);
        } else if is_subsequence(tok, &lower) {
            best = best.max(weight / 2);
        }
    }
    best
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    if needle.chars().count() < 2 {
        return false;
    }
    let mut n_iter = needle.chars();
    let Some(mut target) = n_iter.next() else {
        return true;
    };
    for ch in haystack.chars() {
        if ch == target {
            match n_iter.next() {
                Some(next_c) => target = next_c,
                None => return true,
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jump_catalog_scores_wallpapers_display_fit_and_badge_zh() {
        let catalog = build_jump_catalog(&[]);

        let fit_hits = search_jump_catalog(&catalog, "壁纸适配", 8);
        assert!(
            fit_hits.iter().any(|h| matches!(
                h.item.action,
                JumpAction::NavigateCard {
                    card_id: "wallpapers-display-fit",
                    ..
                }
            )),
            "expected wallpapers-display-fit in ZhCn query results"
        );

        let badge_hits = search_jump_catalog(&catalog, "主题预设", 10);
        assert!(!badge_hits.is_empty(), "expected badge_zh match for 主题预设");
        assert!(
            badge_hits
                .iter()
                .all(|h| h.item.badge_zh == "主题预设" || h.score > 0),
            "unexpected non-positive score in badge_zh hits"
        );
    }

    #[test]
    fn jump_catalog_covers_wave9_and_10_controls_cleanly() {
        let catalog = build_jump_catalog(&[]);
        for (query, expected_card) in [
            ("播完切换", "wallpapers-playlist"),
            ("清空播放列表", "wallpapers-playlist"),
            ("clear playlist", "wallpapers-playlist"),
            ("wallpaper audio volume", "wallpapers-playlist"),
            ("加入播放列表", "wallpapers-gallery"),
            ("warp mouse focus", "input-devices"),
            ("实时排版", "appearance-presets"),
            ("bluetooth forget", "net-bluetooth"),
            ("notification search ctrl+f", "notif-rules"),
            ("透明大页 内核调优", "kernel-tunables"),
            ("系统配置 编辑器", "configs-editor"),
            ("开机自启", "pkg-browser"),
            ("开机耗时 启动分析", "services-boot-profile"),
            ("系统快照", "storage-snapper"),
            ("硬盘健康 smart fstab", "storage-smart-fstab"),
            ("smart health fstab", "storage-smart-fstab"),
            ("定时任务 定时器", "services-timers"),
            ("systemd timers schedule", "services-timers"),
            ("主机名 网络校时", "appearance-timezone"),
            ("DNS 预设", "net-wifi"),
            ("进程 优先级 暂停", "perf-processes"),
            ("自定义快捷键", "keybinds-table"),
            ("系统总览", "home-overview"),
            ("一键场景模式", "home-modes"),
            ("场景模式", "home-modes"),
            ("desktop modes", "home-modes"),
            ("quick scene modes", "home-modes"),
            ("一键修复", "home-autofix"),
            ("快捷开关", "home-quick"),
            ("整机状态", "home-overview"),
            ("overview", "home-overview"),
            ("one click fix", "home-autofix"),
            // Wave B cards
            ("登录终端 登录壁纸", "appearance-user-account"),
            ("greeter wallpaper", "appearance-user-account"),
            ("内核调度 睿频", "perf-scx-silicon"),
            ("sched_ext eevdf", "perf-scx-silicon"),
            ("温度 风扇 传感器", "perf-hwmon-matrix"),
            ("hwmon rpm", "perf-hwmon-matrix"),
            ("USB防断连 电池充电上限", "perf-usb-power"),
            ("usb autosuspend logind", "perf-usb-power"),
            ("无线外设 电量", "perf-wireless-battery"),
            ("wireless battery bluez", "perf-wireless-battery"),
            ("内存压缩 防卡死", "storage-zram-maint"),
            ("zram zstd systemd-oomd", "storage-zram-maint"),
            ("引导 启动项", "boot-kernels"),
            ("grub systemd-boot", "boot-kernels"),
            ("软件商店 精选软件", "pkg-app-store"),
            ("curated apps", "pkg-app-store"),
            ("仓库搜索 系统更新", "pkg-repo-search"),
            ("aur search", "pkg-repo-search"),
            ("监听端口 防火墙规则", "pkg-ports-rules"),
            ("listening ports tcp udp", "pkg-ports-rules"),
            // Domain 1 4-subtab & font/icon/cursor cards
            ("侧栏 停靠 模糊 动效", "appearance-shell-layout"),
            ("rail dock language blur motion", "appearance-shell-layout"),
            ("系统字体 图标 指针", "appearance-fonts-themes"),
            ("fontconfig nerd font icon cursor size", "appearance-fonts-themes"),
            // Domain 5 sub-tabs & new VPN/Proxy/Hosts/Profiles cards
            ("已保存的网络配置 自动连接", "net-profiles"),
            ("saved profiles autoconnect", "net-profiles"),
            ("WireGuard 隧道", "net-vpn"),
            ("wireguard openvpn tunnel", "net-vpn"),
            ("系统代理 SOCKS5", "net-proxy"),
            ("http_proxy socks5 no_proxy", "net-proxy"),
            ("hosts 自定义映射", "net-hosts"),
            ("/etc/hosts custom entries", "net-hosts"),
            // Wave 1 Track B Domain 4 modular cards
            ("蓝牙 编码器 ldac", "audio-card-profiles"),
            ("bluetooth codec sbc-xq", "audio-card-profiles"),
            ("降噪 回声消除", "audio-echo-cancel"),
            ("echo cancel webrtc", "audio-echo-cancel"),
            ("ocr 取色", "capture-ocr-swatches"),
            // Wave 1 Track D: Domain 10 Kernel Modules, Pacnew & Backup Archive
            ("内核模块 黑名单", "kernel-modules"),
            ("modprobe blacklist", "kernel-modules"),
            ("pacnew pacsave", "pacnew-resolver"),
            ("历史备份 归档", "config-backups-history"),
            ("backup history archive", "config-backups-history"),
            // Wave 1 Track C: Domain 3 Input Hardware, Fcitx5 & Extended Default Apps
            ("已连接输入硬件设备 手柄 数位板", "input-hardware-inspector"),
            ("fcitx5 输入法 重启", "input-fcitx5"),
            ("pdf 压缩包 默认应用", "default-apps-media"),
            // Wave 2 Track G: Domain 9 Notification History, Conflict-Aware Keybinds & Visual Window Rules
            ("通知历史 测试通知", "notif-history"),
            ("notification history test", "notif-history"),
            ("应用窗口规则 防录屏 透明度", "niri-window-rules"),
            ("window rules screencast privacy", "niri-window-rules"),
            // Wave 2 Track H: Domain 2 Per-Output & Smart Policies
            ("多屏壁纸分配", "wallpapers-output-assign"),
            ("multi display assignment", "wallpapers-output-assign"),
            ("智能遮挡暂停", "wallpapers-smart-policies"),
            // Wave 5 Track 1: Flatpak Sandbox & Live Docker/Podman + Waydroid Launcher
            ("flatpak 沙盒权限", "pkg-flatpak-sandbox"),
            ("docker podman 日志", "pkg-live-containers"),
            ("waydroid android 应用", "pkg-live-containers"),
            // Wave 5 Track 3: Mirrorlist Benchmarker, Session Env Vars & Portable Bundle
            ("镜像测速 mirrorlist rtt", "pkg-mirrorlist"),
            ("mirrorlist speed benchmark", "pkg-mirrorlist"),
            ("会话环境变量 environment.d", "configs-user-env"),
            ("session environment proton wayland", "configs-user-env"),
            ("便携迁移包 导出 tar.gz", "configs-portable-bundle"),
            ("portable migration bundle", "configs-portable-bundle"),
            // Wave 5 Track 2: Device Tree & Per-App Launch Profiles
            ("pcie iommu 设备树 诊断报告", "perf-device-tree"),
            ("iommu usb mbps diagnostic", "perf-device-tree"),
            ("应用启动配方 环境变量", "perf-app-profiles"),
            ("gamemode mangohud force wayland", "perf-app-profiles"),
            // Wave 6 Track C: Resource Monitor Pro
            ("网络吞吐 磁盘读写 iops", "perf-net-disk-io"),
            ("network disk io iops", "perf-net-disk-io"),
            // All-in-One Studio Beginner Onboarding, Terminal, IME & Deprecated Migration
            ("新手就绪 引导清单", "home-onboarding"),
            ("beginner readiness checklist", "home-onboarding"),
            ("终端配置 alacritty kitty", "appearance-terminal"),
            ("terminal emulator starship", "appearance-terminal"),
            ("aur 助手 paru-bin yay-bin", "pkg-aur-onboarding"),
            ("aur helper onboarding", "pkg-aur-onboarding"),
            ("过期包 弃用 迁移", "pkg-deprecated-migration"),
            ("deprecated orphan migrate", "pkg-deprecated-migration"),
            ("拼音 云拼音 候选框", "input-fcitx5"),
            ("中国大陆 镜像预设", "pkg-mirrorlist"),
            ("通行密钥 passkey ssh", "pkg-passkey-vault"),
            ("passkey fido2 ssh vault", "pkg-passkey-vault"),
            // Wave E: All-in-One OS convergence cards
            ("快照差异 coredump", "storage-snapper-coredump"),
            ("snapper diff coredumpctl", "storage-snapper-coredump"),
            ("多用户 指纹 fprintd", "appearance-users-bio-locale"),
            ("fprintd pam locale vconsole", "appearance-users-bio-locale"),
            ("固件 fwupd lvfs", "pkg-firmware-trust"),
            ("fwupd thunderbolt trust", "pkg-firmware-trust"),
            ("隐私护盾 摄像头 uvcvideo", "audio-privacy-shield"),
            ("camera privacy shield uvcvideo", "audio-privacy-shield"),
            ("打印机 cups ipp", "net-cups-printers"),
            ("cups ipp printer queue", "net-cups-printers"),
            ("唤醒源 acpi usb", "perf-wakeup-sources"),
            ("acpi usb wakeup sources", "perf-wakeup-sources"),
            ("无障碍 高对比度", "appearance-accessibility"),
            ("accessibility high contrast", "appearance-accessibility"),
            ("侧栏模块 农历", "appearance-rail-modules"),
            ("rail modules capsules", "appearance-rail-modules"),
            ("功耗 续航 节能", "perf-power-endurance"),
            ("battery endurance power tune", "perf-power-endurance"),
        ] {
            let hits = search_jump_catalog(&catalog, query, 5);
            assert!(
                hits.iter().any(|h| matches!(
                    h.item.action,
                    JumpAction::NavigateCard { card_id, .. } if card_id == expected_card
                )),
                "expected '{expected_card}' for query '{query}'"
            );
        }
    }

    #[test]
    fn jump_catalog_registers_home_modes_in_home_tab() {
        let catalog = build_jump_catalog(&[]);
        let entry = catalog
            .iter()
            .find(|item| {
                matches!(
                    item.action,
                    JumpAction::NavigateCard {
                        tab: StudioTab::Home,
                        card_id: "home-modes"
                    }
                )
            })
            .expect("expected home-modes registered under StudioTab::Home");
        assert_eq!(entry.tab, StudioTab::Home);
        assert_eq!(entry.title(UiLocale::ZhCn), "一键场景模式");
        assert_eq!(entry.title(UiLocale::EnUs), "Quick Scene Modes");
    }

    #[test]
    fn jump_catalog_all_entries_pass_strict_single_language_copy() {
        let catalog = build_jump_catalog(&[]);
        for item in &catalog {
            for loc in UiLocale::ALL {
                assert_eq!(
                    niridesk_design::validate_single_language_copy(loc, item.title(loc)),
                    Ok(()),
                    "title violation ({loc}): {:?}",
                    item.title(loc)
                );
                assert_eq!(
                    niridesk_design::validate_single_language_copy(loc, item.subtitle(loc)),
                    Ok(()),
                    "subtitle violation ({loc}): {:?}",
                    item.subtitle(loc)
                );
                assert_eq!(
                    niridesk_design::validate_single_language_copy(loc, item.badge(loc)),
                    Ok(()),
                    "badge violation ({loc}): {:?}",
                    item.badge(loc)
                );
            }
        }
    }
}
