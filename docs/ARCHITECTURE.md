# Selandia Nyx · 空间架构、All-in-One 控制面与模块化规范 (Architecture)

> 关联治理与仓库地图：[../AGENTS.md](../AGENTS.md) · [FILE_MAP.md](FILE_MAP.md) · [../README.md](../README.md)

---

## 1. 空间人机交互设计 (Nyx Spatial HCI)

面向任意 `x86_64` Arch Linux 桌面与多分辨率缩放工作流（全面兼容 `1.0×` / `1.25×` / `1.5×` / `2.0×` DPI 网格，其中 `3840×2160 @ 1.25×` 逻辑视口 `3072×1728` 为高刷 4K 校准参考基线），Selandia Nyx 采用四向自适应边缘侧栏与渐进式分层抽屉体系：

1. **四向自适应侧栏 `Nyx Rail` (`selandia-rail`)**：
   - 默认停靠 `LEFT | TOP | BOTTOM`（在三大结构原型下宽度分别为 `48px`、`52px`、`44px`，严格对齐物理像素网格），并支持随时实时重排至 `Right`、`Top` 或 `Bottom`（水平停靠时高度为 `44px`，所有子容器自动切换为水平流式排布，时钟自动由纵向堆叠切换为单行等宽排布）。
   - **工作区列映射、多屏热插拔与原生 SNI 系统托盘**：`Nyx Rail` 同轴渲染 Niri 工作区胶囊与内部列指示点 (`WorkspaceColumnPips`)，并随 `gdk4::Display::monitors()` `items-changed` 自动迁移重绑 `NyxRailSurface` 与 `WallpaperSurface`；紧随其后展示实时运行窗口图标栏（解析 XDG `.desktop` 图标，支持焦点高亮、多实例圆点、左键聚焦/轮换、中键关闭与右键菜单）；内置 `org.kde/freedesktop.StatusNotifierWatcher` + `com.canonical.dbusmenu` 宿主与 `.nyx-record-pill` 硬件录屏状态胶囊。
2. **渐进式披露表面层级 (Progressive Disclosure)**：
   - **Tier 0 (`Nyx Rail`)**：常驻核心状态、运行应用、系统托盘与边缘快速触发器。
   - **Tier 1 (`AI Assistant Drawer` `selandia-ai` & `Quick Control Deck` `selandia-deck`)**：
     - `selandia-ai` (`Mod+A`, `420px`)：跟随 `Nyx Rail` 停靠边锚定的原生 AI 助手抽屉，连接 SQLite 多轮对话历史与 OpenAI/Gemini/DeepSeek/Ollama 流式接口，支持附带剪贴板与系统状态上下文。
     - `selandia-deck` (`Mod+Shift+A`, `384px`)：提供 `100%/150%` 音量与声卡展开、DDC/CI 或内建背光亮度与夜览、Wi-Fi / 蓝牙内联展开、四档性能模式、主题深浅切换、MPRIS 媒体控制及按需激活的 CPU/GPU 实时波形。
   - **Tier 2 (`All-in-One Selandia Studio` · `selandia-studio`)**：`1120×760` 独立浮动窗口（`com.selandianyx.Studio`），左侧采用**图标分组导航栏**（系统总览 / 日常体验 / 连接与性能 / 系统与底层），长控制域全部拆分为可复用的 **`build_subtab_workspace` 页内分段子标签工作区**消除冗长纵向滚动，全面覆盖全 OS 用户态与 `/etc` 系统级底层控制：
     - **Home (`Home` · 系统总览，默认落地页)**：整机状态总览（OS/内核/CPU 动态拓扑/主 GPU 与多卡数/内存与磁盘/会话/运行时长）、基于 7 层体检的**一键修复条**（THP `madvise`、防爆音护盾、主机防火墙，均经二次确认 + Polkit）、**有界 `.pacnew`/`.pacsave` 注意力横幅**（一键跳转 Domain 10）、无线外设电量修复条、2×4 常用快捷控制磁贴 + **4 磁贴实时子系统遥测条（`VPN`/`系统代理`/`Echo-Cancel`/`Systemd 定时器`）**与 2×2 场景化快速直达工作台。
     - **Domain 1 (`Appearance`，4 分段子标签：主题与配色 / 侧栏、语言与动效 / 字体、图标与生态同步 / 系统身份、账户与登录)**：3 原型与 18 套 WCAG AAA 预设、4 向侧栏与纯净中英切换、**Fontconfig UI/等宽/Nerd Font 字体 + XDG 图标 + 光标主题大小 (`conf/input.kdl` + GTK `settings.ini` + `gsettings`)**、9 目标跨生态同步、系统身份 / RFC-1123 主机名 / NTP / 双时区及账户 `chsh` + 一键同步 `greetd` 登录壁纸。
     - **Domain 2 (`Wallpapers`，4 分段子标签：壁纸画廊 / 画面与交互参数 / 播放列表与定时 / 多屏分配与智能策略)**：本地 SHA-256 去重 + Steam Workshop `431960` 画廊（96 缩略图 LRU）、动态场景 `project.json` 参数、播完 EOF/定时/防重复洗牌播放列表、**动态多屏逐显示器壁纸与填充覆盖 (`outputs.<connector>`)** 及全屏智能暂停静音。
     - **Domain 3 (`DisplayInput`，5 分段子标签：显示与画布 / 亮度与护眼 / 布局与动效 / 输入与硬件设备 / 默认应用与灯效)**：Cairo 多显示器空间画布（10s 自动回退）、DDC/CI 与内建背光/硬件夜览、Niri 平铺与动效、**`/proc/bus/input/devices` 输入硬件检测器 + `Fcitx5` 实时诊断与重启**、4 核心 + 5 扩展 XDG MIME 默认应用、主板 ARGB / Razer 无线鼠标外设控制。
     - **Domain 4 (`AudioCapture`，4 分段子标签：设备与配置文件 / 混音与防爆音护盾 / 截图与硬件录屏 / 识字与取色历史)**：PipeWire 路由与 `150%` 增益、**声卡配置文件与蓝牙编码切换（`LDAC`/`aptX`/`AAC`/`SBC-XQ`/`SBC`/`HFP`）**、**隔离 PipeWire WebRTC 回声消除/降噪 (`52-selandia-echo-cancel.conf`) 与 `EasyEffects` 检测**、安全 `512` 游戏量子 + 高采样率 USB (`>= 96 kHz`) / Wine 防爆音护盾、混音器、原生截图/录屏、离线 OCR 与 24 色取色板。
     - **Domain 5 (`NetworkRemote`，4 分段子标签：网络与连接 / VPN、代理与 Hosts / 蓝牙与设备 / 远程与门户)**：Wi-Fi、活跃接口与 5 档 DNS 预设、**NetworkManager 已保存配置管理**、**WireGuard 隧道与 NM VPN**、**隔离代理 `~/.config/environment.d/60-selandia-proxy.conf`**、**可视化 `/etc/hosts` 隔离区块 (`# BEGIN SELANDIA HOSTS`)**、BlueZ 蓝牙与电量、`sshd`/`tailscaled` Polkit 启停与 `XDG Portal` 重启。
     - **Domain 6 (`PerformanceGaming`，5 分段子标签：性能与调度 / 监控与传感器 / 游戏与绑核 / 任务管理器 / 外设与电源)**：4 档性能模式 + 实时 `sched_ext`/`scx` 调度器热切换 + CPU 调速器/EPP/睿频控制；CPU+GPU 实时波形 + GPU PCIe/ReBAR/Vulkan/VA-API 硬件深度 + 全系统 `hwmon` 温度与风扇 RPM 矩阵；MangoHud 4 预设 + 多厂商核显/独显单应用路由与 P/E/HT/Waydroid 绑核；2s 实时 `/proc` 与 GPU 任务管理器；无线外设电量中心 + USB 防休眠断连 + 笔记本电池充电上限 + `logind` 电源键/合盖策略。
     - **Domain 7 (`StorageServices`，4 分段子标签：磁盘与内存优化 / 内核引导与快照 / 系统服务与定时任务 / 实时系统日志)**：磁盘/NVMe/UDisks2 + **物理盘 SMART/NVMe 健康与只读 `/etc/fstab` 检验** + 可视化 ZRAM 配置器与 `systemd-oomd`/`fstrim.timer` 维护开关 + 缓存清理；GRUB/`systemd-boot` 内核切换 + Snapper 一键创建快照；User+System Polkit Systemd 管理 + **User+System `.timer` 定时任务管理与立即触发** + `systemd-analyze` 启动分析；`journalctl` 实时日志。
     - **Domain 8 (`PackagesSecurity`，5 分段子标签：精选软件商店 / 仓库与滚更 / 已装软件与自启 / 防火墙与端口 / 容器与虚拟化)**：6 大类 32 款精选 GUI 软件商店；更新前自动 Snapper 快照安全 `pacman -Syu` + 实时 Arch/AUR 搜索；已装应用统一控制与 XDG 自启；主机防火墙 + 实时监听端口与进程归属表 + UFW/firewalld 端口规则增删；Docker/Podman/Waydroid/Libvirt Polkit 控制。
     - **Domain 9 (`NotificationsKeybinds`，3 分段子标签：通知规则与历史 / 快捷键管理与矩阵 / 应用窗口规则)**：单应用通知正则/紧急度规则 CRUD、**SQLite 通知历史与实时测试通知发送**、可视化自定义 Niri 快捷键管理器（冲突检测后隔离写回 `conf/custom-binds.kdl`）、可搜索全局快捷键矩阵、**可视化 Niri 应用窗口规则构建器（校验后隔离写入 `conf/custom-window-rules.kdl`）**。
     - **Domain 10 (`ConfigsAudit`，4 分段子标签：内核与模块调优 / 全系统配置编辑 / 健康体检与 Pacnew / 备份与出厂重置)**：THP `madvise` / `sysctl` / `pacman.conf` 快速调优 + **零子进程 `/proc/modules` 浏览器与隔离 `modules-load.d`/`modprobe.d` 黑名单治理**；全 OS 三分类配置编辑器（含 Polkit 编辑 `/etc`、统一 Diff、校验、备份与撤销）；7 层健康体检 + **Arch `.pacnew`/`.pacsave` 扫描与 Polkit 事务合并/清理**；KDL 快照、两步出厂恢复与本地 `.bak` 归档浏览清理。
     - 后台异步探测统一经由 `DomainCoordinator::spawn_scoped` 执行代际防陈旧与弱引用自动取消；`Ctrl+K` 全局搜索通过 `register_card_in_subtab` 自动切换目标子标签后再滚动并高亮目标卡片。
   - **瞬时交互与状态浮层 (`Omni-Ray` / `Notifications` / `Toast` / `Micro-OSD` / `Power` / `Polkit`)**：
     - 所有快捷键唤起的交互浮层统一使用 `KeyboardMode::Exclusive` + `present()` + 初始焦点锁定，关闭时立即切回 `KeyboardMode::None`；`QuickDeck`、`AiDrawer` 与 `Notifications` 抽屉外层 `GtkRevealer` 统一采用 `Crossfade` 过渡以避免动画期 Wayland dmabuf 重分配抖动。
     - `selandia-osd`：`Layer::Overlay` + `KeyboardMode::None` + **`0×0` 空 `cairo::Region` 输入区域**（配合启动期 `MicroOsdSurface` 样本预热及 `20×20` 取色对比环），鼠标点击 100% 穿透、键盘焦点永不丢失。
     - `selandia-osd|toast|notifications|omniray|polkit|ai|deck`：在 Niri `layer-rules.kdl`（静态结构与隐私规则）中统一声明 `block-out-from "screencast"`，动态圆角/阴影/模糊令牌由 `theme.kdl` 独占管理，录屏与屏幕共享时自动隐蔽敏感浮层。
     - **Omni-Ray 与通知中心增强**：`Omni-Ray` 后台每 20 秒增量检测 XDG `.desktop` 目录变更并经 `DesktopAppsUpdated` 刷新应用图标（由 `BoundedIconCache` 256 上限 LRU 有界管理），内置数学/单位换算与半透明棋盘格 CSS/OKLCH 色卡；`NotificationDrawer` 支持 `Ctrl+F` 实时检索过滤与二次确认清空。
   - **守护进程、Systemd 强健性与应用隔离**：`selandia-shell.service` 运行于 `Slice=session.slice`，启用 `ConditionEnvironment=WAYLAND_DISPLAY` + `ConditionEnvironment=NIRI_SOCKET`、`KillMode=process` + `OOMPolicy=continue` 与 `Restart=on-failure` (`StartLimitBurst=5`/`30s`)；`10-gpu-render-guard.conf` 通过 `/usr/bin/bash @RENDERGUARD@` 兼容含单引号与空格的工作区路径；通过 Omni-Ray / Dock / Studio 启动的桌面应用经 `systemd-run --user --scope --slice=app.slice --quiet --collect` 隔离运行，重启或重载 `selandia-shell` 绝不误杀用户应用。
   - **原生动态壁纸、截图标注、登录器与硬件外设**：
     - **壁纸引擎 (`selandia-wallpaperd`)**：原生 `zwlr_layer_shell_v1` (`namespace="selandia-wallpaper"`) + 直连 `libmpv` FFI（`vo=libmpv` + 通用硬件解码 VA-API/NVDEC 自动回退）+ `EGL 1.5` / `GLES 3.2` 300ms 三次缓出 GPU 交叉淡入，经 `$XDG_RUNTIME_DIR/selandia-wallpaperd.sock` NDJSON IPC 控制并原生推送 `video_eof` 播完切换事件。
     - **原生截图与识字 (`selandia-capture`)**：基于 `selandia-wayland` 纯 Rust `zwlr_screencopy_manager_v1` 引擎与 `namespace="selandia-capture"` 全屏冻结浮层（禁用模糊/圆角/阴影/隐私遮罩保证像素级精准预览），内置 Niri 窗口边缘 12px 磁吸、8× 放大镜取色、10 种矢量标注与马赛克/模糊脱敏及一键离线 Tesseract OCR。
     - **登录界面 (`selandia-greeter`)**：面向 `greetd` 的原生 Wayland 登录器（`greetd_ipc` + `/usr/local/bin/selandia-greeter`），复用 `selandia-lock` 的磨砂玻璃渲染、PAM 交互与纯净单语文案，并在 `/etc/passwd` 无常规用户时自动回退至通用输入用户名模式（`DEFAULT_GREETER_USER = ""`）。
     - **硬件灯效与无线鼠标 (`selandia-rgb`)**：零常驻进程的纯 Rust Linux `hidraw` 控制器，通过 `systemd/udev/65-selandia-rgb.rules` `uaccess` 规则按需访问主板 ARGB 与 Razer DeathAdder V3 HyperSpeed；在无对应硬件的机器上零错误安全跳过。
   - **门户路由与通用多卡/APU 合成规则**：`portals/niri-portals.conf` 优先路由 `xdg-desktop-portal-gnome`（并保留 `wlr`/`gtk` 回退）；`appearance.kdl` 与 `theme.kdl` 同步 18 预设配色 `insert-hint` 渐变与毛玻璃参数，`windows.kdl` 与 `window-rules-games.kdl` 声明通用跨显卡游戏与桌面窗口规则；`hardware.rs`、`apps_and_store.rs`、`niri/scripts/gpu-run` 与 `tools/niri-render-guard.sh` 统一采用通用多厂商 GPU 与 AMD Ryzen APU 拓扑探测（结合 SoC 同域功能、NBIO 桥、PCIe 链路与 `mem_info_vram_vendor` 等指标），对特定驱动规避（如 Intel `xe` EBUSY VRR workaround）仅在命中对应驱动时注入独立 `conf/render-guard.kdl`，绝不误伤 AMD/NVIDIA 与单卡设备。

---

## 2. 12-Crate 原生工作区拓扑

| 类别 | Crate | 职责 |
| :--- | :--- | :--- |
| 核心库 (4) | `selandia-ipc` | `SNYX` 8 字节帧头双编码（Bincode / JSON）Unix Socket 协议 |
| 核心库 (4) | `selandia-design` | 18 预设 × 深浅（36 态）WCAG AAA 令牌、GTK 4.24 CSS 与模块化 5 子模块 `writers/`（31 文件防穿透跨生态同步器） |
| 核心库 (4) | `selandia-sys` | Niri IPC、模块化 `system_ops/` 与 `wallpaper_engine/`、全系统深度控制后端（`arch_maintenance`/`audio_profiles`/`desktop_appearance`/`input_devices`/`net_advanced`/`timers_smart`/`window_rules`/`deep_kernel`/`hardware_control`/`app_store_and_netsec`/`audio_guard`/`autostart`/`kernel_tunables`/`net_control`/`process_ctrl`/`system_identity`/`systemd_ctrl`）、通用多厂商 GPU/APU 遥测与分流、D-Bus/SNI、壁纸/截图编排与 7 层健康体检 |
| 核心库 (4) | `selandia-wayland` | 纯 Rust Wayland 协议层（剪贴板、虚拟键鼠、空闲抑制、Gamma 色温、背景模糊与 `zwlr_screencopy_manager_v1`） |
| 原生组件 (8) | `selandia-shell` | 常驻空间桌面守护进程（8 子模块 `daemon/` 调度核 + 11 个 `surfaces/` Layer-Shell 图层模块） |
| 原生组件 (8) | `selandia-studio` | All-in-One 11 页（`Home` 系统总览 + 10 大全模块化控制域分段子标签工作区）GTK4/Libadwaita 全系统控制中枢（`com.selandianyx.Studio`） |
| 原生组件 (8) | `selandia-ctl` | `<0.5ms` Unix Socket CLI 控制器与 5 阶段 Chaos Monkey 压测器 |
| 原生组件 (8) | `selandia-lock` | 原生 `ext-session-lock-v1` + `libpam` 会话锁屏 |
| 原生组件 (8) | `selandia-wallpaperd` | 原生 `zwlr_layer_shell_v1` + `libmpv` FFI + `EGL/GLES 3.2` 动态壁纸守护进程 |
| 原生组件 (8) | `selandia-greeter` | 原生 Wayland `greetd` 登录界面（视觉规范与 `selandia-lock` 对齐，无常规用户时退回纯输入模式） |
| 原生组件 (8) | `selandia-capture` | 原生 `zwlr_screencopy_manager_v1` 截图、磁吸选区、矢量标注、隐私脱敏与离线 OCR 套件 |
| 原生组件 (8) | `selandia-rgb` | 零常驻纯 Rust `hidraw` ARGB 灯效与 Razer HyperSpeed 鼠标控制器 |

每个文件与子模块的详细职责边界及依赖关系见 [FILE_MAP.md](FILE_MAP.md)。

---

## 3. Wayland 协议与系统接口矩阵

| 协议 / 系统接口 | 版本 | 承载 Crate | 用途 |
| :--- | :--- | :--- | :--- |
| `zwlr_layer_shell_v1` | v5 | `selandia-shell` / `selandia-wallpaperd` / `selandia-capture` / `selandia-greeter` | 承载桌面空间图层、原生 GPU 壁纸层、冻结截图浮层与 `greetd` 登录层 |
| `ext_session_lock_manager_v1` | v1 | `selandia-lock` | 合成器级安全锁屏（三缓冲 SHM、三角 PDF 抖动磨砂玻璃、磨砂错误胶囊、`--corner-profile`），热插拔自动补锁 |
| `wp_fractional_scale_manager_v1` + `wp_viewporter` | v1 | `selandia-lock` / `selandia-greeter` / `selandia-wallpaperd` / `gtk4` | 任意小数缩放（如 `1.25×` / `1.5×`）下物理像素点对点锐利渲染 |
| `zwlr_screencopy_manager_v1` + `zxdg_output_manager_v1` | v1–v3 | `selandia-wayland` / `selandia-capture` | 纯 Rust 合成器帧缓冲零子进程截图、变换校正与逻辑/物理裁剪 |
| `ext_data_control_manager_v1` / `zwlr_data_control_manager_v1` | v1 / v2 | `selandia-wayland` | 事件驱动剪贴板捕获（16 MiB 上限，`O_NONBLOCK` 管道，自动过滤密码管理器隐私条目） |
| `zwp_virtual_keyboard_manager_v1` | v1 | `selandia-wayland` / `selandia-ctl` | 剪贴板回车自动粘贴（终端 `Ctrl+Shift+V` / GUI `Ctrl+V`）及 Monkey 真实键盘控制门禁 |
| `zwlr_virtual_pointer_manager_v1` | v2 | `selandia-wayland` / `selandia-ctl` | Monkey 自动化移动、点击与滚轮压测 |
| `ext_idle_notifier_v1` + `zwp_idle_inhibit_manager_v1` | v2 / v1 | `selandia-wayland` | 锁屏 / 息屏 (`PowerOffMonitors`) / 挂起三级空闲定时器与常亮唤醒抑制 |
| `zwlr_gamma_control_manager_v1` | v1 | `selandia-wayland` | `2500K–6500K` sRGB 感知色温硬件 Gamma LUT |
| `ext_background_effect_manager_v1` | v1 | `selandia-wayland` & Niri KDL | Niri 26.04 原生合成器毛玻璃模糊 (`blur` + `xray`) |
| `org.kde.StatusNotifierWatcher` + `com.canonical.dbusmenu` | SNI / v3 | `selandia-sys` / `selandia-shell` | 原生系统托盘宿主、ARGB32 图标解码、递归右键菜单与 `NameOwnerChanged` 生命周期管理 |
| `$NIRI_SOCKET` JSON IPC | 26.04 | `selandia-sys` / `selandia-capture` | 解析 `{"Ok": ...}` 信封、`EventStream` 实时工作区/窗口列状态、取色、动态输出配置与磁吸窗口矩形 |
| `$GREETD_SOCK` & Linux `hidraw` `ioctl` | v1 / `HIDIOC*` | `selandia-greeter` / `selandia-rgb` | `greetd` PAM 登录会话握手；非特权 `uaccess` 主板 ARGB 与 Razer 无线鼠标配置 |

---

## 4. IPC 双编码帧协议 (`selandia-ipc` & `selandia-wallpaperd`)

- **主桌面端点 (`selandia-ipc`)**：`$XDG_RUNTIME_DIR/selandia-shell.sock`（Unix Domain Stream Socket，文件权限 `0600`）。
- **8 字节帧头**：
  - `bytes[0..3]`：魔数 `b"SNYX"`
  - `bytes[3]`：协议版本 `PROTOCOL_VERSION` (`1`) + 编码标志（`0x01 = Bincode`，`0x02 = Json`）
  - `bytes[4..8]`：大端序 `u32` 负载字节长度（严格上限保护防 OOM）
- **性能特征**：`selandia-ctl` 使用单线程 `current_thread` Tokio 运行时与默认 `Bincode` 编码，单次 CLI 启动 + Unix Socket 往返中位耗时 **`< 0.5 ms`**。
- **壁纸守护进程端点 (`selandia-wallpaperd`)**：`$XDG_RUNTIME_DIR/selandia-wallpaperd.sock`（模式 `0600`），采用轻量 NDJSON 请求/事件协议（`load`、`set_paused`、`set_audio`、`set_speed`、`set_fit_mode`、`set_layer`、`subscribe`、`video_eof`）。

---

## 5. GTK 4.24.2 样式表、跨应用同步与单语排版规范 (`selandia-design`)

- **GTK 4.24 CSS 零警告与单一真源规范**：Shell、Studio 与 Capture 的全部共享 CSS（含 `.nyx-swatch-fg-light` / `.nyx-swatch-fg-dark`）统一由 `selandia-design::gtk_css` 生成；严禁输出 `width`、`height`、`max-width`、`max-height`、`gap`、`display`、`position`、`z-index`、`overflow`、`text-overflow`、`white-space`、`cursor`、`pointer-events`、`user-select` 等 Web 属性；CSS 仅使用 `min-width` / `min-height` 与 `border-spacing`，确保全部 18 套预设 × 深浅（36 态）在 `gtk4::CssProvider` 4.24.2 下 **0 错误、0 警告**。
- **全生态跨应用配色同步**：通过 `selandia-design/src/writers/`（`atomic_io` / `niri_gtk_qt` / `terminals_editors` / `im_media_monitors` / `mod`）单次事务同步写出 31 个目标文件，涵盖 Niri `theme.kdl`、`alacritty.toml`、GTK 3/4、Qt6/KDE（`qt6ct` + `kdeglobals`）、Fcitx5 `classicui`、Fish、Neovim `~/.config/nvim/lua/selandia_palette.lua`（`/proc` 校验后 `SIGUSR1` 热重载）、Yazi v26.9.1 `~/.config/yazi/theme.toml`、`btop`、`cava` 及 `mpv` OSD/OSC 受管块（由 Studio Domain 1 `appearance-ecosystem` 展示 9 组核心生态状态）。
- **纯净单语排版规范 (`UiLocale`)**：`zh_CN` 模式下仅允许纯中文与技术专有名词缩写（如 `Wi-Fi`、`PipeWire`、`VRR`、`NVMe`、`Fcitx5`），严禁中英双语拼接；`en_US` 模式下严禁残留任何中日韩字符。
- **等宽数字防抖动**：所有时钟、百分比、温度、频率与功耗标签强制启用 `font-feature-settings: "tnum" 1, "zero" 1;`。

---

## 6. 高内聚模块化与分布式故障隔离（Rule 3 架构原则）

1. **四大工作区核心模块全面高内聚拆分**：
   - **`selandia-design` (`src/writers/`)**：按职责拆分为 `atomic_io`、`niri_gtk_qt`、`terminals_editors`、`im_media_monitors` 与 `mod.rs` 门面，统一 31 文件防符号链接穿透原子写出。
   - **`selandia-sys` (`system_ops/`、`wallpaper_engine/` 与专职模块)**：`system_ops/` 下辖 6 个高内聚子模块（`kdl_and_prefs`、`notification_rules`、`gaming_and_affinity`、`storage_and_packages`、`config_manager`、`health_audit`）；`wallpaper_engine/` 拆分为 `state`、`scanner`、`scene_props`、`policies`、`controller` 与 `mod.rs`；并与 `net_advanced`、`audio_profiles`、`input_devices`、`arch_maintenance`、`timers_smart`、`desktop_appearance`、`window_rules`、`audio_guard`、`autostart`、`kernel_tunables`、`net_control`、`process_ctrl`、`system_identity`、`systemd_ctrl`、`deep_kernel`、`hardware_control`、`app_store_and_netsec`、`wireless_battery` 等专职后端模块并行，确保每个系统能力独立校验、独立测试与优雅降级。
   - **`selandia-shell` (`src/daemon/`)**：将常驻协调核拆分为 `mod.rs`、`surfaces_lifecycle`、`theme_engine`、`domain_pipelines`、`ui_events`、`ipc_dispatch`、`runtime` 与 `tests`，严守 GTK4 主线程 `RefCell` 借用安全与 `mpsc`/`oneshot` 异步隔离。
   - **`selandia-studio` (`src/domains/`)**：全部 11 页（`home_dashboard/` + 10 个控制域目录）均按分段子标签与卡片职责拆分为独立子模块，通过 `DomainCoordinator::spawn_scoped` 与 `register_card_in_subtab` 实现无跨卡串扰的异步刷新与精确 `Ctrl+K` 跳转。
2. **Niri 边缘配置四向物理隔离与 `.pacnew` / 系统 Drop-in 治理（Zero Cross-Blast Radius）**：
   - `niri/config.kdl` 第 6 段将边缘覆盖彻底解耦为四份互不干扰的 `optional=true` 文件：
     - `conf/render-guard.kdl`：仅由 `tools/niri-render-guard.sh` 在会话前自动校验维护；
     - `conf/custom-binds.kdl`：仅由 Studio Domain 9 (`system_identity.rs`) 经全树 `niri validate` 后维护；
     - `conf/custom-window-rules.kdl`：仅由 Studio Domain 9 (`window_rules.rs`) 经全树 `niri validate -c` 后维护；
     - `conf/local.kdl`：纯净保留给用户手动个人覆盖。
   - 用户与系统级扩展均采用独立 drop-in 或受管区块隔离（`60-selandia-proxy.conf`、`51-selandia-usb-audio-guard.conf`、`51-selandia-wine-audio.conf`、`52-selandia-echo-cancel.conf`、`99-selandia-thp-madvise.conf`、`/etc/sysctl.d/99-selandia-studio.conf`、`/etc/modules-load.d/99-selandia-studio.conf`、`/etc/modprobe.d/99-selandia-blacklist.conf` 与 `/etc/hosts` `# BEGIN SELANDIA HOSTS` 区间），配合 `arch_maintenance.rs` 提供的 Arch `.pacnew`/`.pacsave` 统一 Diff 审计与备份后 Polkit 安全合并（保护认证文件），任意边缘配置缺失或损坏均 **100% 仅影响自身极小功能域**。完整故障隔离矩阵见 [FILE_MAP.md](FILE_MAP.md#5-分布式故障隔离与爆炸半径矩阵rule-32-证明表)。
