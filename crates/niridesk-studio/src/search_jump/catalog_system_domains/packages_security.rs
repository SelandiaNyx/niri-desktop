//! Static `Ctrl+K` jump-bar card specs for Domain 8 (`Packages & Security`).
//!
//! - **What this file owns**: Ordered `StaticCardSpec` entries for `StudioTab::PackagesSecurity`
//!   (excluding Wave E convergence cards kept in `wave_e_convergence.rs` to preserve catalog order).
//!   Note: `pkg-browser` intentionally appears twice as separate jump anchors for installed apps
//!   and session autostart entries inside the unified software card.
//! - **Does NOT own**: Catalog assembly (`mod.rs`), ranking logic, or widget registration.
//! - **Purity invariant**: Every `zh`/`en` title and subtitle must remain single-language pure.

use niridesk_ipc::StudioTab;

use super::super::model_and_search::StaticCardSpec;

// Keep this row's non-display identifier distinct from the other browser
// row without changing the public card ID, title, or the Shell jump protocol.
pub(in crate::search_jump) const LOGIN_KEYWORDS: &str = "autostart startup login undo restore xdg desktop software control 开机自启 自启管理 登录启动 撤销 恢复 软件控制";

pub(super) const CARDS: &[StaticCardSpec] = &[
    // Domain 8: Packages & Security
    StaticCardSpec {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-app-store",
        zh: "精选软件商店",
        en: "Curated App Store",
        sub_zh: "按分类浏览应用，安装或卸载前查看版本和依赖",
        sub_en: "Browse apps by category and review versions and dependencies before installation or removal",
        kw: "app store curated apps install gui software 软件商店 精选软件 一键安装 应用商店",
    },
    StaticCardSpec {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-aur-onboarding",
        zh: "社区软件源助手与镜像配置",
        en: "AUR Helpers & Mirrors",
        sub_zh: "审阅构建文件后安装助手，管理镜像地址和构建偏好",
        sub_en: "Review the build files before installing a helper, then manage mirrors and build preferences",
        kw: "pkg-aur-onboarding aur helper paru paru-bin yay yay-bin aururl mirror config bottomup sudoloop cleanafter beginner AUR 助手 社区软件源 镜像 安装 配置",
    },
    StaticCardSpec {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-repo-search",
        zh: "软件仓库搜索与系统更新",
        en: "Package Search & System Upgrade",
        sub_zh: "按需搜索社区软件源，更新前检查可用快照和待更新项",
        sub_en: "Opt in to AUR search and review pending updates and snapshot options before upgrading",
        kw: "arch repo aur search paru pacman system upgrade snapper 安全更新 仓库搜索 滚更 系统更新 软件包搜索",
    },
    StaticCardSpec {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-deprecated-migration",
        zh: "外部软件包检查与迁移",
        en: "Foreign Package Review & Migration",
        sub_zh: "选择允许联网检查的包名，分别确认安装替代包和移除旧包",
        sub_en: "Choose which package names to check online, then review installation and removal separately",
        kw: "pkg-deprecated-migration deprecated orphan dropped out-of-date aur migrate replace opt-in review 联网检查 foreign packages 过期包 弃用 移出 迁移 替代包 无维护者 过时",
    },
    StaticCardSpec {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-mirrorlist",
        zh: "软件源镜像与响应时间",
        en: "Repository mirrors and response time",
        sub_zh: "按需检查镜像，调整已有加密镜像的顺序，审阅、保存或撤销更改",
        sub_en: "Check mirrors on request, reorder existing HTTPS entries, review, save or undo changes",
        kw: "pkg-mirrorlist arch mirrorlist pacman region preset china tuna ustc bfsu speed latency rtt benchmark sort server 镜像源 镜像预设 中国大陆 镜像测速 测速 排序 延迟 undo 撤销",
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
        zh: "软件包统计与可选组件安装",
        en: "Package Summary & Optional Tools",
        sub_zh: "检查更新，选择要移除的孤立依赖，预览可清理的缓存",
        sub_en: "Check for updates, select orphaned dependencies and review cached files before cleanup",
        kw: "pacman paru aur packages updates optional install orphans cleanup 软件包 更新 安装 孤立包 缓存 cache paccache 清理依赖 释放空间",
    },
    StaticCardSpec {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-browser",
        zh: "已安装桌面应用与软件包完整浏览",
        en: "Installed Applications & Packages Browser",
        sub_zh: "搜索应用与软件包，启动应用或在卸载前检查依赖和版本",
        sub_en: "Find apps and packages, launch apps, or check versions and dependencies before removal",
        kw: "apps software applications packages icon icons launch uninstall removal preview explicit foreign aur orphans app privacy 软件 应用 图标 软件包 卸载 预览 依赖 启动 显式 列表 单应用隐私",
    },
    StaticCardSpec {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-browser",
        zh: "开机自启管理与软件统一控制",
        en: "Startup Autostart Manager & Unified Software Control",
        sub_zh: "启用、停用或撤销登录自启设置，查看应用未能自启的原因",
        sub_en: "Enable or disable login entries, undo changes and inspect startup restrictions",
        kw: LOGIN_KEYWORDS,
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
        sub_zh: "分别审阅系统服务的启停与开机启动，查看用户服务和接口",
        sub_en: "Review runtime and startup separately and check user services and sockets",
        kw: "docker podman waydroid libvirt kvm containers virtualization start stop startup rootless socket 容器 虚拟机 启停 开机 用户服务",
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
        sub_zh: "控制主机防火墙，检查授权服务、登录密钥环和录屏隐私",
        sub_en: "Control the firewall and check authorization, login keyring and screencast privacy",
        kw: "security firewall ufw firewalld polkit keyring privacy enable disable greetd pam login unlock 安全 防火墙 密钥环 自动解锁 登录规则 隐私",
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
];
