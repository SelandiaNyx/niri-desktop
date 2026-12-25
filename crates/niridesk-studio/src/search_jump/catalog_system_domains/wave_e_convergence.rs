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
