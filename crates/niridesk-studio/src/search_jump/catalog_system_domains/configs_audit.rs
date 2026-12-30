//! Static `Ctrl+K` jump-bar card specs for Domain 10 (`Configs & System Audit`).
//!
//! - **What this file owns**: Ordered `StaticCardSpec` entries for `StudioTab::ConfigsAudit`.
//! - **Does NOT own**: Catalog assembly (`mod.rs`), ranking logic, or widget registration.
//! - **Purity invariant**: Every `zh`/`en` title and subtitle must remain single-language pure.

use niridesk_ipc::StudioTab;

use super::super::model_and_search::StaticCardSpec;

pub(super) const CARDS: &[StaticCardSpec] = &[
    // Domain 10: Configs & System Audit
    StaticCardSpec {
        tab: StudioTab::ConfigsAudit,
        card_id: "kernel-tunables",
        zh: "内存与透明大页",
        en: "Memory and transparent huge pages",
        sub_zh: "比较当前和开机设置，按项预览、应用或撤销",
        sub_en: "Review and undo live or startup changes to memory settings",
        kw: "thp transparent hugepage hugepages defrag madvise sysctl swappiness max_map_count vfs_cache_pressure kernel tunables kernel-tunables tuning memory 透明大页 内核调优 内核参数 虚拟内存 交换倾向 映射数 缓存回收",
    },
    StaticCardSpec {
        tab: StudioTab::ConfigsAudit,
        card_id: "pacman-options",
        zh: "软件包下载与输出",
        en: "Package downloads and output",
        sub_zh: "调整并行下载数量与终端彩色输出，审阅或撤销已保存的更改",
        sub_en: "Adjust parallel downloads and terminal colors. Review and undo saved changes.",
        kw: "pacman-options pacman pacman.conf parallel downloads ParallelDownloads color terminal package settings 并行下载 软件包 下载数量 终端颜色 彩色输出",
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
        kw: "audit health diagnostic check seven layer doctor bundle support export 诊断 体检 健康 检查 诊断包 脱敏 导出 排障",
    },
    StaticCardSpec {
        tab: StudioTab::ConfigsAudit,
        card_id: "pacnew-resolver",
        zh: "软件包配置变更",
        en: "Package configuration changes",
        sub_zh: "按需对比公开配置，授权增补受管文件并保留候选文件",
        sub_en: "Compare public files on request. Approve additions to managed files. Candidates are kept.",
        kw: "pacnew-resolver pacnew pacsave pacdiff diff etc pacman update review compare undo 更新残留 配置变更 差异 增补 撤销",
    },
    StaticCardSpec {
        tab: StudioTab::ConfigsAudit,
        card_id: "kdl-snapshots",
        zh: "配置快照与恢复出厂设置",
        en: "Config Snapshots & Factory Defaults",
        sub_zh: "设置备份时间和保留数量，手动创建快照，按文件恢复或撤销，也可分组重置偏好",
        sub_en: "Schedule backups, set retention, restore or undo individual files, recover deleted snapshots and reset preferences.",
        kw: "kdl snapshot snapshots backup restore rollback factory reset defaults preview undo recover deleted files automatic schedule retention count time hourly daily weekly keep 计划快照 快照数量 快照时间 自动快照 备份时间 定时备份 保留天数 保留数量 配置快照 备份 恢复 回滚 出厂设置 预览 撤销 已删除 取回 文件",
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
        zh: "跨机迁移设置",
        en: "Portable settings",
        sub_zh: "逐项预览并导入外观、输入、布局和终端配色，支持撤销",
        sub_en: "Preview, import and undo appearance, input, layout and terminal color settings",
        kw: "portable bundle migrate export import tar.gz backup migration machine undo 便携迁移包 导出 导入 跨机迁移 打包 撤销",
    },
];

#[cfg(test)]
mod package_review_tests {
    use super::*;

    #[test]
    fn package_review_is_searchable_without_promising_deletion() {
        let card = CARDS
            .iter()
            .find(|item| item.card_id == "pacnew-resolver")
            .unwrap();
        assert_eq!(card.zh, "软件包配置变更");
        assert_eq!(card.en, "Package configuration changes");
        assert!(card.sub_zh.contains("保留"));
        assert!(card.sub_en.contains("kept"));
        for keyword in ["pacnew", "pacsave", "pacdiff", "compare", "撤销"] {
            assert!(card.kw.split_whitespace().any(|word| word == keyword));
        }
    }
}
