//! Wave E / T2 / T3 cross-domain Omni-Ray deep-jump Studio setting entries.
//!
//! # Responsibilities
//! - Declares the 12 Wave E/T2/T3 Studio cards spanning `DisplayInput`, `AudioCapture`,
//!   `StorageServices`, `Appearance`, `PackagesSecurity`, `NetworkRemote`, and
//!   `PerformanceGaming`, concatenated into `STUDIO_SETTINGS_SYSTEM` by `super::mod`.
//!
//! # Boundaries
//! - Static compile-time data only; no runtime logic, I/O, or unsafe code.
//! - Every `title_*` and `subtitle_*` string must remain strict single-language copy.

use niridesk_ipc::StudioTab;

use super::super::studio_core::StudioSettingEntry;

/// Wave E/T2/T3 cross-domain Studio setting entries (12 cards).
pub(super) const ENTRIES_WAVE_EXTENSIONS: &[StudioSettingEntry] = &[
    StudioSettingEntry {
        tab: StudioTab::DisplayInput,
        card_id: "display-overview-gestures",
        icon_name: "view-grid-symbolic",
        title_zh: "总览视图与边缘手势",
        title_en: "Overview & Edge Gestures",
        subtitle_zh: "配置总览缩放、背景色、工作区阴影以及热角和拖拽边缘滚动手势",
        subtitle_en: "Configure overview zoom, backdrop color, shadows, hot corners, and drag edge scroll",
        keywords: "display-overview-gestures overview gestures hot-corners dnd edge scroll zoom 总览 手势 热角 边缘滚动",
    },
    StudioSettingEntry {
        tab: StudioTab::DisplayInput,
        card_id: "display-named-workspaces",
        icon_name: "view-paged-symbolic",
        title_zh: "命名工作区管理",
        title_en: "Named Workspaces",
        subtitle_zh: "指定工作区的默认显示器，预览、撤销保存或临时改名",
        subtitle_en: "Choose a preferred display, review saved workspaces and undo temporary or saved names",
        keywords: "display-named-workspaces workspace name persistent rename undo preferred display temporary 命名工作区 工作区 重命名 默认显示器 撤销 临时改名",
    },
    StudioSettingEntry {
        tab: StudioTab::AudioCapture,
        card_id: "capture-dynamic-cast",
        icon_name: "video-display-symbolic",
        title_zh: "动态投屏与共享管理",
        title_en: "Dynamic Cast & Screen Sharing",
        subtitle_zh: "按会话停止共享、为全部动态共享选择目标并查看隐私规则",
        subtitle_en: "Stop sharing by session, choose a target for all dynamic casts, and review privacy rules",
        keywords: "capture-dynamic-cast cast screencast pipewire share privacy 动态投屏 投屏 屏幕共享 隐私",
    },
    StudioSettingEntry {
        tab: StudioTab::StorageServices,
        card_id: "storage-snapper-coredump",
        icon_name: "document-revert-symbolic",
        title_zh: "快照恢复与崩溃记录",
        title_en: "Snapshots and crash records",
        subtitle_zh: "比较快照差异，恢复或撤销受管配置，检查并逐项删除本账户的崩溃转储",
        subtitle_en: "Compare snapshots, recover or undo managed settings, and review or remove a single crash dump for this account",
        keywords: "storage-snapper-coredump snapper btrfs diff restore undo coredump coredumpctl crash 快照差异 单文件恢复 撤销配置 崩溃记录 崩溃转储",
    },
    StudioSettingEntry {
        tab: StudioTab::Appearance,
        card_id: "appearance-users-bio-locale",
        icon_name: "system-users-symbolic",
        title_zh: "用户权限、指纹与系统语言",
        title_en: "Accounts, Fingerprints & System Language",
        subtitle_zh: "管理本机用户组，检查指纹与验证规则，设置系统语言、控制台键盘和字体",
        subtitle_en: "Manage groups, check fingerprint and login rules, and review system language, console keyboard and font",
        keywords: "appearance-users-bio-locale users groups wheel fprintd fingerprint pam locale vconsole keymap font console undo 多用户 用户组 指纹 系统语言 文本控制台 键盘布局 控制台字体 撤销",
    },
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-firmware-trust",
        icon_name: "computer-symbolic",
        title_zh: "固件健康与外设信任状态",
        title_en: "Firmware Health & Bus Trust",
        subtitle_zh: "查询 fwupd 与 LVFS 固件更新状态，审阅 Thunderbolt 与 USB 外设授权",
        subtitle_en: "Inspect fwupd/LVFS firmware health and review Thunderbolt & USB device authorization",
        keywords: "pkg-firmware-trust fwupd lvfs thunderbolt usb trust 固件 外设信任",
    },
    StudioSettingEntry {
        tab: StudioTab::AudioCapture,
        card_id: "audio-privacy-shield",
        icon_name: "camera-disabled-symbolic",
        title_zh: "麦克风与摄像头隐私护盾",
        title_en: "Mic & Camera Privacy Shield",
        subtitle_zh: "检查单个应用的门户权限、查看采集活动、静音默认麦克风和管理摄像头加载规则",
        subtitle_en: "Check app portal permissions, review capture activity, mute the default mic and manage the camera loading rule",
        keywords: "audio-privacy-shield privacy camera mic uvcvideo v4l2 app portal permissions flatpak 隐私护盾 摄像头 麦克风 应用门户权限 沙盒",
    },
    StudioSettingEntry {
        tab: StudioTab::NetworkRemote,
        card_id: "net-cups-printers",
        icon_name: "printer-symbolic",
        title_zh: "本机打印机与队列",
        title_en: "Local Printers & Queues",
        subtitle_zh: "查看本人作业并按需取消，管理系统默认打印机和空队列的暂停与恢复",
        subtitle_en: "View or cancel your print jobs, set the system default and pause or resume empty queues",
        keywords: "net-cups-printers cups ipp printer queue default pause resume cancel job 打印机 打印队列 默认打印机 暂停 恢复 取消 作业",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-wakeup-sources",
        icon_name: "system-shutdown-symbolic",
        title_zh: "USB 与 ACPI 睡眠唤醒源",
        title_en: "USB and ACPI wakeup sources",
        subtitle_zh: "按当前连接设置 USB 唤醒权限，查看只读 ACPI 记录",
        subtitle_en: "Set USB wake permission for one connection and inspect read-only ACPI records",
        keywords: "perf-wakeup-sources wakeup sources acpi usb runtime connection suspend sleep udev tmpfiles 唤醒源 休眠唤醒 睡眠唤醒 唤醒权限 当前连接 只读",
    },
    StudioSettingEntry {
        tab: StudioTab::Appearance,
        card_id: "appearance-rail-placement",
        icon_name: "video-display-symbolic",
        title_zh: "侧栏显示位置",
        title_en: "Rail placement",
        subtitle_zh: "固定到指定屏幕、跟随焦点或显示在所有屏幕",
        subtitle_en: "Pin the rail to a display, follow focus or show it on all displays",
        keywords: "appearance-rail-placement rail placement monitor screen display pin follow focus all monitors 侧栏显示位置 固定屏幕 多屏显示 跟随焦点",
    },
    StudioSettingEntry {
        tab: StudioTab::Appearance,
        card_id: "appearance-rail-modules",
        icon_name: "view-list-symbolic",
        title_zh: "空间侧栏模块编排与声明式胶囊",
        title_en: "Spatial Rail Modules & Status Capsules",
        subtitle_zh: "自定义时钟与农历格式、五岛模块启停、控制按钮顺序与零脚本状态胶囊",
        subtitle_en: "Configure clock and lunar formats, island modules, control order, and declarative capsules",
        keywords: "appearance-rail-modules rail modules clock lunar capsules ordering 侧栏模块 农历 声明式胶囊 按钮排序",
    },
    StudioSettingEntry {
        tab: StudioTab::Appearance,
        card_id: "appearance-accessibility",
        icon_name: "preferences-desktop-accessibility-symbolic",
        title_zh: "无障碍与视觉舒适度",
        title_en: "Accessibility & Visual Comfort",
        subtitle_zh: "预览高对比度、指针大小、文字缩放和动效，按目标保存或撤销",
        subtitle_en: "Review contrast, cursor size, text scale and motion. Save or undo per destination.",
        keywords: "appearance-accessibility accessibility high contrast cursor motion 无障碍 高对比度 减弱动效 GSettings GTK Niri review reset undo 预览 重置 撤销",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-power-endurance",
        icon_name: "battery-good-symbolic",
        title_zh: "电池续航与平台档位",
        title_en: "Battery endurance & platform profiles",
        subtitle_zh: "按需查看电池健康与实际功耗，按控制器切换或撤销平台档位",
        subtitle_en: "Check battery health and sensor readings, change or restore a platform profile",
        keywords: "perf-power-endurance power battery endurance power tune wattage sensor firmware platform profile platform_profile ACPI ASPM SATA ALPM EPP 功耗 续航 电池健康 节能策略 平台档位 固件 控制器",
    },
];
