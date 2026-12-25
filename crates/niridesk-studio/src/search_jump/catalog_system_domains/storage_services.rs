//! Static `Ctrl+K` jump-bar card specs for Domain 7 (`Storage & Services`).
//!
//! - **What this file owns**: Ordered `StaticCardSpec` entries for `StudioTab::StorageServices`
//!   (excluding Wave E convergence cards kept in `wave_e_convergence.rs` to preserve catalog order).
//! - **Does NOT own**: Catalog assembly (`mod.rs`), ranking logic, or widget registration.
//! - **Purity invariant**: Every `zh`/`en` title and subtitle must remain single-language pure.

use niridesk_ipc::StudioTab;

use super::super::model_and_search::StaticCardSpec;

pub(super) const CARDS: &[StaticCardSpec] = &[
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
];
