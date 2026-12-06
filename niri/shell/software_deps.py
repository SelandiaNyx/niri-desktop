#!/usr/bin/env python3
"""Zero-duplication software catalog, redundant-package detector & Arch suite installer.

Architectural rules:
1. ZERO functional duplication across all 25 Control Center submenus:
   Every package belongs to an explicit functional ``category`` and no two
   different packages may claim the same functional role (verified by unit tests).
2. Niri-native & Control-Center-native replacements first:
   Legacy packages replaced by Niri 26.04 or our native GTK/D-Bus shells
   (fuzzel, polkit-kde-agent, blueman, network-manager-applet, pavucontrol,
   playerctl, bluez-utils, brightnessctl, grim/slurp when xdg-desktop-portal-wlr
   is absent, hyprpicker, and nwg-displays)
   are removed from recommendations and flagged for optional cleanup.
3. Strict conditional install UI:
   Quick-install actions are exposed ONLY when packages are missing, and always
   use safe full Arch sync (`sudo pacman -Syu --needed -- ...`, never `-Sy`).
"""
from __future__ import annotations

from dataclasses import dataclass
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import threading

from i18n import tr

BASE = Path(__file__).resolve().parent.parent
REPO_ROOT = BASE.parent
PACMAN_LOCAL_DB = Path("/var/lib/pacman/local")
_DEFAULT_PACMAN_CONF = Path("/etc/pacman.conf")
_PKG_NAME_RE = re.compile(r"^[a-zA-Z0-9_+][a-zA-Z0-9@._+-]*$")
_REQUIRED_AUR_RE = re.compile(r"^#\s*required\s+aur\s+([a-zA-Z0-9@._+-]+)\b")
_PACMAN_DB_CACHE_LOCK = threading.Lock()
_PACMAN_DB_CACHE: tuple[str, int, int, frozenset[str]] | None = None


@dataclass(frozen=True)
class SoftwareDep:
    package: str
    binary: str
    source: str  # "repo" or "aur"
    role_en: str
    role_zh: str
    category: str  # Unique functional slot (prevents duplicate tool recommendations)
    required: bool = True
    alternates: tuple[str, ...] = ()

    @property
    def role(self) -> str:
        return tr(self.role_en, self.role_zh)


@dataclass(frozen=True)
class RedundantPkg:
    package: str
    replaced_by_en: str
    replaced_by_zh: str
    desktop_only: bool = False  # True -> redundant only when no laptop backlight exists
    unless_installed: tuple[str, ...] = ()  # Skip flagging when a required consumer package is installed

    @property
    def replaced_by(self) -> str:
        return tr(self.replaced_by_en, self.replaced_by_zh)


def _dep(
    package: str,
    binary: str,
    role_en: str,
    role_zh: str,
    category: str,
    *,
    source: str = "repo",
    required: bool = True,
    alternates: tuple[str, ...] = (),
) -> SoftwareDep:
    return SoftwareDep(
        package=package,
        binary=binary,
        source=source,
        role_en=role_en,
        role_zh=role_zh,
        category=category,
        required=required,
        alternates=alternates,
    )


def has_backlight_hardware(*, sys_root: Path = Path("/sys")) -> bool:
    """Return True if the machine exposes any Linux /sys/class/backlight panel."""
    bl = sys_root / "class/backlight"
    try:
        return bl.is_dir() and any(bl.iterdir())
    except OSError:
        return False


def installed_pacman_packages(*, db_path: Path | None = None) -> set[str]:
    """Fast O(N) ``os.scandir`` scan of Arch's local pacman DB, memoized by dir mtime/ctime."""
    global _PACMAN_DB_CACHE
    root = Path(db_path or PACMAN_LOCAL_DB)
    root_key = os.fspath(root)
    try:
        st = os.stat(root_key)
        mtime_ns, ctime_ns = st.st_mtime_ns, st.st_ctime_ns
    except OSError:
        return set()
    with _PACMAN_DB_CACHE_LOCK:
        cached = _PACMAN_DB_CACHE
        if cached is not None and cached[0] == root_key and cached[1] == mtime_ns and cached[2] == ctime_ns:
            return set(cached[3])
    installed: set[str] = set()
    try:
        with os.scandir(root_key) as entries:
            for entry in entries:
                if not entry.is_dir(follow_symlinks=False):
                    continue
                parts = entry.name.rsplit("-", 2)
                if len(parts) == 3 and parts[0]:
                    installed.add(parts[0])
    except OSError:
        return installed
    with _PACMAN_DB_CACHE_LOCK:
        _PACMAN_DB_CACHE = (root_key, mtime_ns, ctime_ns, frozenset(installed))
    return installed


def is_dep_installed(
    dep: SoftwareDep,
    installed_pkgs: set[str] | None = None,
    *,
    allow_binary_fallback: bool | None = None,
) -> bool:
    """Return True if the package (or any alternate) is installed or its binary exists."""
    pkgs = installed_pacman_packages() if installed_pkgs is None else installed_pkgs
    if dep.package in pkgs:
        return True
    if any(alt in pkgs for alt in dep.alternates):
        return True
    use_binary = (installed_pkgs is None) if allow_binary_fallback is None else bool(allow_binary_fallback)
    if use_binary and dep.binary and shutil.which(dep.binary):
        return True
    return False


def valid_package_name(name: str) -> bool:
    return bool(isinstance(name, str) and _PKG_NAME_RE.fullmatch(name))


def aur_helper_name() -> str:
    if shutil.which("paru"):
        return "paru"
    if shutil.which("yay"):
        return "yay"
    return ""


def multilib_enabled(*, pacman_conf: Path = _DEFAULT_PACMAN_CONF) -> bool:
    """Return True if the Arch ``[multilib]`` repository is enabled."""
    conf = Path(pacman_conf)
    if conf == _DEFAULT_PACMAN_CONF and shutil.which("pacman-conf"):
        try:
            res = subprocess.run(["pacman-conf", "--repo-list"], capture_output=True, text=True, timeout=3)
            if res.returncode == 0:
                repos = {ln.strip() for ln in res.stdout.splitlines() if ln.strip()}
                return "multilib" in repos
        except (OSError, subprocess.SubprocessError):
            pass
    try:
        for raw in conf.read_text(encoding="utf-8", errors="replace").splitlines():
            line = raw.split("#", 1)[0].strip()
            if line == "[multilib]":
                return True
    except OSError:
        pass
    return False


def multilib_packages_in(pkgs: list[str] | tuple[str, ...]) -> list[str]:
    """Return any packages in ``pkgs`` that require Arch's ``[multilib]`` repository."""
    return [p for p in pkgs if p == "steam" or p.startswith("lib32-")]


# Packages cleanly superseded by Niri 26.04 native features or our native GTK/D-Bus Control Center.
REDUNDANT_PACKAGES: tuple[RedundantPkg, ...] = (
    RedundantPkg("fuzzel", "Anyrun + native GTK Clipboard / Power / Palette", "Anyrun + 原生剪贴板 / 电源菜单 / 命令面板"),
    RedundantPkg("polkit-kde-agent", "Native Selandia PolkitAgent (polkit_agent.py)", "原生 Selandia Polkit 鉴权代理"),
    RedundantPkg("blueman", "Native BlueZ Control Center + Agent1", "控制中心原生蓝牙管理与配对代理"),
    RedundantPkg("network-manager-applet", "Native NetworkManager Control Center + Bar", "控制中心原生网络管理与顶栏胶囊"),
    RedundantPkg("pavucontrol", "Native PipeWire/WirePlumber Mixer in Control Center", "控制中心原生 PipeWire 音频混音页"),
    RedundantPkg("pavucontrol-qt", "Native PipeWire/WirePlumber Mixer in Control Center", "控制中心原生 PipeWire 音频混音页"),
    RedundantPkg("playerctl", "Native MPRIS2 D-Bus media backend (media_backend.py)", "原生 MPRIS2 D-Bus 媒体控制后端"),
    RedundantPkg("bluez-utils", "Native BlueZ D-Bus Control Center & Agent1", "原生 BlueZ D-Bus 蓝牙管理与鉴权代理"),
    RedundantPkg("grim", "Niri 26.04 native screenshot engine", "Niri 原生截图引擎", unless_installed=("xdg-desktop-portal-wlr",)),
    RedundantPkg("slurp", "Niri 26.04 native interactive region selector", "Niri 原生交互选区截图", unless_installed=("xdg-desktop-portal-wlr",)),
    RedundantPkg("hyprpicker", "Niri 26.04 native color picker (niri msg pick-color)", "Niri 原生取色器（niri msg pick-color）"),
    RedundantPkg("nwg-displays", "Niri native + Control Center Display Canvas", "控制中心原生多屏拖拽画布"),
    RedundantPkg("brightnessctl", "Native systemd-logind D-Bus backlight & ddcutil DDC/CI", "systemd-logind 原生背光与 ddcutil 硬件控制"),
)


def detect_redundant_packages(
    *,
    installed_pkgs: set[str] | None = None,
    has_backlight: bool | None = None,
) -> list[dict]:
    """Return installed legacy packages that are safely superseded on this machine."""
    pkgs = installed_pacman_packages() if installed_pkgs is None else installed_pkgs
    bl = has_backlight_hardware() if has_backlight is None else has_backlight
    found = []
    for item in REDUNDANT_PACKAGES:
        if item.desktop_only and bl:
            continue
        if item.unless_installed and any(consumer in pkgs for consumer in item.unless_installed):
            continue
        if item.package in pkgs:
            found.append({
                "package": item.package,
                "replaced_by": item.replaced_by,
                "desktop_only": item.desktop_only,
            })
    return found


# Authoritative, ZERO-DUPLICATION software declarations across all 25 submenus.
# Every distinct package owns a unique functional `category`.
SUBMENU_DEPS: dict[str, tuple[SoftwareDep, ...]] = {
    "quick": (
        _dep("networkmanager", "nmcli", "Wi-Fi, Ethernet & Hotspot backend", "Wi-Fi、有线与热点底座", "network_daemon"),
        _dep("bluez", "", "Core BlueZ D-Bus Bluetooth stack", "BlueZ 蓝牙协议栈核心守护", "bluetooth_daemon"),
        _dep("swaync", "swaync-client", "Do Not Disturb & notifications", "勿扰模式与通知中心", "notification_daemon"),
        _dep("wireplumber", "wpctl", "Volume & microphone session routing", "音量与麦克风会话路由", "audio_session"),
        _dep("ddcutil", "ddcutil", "External monitor DDC/CI brightness & contrast", "外接显示器 DDC/CI 亮度与对比度", "monitor_ddc"),
        _dep("power-profiles-daemon", "powerprofilesctl", "Dynamic CPU EPP & power profiles", "动态 CPU EPP 与硬件性能档位", "power_profiles", required=False),
        _dep("gamemode", "gamemoded", "Automatic game priority & split-lock boost", "游戏自动优先级与调度加速", "game_booster", required=False),
    ),
    "performance": (
        _dep("power-profiles-daemon", "powerprofilesctl", "Dynamic CPU EPP & hardware power profiles", "动态 CPU EPP 与硬件性能档位", "power_profiles", required=False),
        _dep("scx-scheds", "scx_lavd", "Linux sched_ext low-latency BPF schedulers", "新一代 sched_ext 低延迟内核调度器", "bpf_scheduler", required=False),
        _dep("zram-generator", "", "Compressed ZRAM swap memory", "ZRAM 压缩内存交换加速", "zram_swap", required=False),
        _dep("earlyoom", "earlyoom", "Low-memory OOM freeze protection", "低内存防卡死 OOM 守护", "oom_guard", required=False),
        _dep("lm_sensors", "sensors", "CPU, VRM, NVMe & chassis thermal sensors", "主板、处理器与固态温度传感器", "hw_sensors", required=False),
        _dep("nvtop", "nvtop", "Unified live GPU utilization & VRAM telemetry", "统一多显卡（Intel Arc/核显）实时监控", "gpu_monitor", required=False),
    ),
    "gaming": (
        _dep("gamemode", "gamemoded", "Automatic game CPU/I/O boost daemon", "游戏自动性能加速守护", "game_booster", required=False),
        _dep("lib32-gamemode", "", "32-bit Steam/Proton GameMode hook", "32 位 Steam/Proton 游戏加速钩子", "game_booster_32", required=False),
        _dep("lib32-pipewire", "", "32-bit PipeWire audio runtime for Steam & Wine", "32 位 Steam 与 Wine 游戏 PipeWire 音频支持", "audio_engine_32", required=False),
        _dep("mangohud", "mangohud", "In-game FPS & frametime HUD overlay", "游戏内实时帧率与帧时间叠加层", "fps_overlay", required=False),
        _dep("gamescope", "gamescope", "Micro-compositor upscaling & HDR wrapper", "Gamescope 超分与 HDR 微合成器", "game_compositor", required=False),
        _dep("steam", "steam", "Steam client & Proton runtime", "Steam 平台与 Proton 兼容层", "steam_client", required=False),
        _dep("lutris", "lutris", "Non-Steam PC & Wine library manager", "非 Steam 与 Wine 游戏库管理", "wine_library", required=False),
        _dep("protonplus", "protonplus", "GE-Proton & Wine runner updater", "GE-Proton 兼容层版本管理器", "proton_manager", source="aur", required=False),
        _dep("waydroid", "waydroid", "Native Wayland Android container", "Waydroid 原生安卓应用容器", "android_container", required=False),
    ),
    "network": (
        _dep("networkmanager", "nmcli", "Wi-Fi scan, Ethernet, DNS & Hotspot", "Wi-Fi 扫描、有线、DNS 与个人热点", "network_daemon"),
        _dep("dnsmasq", "dnsmasq", "Local DHCP/DNS server for Wi-Fi hotspot sharing", "Wi-Fi 个人热点所需的 DHCP 与 DNS 服务", "dns_dhcp_server", required=False),
        _dep("tailscale", "tailscale", "Zero-config WireGuard mesh VPN & exit node", "Tailscale 零配置 WireGuard 异地组网", "mesh_vpn", required=False),
        _dep("mihomo", "mihomo", "Rule-based proxy & TUN routing core", "Mihomo 规则代理与 TUN 透明分流内核", "proxy_core", source="aur", required=False),
        _dep("bind", "dig", "DNS lookup & latency diagnostics", "DNS 解析与网络延迟诊断工具", "dns_diag", required=False),
    ),
    "bluetooth": (
        _dep("bluez", "", "Core BlueZ D-Bus Bluetooth stack", "BlueZ 蓝牙协议栈核心守护", "bluetooth_daemon"),
        _dep("kdeconnect", "kdeconnect-cli", "Phone notifications, clipboard & LAN drop", "手机通知、剪贴板与局域网文件互传", "phone_sync", required=False),
    ),
    "remote": (
        _dep("openssh", "sshd", "Encrypted SSH shell & SFTP server", "SSH 加密远程登录与 SFTP 传输", "ssh_server", required=False),
        _dep("sunshine", "sunshine", "Low-latency desktop & game streaming host", "Sunshine 低延迟桌面与游戏串流主机", "desktop_stream", source="aur", required=False),
        _dep("syncthing", "syncthing", "Continuous encrypted P2P folder sync", "Syncthing 持续点对点加密目录同步", "p2p_sync", required=False),
        _dep("rclone", "rclone", "Cloud storage mount (WebDAV/S3/Drive)", "Rclone 网盘与对象存储挂载", "cloud_mount", required=False),
        _dep("scrcpy", "scrcpy", "USB/Wi-Fi Android live screen mirroring", "Scrcpy 安卓低延迟投屏控制", "phone_mirror", required=False),
        _dep("android-tools", "adb", "ADB Android device bridge", "ADB 安卓设备连接与无线调试", "android_adb", required=False),
    ),
    "displays": (
        _dep("niri", "niri", "Native multi-monitor layout, scale & VRR", "Niri 原生多屏排列、缩放与 VRR", "compositor"),
        _dep("ddcutil", "ddcutil", "External monitor DDC/CI brightness & contrast", "外接显示器 DDC/CI 硬件亮度与对比度", "monitor_ddc"),
        _dep("wlsunset", "wlsunset", "Wayland hardware Kelvin night light", "Wayland 硬件护眼色温夜览", "night_light", required=False),
        _dep("colord", "colormgr", "Display ICC color profile daemon", "显示器 ICC 色彩配置守护", "color_mgmt", required=False),
    ),
    "sound": (
        _dep("pipewire", "pipewire", "Low-latency PipeWire audio engine", "PipeWire 低延迟音频服务", "audio_engine"),
        _dep("wireplumber", "wpctl", "Session manager & default routing", "WirePlumber 音频路由与会话管理", "audio_session"),
        _dep("pipewire-pulse", "pipewire-pulse", "PulseAudio stream mixer bridge", "应用独立音量与流控制接口", "audio_pulse_bridge"),
        _dep("pipewire-alsa", "", "ALSA compatibility routing through PipeWire", "ALSA 应用路由至 PipeWire 音频引擎", "audio_alsa_bridge"),
        _dep("easyeffects", "easyeffects", "Real-time EQ, spatial audio & AI mic denoise", "实时均衡器、空间音效与 AI 降噪", "audio_dsp", required=False),
        _dep("lsp-plugins-lv2", "", "High-precision LV2 equalizer & compressor plugins", "EasyEffects 高精度 10 段均衡器插件包", "audio_dsp_plugins", required=False),
        _dep("cava", "cava", "Real-time audio spectrum visualizer", "实时音频频谱可视化", "audio_visualizer", required=False),
    ),
    "input": (
        _dep("niri", "niri", "Keyboard repeat, XKB & pointer engine", "Niri 原生键盘重复、XKB 与指针引擎", "compositor"),
        _dep("fcitx5", "fcitx5", "Wayland native input method framework", "Fcitx 5 原生输入法框架", "ime_core"),
        _dep("fcitx5-configtool", "fcitx5-config-qt", "Fcitx 5 graphical settings editor", "Fcitx 5 图形配置工具", "ime_gui", required=False),
        _dep("fcitx5-rime", "", "Rime Chinese input engine", "中州韵 Rime 输入法引擎", "ime_engine", required=False),
        _dep("keyd", "keyd", "System-wide key remapping & macro layers", "系统级全局改键与宏层守护", "key_remapper", required=False),
        _dep("piper", "piper", "Gaming mouse DPI & polling rate configurator", "游戏鼠标 DPI 与回报率配置工具", "mouse_config", required=False),
    ),
    "storage": (
        _dep("udisks2", "udisksctl", "Mount, unmount & safe eject drives", "磁盘挂载、卸载与安全弹出", "disk_mount"),
        _dep("btrfs-progs", "btrfs", "Btrfs filesystem scrub & health tools", "Btrfs 文件系统校验与平衡工具", "btrfs_tools", required=False),
        _dep("smartmontools", "smartctl", "NVMe/SATA S.M.A.R.T. health telemetry", "硬盘 S.M.A.R.T. 寿命与温度检测", "disk_smart", required=False),
        _dep("gnome-disk-utility", "gnome-disks", "Graphical partitioning & benchmark", "图形磁盘分区与测速工具", "disk_gui", required=False),
        _dep("cups", "lpstat", "CUPS printing & queue daemon", "CUPS 打印机服务与队列管理", "print_daemon", required=False),
        _dep("fwupd", "fwupdmgr", "LVFS hardware firmware updates", "LVFS 主板与外设固件更新", "firmware_updater", required=False),
        _dep("openrgb", "openrgb", "Motherboard & peripheral ARGB lighting control", "主板与外设 ARGB 灯效统一控制", "rgb_control", required=False),
    ),
    "appearance": (
        _dep("breeze", "", "Consistent Breeze visual theme assets", "Breeze 统一视觉基础样式", "theme_base"),
        _dep("breeze-gtk", "", "GTK3/GTK4 theme synchronization", "GTK3/GTK4 应用主题同步", "gtk_theme"),
        _dep("qt6ct", "qt6ct", "Qt6 palette, icon & font synchronization", "Qt6 配色、图标与字体配置", "qt_theme"),
        _dep("ttf-jetbrains-mono-nerd", "", "Nerd icons & monospace typography", "Nerd 图标与等宽代码字体", "mono_font"),
        _dep("noto-fonts-cjk", "", "CJK Chinese/Japanese/Korean fonts", "思源中日韩字体", "cjk_font"),
        _dep("papirus-icon-theme", "", "Papirus vector icon theme", "Papirus 矢量图标主题", "icon_pack", required=False),
    ),
    "wallpapers": (
        _dep("swaybg", "swaybg", "Static image wallpaper renderer", "静态图片壁纸后端", "static_wallpaper"),
        _dep("ffmpeg", "ffmpeg", "Video thumbnail & frame extraction", "视频壁纸首帧缩略图提取", "video_thumbs", required=False),
        _dep("mpvpaper", "mpvpaper", "Hardware-accelerated video wallpaper renderer", "硬件解码视频壁纸后端", "video_wallpaper", source="aur", required=False),
        _dep("linux-wallpaperengine-git", "linux-wallpaperengine", "Wallpaper Engine scene & Web backend", "Wallpaper Engine 场景与网页壁纸后端", "scene_wallpaper", source="aur", required=False),
    ),
    "desktop": (
        _dep("niri", "niri", "Scrollable-tiling Wayland compositor", "Niri 滚动平铺 Wayland 合成器", "compositor"),
        _dep("eww", "eww", "Top status bar and center island", "顶栏与居中信息岛", "status_bar", source="aur"),
        _dep("anyrun", "anyrun", "Wayland application launcher", "Wayland 应用启动器（Anyrun）", "app_launcher", source="aur"),
        _dep("xwayland-satellite", "xwayland-satellite", "Rootless XWayland bridge for X11 apps and games", "X11 应用与游戏兼容桥接", "xwayland_bridge"),
    ),
    "capture": (
        _dep("niri", "niri", "Native interactive screenshots & screen color picker", "Niri 原生交互截图与像素取色器", "compositor"),
        _dep("wl-clipboard", "wl-copy", "Wayland native clipboard transport", "Wayland 原生剪贴板读写", "clipboard_io"),
        _dep("cliphist", "cliphist", "Text & image clipboard history store", "文本与图片剪贴板历史存储", "clipboard_store"),
        _dep("satty", "satty", "Screenshot annotation and blur editor", "截图标注与打码工具", "screenshot_annotator", required=False),
        _dep("gpu-screen-recorder", "gpu-screen-recorder", "Hardware-accelerated VA-API screen recorder and replay", "VA-API 硬件加速录屏与即时回放", "screen_recorder", required=False),
        _dep("tesseract", "tesseract", "Offline screen OCR text recognition engine", "离线截屏文字识别 OCR 引擎", "ocr_engine", required=False),
        _dep("tesseract-data-chi_sim", "", "Simplified Chinese OCR language pack", "简体中文离线 OCR 字库包", "ocr_lang_zh", required=False),
    ),
    "monitor": (
        _dep("lm_sensors", "sensors", "CPU, VRM, NVMe & chassis thermal sensors", "处理器、主板与固态温度传感器", "hw_sensors", required=False),
        _dep("nvtop", "nvtop", "Unified GPU utilization & VRAM telemetry", "多显卡负载与显存实时监控", "gpu_monitor", required=False),
        _dep("btop", "btop", "Interactive terminal resource monitor", "交互式终端系统资源监控器", "tui_monitor", required=False),
        _dep("iproute2", "ss", "Live open ports & socket monitor", "实时监听端口与网络套接字监控", "net_sockets"),
    ),
    "services": (
        _dep("systemd", "systemctl", "User & system daemon lifecycle manager", "Systemd 用户与系统服务管理", "init_system"),
        _dep("eww", "eww", "Managed top bar & island daemon", "托管顶栏与灵动岛常驻服务", "status_bar", source="aur"),
        _dep("swaync", "swaync", "Managed notification daemon", "托管通知中心常驻服务", "notification_daemon"),
        _dep("cliphist", "cliphist", "Managed clipboard watcher service", "托管剪贴板历史监听服务", "clipboard_store"),
    ),
    "logs": (
        _dep("systemd", "journalctl", "Systemd journal, dmesg & coredump reader", "Systemd 日志、内核 dmesg 与崩溃转储读取", "init_system"),
        _dep("wl-clipboard", "wl-copy", "One-click diagnostic report copy", "一键复制诊断日志包到剪贴板", "clipboard_io"),
    ),
    "packages": (
        _dep("pacman-contrib", "checkupdates", "Safe update checks & paccache cleaner", "安全更新检测与包缓存清理", "pacman_utils", required=False),
        _dep("paru", "paru", "Rust AUR community package helper", "Rust AUR 社区软件助手", "aur_helper", source="aur", required=False, alternates=("yay",)),
        _dep("rate-mirrors", "rate-mirrors", "Fastest Arch mirrorlist optimizer", "Arch 最快镜像源测速优选", "mirror_ranker", required=False),
        _dep("docker", "docker", "OCI container engine", "Docker 容器运行时引擎", "container_engine", required=False),
        _dep("docker-compose", "docker-compose", "Multi-container Compose orchestration", "Docker Compose 多容器编排", "container_compose", required=False),
        _dep("podman", "podman", "Daemonless rootless OCI container engine", "无守护进程 Rootless 容器引擎", "rootless_container", required=False),
        _dep("distrobox", "distrobox", "Isolated Ubuntu/Fedora Linux container environments", "Distrobox 多发行版容器开发环境", "linux_subsystem", required=False),
        _dep("flatpak", "flatpak", "Sandboxed universal desktop apps", "Flatpak 沙盒跨发行版桌面应用", "universal_apps", required=False),
    ),
    "backup": (
        _dep("btrfs-progs", "btrfs", "Btrfs subvolumes & snapshot core", "Btrfs 子卷与底层快照引擎", "btrfs_tools", required=False),
        _dep("snapper", "snapper", "Automated Btrfs system snapshot timeline", "Snapper 自动系统快照时间轴", "snapshot_manager", required=False),
        _dep("snap-pac", "", "Automatic pre/post pacman snapshots", "Pacman 更新前后自动快照钩子", "pacman_snapshot_hook", required=False),
        _dep("grub-btrfs", "", "Bootable GRUB snapshot recovery menu", "GRUB 开机快照一键回滚菜单", "boot_snapshot_menu", required=False),
        _dep("restic", "restic", "Deduplicated encrypted off-disk backup", "Restic 增量去重加密离线备份", "home_backup", required=False),
        _dep("efibootmgr", "efibootmgr", "UEFI boot order & firmware reboot", "UEFI 启动项与重启进 BIOS 工具", "uefi_boot", required=False),
    ),
    "configs": (
        _dep("niri", "niri", "Niri configuration syntax validator & live reload", "Niri 配置语法校验与实时热重载", "wayland_compositor"),
        _dep("polkit", "pkexec", "Privileged system /etc config writer", "系统底层配置文件提权安全写入", "polkit_core"),
    ),
    "virtualization": (
        _dep("qemu-desktop", "qemu-system-x86_64", "KVM/QEMU hardware virtual machines", "KVM/QEMU 硬件加速虚拟机引擎", "vm_hypervisor", required=False),
        _dep("libvirt", "virsh", "Virtual machine daemon & virtual networking", "Libvirt 虚拟机管理与虚拟网卡", "vm_daemon", required=False),
        _dep("dnsmasq", "dnsmasq", "Virtual NAT networking DHCP/DNS for Libvirt VMs", "Libvirt 虚拟机默认 NAT 网络所需的 DHCP 与 DNS 服务", "dns_dhcp_server", required=False),
        _dep("virt-manager", "virt-manager", "Graphical VM console & SPICE viewer", "图形虚拟机控制台与显示器", "vm_gui", required=False),
        _dep("ollama", "ollama", "Local LLM inference server", "Ollama 本地大模型推理引擎", "local_llm", required=False),
        _dep("bubblewrap", "bwrap", "Lightweight kernel namespace sandboxing", "Bubblewrap 轻量级内核命名空间沙盒", "app_sandbox", required=False),
    ),
    "security": (
        _dep("ufw", "ufw", "Uncomplicated Firewall port rules", "UFW 防火墙开关与端口规则", "firewall", required=False),
        _dep("polkit", "pkexec", "System privilege elevation policy daemon", "Polkit 系统管理员提权底座（配原生代理）", "polkit_core"),
        _dep("gnome-keyring", "gnome-keyring-daemon", "Encrypted secrets & credential store", "加密密钥环与凭证存储", "secret_keyring"),
        _dep("seahorse", "seahorse", "Graphical SSH/GPG & keyring manager", "图形化 SSH/GPG 与密钥环管理", "keyring_gui", required=False),
        _dep("usbguard", "usbguard", "Unauthorized USB port hardware lock", "USB 接口硬件防盗插保护", "usb_firewall", required=False),
    ),
    "power": (
        _dep("swayidle", "swayidle", "Idle auto-lock & display sleep timers", "空闲自动锁屏、息屏与睡眠定时", "idle_daemon"),
        _dep("swaylock", "swaylock", "Wayland lockscreen & wallpaper security", "Wayland 安全锁屏界面", "screen_locker"),
        _dep("power-profiles-daemon", "powerprofilesctl", "System power profile coordination", "系统电源档位协同服务", "power_profiles", required=False),
        _dep("upower", "upower", "Power supply & UPS/battery telemetry", "电源状态与电池/UPS 遥测守护", "power_telemetry", required=False),
    ),
    "notifications": (
        _dep("swaync", "swaync-client", "Notification center, DND & app rules", "通知中心、勿扰模式与应用静音规则", "notification_daemon"),
        _dep("libnotify", "notify-send", "Desktop notification alert sender", "桌面通知发送与测试接口", "notify_cli"),
    ),
    "preferences": (
        _dep("xdg-utils", "xdg-mime", "Default apps & MIME file associations", "默认应用与文件类型关联", "xdg_mime"),
        _dep("xdg-user-dirs", "xdg-user-dir", "Standard user folders localization", "标准用户目录配置", "xdg_dirs"),
        _dep("sddm", "sddm", "Graphical login display manager", "SDDM 图形登录管理器", "display_manager", required=False),
    ),
}


def find_category_duplicates() -> dict[str, list[str]]:
    """Audit helper: return any functional category claimed by 2+ distinct packages."""
    owners: dict[str, set[str]] = {}
    for deps in SUBMENU_DEPS.values():
        for dep in deps:
            owners.setdefault(dep.category, set()).add(dep.package)
    return {cat: sorted(pkgs) for cat, pkgs in owners.items() if len(pkgs) > 1}


def parse_base_packages_txt(path: Path | None = None) -> tuple[list[str], list[str]]:
    """Parse packages.txt into (repo_packages, aur_packages) preserving order."""
    target = Path(path or (REPO_ROOT / "packages.txt"))
    repo: list[str] = []
    aur: list[str] = []
    if not target.is_file():
        return repo, aur
    for raw in target.read_text(encoding="utf-8").splitlines():
        line = raw.strip()
        if not line:
            continue
        m_aur = _REQUIRED_AUR_RE.match(line)
        if m_aur:
            pkg = m_aur.group(1)
            if pkg not in aur:
                aur.append(pkg)
            continue
        cleaned = line.split("#", 1)[0].strip()
        if cleaned and valid_package_name(cleaned) and cleaned not in repo:
            repo.append(cleaned)
    return repo, aur


def submenu_status(page_key: str, *, installed_pkgs: set[str] | None = None) -> dict:
    """Inspect a submenu's declared software dependencies and compute missing items."""
    deps = SUBMENU_DEPS.get(page_key, ())
    pkgs = installed_pacman_packages() if installed_pkgs is None else installed_pkgs
    items = []
    missing_repo = []
    missing_aur = []
    allow_bin = installed_pkgs is None
    for dep in deps:
        present = is_dep_installed(dep, pkgs, allow_binary_fallback=allow_bin)
        items.append({
            "dep": dep,
            "package": dep.package,
            "binary": dep.binary,
            "source": dep.source,
            "category": dep.category,
            "role": dep.role,
            "required": dep.required,
            "installed": present,
        })
        if not present:
            if dep.source == "aur":
                missing_aur.append(dep.package)
            else:
                missing_repo.append(dep.package)
    total = len(items)
    installed_count = sum(1 for item in items if item["installed"])
    missing_all = missing_repo + missing_aur
    return {
        "page": page_key,
        "items": items,
        "total": total,
        "installed_count": installed_count,
        "missing_count": len(missing_all),
        "missing_repo": missing_repo,
        "missing_aur": missing_aur,
        "missing_all": missing_all,
        "all_installed": len(missing_all) == 0,
    }


def _dedupe(seq: list[str]) -> list[str]:
    seen: set[str] = set()
    out: list[str] = []
    for item in seq:
        if item and item not in seen:
            seen.add(item)
            out.append(item)
    return out


# Optional non-overlapping Arch repo packages extending desktop, gaming, audio and capture capabilities.
EXPERIENCE_BOOST_REPO: tuple[str, ...] = (
    "scx-scheds",
    "satty",
    "btop",
    "gpu-screen-recorder",
    "tesseract-data-chi_sim",
    "lsp-plugins-lv2",
)

HERO_SUITE_IDS: tuple[str, ...] = ("full", "base")
ADDON_SUITE_IDS: tuple[str, ...] = (
    "experience_boost",
    "gaming_perf",
    "dev_containers",
    "media_capture",
    "ops_backup",
)
SUITE_ORDER: tuple[str, ...] = HERO_SUITE_IDS + ADDON_SUITE_IDS

_BASE_PKG_ROLES: dict[str, tuple[str, str]] = {
    "alacritty": ("GPU-accelerated Wayland terminal emulator", "GPU 加速 Wayland 终端模拟器"),
    "fcitx5-gtk": ("Fcitx 5 input method module for GTK apps", "GTK 应用的 Fcitx5 输入法模块"),
    "fcitx5-qt": ("Fcitx 5 input method module for Qt apps", "Qt 应用的 Fcitx5 输入法模块"),
    "gcr-4": ("GNOME crypto prompt and keyring service", "密钥环加密提示与证书服务"),
    "gtk-layer-shell": ("Wayland layer-shell library for GTK 3", "GTK3 的 Wayland 图层面板支持库"),
    "gtk3": ("GTK 3 widget toolkit for Control Center", "控制中心与面板使用的 GTK3 界面库"),
    "noto-fonts": ("Core Noto Latin and UI sans-serif fonts", "Noto 基础拉丁与界面无衬线字体"),
    "noto-fonts-emoji": ("Color emoji font fallback set", "彩色 Emoji 表情回退字体集"),
    "python": ("Python 3 runtime for shell scripts and UI", "桌面面板与脚本使用的 Python3 运行时"),
    "python-cairo": ("Cairo vector drawing bindings for Python", "Python 的 Cairo 矢量绘图绑定库"),
    "python-gobject": ("PyGObject bindings for GTK and GLib", "Python 的 PyGObject 界面绑定库"),
    "rust": ("Rust toolchain for bar and launcher binaries", "顶栏与启动器组件所需的 Rust 工具链"),
    "xdg-desktop-portal-gtk": ("GTK file chooser and settings portal", "GTK 文件选择器与系统设置门户"),
    "xdg-desktop-portal-wlr": ("Wayland screen-capture portal backend", "Wayland 录屏与屏幕共享门户后端"),
}


def package_catalog_index(*, base_pkgs: set[str] | frozenset[str] | None = None) -> dict[str, dict]:
    """Return a package-name lookup of source, required flag, and bilingual role."""
    if base_pkgs is None:
        br, ba = parse_base_packages_txt()
        core_set: set[str] | frozenset[str] = set(br) | set(ba)
    else:
        core_set = base_pkgs
    index: dict[str, dict] = {}
    for deps in SUBMENU_DEPS.values():
        for dep in deps:
            prev = index.get(dep.package)
            is_req = bool(dep.required or dep.package in core_set)
            if prev is None:
                index[dep.package] = {
                    "package": dep.package,
                    "source": dep.source,
                    "role_en": dep.role_en,
                    "role_zh": dep.role_zh,
                    "required": is_req,
                }
            elif is_req and not prev["required"]:
                prev["required"] = True
    for pkg, (en, zh) in _BASE_PKG_ROLES.items():
        if pkg not in index:
            index[pkg] = {
                "package": pkg,
                "source": "repo",
                "role_en": en,
                "role_zh": zh,
                "required": pkg in core_set,
            }
    return index


def suite_definitions(*, packages_txt: Path | None = None) -> dict[str, dict]:
    """Build authoritative one-click installation suite definitions (zero duplicates)."""
    base_repo, base_aur = parse_base_packages_txt(packages_txt)

    all_dep_repo: list[str] = []
    all_dep_aur: list[str] = []
    for deps in SUBMENU_DEPS.values():
        for dep in deps:
            if dep.source == "aur":
                all_dep_aur.append(dep.package)
            else:
                all_dep_repo.append(dep.package)

    full_repo = _dedupe(base_repo + all_dep_repo)
    full_aur = _dedupe(base_aur + all_dep_aur)

    def _from_pages(*keys: str) -> tuple[list[str], list[str]]:
        r, a = [], []
        for k in keys:
            for dep in SUBMENU_DEPS.get(k, ()):
                (a if dep.source == "aur" else r).append(dep.package)
        return _dedupe(r), _dedupe(a)

    gp_r, gp_a = _from_pages("performance", "gaming")
    dc_r, dc_a = _from_pages("packages", "virtualization", "remote")
    mc_r, mc_a = _from_pages("capture", "sound", "displays", "wallpapers")
    ob_r, ob_a = _from_pages("backup", "storage", "security", "monitor")

    return {
        "base": {
            "id": "base",
            "title_en": "Base Essential Suite",
            "title_zh": "基础核心套件",
            "subtitle_en": "Core Niri desktop packages without redundant legacy tray applets (synced with packages.txt).",
            "subtitle_zh": "核心 Niri 桌面软件包，不包含已被原生替代的旧托盘工具（与 packages.txt 同步）。",
            "icon": "emblem-system-symbolic",
            "tier": "base",
            "repo": base_repo,
            "aur": base_aur,
        },
        "full": {
            "id": "full",
            "title_en": "Full Recommended Desktop Suite",
            "title_zh": "完整推荐桌面套件",
            "subtitle_en": "Base suite plus optional tools for all 25 Control Center pages: sched_ext, MangoHud, Docker/Waydroid, Snapper, Restic, Satty, VA-API capture, EasyEffects and QEMU/KVM.",
            "subtitle_zh": "基础包加全部 25 个控制中心页面可选工具：sched_ext、游戏叠层、Docker/Waydroid、Snapper、Restic、截图标注、硬件录屏、均衡器与虚拟化。",
            "icon": "system-software-install-symbolic",
            "tier": "full",
            "repo": full_repo,
            "aur": full_aur,
        },
        "experience_boost": {
            "id": "experience_boost",
            "title_en": "Optional Desktop Utilities Pack",
            "title_zh": "常用功能扩展包",
            "subtitle_en": "Official Arch packages extending this desktop: scx-scheds (BPF), satty (annotate), btop, gpu-screen-recorder (VA-API), Chinese OCR and EasyEffects LV2 plugins.",
            "subtitle_zh": "官方源常用扩展工具：scx-scheds 低延迟调度、Satty 截图标注、btop、VA-API 硬件录屏、中文 OCR 与 EasyEffects 均衡器插件。",
            "icon": "applications-utilities-symbolic",
            "tier": "addon",
            "repo": list(EXPERIENCE_BOOST_REPO),
            "aur": [],
        },
        "gaming_perf": {
            "id": "gaming_perf",
            "title_en": "Performance & Gaming Pack",
            "title_zh": "性能调优与游戏工具包",
            "subtitle_en": "Power profiles, scx-scheds, ZRAM, EarlyOOM, GameMode, MangoHud, Gamescope, ProtonPlus & Waydroid.",
            "subtitle_zh": "动态性能档位、sched_ext、ZRAM、EarlyOOM、GameMode、MangoHud、Gamescope、ProtonPlus 与 Waydroid。",
            "icon": "input-gaming-symbolic",
            "tier": "addon",
            "repo": gp_r,
            "aur": gp_a,
        },
        "dev_containers": {
            "id": "dev_containers",
            "title_en": "Containers, VM & Remote Pack",
            "title_zh": "容器、虚拟化与远程串流包",
            "subtitle_en": "Docker, Distrobox, Flatpak, QEMU/Libvirt, Ollama, Sunshine, SSH, Syncthing & Scrcpy.",
            "subtitle_zh": "Docker、Distrobox、Flatpak、QEMU 虚拟机、Ollama 本地 AI、Sunshine 串流与 Scrcpy。",
            "icon": "applications-engineering-symbolic",
            "tier": "addon",
            "repo": dc_r,
            "aur": dc_a,
        },
        "media_capture": {
            "id": "media_capture",
            "title_en": "Capture, Audio DSP & Live Wallpaper Pack",
            "title_zh": "截屏录屏、音效与动态壁纸包",
            "subtitle_en": "Satty, gpu-screen-recorder, Chinese OCR, EasyEffects + LV2 plugins, wlsunset, mpvpaper & Wallpaper Engine.",
            "subtitle_zh": "Satty 标注、硬件录屏、中文 OCR、EasyEffects 均衡器插件、硬件夜览与动态壁纸引擎。",
            "icon": "audio-x-generic-symbolic",
            "tier": "addon",
            "repo": mc_r,
            "aur": mc_a,
        },
        "ops_backup": {
            "id": "ops_backup",
            "title_en": "Snapshots, Backup & Hardware Ops Pack",
            "title_zh": "系统快照、Restic 备份与运维包",
            "subtitle_en": "Snapper, snap-pac, grub-btrfs, Restic, UFW, SMART health, CUPS, fwupd, nvtop & btop.",
            "subtitle_zh": "Btrfs 自动快照与引导回滚、Restic 加密备份、UFW 防火墙、硬盘 SMART、固件更新与监控工具。",
            "icon": "drive-harddisk-symbolic",
            "tier": "addon",
            "repo": ob_r,
            "aur": ob_a,
        },
    }


def _pkg_present(name: str, pkgs: set[str] | frozenset[str]) -> bool:
    return name in pkgs or (name == "paru" and "yay" in pkgs)


def _evaluate_suite(spec: dict, pkgs: set[str] | frozenset[str]) -> dict:
    missing_repo = [p for p in spec["repo"] if not _pkg_present(p, pkgs)]
    missing_aur = [p for p in spec["aur"] if not _pkg_present(p, pkgs)]
    total = len(spec["repo"]) + len(spec["aur"])
    missing_count = len(missing_repo) + len(missing_aur)
    return {
        **spec,
        "title": tr(spec["title_en"], spec["title_zh"]),
        "subtitle": tr(spec["subtitle_en"], spec["subtitle_zh"]),
        "total": total,
        "installed_count": total - missing_count,
        "missing_count": missing_count,
        "missing_repo": missing_repo,
        "missing_aur": missing_aur,
        "all_installed": missing_count == 0,
    }


def suite_status(
    suite_id: str,
    *,
    installed_pkgs: set[str] | None = None,
    packages_txt: Path | None = None,
) -> dict:
    """Evaluate a package suite's installed vs missing repo/AUR breakdown."""
    suites = suite_definitions(packages_txt=packages_txt)
    if suite_id not in suites:
        raise ValueError(f"Unknown suite: {suite_id}")
    pkgs = installed_pacman_packages() if installed_pkgs is None else installed_pkgs
    return _evaluate_suite(suites[suite_id], pkgs)


def suite_package_items(
    status: dict,
    *,
    catalog: dict[str, dict] | None = None,
) -> list[dict]:
    """Return sorted structured package rows (missing first, then alphabetical)."""
    meta_map = package_catalog_index() if catalog is None else catalog
    missing_set = set(status["missing_repo"]) | set(status["missing_aur"])
    pairs = [(p, "repo") for p in status["repo"]] + [(p, "aur") for p in status["aur"]]
    pairs.sort(key=lambda pair: (pair[0] not in missing_set, pair[0]))
    rows: list[dict] = []
    for pkg_name, src in pairs:
        meta = meta_map.get(pkg_name)
        role = tr(meta["role_en"], meta["role_zh"]) if meta else ""
        required = bool(meta["required"]) if meta else (status.get("tier") == "base")
        rows.append({
            "package": pkg_name,
            "source": src,
            "required": required,
            "installed": pkg_name not in missing_set,
            "role": role,
        })
    return rows


def suites_overview(
    installed_pkgs: set[str] | None = None,
    *,
    packages_txt: Path | None = None,
) -> dict:
    """Single-pass summary across all declared software suites."""
    defs = suite_definitions(packages_txt=packages_txt)
    pkgs = installed_pacman_packages() if installed_pkgs is None else installed_pkgs
    base_spec = defs.get("base", {})
    base_set = frozenset(base_spec.get("repo", ())) | frozenset(base_spec.get("aur", ()))
    catalog = package_catalog_index(base_pkgs=base_set)

    statuses = {sid: _evaluate_suite(defs[sid], pkgs) for sid in SUITE_ORDER if sid in defs}
    unique_repo: set[str] = set()
    unique_aur: set[str] = set()
    for st in statuses.values():
        unique_repo.update(st["repo"])
        unique_aur.update(st["aur"])
    unique_all = unique_repo | unique_aur
    unique_missing = {p for p in unique_all if not _pkg_present(p, pkgs)}
    missing_required = sum(
        1 for p in unique_missing
        if (catalog.get(p) or {}).get("required", p in base_set)
    )
    missing_optional = len(unique_missing) - missing_required
    suites_total = len(statuses)
    suites_ready = sum(1 for st in statuses.values() if st["all_installed"])
    suites_pending = suites_total - suites_ready
    return {
        "suites": statuses,
        "catalog": catalog,
        "suites_total": suites_total,
        "suites_ready": suites_ready,
        "suites_pending": suites_pending,
        "unique_total": len(unique_all),
        "unique_repo": len(unique_repo),
        "unique_aur": len(unique_aur),
        "unique_installed": len(unique_all) - len(unique_missing),
        "unique_missing": len(unique_missing),
        "missing_required": missing_required,
        "missing_optional": missing_optional,
        "all_ready": suites_pending == 0,
    }


def build_install_command_preview(repo_pkgs: list[str], aur_pkgs: list[str]) -> str:
    """Human-readable safe Arch Linux installation command (never partial upgrades)."""
    clean_repo = [p for p in _dedupe(repo_pkgs) if valid_package_name(p)]
    clean_aur = [p for p in _dedupe(aur_pkgs) if valid_package_name(p)]
    parts: list[str] = []
    if clean_repo:
        parts.append("sudo pacman -Syu --needed -- " + " ".join(clean_repo))
    if clean_aur:
        helper = aur_helper_name() or "paru"
        # AUR-only installs MUST still perform a full -Syu sync to avoid partial upgrades.
        aur_flag = "-S" if clean_repo else "-Syu"
        parts.append(f"{helper} {aur_flag} --needed -- " + " ".join(clean_aur))
    return " && ".join(parts)


def build_cleanup_command_preview(pkgs: list[str]) -> str:
    """Human-readable safe Arch Linux removal command for superseded redundant packages.

    Uses ``pacman -Rn`` (never ``-Rns``) so core daemons such as ``networkmanager``
    and ``bluez`` that may have been marked ``--asdeps`` are never cascade-removed.
    """
    clean = [p for p in _dedupe(pkgs) if valid_package_name(p)]
    if not clean:
        return ""
    return "sudo pacman -Rn -- " + " ".join(clean)


def run_terminal_install(
    repo_pkgs: list[str],
    aur_pkgs: list[str],
    *,
    title: str = "",
    check_multilib: bool = True,
) -> list[str]:
    """Return safe argv to launch an interactive held terminal executing the Arch install."""
    import shlex

    clean_repo = [p for p in _dedupe(repo_pkgs) if valid_package_name(p)]
    clean_aur = [p for p in _dedupe(aur_pkgs) if valid_package_name(p)]
    if not clean_repo and not clean_aur:
        raise ValueError(tr("All selected packages are already installed.", "所选软件包均已安装，无需重复安装。"))
    if check_multilib:
        ml_pkgs = multilib_packages_in(clean_repo)
        if ml_pkgs and not multilib_enabled():
            raise RuntimeError(tr(
                f"Repository [multilib] is disabled in /etc/pacman.conf; enable [multilib] before installing: {', '.join(ml_pkgs)}",
                f"/etc/pacman.conf 中尚未启用 [multilib] 软件源，请先开启后再安装：{', '.join(ml_pkgs)}",
            ))
    script_lines = ["set -euo pipefail"]
    if clean_repo:
        quoted = " ".join(shlex.quote(p) for p in clean_repo)
        banner = shlex.quote(f"==> [Official Repo] sudo pacman -Syu --needed -- {' '.join(clean_repo)}")
        script_lines.append(f"printf '\\n%s\\n' {banner}")
        script_lines.append(f"sudo pacman -Syu --needed -- {quoted}")
    if clean_aur:
        quoted = " ".join(shlex.quote(p) for p in clean_aur)
        helper = aur_helper_name()
        aur_flag = "-S" if clean_repo else "-Syu"
        if helper:
            q_helper = shlex.quote(helper)
            banner = shlex.quote(f"==> [AUR] {helper} {aur_flag} --needed -- {' '.join(clean_aur)}")
            script_lines.append(f"printf '\\n%s\\n' {banner}")
            script_lines.append(f"{q_helper} {aur_flag} --needed -- {quoted}")
        else:
            msg = shlex.quote(tr(
                "Neither paru nor yay was found. Install an AUR helper first, then run:",
                "未检测到 paru 或 yay，请先安装 AUR 助手后再执行：",
            ) + f" paru {aur_flag} --needed -- ")
            raw_pkgs = shlex.quote(" ".join(clean_aur))
            script_lines.append(f"printf '\\n[AUR] %s%s\\n' {msg} {raw_pkgs}")
    done_msg = shlex.quote(tr(
        "Installation step finished. Return to Control Center and click Refresh.",
        "安装流程已完成。返回控制中心点击「重新检测」即可更新状态。",
    ))
    script_lines.append(f"printf '\\n✓ %s\\n' {done_msg}")
    bash_body = "\n".join(script_lines)
    window_title = title or tr("Selandia Software Installer", "Selandia 软件快捷安装")
    return [
        sys.executable, "-B", str(BASE / "shell/component_preferences.py"),
        "terminal", "--class", "selandia-settings", "--title", window_title, "--hold",
        "bash", "-c", bash_body,
    ]


def run_terminal_cleanup(pkgs: list[str], *, title: str = "") -> list[str]:
    """Return safe argv to interactively uninstall superseded redundant packages via pacman -Rn."""
    import shlex

    clean = [p for p in _dedupe(pkgs) if valid_package_name(p)]
    if not clean:
        raise ValueError(tr("No redundant packages to uninstall.", "当前没有需要卸载的冗余软件包。"))
    quoted = " ".join(shlex.quote(p) for p in clean)
    banner = shlex.quote(f"==> [Cleanup] sudo pacman -Rn -- {' '.join(clean)}")
    done_msg = shlex.quote(tr(
        "Cleanup finished. Return to Control Center and click Refresh.",
        "冗余软件清理已完成。返回控制中心点击「刷新」即可更新状态。",
    ))
    bash_body = "\n".join([
        "set -euo pipefail",
        f"printf '\\n%s\\n' {banner}",
        f"sudo pacman -Rn -- {quoted}",
        f"printf '\\n✓ %s\\n' {done_msg}",
    ])
    window_title = title or tr("Selandia Redundant Package Cleanup", "Selandia 冗余软件清理")
    return [
        sys.executable, "-B", str(BASE / "shell/component_preferences.py"),
        "terminal", "--class", "selandia-settings", "--title", window_title, "--hold",
        "bash", "-c", bash_body,
    ]


def _spawn_detached(cmd: list[str]) -> int:
    try:
        subprocess.Popen(
            cmd, start_new_session=True, stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        return 0
    except OSError as err:
        print(str(err), file=sys.stderr)
        return 1


def main(argv: list[str] | None = None) -> int:
    args = sys.argv[1:] if argv is None else argv
    try:
        if len(args) >= 2 and args[0] == "suite":
            st = suite_status(args[1])
            if st["all_installed"]:
                print(tr("All packages in this suite are already installed.", "该套件中的所有软件包均已安装。"))
                return 0
            cmd = run_terminal_install(st["missing_repo"], st["missing_aur"], title=st["title"])
            return _spawn_detached(cmd)
        if len(args) >= 2 and args[0] == "submenu":
            st = submenu_status(args[1])
            if st["all_installed"]:
                print(tr("All packages for this submenu are already installed.", "此子菜单所需软件均已安装。"))
                return 0
            cmd = run_terminal_install(st["missing_repo"], st["missing_aur"])
            return _spawn_detached(cmd)
        if args == ["cleanup"]:
            items = detect_redundant_packages()
            if not items:
                print(tr("No redundant packages detected.", "未检测到可清理的冗余软件包。"))
                return 0
            cmd = run_terminal_cleanup([it["package"] for it in items])
            return _spawn_detached(cmd)
    except (ValueError, RuntimeError) as err:
        print(str(err), file=sys.stderr)
        return 1
    print("Usage: software_deps.py {suite <id>|submenu <page_key>|cleanup}", file=sys.stderr)
    return 2


if __name__ == "__main__":
    raise SystemExit(main())
