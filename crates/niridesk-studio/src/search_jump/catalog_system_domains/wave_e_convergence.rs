//! Static `Ctrl+K` jump-bar card specs for Wave E All-in-One OS convergence cards.
//!
//! - **What this file owns**: Ordered tail slice of `StaticCardSpec` entries spanning
//!   `StorageServices`, `Appearance`, `PackagesSecurity`, `AudioCapture`, `NetworkRemote`, and
//!   `PerformanceGaming`, kept in their original trailing sequence to preserve catalog ordering.
//! - **Does NOT own**: Catalog assembly (`mod.rs`), ranking logic, or widget registration.
//! - **Purity invariant**: Every `zh`/`en` title and subtitle must remain single-language pure.

use niridesk_ipc::StudioTab;

use super::super::model_and_search::StaticCardSpec;

pub(super) const CARDS: &[StaticCardSpec] = &[
    // Wave E — All-in-One OS Convergence cards
    StaticCardSpec {
        tab: StudioTab::StorageServices,
        card_id: "storage-snapper-coredump",
        zh: "快照恢复与崩溃记录",
        en: "Snapshots and crash records",
        sub_zh: "比较快照差异，恢复或撤销受管配置，检查并逐项删除本账户的崩溃转储",
        sub_en: "Compare snapshots, recover or undo managed settings, and review or remove a single crash dump for this account",
        kw: "snapper btrfs diff restore undo coredump coredumpctl crash 快照差异 单文件恢复 撤销配置 崩溃记录 崩溃转储",
    },
    StaticCardSpec {
        tab: StudioTab::Appearance,
        card_id: "appearance-users-bio-locale",
        zh: "用户权限、指纹与系统语言",
        en: "Accounts, Fingerprints & System Language",
        sub_zh: "管理本机用户组，检查指纹与验证规则，设置系统语言、控制台键盘和字体",
        sub_en: "Manage groups, check fingerprint and login rules, and review system language, console keyboard and font",
        kw: "users groups wheel fprintd fingerprint pam locale vconsole keymap font console undo 多用户 用户组 指纹 系统语言 文本控制台 键盘布局 控制台字体 撤销",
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
        sub_zh: "检查单个应用的门户权限、查看采集活动、静音默认麦克风和管理摄像头加载规则",
        sub_en: "Check app portal permissions, review capture activity, mute the default mic and manage the camera loading rule",
        kw: "privacy shield camera microphone uvcvideo v4l2 alsa mute app portal permissions flatpak 隐私护盾 摄像头 麦克风 静音 应用门户权限 沙盒",
    },
    StaticCardSpec {
        tab: StudioTab::NetworkRemote,
        card_id: "net-cups-printers",
        zh: "本机打印机与队列",
        en: "Local Printers & Queues",
        sub_zh: "查看本人作业并按需取消，管理系统默认打印机和空队列的暂停与恢复",
        sub_en: "View or cancel your print jobs, set the system default and pause or resume empty queues",
        kw: "cups ipp printer queue default pause resume cancel job 打印机 打印队列 默认打印机 暂停 恢复 取消 作业",
    },
    StaticCardSpec {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-wakeup-sources",
        zh: "USB 与 ACPI 睡眠唤醒源",
        en: "USB and ACPI wakeup sources",
        sub_zh: "按当前连接设置 USB 唤醒权限，查看只读 ACPI 记录",
        sub_en: "Set USB wake permission for one connection and inspect read-only ACPI records",
        kw: "perf-wakeup-sources wakeup sources acpi usb runtime connection suspend sleep udev tmpfiles 唤醒源 休眠唤醒 睡眠唤醒 唤醒权限 当前连接 只读",
    },
    StaticCardSpec {
        tab: StudioTab::Appearance,
        card_id: "appearance-rail-placement",
        zh: "侧栏显示位置",
        en: "Rail placement",
        sub_zh: "固定到指定屏幕、跟随焦点或显示在所有屏幕",
        sub_en: "Pin the rail to a display, follow focus or show it on all displays",
        kw: "rail placement monitor screen display pin follow focus all monitors 侧栏显示位置 固定屏幕 多屏显示 跟随焦点",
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
        sub_zh: "预览高对比度、指针大小、文字缩放和动效，按目标保存或撤销",
        sub_en: "Review contrast, cursor size, text scale and motion. Save or undo per destination.",
        kw: "accessibility high contrast cursor size text scale reduced motion 无障碍 高对比度 大号指针 减弱动效 GSettings GTK Niri review reset undo 预览 重置 撤销",
    },
    StaticCardSpec {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-power-endurance",
        zh: "电池续航与平台档位",
        en: "Battery endurance & platform profiles",
        sub_zh: "按需查看电池健康与实际功耗，按控制器切换或撤销平台档位",
        sub_en: "Check battery health and sensor readings, change or restore a platform profile",
        kw: "perf-power-endurance power battery endurance power tune wattage sensor firmware platform profile platform_profile ACPI ASPM SATA ALPM EPP 功耗 续航 电池健康 节能策略 平台档位 固件 控制器",
    },
];
