//! Domain 2 (`Wallpapers`) and Domain 3 (`DisplayInput`) Omni-Ray deep-jump entries.
//!
//! # Responsibilities
//! - Declares the 6 `Wallpapers` and 9 `DisplayInput` static deep-jump descriptors concatenated
//!   into `STUDIO_SETTINGS_CORE` by `super::mod`.
//!
//! # Boundaries
//! - Static compile-time data only; no runtime logic, I/O, or unsafe code.
//! - Every `title_*` and `subtitle_*` string must remain strict single-language copy.

use niridesk_ipc::StudioTab;

use super::StudioSettingEntry;

/// Domain 2: Wallpapers (6 cards) + Domain 3: Display & Input (9 cards) Studio setting entries.
pub(super) const ENTRIES_WALLPAPERS_AND_DISPLAY: &[StudioSettingEntry] = &[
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
        subtitle_zh: "调整多屏位置、分辨率、缩放、旋转和刷新率，支持自动还原和撤销上次更改",
        subtitle_en: "Arrange displays, adjust resolution, scale, rotation and refresh rate, or undo the last change",
        keywords: "display-canvas monitor resolution refresh rate scale vrr rotate mirror revert undo restore rollback 显示器 分辨率 刷新率 缩放 可变刷新率 旋转 镜像 防黑屏 回退 撤销 还原",
    },
    StudioSettingEntry {
        tab: StudioTab::DisplayInput,
        card_id: "display-luminance",
        icon_name: "display-brightness-symbolic",
        title_zh: "屏幕亮度与护眼夜灯",
        title_en: "Screen Brightness & Night Light",
        subtitle_zh: "逐屏调节、撤销、选择快捷键目标及夜灯色温",
        subtitle_en: "Adjust each display, undo changes, choose a shortcut target and set night light",
        keywords: "display-luminance brightness luminance backlight ddc ddcutil night light kelvin hotkey shortcuts undo 亮度 背光 调光 快捷键 外接屏 多屏 撤销 夜灯 色温",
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
        title_zh: "硬件灯效与外设",
        title_en: "Hardware Lighting & Peripherals",
        subtitle_zh: "预览灯效颜色，按需读取受支持鼠标的电量、灵敏度、回报率与休眠时间，可复核并撤销设置",
        subtitle_en: "Preview lighting and check a supported mouse’s battery, DPI, polling rate and sleep timer on demand. Review and undo changes",
        keywords: "argb rgb led ene ms-argb 0cf2:7750 razer deathadder v3 hyperspeed 1532:00c4 1532:00c5 mouse dpi polling hz sleep battery niridesk-rgb 灯效 鼠标 电量 灵敏度 回报率 休眠",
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
];
