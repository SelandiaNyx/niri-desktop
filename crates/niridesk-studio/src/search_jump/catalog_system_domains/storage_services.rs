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
        zh: "本地分区与移动存储",
        en: "Local filesystems and removable drives",
        sub_zh: "按需读取文件系统用量，核查、挂载或卸载移动分区",
        sub_en: "Check filesystem usage on demand, review, mount or unmount removable volumes",
        kw: "storage disk mount unmount usage capacity usb udisks2 存储 磁盘 分区 用量 容量 挂载 卸载",
    },
    StaticCardSpec {
        tab: StudioTab::StorageServices,
        card_id: "storage-smart-fstab",
        zh: "物理硬盘健康、SMART 与 fstab 挂载表",
        en: "Physical Drive Health, SMART & Read-Only fstab",
        sub_zh: "按需检查单盘温度与健康状态，核对挂载来源、子卷和选项",
        sub_en: "Check one drive on demand and compare mount sources, subvolumes and options",
        kw: "smart smartctl nvme ssd hdd health wear temperature fstab /etc/fstab mount uuid partuuid sysfs subvolume noexec 磁盘健康 硬盘健康 磁盘温度 寿命 损耗 挂载表 静态挂载 子卷 挂载选项",
    },
    StaticCardSpec {
        tab: StudioTab::StorageServices,
        card_id: "storage-zram-maint",
        zh: "ZRAM 内存压缩与后台维护",
        en: "ZRAM and background maintenance",
        sub_zh: "配置压缩交换空间，查看内存压力保护和磁盘整理计划的运行与开机状态",
        sub_en: "Set up compressed swap and review runtime and startup settings for memory pressure protection and scheduled disk trim",
        kw: "zram zstd lz4 lzo-rle swap compression systemd-oomd fstrim trim scheduled disk trim memory pressure 内存压缩 防卡死 交换空间 内存压力 磁盘整理",
    },
    StaticCardSpec {
        tab: StudioTab::StorageServices,
        card_id: "boot-kernels",
        zh: "内核与默认启动项",
        en: "Kernels & Default Boot Entry",
        sub_zh: "查看 GRUB 菜单，核实后更改或撤销 systemd-boot 默认项",
        sub_en: "Inspect GRUB menus and change or undo a verified systemd-boot default",
        kw: "grub systemd-boot kernel vmlinuz default boot linux linux-zen linux-lts linux-cachyos 内核 引导 启动项 默认内核",
    },
    StaticCardSpec {
        tab: StudioTab::StorageServices,
        card_id: "storage-system-cleaner",
        zh: "系统盘清理",
        en: "System Disk Cleanup",
        sub_zh: "检查系统盘可用空间，按保留策略清理旧软件包和归档日志",
        sub_en: "Check free space and review old package archives and logs before cleanup",
        kw: "system disk cleanup root volume pacman paccache journal logs vacuum free space 系统盘清理 清理系统盘 清理磁盘 释放空间 过期日志 归档日志 旧软件包 软件包缓存",
    },
    StaticCardSpec {
        tab: StudioTab::StorageServices,
        card_id: "storage-cleaner",
        zh: "缩略图缓存与回收站安全清理",
        en: "Thumbnail Cache & Trash Cleaner",
        sub_zh: "检查个人缩略图或回收站，确认后仅删除已核对的项目",
        sub_en: "Review thumbnails or home trash and confirm the items to delete",
        kw: "cache trash thumbnails clean review free space 缓存 回收站 缩略图 清理 检查",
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
        zh: "系统快照",
        en: "System snapshots",
        sub_zh: "按子卷设置自动快照、保留数量与保护时间，浏览或创建恢复点",
        sub_en: "Set automatic snapshots, retention counts and minimum age by subvolume, browse or create restore points",
        kw: "snapper btrfs system snapshot automatic snapshots backup create schedule timeline retention count hourly daily weekly minimum age cleanup 系统快照 创建快照 自动快照 快照设置 快照数量 保留数量 快照时间 保留时间 频率 定时快照 时间线 清理策略 保护期 恢复点 子卷 备份",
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

#[test]
fn maintenance_queries_land_on_the_same_storage_card() {
    use crate::search_jump::{JumpAction, build_jump_catalog, search_jump_catalog};
    let catalog = build_jump_catalog(&[]);
    for query in [
        "内存压力",
        "磁盘整理",
        "memory pressure",
        "scheduled disk trim",
        "fstrim",
        "systemd-oomd",
    ] {
        assert!(
            search_jump_catalog(&catalog, query, 8)
                .iter()
                .any(|hit| matches!(
                    hit.item.action,
                    JumpAction::NavigateCard {
                        tab: StudioTab::StorageServices,
                        card_id: "storage-zram-maint"
                    }
                )),
            "{query}"
        );
    }
}
