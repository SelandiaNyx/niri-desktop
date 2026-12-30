//! Domain 6 (Performance & Gaming) and Domain 7 (Storage & Services) Omni-Ray entries.
//!
//! # Responsibilities
//! - Declares the 13 `PerformanceGaming` and 10 `StorageServices` deep-jump descriptors
//!   concatenated into `STUDIO_SETTINGS_SYSTEM` by `super::mod`.
//!
//! # Boundaries
//! - Static compile-time data only; no runtime logic, I/O, or unsafe code.
//! - Every `title_*` and `subtitle_*` string must remain strict single-language copy.

use niridesk_ipc::StudioTab;

use super::super::studio_core::StudioSettingEntry;

/// Domain 6 (13 cards) + Domain 7 (10 cards) Studio setting entries.
pub(super) const ENTRIES_PERF_AND_STORAGE: &[StudioSettingEntry] = &[
    // Domain 6: Performance & Gaming (13 cards)
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-modes",
        icon_name: "speedometer-symbolic",
        title_zh: "性能模式与自动游戏识别",
        title_en: "Performance profiles and automatic gaming mode",
        subtitle_zh: "核对电源档位，切换或撤销偏好，按需启用游戏临时加速",
        subtitle_en: "Review the active power profile, switch or undo preferences, and opt in to game detection",
        keywords: "perf-modes performance eco balanced gaming auto game focus power profiles daemon gamemode undo 性能 节能 均衡 游戏模式 自动游戏 电源档位 撤销",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-scx-silicon",
        icon_name: "cpu-symbolic",
        title_zh: "内核调度与处理器性能",
        title_en: "Kernel scheduler and CPU performance",
        subtitle_zh: "核对扩展调度状态，预览、保存或撤销调度预设，调节处理器调速与睿频",
        subtitle_en: "Check sched_ext, review, save or undo defaults, and adjust CPU frequency and boost",
        keywords: "perf-scx perf-scx-silicon sched_ext scx scx_loader scx_loader.toml scx.service eevdf scx_eevdf scx_cosmos scx_cake scx_lavd scx_bpfland scx_rusty scx_flash cpu governor epp turbo boost 内核调度 睿频 调速器 调度器 调度预设 撤销",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-hwmon-matrix",
        icon_name: "sensors-temperature-symbolic",
        title_zh: "全系统 hwmon 温度与风扇矩阵",
        title_en: "Full-System hwmon Sensors & Fan RPM",
        subtitle_zh: "分类监控处理器、显卡、NVMe 存储与主板温度及风扇转速",
        subtitle_en: "Monitor CPU, GPU, NVMe, and motherboard hwmon thermals and fan RPM",
        keywords: "perf-sensors perf-hwmon-matrix hwmon temp thermal fan rpm sensors 温度 风扇 传感器",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-device-tree",
        icon_name: "computer-symbolic",
        title_zh: "PCIe/IOMMU/USB 硬件设备树",
        title_en: "PCIe/IOMMU/USB Hardware Device Tree",
        subtitle_zh: "查看全机 PCIe 链路、内核驱动与 IOMMU 分组，检查 USB 速率并复制脱敏诊断报告",
        subtitle_en: "Inspect PCIe links, drivers, IOMMU groups, and USB speeds with sanitized diagnostics",
        keywords: "perf-device-tree pcie pci iommu vfio usb speed mbps driver lspci lsusb diagnostic report sanitize 设备树 拓扑 诊断报告 脱敏",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-wireless-battery",
        icon_name: "battery-good-symbolic",
        title_zh: "无线外设电量中心",
        title_en: "Wireless Device Batteries",
        subtitle_zh: "查看正在运行的服务报告的外设电量，按需读取单个设备或前往鼠标设置",
        subtitle_en: "View battery reports from running services. Read one device on demand or open mouse controls",
        keywords: "perf-wireless-battery wireless battery mouse keyboard headset gamepad bluetooth bluez upower hid razer 无线外设 无线设备 电量 鼠标 键盘 耳机 手柄 蓝牙电量",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-usb-power",
        icon_name: "battery-symbolic",
        title_zh: "USB 省电、电池限充与电源键策略",
        title_en: "USB power, battery limits and power buttons",
        subtitle_zh: "管理单个 USB 连接的自动休眠，检查和调整电池充电上限、电源键与合盖动作",
        subtitle_en: "Manage USB autosuspend for one connection and review charge limits, power buttons and lid actions",
        keywords: "perf-usb-power usb autosuspend udev runtime connection battery charge threshold limit power button lid logind USB防断连 防休眠 自动休眠 省电 当前连接 电池充电上限 限充 充电起点 充电模式 撤销 合盖 电源键 battery stop charge ceiling charging mode undo power key long press docked external power lid switch inhibitors systemd-logind login1 长按 短按 接入电源 外接电源 扩展坞 抑制 登录服务",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-mangohud",
        icon_name: "applications-games-symbolic",
        title_zh: "MangoHud 游戏性能浮层四档预设",
        title_en: "MangoHud 4-Preset Gaming HUD Overlay",
        subtitle_zh: "切换极简帧率、横条基础、详细监控与完整四种 MangoHud 样式",
        subtitle_en: "Switch Minimal FPS, Horizontal Bar, Detailed, and Full MangoHud HUD presets",
        keywords: "mangohud hud fps overlay gaming frametime 帧率 浮层",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-cockpit",
        icon_name: "utilities-system-monitor-symbolic",
        title_zh: "处理器与显卡实时监控曲线",
        title_en: "Processor & GPU Live Telemetry",
        subtitle_zh: "实时查看 CPU 负载频率与显卡显存占用、整板功耗及温度",
        subtitle_en: "Watch live CPU utilization/clocks alongside GPU VRAM, watts, and thermals",
        keywords: "cpu gpu vram telemetry monitor curve 处理器 显卡 显存 功耗",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-net-disk-io",
        icon_name: "utilities-system-monitor-symbolic",
        title_zh: "实时网络与磁盘读写波形",
        title_en: "Live Network & Disk I/O Monitor",
        subtitle_zh: "实时采样活跃网卡收发速率、物理硬盘读写 MB/s 与 IOPS 波形",
        subtitle_en: "Stream real-time network RX/TX, physical disk read/write MB/s, and IOPS waveforms",
        keywords: "perf-net-disk-io network disk io throughput waveform mb/s kb/s iops nvme nic rx tx packets 网络吞吐 磁盘读写 波形 网卡 硬盘 流量 速率",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-gpu-routing",
        icon_name: "video-display-symbolic",
        title_zh: "应用级显卡路由与 CPU 核心绑定",
        title_en: "Per-App GPU Routing & CPU Core Affinity",
        subtitle_zh: "为软件分配独显或核显启动策略，并绑定 P 核、E 核或超线程",
        subtitle_en: "Assign dGPU/iGPU launch policy and pin apps to P-Cores, E-Cores, or SMT",
        keywords: "gpu routing dgpu igpu cpu affinity core pin p-core e-core 独显 核显 绑核",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-app-profiles",
        icon_name: "applications-games-symbolic",
        title_zh: "应用启动配方",
        title_en: "Per-App Launch Profiles",
        subtitle_zh: "为单个应用定制 GameMode、MangoHud、强制 Wayland 与自定义环境变量启动配方",
        subtitle_en: "Configure per-app GameMode, MangoHud, Force Wayland, and custom environment recipes",
        keywords: "perf-app-profiles app launch profiles gamemode gamemoderun mangohud force wayland proton sdl electron custom env app_launch_profiles.json 启动配方 游戏模式 环境变量",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-processes",
        icon_name: "utilities-system-monitor-symbolic",
        title_zh: "实时进程与 GPU 任务管理器",
        title_en: "Live Process & GPU Task Manager",
        subtitle_zh: "实时调节进程优先级、即时 CPU 绑核、暂停恢复与安全结束进程",
        subtitle_en: "Live task manager with nice priority, CPU affinity, suspend, and kill",
        keywords: "perf-task-manager perf-processes process task manager pid kill renice affinity 任务管理器 进程 优先级",
    },
    StudioSettingEntry {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-power-timers",
        icon_name: "preferences-system-power-symbolic",
        title_zh: "空闲锁屏、息屏与待机",
        title_en: "Idle lock, screen off and suspend",
        subtitle_zh: "设置空闲计时器，核对保存值、请求重载或撤销上次更改",
        subtitle_en: "Set idle timers, check saved values, request a reload or undo the last change.",
        keywords: "power idle lock timer screen off suspend sleep reload undo 电源 空闲 锁屏 息屏 待机 休眠 计时器 重载 撤销",
    },
    // Domain 7: Storage & Services (10 cards)
    StudioSettingEntry {
        tab: StudioTab::StorageServices,
        card_id: "storage-mounts",
        icon_name: "drive-harddisk-symbolic",
        title_zh: "磁盘分区、NVMe 温度与移动存储",
        title_en: "Disk Partitions, NVMe & Removable Drives",
        subtitle_zh: "查看挂载点空间占用、NVMe 固态温度并安全挂载或弹出移动盘",
        subtitle_en: "Monitor filesystem usage, NVMe temps, and mount/eject UDisks2 drives",
        keywords: "storage disk mounts nvme usb udisks2 eject 磁盘 分区 挂载 弹出",
    },
    StudioSettingEntry {
        tab: StudioTab::StorageServices,
        card_id: "storage-smart-fstab",
        icon_name: "drive-harddisk-symbolic",
        title_zh: "物理硬盘健康、SMART 与 fstab",
        title_en: "Block SMART Health & fstab Inspector",
        subtitle_zh: "查看物理硬盘型号、磨损损耗、SMART 健康状态与 /etc/fstab 条目",
        subtitle_en: "Inspect drive serials, wear, SMART health, and /etc/fstab mount table",
        keywords: "storage-smart-fstab smart smartctl fstab /etc/fstab disk health wear 硬盘健康 磨损 挂载表",
    },
    StudioSettingEntry {
        tab: StudioTab::StorageServices,
        card_id: "storage-zram-maint",
        icon_name: "media-memory-symbolic",
        title_zh: "ZRAM 内存压缩与后台维护",
        title_en: "ZRAM and background maintenance",
        subtitle_zh: "配置压缩交换空间，查看内存压力保护和磁盘整理计划的运行与开机状态",
        subtitle_en: "Set up compressed swap and review runtime and startup settings for memory pressure protection and scheduled disk trim",
        keywords: "zram zstd lz4 lzo-rle swap compression systemd-oomd fstrim trim scheduled disk trim memory pressure 内存压缩 防卡死 交换空间 内存压力 磁盘整理",
    },
    StudioSettingEntry {
        tab: StudioTab::StorageServices,
        card_id: "boot-kernels",
        icon_name: "system-run-symbolic",
        title_zh: "内核与默认启动项",
        title_en: "Kernels & Default Boot Entry",
        subtitle_zh: "查看 GRUB 菜单，核实后更改或撤销 systemd-boot 默认项",
        subtitle_en: "Inspect GRUB menus and change or undo a verified systemd-boot default",
        keywords: "boot-kernels grub systemd-boot kernel linux linux-zen linux-lts 内核 引导 启动项",
    },
    StudioSettingEntry {
        tab: StudioTab::StorageServices,
        card_id: "storage-cleaner",
        icon_name: "user-trash-symbolic",
        title_zh: "缩略图缓存与回收站安全清理",
        title_en: "Thumbnail Cache & Trash Cleaner",
        subtitle_zh: "检查个人缩略图或回收站，确认后仅删除已核对的项目",
        subtitle_en: "Review thumbnails or home trash and confirm the items to delete",
        keywords: "cache trash thumbnails clean review free space 缓存 回收站 缩略图 清理 检查",
    },
    StudioSettingEntry {
        tab: StudioTab::StorageServices,
        card_id: "services-systemd",
        icon_name: "system-run-symbolic",
        title_zh: "systemd 用户与系统服务管理",
        title_en: "Systemd User & System Service Manager",
        subtitle_zh: "搜索启停 systemd 服务、开关自启、查看单元定义与直达日志",
        subtitle_en: "Search, start/stop/restart, enable/disable systemd units, and view logs",
        keywords: "systemd service unit start stop enable disable 服务 单元 启停",
    },
    StudioSettingEntry {
        tab: StudioTab::StorageServices,
        card_id: "services-timers",
        icon_name: "alarm-symbolic",
        title_zh: "systemd 定时任务与计划调度",
        title_en: "Systemd Timers & Scheduled Tasks",
        subtitle_zh: "查看定时器下次与上次触发时间，一键启停或立即执行定时任务",
        subtitle_en: "Inspect systemd timer schedules, toggle activation, and trigger runs",
        keywords: "services-timers timer schedule cron systemd fstrim snapper 定时器 定时任务",
    },
    StudioSettingEntry {
        tab: StudioTab::StorageServices,
        card_id: "services-boot-profile",
        icon_name: "utilities-system-monitor-symbolic",
        title_zh: "开机启动耗时与服务影响分析",
        title_en: "Boot Timing & Startup Profiler",
        subtitle_zh: "分析固件、内核与用户空间启动耗时，定位拖慢开机的服务单元",
        subtitle_en: "Inspect firmware/kernel/userspace boot times and slowest startup units",
        keywords: "systemd-analyze boot blame startup 启动分析 开机耗时",
    },
    StudioSettingEntry {
        tab: StudioTab::StorageServices,
        card_id: "storage-snapper",
        icon_name: "drive-multidisk-symbolic",
        title_zh: "系统快照",
        title_en: "System snapshots",
        subtitle_zh: "选择子卷，浏览历史记录或创建并核实新快照",
        subtitle_en: "Select a subvolume, browse its history or create and verify a new snapshot",
        keywords: "snapper btrfs snapshot backup create 系统快照 创建快照 恢复点 子卷 备份",
    },
    StudioSettingEntry {
        tab: StudioTab::StorageServices,
        card_id: "services-journal",
        icon_name: "utilities-terminal-symbolic",
        title_zh: "journalctl 实时系统日志检视器",
        title_en: "Live journalctl Structured Log Viewer",
        subtitle_zh: "按服务单元、严重级别与关键词实时筛选系统与会话日志",
        subtitle_en: "Filter system and user journalctl logs by unit, priority, and keyword",
        keywords: "journalctl logs journal error warning syslog 日志 报错",
    },
];

#[test]
fn maintenance_queries_land_on_the_same_storage_card() {
    use crate::surfaces::omniray::query_engine::{OmniItem, query_command_palette_only};
    for query in [
        "内存压力",
        "磁盘整理",
        "memory pressure",
        "scheduled disk trim",
        "fstrim",
        "systemd-oomd",
    ] {
        assert!(query_command_palette_only(query).iter().any(|item|matches!(
            item, OmniItem::StudioSetting(entry) if entry.tab==StudioTab::StorageServices && entry.card_id=="storage-zram-maint"
        )),"{query}");
    }
}
