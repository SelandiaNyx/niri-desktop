//! Domain 8 (Packages & Security), Domain 9 (Notifications & Keybinds), and Domain 10 (Configs & Audit) entries.
//!
//! # Responsibilities
//! - Declares the 13 `PackagesSecurity`, 5 `NotificationsKeybinds`, and 10 `ConfigsAudit`
//!   deep-jump descriptors concatenated into `STUDIO_SETTINGS_SYSTEM` by `super::mod`.
//!
//! # Boundaries
//! - Static compile-time data only; no runtime logic, I/O, or unsafe code.
//! - Every `title_*` and `subtitle_*` string must remain strict single-language copy.

use niridesk_ipc::StudioTab;

use super::super::studio_core::StudioSettingEntry;

/// Domain 8 (13 cards) + Domain 9 (5 cards) + Domain 10 (10 cards) Studio setting entries.
pub(super) const ENTRIES_PACKAGES_NOTIF_CONFIGS: &[StudioSettingEntry] = &[
    // Domain 8: Packages & Security (13 cards)
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-app-store",
        icon_name: "system-software-install-symbolic",
        title_zh: "精选软件商店",
        title_en: "Curated App Store",
        subtitle_zh: "按分类浏览应用，安装或卸载前查看版本和依赖",
        subtitle_en: "Browse apps by category and review versions and dependencies before installation or removal",
        keywords: "pkg-app-store app store install gui software 软件商店 精选软件 安装",
    },
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-aur-onboarding",
        icon_name: "system-software-install-symbolic",
        title_zh: "社区软件源助手与镜像配置",
        title_en: "AUR Helpers & Mirrors",
        subtitle_zh: "审阅构建文件后安装助手，管理镜像地址和构建偏好",
        subtitle_en: "Review the build files before installing a helper, then manage mirrors and build preferences",
        keywords: "pkg-aur-onboarding aur helper paru paru-bin yay yay-bin aururl mirror config AUR 助手 社区软件源 镜像",
    },
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-repo-search",
        icon_name: "system-search-symbolic",
        title_zh: "软件仓库搜索与系统更新",
        title_en: "Package Search & System Upgrade",
        subtitle_zh: "按需搜索社区软件源，更新前检查可用快照和待更新项",
        subtitle_en: "Opt in to AUR search and review pending updates and snapshot options before upgrading",
        keywords: "pkg-repo-search arch repo aur paru pacman upgrade snapper 仓库搜索 系统更新",
    },
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-deprecated-migration",
        icon_name: "view-refresh-symbolic",
        title_zh: "外部软件包检查与迁移",
        title_en: "Foreign Package Review & Migration",
        subtitle_zh: "选择允许联网检查的包名，分别确认安装替代包和移除旧包",
        subtitle_en: "Choose which package names to check online, then review installation and removal separately",
        keywords: "pkg-deprecated-migration deprecated orphan dropped out-of-date aur migrate replace 过期包 弃用 移出 迁移 替代包",
    },
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-mirrorlist",
        icon_name: "emblem-synchronizing-symbolic",
        title_zh: "软件源镜像与响应时间",
        title_en: "Repository mirrors and response time",
        subtitle_zh: "按需检查镜像，调整已有加密镜像的顺序，审阅、保存或撤销更改",
        subtitle_en: "Check mirrors on request, reorder existing HTTPS entries, review, save or undo changes",
        keywords: "pkg-mirrorlist arch mirrorlist pacman region preset china speed latency rtt benchmark sort server 镜像源 镜像预设 镜像测速 测速 排序 延迟 undo 撤销",
    },
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-ports-rules",
        icon_name: "network-firewall-symbolic",
        title_zh: "监听端口审计与防火墙规则管理",
        title_en: "Listening Ports & Firewall Rules",
        subtitle_zh: "查看本机 TCP/UDP 监听端口及进程，管理 UFW 或 firewalld 规则",
        subtitle_en: "Audit live TCP/UDP listening ports and manage UFW or firewalld rules",
        keywords: "pkg-ports-rules ports ss tcp udp firewall ufw firewalld allow 监听端口 防火墙规则",
    },
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-inventory",
        icon_name: "package-x-generic-symbolic",
        title_zh: "软件包统计与可选组件安装",
        title_en: "Package Summary & Optional Tools",
        subtitle_zh: "检查更新，选择要移除的孤立依赖，预览可清理的缓存",
        subtitle_en: "Check for updates, select orphaned dependencies and review cached files before cleanup",
        keywords: "pacman inventory orphans cleanup optional tools 软件包 孤立包 缓存 cache paccache 清理依赖 释放空间",
    },
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-browser",
        icon_name: "view-app-grid-symbolic",
        title_zh: "已安装软件浏览与开机自启管理",
        title_en: "Installed Apps, Packages & Autostart",
        subtitle_zh: "搜索应用，检查卸载清单，管理或撤销登录自启设置",
        subtitle_en: "Search apps, review removals, and manage or undo login startup settings",
        keywords: "apps packages autostart startup login undo uninstall removal preview launch app privacy 应用 软件包 开机自启 自启管理 撤销 卸载 预览 依赖 单应用隐私",
    },
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-flatpak-sandbox",
        icon_name: "security-high-symbolic",
        title_zh: "Flatpak 沙盒权限",
        title_en: "Flatpak Sandbox Permissions",
        subtitle_zh: "可视化切换 Flatpak 应用的网络、Wayland、X11、GPU、音频与文件系统沙盒权限覆写",
        subtitle_en: "Visually toggle Flatpak network, Wayland, X11, GPU, audio, and filesystem sandbox overrides",
        keywords: "pkg-flatpak-sandbox flatpak flatseal sandbox permissions override network wayland x11 dri gpu bluetooth home host reset update uninstall 沙盒 权限 覆写 沙盒权限 卸载 更新",
    },
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-containers",
        icon_name: "utilities-terminal-symbolic",
        title_zh: "容器与虚拟化引擎控制",
        title_en: "Containers & Virtualization Engines",
        subtitle_zh: "查看并一键启停 Docker、Podman、Waydroid 与 Libvirt/KVM 服务",
        subtitle_en: "Monitor and start or stop Docker, Podman, Waydroid, and Libvirt/KVM",
        keywords: "docker podman waydroid libvirt kvm containers 容器 虚拟机",
    },
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-live-containers",
        icon_name: "utilities-terminal-symbolic",
        title_zh: "实时容器与 Android 应用",
        title_en: "Live Containers & Waydroid Apps",
        subtitle_zh: "启停或重启 Docker 与 Podman 容器、查看最近运行日志，并启动 Waydroid 应用",
        subtitle_en: "Start, stop, or restart Docker/Podman containers, read logs, and launch Waydroid apps",
        keywords: "pkg-live-containers docker podman container live logs start stop restart waydroid android apps launcher 容器 日志 启动 停止 重启 安卓 应用",
    },
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-security",
        icon_name: "security-high-symbolic",
        title_zh: "防火墙开关、Polkit 与密钥环安全",
        title_en: "Host Firewall, Polkit & Keyring Security",
        subtitle_zh: "控制主机防火墙，检查授权服务、登录密钥环和录屏隐私",
        subtitle_en: "Control the firewall and check authorization, login keyring and screencast privacy",
        keywords: "security firewall ufw firewalld polkit keyring privacy enable disable greetd pam login unlock 安全 防火墙 密钥环 自动解锁 登录规则 隐私",
    },
    StudioSettingEntry {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-passkey-vault",
        icon_name: "dialog-password-symbolic",
        title_zh: "通行密钥与 SSH 密钥保险箱",
        title_en: "Passkeys & SSH Key Vault",
        subtitle_zh: "管理本地加密 WebAuthn 通行密钥、SSH 代理开关与离线加密备份",
        subtitle_en: "Manage encrypted WebAuthn passkeys, SSH agent drop-in, and offline backups",
        keywords: "passkey fido2 ctap2 webauthn ssh ed25519 tpm2 vault backup 通行密钥 密钥 保险箱 备份",
    },
    // Domain 9: Notifications & Keybinds (5 cards)
    StudioSettingEntry {
        tab: StudioTab::NotificationsKeybinds,
        card_id: "notif-rules",
        icon_name: "preferences-system-notifications-symbolic",
        title_zh: "应用级通知过滤与紧急度规则",
        title_en: "Per-App Notification Filtering Rules",
        subtitle_zh: "增删按应用与标题正则匹配的通知静音、忽略与紧急度覆写规则",
        subtitle_en: "Create and toggle regex rules for muting or overriding notification urgency",
        keywords: "notifications rules regex urgency dnd 通知规则 过滤",
    },
    StudioSettingEntry {
        tab: StudioTab::NotificationsKeybinds,
        card_id: "notif-history",
        icon_name: "document-open-recent-symbolic",
        title_zh: "最近通知历史与规则测试器",
        title_en: "Notification History & Rule Tester",
        subtitle_zh: "查看 SQLite 通知历史归档并发送测试通知验证过滤规则",
        subtitle_en: "Browse SQLite notification archive and dispatch test notifications",
        keywords: "notif-history notification history test notify 通知历史 测试通知",
    },
    StudioSettingEntry {
        tab: StudioTab::NotificationsKeybinds,
        card_id: "keybinds-table",
        icon_name: "input-keyboard-symbolic",
        title_zh: "全局快捷键矩阵与自定义热键",
        title_en: "Global Keybind Matrix & Custom Shortcuts",
        subtitle_zh: "检索全部 Niri 全局快捷键并可视化新增或移除自定义热键",
        subtitle_en: "Search all Niri shortcuts and add or delete conflict-checked keybinds",
        keywords: "keybinds shortcuts hotkeys bindings custom 快捷键 热键 键位",
    },
    StudioSettingEntry {
        tab: StudioTab::NotificationsKeybinds,
        card_id: "niri-window-rules",
        icon_name: "preferences-system-windows-symbolic",
        title_zh: "Niri 应用窗口规则与防录屏隐私",
        title_en: "Niri Window Rules & Screencast Privacy",
        subtitle_zh: "可视化配置应用默认悬浮、最大化、透明度、工作区与防录屏屏蔽",
        subtitle_en: "Configure per-app floating, opacity, width, workspace, and block-out rules",
        keywords: "niri-window-rules window rules floating opacity screencast privacy 窗口规则 防录屏",
    },
    StudioSettingEntry {
        tab: StudioTab::NotificationsKeybinds,
        card_id: "niri-live-windows",
        icon_name: "preferences-system-windows-symbolic",
        title_zh: "运行中窗口快速提取规则",
        title_en: "Live Running Window Rule Picker",
        subtitle_zh: "从当前打开的窗口列表一键抓取应用标识并填充到窗口规则表单",
        subtitle_en: "Pick any open window to populate its app identifier into the rule editor",
        keywords: "niri-live-windows live windows picker rule app_id 运行中窗口 窗口拾取",
    },
    // Domain 10: Configs & Audit (10 cards)
    StudioSettingEntry {
        tab: StudioTab::ConfigsAudit,
        card_id: "kernel-tunables",
        icon_name: "preferences-other-symbolic",
        title_zh: "内存与透明大页",
        title_en: "Memory and transparent huge pages",
        subtitle_zh: "比较当前和开机设置，按项预览、应用或撤销",
        subtitle_en: "Review and undo live or startup changes to memory settings",
        keywords: "thp transparent hugepage hugepages defrag madvise sysctl swappiness max_map_count vfs_cache_pressure kernel tunables kernel-tunables tuning memory 透明大页 内核调优 内核参数 虚拟内存 交换倾向 映射数 缓存回收",
    },
    StudioSettingEntry {
        tab: StudioTab::ConfigsAudit,
        card_id: "pacman-options",
        icon_name: "package-x-generic-symbolic",
        title_zh: "软件包下载与输出",
        title_en: "Package downloads and output",
        subtitle_zh: "调整并行下载数量与终端彩色输出，审阅或撤销已保存的更改",
        subtitle_en: "Adjust parallel downloads and terminal colors. Review and undo saved changes.",
        keywords: "pacman-options pacman pacman.conf parallel downloads ParallelDownloads color terminal package settings 并行下载 软件包 下载数量 终端颜色 彩色输出",
    },
    StudioSettingEntry {
        tab: StudioTab::ConfigsAudit,
        card_id: "kernel-modules",
        icon_name: "application-x-addon-symbolic",
        title_zh: "内核模块监控、自启与黑名单策略",
        title_en: "Kernel Modules, Auto-Load & Blacklist",
        subtitle_zh: "查看运行中内核模块并管理开机自动加载与 modprobe 黑名单独立规则",
        subtitle_en: "Inspect live kernel modules and manage boot auto-load or modprobe blacklists",
        keywords: "kernel-modules lsmod modprobe modules-load blacklist 内核模块 黑名单 模块",
    },
    StudioSettingEntry {
        tab: StudioTab::ConfigsAudit,
        card_id: "configs-user-env",
        icon_name: "preferences-other-symbolic",
        title_zh: "用户会话环境变量",
        title_en: "Session Environment Variables",
        subtitle_zh: "通过 ~/.config/environment.d/61-niridesk-user-env.conf 独立管理会话环境变量与 Wayland 预设",
        subtitle_en: "Manage isolated session environment variables in 61-niridesk-user-env.conf",
        keywords: "configs-user-env env environment.d 61-niridesk-user-env editor proton electron wayland sdl qt 会话环境变量 环境变量 变量 预设",
    },
    StudioSettingEntry {
        tab: StudioTab::ConfigsAudit,
        card_id: "configs-editor",
        icon_name: "accessories-text-editor-symbolic",
        title_zh: "全系统配置文件编辑器与差异撤销",
        title_en: "Full-OS Config Editor, Diff & Undo",
        subtitle_zh: "搜索并安全编辑 Niri、桌面与系统配置文件，支持校验、差异预览与撤销",
        subtitle_en: "Search and edit Niri, desktop, and /etc configs with validation, diff, and undo",
        keywords: "configs-editor kdl conf editor diff undo backup polkit 配置编辑器 配置文件 差异 撤销",
    },
    StudioSettingEntry {
        tab: StudioTab::ConfigsAudit,
        card_id: "system-audit",
        icon_name: "dialog-information-symbolic",
        title_zh: "七层系统健康诊断中心",
        title_en: "7-Layer System Health Audit",
        subtitle_zh: "全面检查合成器、显卡编解码、PipeWire、桌面门户、输入法与安全",
        subtitle_en: "Run 7-layer diagnostics across compositor, GPU, PipeWire, portals, and security",
        keywords: "system audit health diagnostic check 体检 健康诊断",
    },
    StudioSettingEntry {
        tab: StudioTab::ConfigsAudit,
        card_id: "pacnew-resolver",
        icon_name: "document-revert-symbolic",
        title_zh: "软件包配置变更",
        title_en: "Package configuration changes",
        subtitle_zh: "按需对比公开配置，授权增补受管文件并保留候选文件",
        subtitle_en: "Compare public files on request. Approve additions to managed files. Candidates are kept.",
        keywords: "pacnew-resolver pacnew pacsave pacdiff diff etc pacman update review compare undo 更新残留 配置变更 差异 增补 撤销",
    },
    StudioSettingEntry {
        tab: StudioTab::ConfigsAudit,
        card_id: "kdl-snapshots",
        icon_name: "drive-harddisk-symbolic",
        title_zh: "配置快照与恢复出厂设置",
        title_en: "Config Snapshots & Factory Defaults",
        subtitle_zh: "设置备份时间和保留数量，手动创建快照，按文件恢复或撤销，也可分组重置偏好",
        subtitle_en: "Schedule backups, set retention, restore or undo individual files, recover deleted snapshots and reset preferences.",
        keywords: "kdl snapshot snapshots backup restore rollback factory reset defaults preview undo recover deleted files automatic schedule retention count time hourly daily weekly keep 计划快照 快照数量 快照时间 自动快照 备份时间 定时备份 保留天数 保留数量 配置快照 备份 恢复 回滚 出厂设置 预览 撤销 已删除 取回 文件",
    },
    StudioSettingEntry {
        tab: StudioTab::ConfigsAudit,
        card_id: "config-backups-history",
        icon_name: "document-open-recent-symbolic",
        title_zh: "单文件配置历史备份归档浏览",
        title_en: "Config Backup History Archive",
        subtitle_zh: "浏览编辑、内核调优与配置合并前自动留存的历史备份文件",
        subtitle_en: "Inspect and manage .bak backups saved before config edits and merges",
        keywords: "config backups history archive bak 历史备份 配置备份 归档",
    },
    StudioSettingEntry {
        tab: StudioTab::ConfigsAudit,
        card_id: "configs-portable-bundle",
        icon_name: "package-x-generic-symbolic",
        title_zh: "跨机迁移设置",
        title_en: "Portable settings",
        subtitle_zh: "逐项预览并导入外观、输入、布局和终端配色，支持撤销",
        subtitle_en: "Preview, import and undo appearance, input, layout and terminal color settings",
        keywords: "configs-portable-bundle portable bundle migrate export import tar.gz backup migration machine undo 便携迁移包 导出 导入 跨机迁移 打包 撤销",
    },
];

#[cfg(test)]
mod package_review_tests {
    use super::*;

    #[test]
    fn package_review_is_searchable_without_promising_deletion() {
        let card = ENTRIES_PACKAGES_NOTIF_CONFIGS
            .iter()
            .find(|item| item.card_id == "pacnew-resolver")
            .unwrap();
        assert_eq!(card.title_zh, "软件包配置变更");
        assert_eq!(card.title_en, "Package configuration changes");
        assert!(card.subtitle_zh.contains("保留"));
        assert!(card.subtitle_en.contains("kept"));
        for keyword in ["pacnew", "pacsave", "pacdiff", "compare", "撤销"] {
            assert!(card.keywords.split_whitespace().any(|word| word == keyword));
        }
    }
}
