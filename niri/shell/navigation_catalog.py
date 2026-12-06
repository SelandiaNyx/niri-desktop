"""Control Center page catalog: 8 groups, 25 pages, route aliases, and setting search index."""
from __future__ import annotations

# Search accepts both languages; each label renders only the chosen language.
PAGES = (
    # 1. Overview
    ("quick", "Overview", "系统概览", "view-grid-symbolic", "概览",
     "overview quick home status performance eco balanced gaming wifi bluetooth brightness volume media dnd awake battery eye care 概览 总览 主页 快捷 性能 开关 媒体 音量 亮度 护眼 电池"),
    # 2. Performance & Gaming
    ("performance", "Performance & Tuning", "性能与调优", "power-profile-performance-symbolic", "性能",
     "performance profile eco balanced gaming cpu governor epp hwp scx sched_ext gpu drm xe sensors prime igpu dgpu per app gpu-run zram swappiness earlyoom 性能 调优 节能 平衡 高性能 调度 显卡 显卡分配 核显 独显 传感器 内存"),
    ("gaming", "Gaming & Compatibility", "游戏与兼容层", "input-gaming-symbolic", "性能",
     "gaming gamemode mangohud fps overlay gamescope mangoapp proton wine steam lutris ntsync vulkan waydroid android window rules launch template 游戏 帧率 叠加 调度 兼容层 诊断 启动参数 安卓 窗口规则"),
    # 3. Connectivity
    ("network", "Network, VPN & Proxy", "网络、VPN 与代理", "network-wireless-symbolic", "连接",
     "wifi ethernet hotspot tailscale vpn proxy dns ipv6 ip ssid scan connect password saved profiles 无线 有线 扫描 热点 代理 隧道 连接 密码"),
    ("bluetooth", "Bluetooth", "蓝牙设备", "bluetooth-active-symbolic", "连接",
     "bluetooth pair scan adapter paired nearby visibility boot policy headphones mouse battery trust 蓝牙 配对 扫描 适配器 耳机 可见性 电量"),
    ("remote", "Remote, Streaming & Sync", "远程、串流与同步", "network-server-symbolic", "连接",
     "remote ssh sshd openssh sunshine moonlight syncthing rclone cloud scrcpy adb android mirror 远程 串流 同步 投屏 网盘 共享"),
    # 4. Hardware & Devices
    ("displays", "Displays & Night Light", "显示与护眼", "video-display-symbolic", "设备",
     "display monitor resolution refresh scale arrange multi monitor brightness ddc night light kelvin warm gamma 显示器 分辨率 刷新率 缩放 多屏 排列 亮度 夜览 色温 护眼"),
    ("sound", "Sound & PipeWire", "声音与音频", "audio-volume-high-symbolic", "设备",
     "audio sound microphone speaker mute mixer route profile pipewire quantum sample rate easyeffects eq denoise 音频 声音 麦克风 扬声器 静音 路由 采样率 缓冲 均衡器 降噪"),
    ("input", "Keyboard, Mouse & Input", "键盘、鼠标与输入", "input-keyboard-symbolic", "设备",
     "touchpad pointer mouse keyboard repeat fcitx5 rime input method xkb layout scroll tap speed accel 输入 输入法 键盘 鼠标 触摸板 指针 手势 布局 重复速率"),
    ("storage", "Storage, Hardware & Printers", "存储、硬件与打印", "drive-harddisk-symbolic", "设备",
     "disk storage partition mount unmount eject smart nvme trim usb pci printer cups lvfs fwupd firmware 磁盘 存储 分区 挂载 卸载 弹出 健康 寿命 外设 打印机 固件"),
    # 5. Appearance & Workspace
    ("appearance", "Appearance & Themes", "外观与主题", "preferences-desktop-appearance-symbolic", "外观与桌面",
     "appearance theme palette miku dark light eye care artwork mascot skin font icon cursor gtk qt radius opacity motion 外观 主题 配色 初音 深色 浅色 护眼 立绘 字体 图标 光标 圆角 透明度 动效"),
    ("wallpapers", "Wallpapers", "壁纸管理", "image-x-generic-symbolic", "外观与桌面",
     "wallpaper engine image video scene playlist mpvpaper swaybg folder cache crossfade audio 背景 壁纸 视频 场景 播放列表 缓存"),
    ("desktop", "Desktop, Windows & Top Bar", "桌面、窗口与顶栏", "focus-windows-symbolic", "外观与桌面",
     "niri desktop layout gaps focus ring border cursor animation radius column workspace top bar island clock tooltip window rule 桌面 布局 间距 焦点 边框 光标 动画 顶栏 状态条 时钟 窗口规则 工作区"),
    ("capture", "Screenshots, Recording & Clipboard", "截图、录屏与剪贴板", "camera-photo-symbolic", "外观与桌面",
     "screenshot capture grim slurp satty ocr tesseract color picker hyprpicker screen record wf-recorder vaapi replay clipboard cliphist wipe 截图 标注 录屏 回放 识字 取色 剪贴板"),
    # 6. System Ops
    ("monitor", "System Monitor & Processes", "系统监控与进程", "applications-system-symbolic", "系统运维",
     "monitor cpu memory ram gpu vram disk io network speed ports ss temperature sensors uptime process pid kill terminate 监控 处理器 内存 显卡 温度 传感器 端口 进程 结束"),
    ("services", "Services & Timers", "系统服务与定时任务", "preferences-system-symbolic", "系统运维",
     "systemd user system service daemon timer boot analyze blame restart enable clipboard notifications bar wallpaper 桌面服务 用户服务 系统服务 定时任务 启动耗时 自启"),
    ("logs", "Logs & Diagnostics", "日志与故障诊断", "text-x-generic-symbolic", "系统运维",
     "journalctl journal dmesg kernel coredump crash log error warning debug diagnostic copy export 日志 内核 崩溃 报错 警告 诊断 排错"),
    ("packages", "Packages, Suites & Containers", "软件包、套件与容器", "system-software-install-symbolic", "系统运维",
     "pacman paru aur suite base full bundle install update upgrade orphan cache clean cleanup docker podman distrobox container repair diagnose 完整包 基础包 套件 安装 更新 软件包 孤包 缓存 清理 容器 修复"),
    ("backup", "Snapshots, Backup & Boot", "快照、备份与引导", "document-save-symbolic", "系统运维",
     "btrfs snapper snapshot rollback backup recovery defaults audit restic dotfiles export kernel linux-zen linux-lts boot 快照 回滚 备份 恢复 默认配置 检查 内核 引导"),
    ("configs", "Configuration Files", "配置文件管理", "document-properties-symbolic", "系统运维",
     "config kdl json ini etc modprobe udev zram earlyoom sysctl pacman fstab gamemode swaync anyrun edit validate diff backup reload 配置 配置文件 编辑 差异 校验 重载 底层"),
    ("virtualization", "Virtualization & Local AI", "虚拟化与本地 AI", "computer-symbolic", "系统运维",
     "kvm qemu libvirt virt-manager vm ollama llm local ai model bubblewrap bwrap sandbox 虚拟机 本地大模型 模型 沙盒"),
    # 7. Security & Power
    ("security", "Security, Firewall & Privacy", "安全、防火墙与隐私", "security-high-symbolic", "安全与电源",
     "ufw firewall port rule privacy kill switch mic microphone account user group hostname keyring polkit 防火墙 端口 规则 隐私 麦克风 硬件开关 账户 权限组 主机名 密钥环"),
    ("power", "Power, Lock & Sleep", "电源、锁屏与休眠", "system-shutdown-symbolic", "安全与电源",
     "idle lock swaylock swayidle suspend sleep awake inhibitor poweroff reboot 节能 空闲 睡眠 休眠 息屏 锁屏 保持唤醒 关机"),
    # 8. Notifications & Preferences
    ("notifications", "Notifications & Do Not Disturb", "通知与勿扰", "preferences-system-notifications-symbolic", "通知与偏好",
     "dnd focus mode work gaming sleep history timeout limit rules mute app swaync toast position lockscreen 勿扰 专注模式 历史 规则 超时 弹窗 通知"),
    ("preferences", "Preferences & Locale", "偏好与地区", "preferences-other-symbolic", "通知与偏好",
     "default applications browser mime language locale region date time timezone clock lunar startup autostart 默认应用 浏览器 语言 地区 时区 时钟 农历 开机自启"),
)
PAGE_KEYS = tuple(item[0] for item in PAGES)
_PAGE_KEY_SET: frozenset[str] = frozenset(PAGE_KEYS)
PAGE_BY_KEY: dict[str, tuple[str, str, str, str, str, str]] = {item[0]: item for item in PAGES}

PAGE_SUBTITLES: dict[str, tuple[str, str]] = {
    "quick": ("Performance mode, quick toggles, media playback, live metrics, and common actions", "性能模式、常用开关、媒体播放、实时状态与快捷操作"),
    "performance": ("Power profiles, automatic game mode, CPU frequency, sched_ext, per-app GPU preference, GPU sensors, ZRAM, and EarlyOOM", "性能档位、自动游戏切换、CPU 频率与 sched_ext、应用显卡分配、显卡传感器、ZRAM 与 EarlyOOM"),
    "gaming": ("MangoHud visual template, official launch templates, GameMode policy, compatibility diagnostics, Niri rules, and Waydroid", "MangoHud 视觉模板、官方启动参数模板、GameMode 守护策略、兼容层诊断、Niri 游戏规则与 Waydroid"),
    "network": ("Wi-Fi, hotspot, active and saved profiles, Tailscale VPN, session proxy, and DNS/IPv6", "Wi-Fi、热点、活动与已保存连接、Tailscale 组网、会话代理及 DNS/IPv6"),
    "bluetooth": ("Bluetooth adapter power, paired devices, nearby scan, visibility, and boot policy", "蓝牙适配器开关、已配对设备、附近设备扫描、可见性与开机策略"),
    "remote": ("Sunshine streaming, OpenSSH server, Syncthing sync, Rclone cloud remotes, Scrcpy, and ADB", "Sunshine 串流、OpenSSH 远程登录、Syncthing 同步、Rclone 网盘、Scrcpy 投屏与 ADB"),
    "displays": ("Multi-monitor arrangement, resolution, refresh rate, scale, night light, and DDC/CI brightness", "多屏排列、分辨率、刷新率与缩放、夜间色温及外接显示器 DDC/CI 亮度"),
    "sound": ("PipeWire device routing, per-app volume, sample rate/quantum, and EasyEffects audio processing", "PipeWire 输出输入路由、单应用音量、采样率与缓冲及 EasyEffects 音频处理"),
    "input": ("Fcitx5 input method, XKB keyboard layout and repeat rate, mouse pointer, and touchpad", "Fcitx5 输入法、XKB 键盘布局与重复速率、鼠标指针与触控板"),
    "storage": ("Disks and partition mounts, SSD TRIM timer, S.M.A.R.T., LVFS firmware, USB/PCI bus, and CUPS", "磁盘与分区挂载、SSD 定时 TRIM、S.M.A.R.T. 与固件、USB/PCI 总线及 CUPS 打印"),
    "appearance": ("18 dark/light themes, sidebar artwork, eye-care tint, fonts, icons, cursors, and corner radius", "18 套深浅色主题、侧栏立绘、护眼色温、字体、图标光标与窗口圆角"),
    "wallpapers": ("Static images (swaybg), video (mpvpaper), Wallpaper Engine scenes, playlists, and transitions", "静态图片（swaybg）、视频壁纸（mpvpaper）、Wallpaper Engine 场景与播放列表"),
    "desktop": ("Niri tiling layout, gaps, borders, cursor, top bar modules, status clock, animations, and window rules", "Niri 平铺布局、间距与边框、光标、顶栏模块、居中时钟、动画与窗口规则"),
    "capture": ("Niri screenshots, color picker, offline OCR, VA-API recording and replay, and clipboard privacy", "Niri 截图、原生取色器、离线 OCR、VA-API 硬件录屏回放与剪贴板隐私"),
    "monitor": ("Live CPU, RAM, GPU, and network metrics, process manager, sensors, listening ports, and specs", "实时 CPU/内存/GPU 与网络监控、进程管理、温度传感器、监听端口与系统规格"),
    "services": ("Desktop services, systemd user and system units, scheduled timers, and boot time analysis", "桌面托管服务、systemd 用户与系统服务、定时任务及开机耗时分析"),
    "logs": ("Systemd journal viewer, kernel dmesg buffer, crash coredumps, and diagnostic log export", "systemd 日志筛选、内核 dmesg、崩溃转储与诊断日志导出"),
    "packages": ("Base/Full and add-on package suites, Arch updates, cache cleanup, Docker, Podman, and Distrobox", "基础/完整与扩展套件、Arch 更新、缓存与冗余清理、Docker、Podman 与 Distrobox"),
    "backup": ("Safe default restore, system audit, Snapper Btrfs snapshots, config export, Restic, and Linux kernels", "恢复默认配置、系统检查、Snapper Btrfs 快照、配置导出、Restic 备份与内核管理"),
    "configs": ("Inspect, diff, validate, edit, back up, and reload Niri KDL, desktop, and /etc system configs", "查看、对比差异、校验、编辑、备份与重载 Niri KDL、桌面组件及 /etc 系统配置"),
    "virtualization": ("KVM/QEMU and libvirt VMs, local Ollama LLM engine and models, and Bubblewrap sandboxing", "KVM/QEMU 与 libvirt 虚拟机、本地 Ollama 模型引擎与 Bubblewrap 应用沙盒"),
    "security": ("UFW firewall rules, microphone hardware privacy kill switch, and account, groups, and hostname", "UFW 防火墙规则、麦克风硬件隐私开关及账户、权限组与主机名"),
    "power": ("Idle, lock, and suspend timers, stay-awake inhibitor, and SwayLock screen options", "空闲、锁屏与休眠计时、保持唤醒开关与 SwayLock 锁屏设置"),
    "notifications": ("Do Not Disturb, focus modes, notification history, per-app rules, and toast layout", "勿扰与专注模式、通知历史检索、应用通知规则与弹窗位置"),
    "preferences": ("Default applications, interface and locale language, date, time, lunar calendar, and startup apps", "默认应用、界面与地区语言、日期时间与农历显示及开机自启管理"),
}

# Backward-compatible aliases so existing CLI commands and scripts keep working.
PAGE_ALIASES: dict[str, tuple[str, str | None]] = {
    "hardware": ("storage", None),
    "system": ("monitor", None),
    "applications": ("preferences", "applications"),
    "language": ("preferences", "language"),
    "time": ("preferences", "time"),
    "startup": ("preferences", "startup"),
    "accessibility": ("preferences", "applications"),
    "perf": ("performance", None),
    "game": ("gaming", None),
    "proxy": ("network", "proxy"),
    "vpn": ("network", "vpn"),
    "snapshots": ("backup", "snapshots"),
    "boot": ("backup", "boot"),
    "config": ("configs", None),
    "vm": ("virtualization", "kvm"),
}

GROUP_LABELS = {
    "概览": ("OVERVIEW", "概览"),
    "性能": ("PERFORMANCE", "性能与游戏"),
    "连接": ("CONNECTIVITY", "网络与连接"),
    "设备": ("HARDWARE", "硬件与外设"),
    "外观与桌面": ("APPEARANCE", "外观与桌面"),
    "系统运维": ("SYSTEM", "系统与运维"),
    "安全与电源": ("SECURITY & POWER", "安全与电源"),
    "通知与偏好": ("PREFERENCES", "通知与偏好"),
}

# Setting-level index powering Ctrl+K command palette & deep sidebar search.
# Tuple format: (title_en, title_zh, page_key, subtab_or_anchor, keywords)
SETTING_INDEX = (
    ("Performance Mode & Auto Switching", "性能模式与自动切换（节能/平衡/高性能/游戏）", "performance", "profiles", "performance eco balanced gaming auto profile 性能 节能 平衡 高性能 游戏 自动"),
    ("CPU Frequency, HWP & sched_ext", "CPU 频率能效与 sched_ext 调度器", "performance", "cpu", "cpu governor schedutil performance epp hwp scx sched_ext 调度 频率"),
    ("Per-App GPU Preference (iGPU / dGPU)", "应用显卡分配（按软件指定核显或独显）", "performance", "gpu", "gpu prime igpu dgpu per app graphics preference dri_prime vulkan gpu-run waydroid 应用 显卡 分配 核显 独显 分流"),
    ("Discrete GPU Sensors (DRM / xe)", "独立显卡传感器（DRM / xe）", "performance", "gpu", "gpu drm xe thermal power sensors vram 显卡 温度 传感器"),
    ("ZRAM, Swappiness & EarlyOOM", "ZRAM 压缩内存、Swappiness 与 EarlyOOM", "performance", "memory", "zram swap swappiness earlyoom oom 内存 交换 防卡死"),
    ("MangoHud Visual Template, Launch Templates & GameMode", "MangoHud 视觉模板、官方启动参数与 GameMode 守护策略", "gaming", "overlay", "gamemode mangohud fps overlay gamescope mangoapp launch template 帧率 游戏 叠加 调度 启动参数"),
    ("Compatibility Diagnostics, Launchers & Niri Game Rules", "兼容层诊断、游戏平台与 Niri 游戏窗口规则", "gaming", "proton", "steam lutris proton wine ntsync vulkan gamescope diagnostics window rule 兼容层 诊断 窗口规则"),
    ("Waydroid Android Container", "Waydroid 安卓容器", "gaming", "waydroid", "waydroid android container 安卓 容器"),
    ("Wi-Fi Scan, Connect & Hotspot", "扫描连接 Wi-Fi 与个人热点", "network", "lan", "wifi ssid scan password wireless hotspot 无线 扫描 热点 连接"),
    ("Tailscale Mesh VPN", "Tailscale 异地组网 VPN", "network", "vpn", "vpn tailscale mesh exit node 隧道 组网"),
    ("Session System Proxy & DNS/IPv6", "会话系统代理与 DNS/IPv6 配置", "network", "proxy", "proxy dns ipv6 socks http 代理 解析"),
    ("Bluetooth Adapter, Pairing & Visibility", "蓝牙适配器、设备配对与可见性策略", "bluetooth", None, "bluetooth pair scan adapter visibility boot 蓝牙 配对 扫描 可见性"),
    ("Sunshine Streaming & OpenSSH Server", "Sunshine 串流与 OpenSSH 远程登录", "remote", "streaming", "sunshine moonlight ssh sshd openssh 串流 远程"),
    ("Syncthing Sync & Rclone Cloud Remotes", "Syncthing 文件同步与 Rclone 网盘", "remote", "sharing", "syncthing rclone cloud sync 同步 网盘"),
    ("Scrcpy Android Mirroring & ADB", "Scrcpy 安卓投屏与 ADB 设备", "remote", "mobile", "scrcpy adb android phone mirror 投屏 手机"),
    ("Display Arrangement, Resolution & Scale", "多屏排列、分辨率、刷新率与缩放", "displays", None, "monitor arrange position scale resolution hz 显示器 排列 缩放 刷新率"),
    ("Night Light & DDC/CI Brightness", "夜间色温与外接显示器 DDC/CI 亮度", "displays", None, "night light kelvin warm ddc brightness 护眼 色温 夜览 亮度"),
    ("Per-App Volume & Output Routing", "单应用音量、静音与输出设备路由", "sound", None, "app volume mute route sink stream 应用 音量 路由"),
    ("PipeWire Sample Rate & Quantum", "PipeWire 采样率与低延迟缓冲设置", "sound", None, "pipewire quantum sample rate latency 采样率 延迟 缓冲"),
    ("EasyEffects Audio Processing", "EasyEffects 均衡器与音频处理", "sound", None, "easyeffects eq equalizer denoise 均衡器 降噪"),
    ("Fcitx5 Input Method & Rime", "Fcitx5 输入法与中州韵 Rime", "input", None, "fcitx5 rime pinyin chinese input method 输入法 拼音"),
    ("Keyboard Layout, XKB & Repeat Rate", "键盘布局、XKB 与重复速率", "input", None, "caps ctrl xkb layout repeat keyboard 键盘 布局 重复速率"),
    ("Mouse Pointer & Touchpad Settings", "鼠标指针速度与触控板设置", "input", None, "mouse touchpad pointer accel tap scroll 鼠标 触控板 指针"),
    ("Disks, Partitions & Safe Eject", "磁盘容量、分区挂载与安全弹出", "storage", "disks", "disk partition mount unmount eject nvme usb 磁盘 挂载 弹出"),
    ("SSD TRIM Timer, S.M.A.R.T. & LVFS Firmware", "SSD 定时 TRIM、S.M.A.R.T. 健康与固件更新", "storage", "health", "smart health trim fstrim lvfs fwupd firmware 硬盘 健康 固件"),
    ("USB/PCI Bus & CUPS Printers", "USB/PCI 外设总线与 CUPS 打印机", "storage", "peripherals", "usb pci printer cups 外设 打印机"),
    ("Theme Presets, Eye-Care & Sidebar Artwork", "配色主题、护眼模式与侧栏立绘", "appearance", None, "miku teal neon snow sakura mascot skin dark light 初音 主题 配色 立绘 护眼"),
    ("Icons, Cursors, Fonts & Corner Radius", "图标包、光标、字体与窗口圆角", "appearance", None, "icon cursor gtk qt font radius opacity 图标 光标 字体 圆角"),
    ("Wallpaper Library, Video & Scenes", "壁纸库、视频壁纸与 Wallpaper Engine", "wallpapers", None, "wallpaper video scene playlist mpvpaper swaybg cache 壁纸 视频 播放列表"),
    ("Niri Layout, Gaps, Borders & Cursor", "Niri 平铺布局、间距、边框与光标", "desktop", "layout", "gaps focus ring border cursor radius column 间距 聚焦环 边框 光标"),
    ("Top Bar Modules & Status Clock", "顶栏模块与居中状态时钟设置", "desktop", "bar", "top bar eww island clock module 顶栏 状态条 时钟"),
    ("Niri Animations & Window Rules", "Niri 动画与窗口规则文件", "desktop", "rules", "window rule animation overview 窗口规则 动画 总览"),
    ("Niri Screenshot, Color Picker & OCR", "Niri 截图、取色器与离线屏幕识字 OCR", "capture", "screenshot", "screenshot grim slurp satty ocr tesseract picker 截图 标注 识字 取色"),
    ("VA-API Screen Recording & Replay", "VA-API 硬件录屏与即时回放", "capture", "recording", "record wf-recorder vaapi replay fps 录屏 回放"),
    ("Clipboard History & Lock Privacy", "剪贴板历史与锁屏自动清空", "capture", "clipboard", "clipboard cliphist privacy wipe 剪贴板 隐私"),
    ("Live Processes, Ports & Hardware Specs", "实时进程管理、监听端口与硬件规格", "monitor", None, "process pid kill cpu ram gpu vram ports ss sensors 进程 端口 显卡 温度"),
    ("Systemd Services, Timers & Boot Time", "托管服务、systemd 单元、定时任务与开机分析", "services", None, "systemd daemon unit timer boot analyze blame 服务 定时 开机"),
    ("Systemd Journal, dmesg & Coredumps", "系统日志、内核 dmesg 与崩溃转储", "logs", None, "journalctl dmesg coredump log error crash 日志 内核 崩溃"),
    ("Install Base / Full Package Suites", "安装基础软件包 / 完整软件包套件", "packages", "suites", "install full base suite bundle pacman paru 完整包 基础包 套件 安装"),
    ("Arch Updates, Cache & Redundant Cleanup", "Arch 更新、缓存清理与冗余软件清理", "packages", "pacman", "pacman paru aur update orphan cache clean cleanup 更新 孤包 缓存 清理"),
    ("Docker, Podman & Distrobox Containers", "Docker、Podman 与 Distrobox 容器", "packages", "containers", "docker podman distrobox container 容器"),
    ("System Audit & Safe Default Restore", "系统配置检查与安全恢复默认配置", "backup", "recovery", "audit check defaults restore recovery 检查 默认配置 恢复"),
    ("Snapper Btrfs Snapshots & Rollback", "Snapper Btrfs 系统快照与回滚", "backup", "snapshots", "btrfs snapper snapshot rollback 快照 回滚"),
    ("Config Export & Restic Home Backup", "桌面配置导出与 Restic 家目录加密备份", "backup", "home", "backup export restic dotfiles 备份 导出"),
    ("Installed Linux Kernels & Boot", "已安装 Linux 内核与引导状态", "backup", "boot", "kernel linux-zen linux-lts boot 内核 引导"),
    ("Niri KDL & Arch /etc Config Editor", "Niri 模块与 Arch 底层配置文件编辑器（差异/校验/重载）", "configs", "niri", "config kdl etc modprobe udev zram sysctl gamemode edit diff validate reload 配置 配置文件 编辑 校验"),
    ("KVM/QEMU & Libvirt Virtual Machines", "KVM/QEMU 与 libvirt 虚拟机", "virtualization", "kvm", "kvm qemu libvirt virt-manager vm 虚拟机"),
    ("Local Ollama LLM Engine & Models", "本地 Ollama 大模型引擎与模型列表", "virtualization", "ai", "ollama llm ai model 本地模型 大模型"),
    ("Application Sandboxing (Bubblewrap)", "应用轻量沙盒隔离（Bubblewrap）", "virtualization", "sandbox", "bubblewrap bwrap sandbox 沙盒"),
    ("UFW Firewall & Port Rules", "UFW 防火墙开关与端口放行规则", "security", "firewall", "ufw firewall port allow deny rule 防火墙 端口 规则"),
    ("Microphone Hardware Privacy Kill Switch", "麦克风硬件隐私总开关", "security", "privacy", "privacy kill switch mic microphone 隐私 麦克风 开关"),
    ("Account, Groups & Hostname", "账户信息、权限组与主机名", "security", "identity", "user account group hostname keyring polkit 账户 权限组 主机名"),
    ("Power Timers, Stay Awake & SwayLock", "自动锁屏睡眠、保持唤醒与 SwayLock 锁屏", "power", None, "power idle lock suspend swaylock stay awake inhibitor 电源 锁屏 休眠 保持唤醒"),
    ("Do Not Disturb, Focus Modes & Rules", "勿扰、专注模式、历史搜索与应用通知规则", "notifications", None, "dnd focus mode history timeout rule mute 勿扰 专注 通知 规则"),
    ("Default Applications & MIME", "默认应用与文件类型关联", "preferences", "applications", "default browser files pdf editor terminal 默认应用 浏览器"),
    ("Language, Region & Locale", "界面语言、终端地区与格式", "preferences", "language", "language locale chinese english zh en 语言 地区 中文 英文"),
    ("Date, Time, Clock & Lunar Calendar", "日期时间、24 小时制时钟与农历显示", "preferences", "time", "date time clock timezone lunar 时区 时钟 农历"),
    ("Startup Applications", "开机自启动应用管理", "preferences", "startup", "startup autostart boot 开机 自启"),
)

# Direct executable actions surfaced inside the Ctrl+K Command Palette.
QUICK_ACTIONS = (
    ("perf:eco", "Performance Mode: Power Saver", "切换性能模式：节能", "power-profile-power-saver-symbolic", "eco power saver quiet 节能 静音 性能"),
    ("perf:balanced", "Performance Mode: Balanced", "切换性能模式：平衡", "power-profile-balanced-symbolic", "balanced normal 平衡 性能"),
    ("perf:performance", "Performance Mode: Performance", "切换性能模式：高性能", "power-profile-performance-symbolic", "performance max turbo 高性能 性能"),
    ("perf:gaming", "Performance Mode: Gaming", "切换性能模式：游戏", "input-gaming-symbolic", "gaming turbo gamemode 游戏 性能"),
    ("perf:toggle-auto", "Toggle Automatic Work / Gaming Mode", "开关工作与游戏自动切换", "power-profile-performance-symbolic", "auto dynamic work gaming switch 自动 动态 切换"),
    ("audit:run", "Run System Configuration Check", "运行系统配置检查", "object-select-symbolic", "audit health check diagnose 检查 排查 底层 系统"),
    ("defaults:restore", "Restore Safe Default Configuration", "恢复安全默认配置（自动备份）", "edit-undo-symbolic", "default reset restore factory recovery 默认 重置 恢复"),
    ("suite:base", "Install Base Essential Package Suite", "安装基础软件包套件", "system-software-install-symbolic", "install base suite essential 基础包 安装"),
    ("suite:experience_boost", "Install Recommended Add-on Suite", "安装推荐扩展软件包套件", "system-software-install-symbolic", "boost scx satty btop recorder 推荐 扩展 增强"),
    ("suite:full", "Install Full Package Suite", "安装完整软件包套件", "system-software-install-symbolic", "install full suite complete all 完整包 安装"),
)


def resolve_route(key: str) -> tuple[str, str | None]:
    """Resolve a canonical page key or legacy alias into ``(page_key, subtab)``."""
    if key in PAGE_ALIASES:
        return PAGE_ALIASES[key]
    if key in _PAGE_KEY_SET:
        return key, None
    return "quick", None
