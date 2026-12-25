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

pub(super) const CARDS: &[StaticCardSpec] = &[
    // Domain 8: Packages & Security
    StaticCardSpec {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-app-store",
        zh: "精选软件商店与一键安装",
        en: "Curated App Store & One-Click Install",
        sub_zh: "按分类浏览常用浏览器、办公、媒体、游戏与开发 GUI 软件，一键通过 Polkit 安装",
        sub_en: "Browse curated Arch GUI apps by category and install with one click via Polkit",
        kw: "app store curated apps install gui software 软件商店 精选软件 一键安装 应用商店",
    },
    StaticCardSpec {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-aur-onboarding",
        zh: "AUR 社区软件源助手与镜像配置",
        en: "AUR Helper Onboarding & Config",
        sub_zh: "一键引导安装 paru-bin 或 yay-bin，可视化调节 AUR 镜像地址与 BottomUp、SudoLoop、编译后自动清理等行为",
        sub_en: "One-click install paru-bin or yay-bin and visually configure AUR URL mirrors and helper options (BottomUp, SudoLoop, CleanAfter)",
        kw: "pkg-aur-onboarding aur helper paru paru-bin yay yay-bin aururl mirror config bottomup sudoloop cleanafter beginner AUR 助手 社区软件源 镜像 安装 配置",
    },
    StaticCardSpec {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-repo-search",
        zh: "Arch 仓库与 AUR 实时搜索及安全系统更新",
        en: "Arch Repo / AUR Live Search & Safe System Upgrade",
        sub_zh: "实时检索官方仓库与 AUR 软件包，并在创建 Snapper 系统快照后安全执行全系统更新",
        sub_en: "Search official Arch repos and AUR packages via paru/pacman and run Snapper-guarded safe system upgrades",
        kw: "arch repo aur search paru pacman system upgrade snapper 安全更新 仓库搜索 滚更 系统更新 软件包搜索",
    },
    StaticCardSpec {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-deprecated-migration",
        zh: "过期与移出 AUR 软件包迁移助手",
        en: "Deprecated & Orphaned Package Migration",
        sub_zh: "自动扫描已从 AUR 下架、无维护者或标记过时的外部软件包，推荐官方仓库或活跃替代包并一键终端安全迁移",
        sub_en: "Detect dropped, orphaned, or out-of-date AUR packages, recommend official or active replacements, and migrate safely in terminal",
        kw: "pkg-deprecated-migration deprecated orphan dropped out-of-date aur migrate replace antigravity-latest-bin foreign packages 过期包 弃用 移出 迁移 替代包 无维护者 过时",
    },
    StaticCardSpec {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-mirrorlist",
        zh: "Arch 地区镜像预设与 Mirrorlist 测速排序",
        en: "Arch Regional Mirror Presets & Speed Benchmarker",
        sub_zh: "按中国大陆、全球、亚太、欧洲、北美一键加载优质 HTTPS 镜像预设，异步检测 RTT 延迟并经 Polkit 备份保存",
        sub_en: "Load curated regional HTTPS mirror presets (China, Global, APAC, Europe, North America), benchmark RTT latency, and save via Polkit",
        kw: "pkg-mirrorlist arch mirrorlist pacman region preset china tuna ustc bfsu speed latency rtt benchmark sort server 镜像源 镜像预设 中国大陆 镜像测速 测速 排序 延迟",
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
        zh: "Arch 软件包统计与可选组件一键安装",
        en: "Arch Package Summary & Optional Tool Installer",
        sub_zh: "查看 pacman 已装包与孤立包，一键在终端安装可选系统与录屏组件",
        sub_en: "Inspect pacman inventory and launch safe terminal installs for optional desktop tools",
        kw: "pacman paru aur packages updates optional install 软件包 更新 安装 孤立包",
    },
    StaticCardSpec {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-browser",
        zh: "已安装桌面应用与软件包完整浏览",
        en: "Installed Applications & Packages Browser",
        sub_zh: "搜索全部带图标的桌面应用、显式安装、AUR 与孤立包，一键启动应用或在终端卸载",
        sub_en: "Search all installed desktop apps and Arch packages with icons, launch apps, or uninstall in terminal",
        kw: "apps software applications packages icon icons launch uninstall explicit foreign aur orphans 软件 应用 图标 软件包 卸载 启动 显式 列表",
    },
    StaticCardSpec {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-browser",
        zh: "开机自启管理与软件统一控制",
        en: "Startup Autostart Manager & Unified Software Control",
        sub_zh: "管理桌面会话开机自启项、应用启动策略与已安装软件统一控制",
        sub_en: "Manage desktop session autostart entries, launch policies, and unified software control",
        kw: "autostart startup login xdg desktop software control 开机自启 自启管理 登录启动 软件控制",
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
        sub_zh: "查看并一键启停 Docker、Podman、Waydroid 与 Libvirt/KVM 服务运行状态",
        sub_en: "Monitor and start or stop Docker, Podman, Waydroid, and Libvirt/KVM services via Polkit",
        kw: "docker podman waydroid libvirt kvm containers virtualization start stop 容器 虚拟机 启停",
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
        sub_zh: "一键启停 UFW/firewalld 主机防火墙，检查 Polkit 权限代理与录屏隐身保护",
        sub_en: "Toggle UFW or firewalld host firewall via Polkit and verify secret keyring and screencast privacy",
        kw: "security firewall ufw firewalld polkit keyring privacy enable disable 安全 防火墙 密钥环 隐私",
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
