# Selandia Nyx · 空间架构与协议规范 (Architecture)

## 1. 空间人机交互设计 (Nyx Spatial HCI)

面向 `3840×2160 @ 1.25×`（逻辑分辨率 `3072×1728`）高刷宽屏工作流，Selandia Nyx 采用四向自适应边缘侧栏与渐进式分层抽屉体系：

1. **四向自适应侧栏 `Nyx Rail` (`selandia-rail`)**：
   - 默认停靠 `LEFT | TOP | BOTTOM`（在三大结构原型下宽度分别为 `48px`、`52px`、`44px`，严格对齐 `1.25×` 整数物理像素网格），并支持随时实时重排至 `Right`、`Top` 或 `Bottom`（水平停靠时高度为 `44px`，所有子容器自动切换为水平流式排布，时钟自动由纵向堆叠切换为单行等宽排布）。
   - **工作区列映射、多屏热插拔与原生 SNI 系统托盘**：`Nyx Rail` 同轴渲染 Niri 工作区胶囊与内部列指示点 (`WorkspaceColumnPips`)，并随 `gdk4::Display::monitors()` `items-changed` 自动迁移重绑 `NyxRailSurface` 与 `WallpaperSurface`；紧随其后展示实时运行窗口图标栏（解析 XDG `.desktop` 图标，支持焦点高亮、多实例圆点、左键聚焦/轮换、中键关闭与右键菜单）；内置 `org.kde/freedesktop.StatusNotifierWatcher` + `com.canonical.dbusmenu` 宿主与 `.nyx-record-pill` 硬件录屏状态胶囊。
2. **渐进式披露表面层级 (Progressive Disclosure)**：
   - **Tier 0 (`Nyx Rail`)**：常驻核心状态、运行应用、系统托盘与边缘快速触发器。
   - **Tier 1 (`AI Assistant Drawer` `selandia-ai` & `Quick Control Deck` `selandia-deck`)**：
     - `selandia-ai` (`Mod+A`, `420px`)：跟随 `Nyx Rail` 停靠边锚定的原生 AI 助手抽屉，连接 SQLite 多轮对话历史与 OpenAI/Gemini/DeepSeek/Ollama 流式接口，支持附带剪贴板与系统状态上下文。
     - `selandia-deck` (`Mod+Shift+A`, `384px`)：提供 `100%/150%` 音量与声卡展开、DDC/CI 亮度与夜览、Wi-Fi / 蓝牙内联展开、四档性能模式、主题深浅切换、MPRIS 媒体控制及按需激活的 CPU/GPU 实时波形。
   - **Tier 2 (`10-Domain Selandia Studio` · `selandia-studio`)**：`1120×760` 独立浮动窗口（`com.selandianyx.Studio`），确保 GTK4 原生文件/字体对话框层级正常堆叠，覆盖外观、壁纸（`BoundedLruCache` 96 缩略图上限与二次确认清空播放列表）、显示输入、音频录屏（静音暗化与 `>100%` 过载警示）、网络远程、性能游戏、存储服务、软件安全、通知快捷键、配置体检 10 大完整控制域；后台异步探测统一经由 `DomainCoordinator::spawn_scoped` 执行代际防陈旧与弱引用自动取消。
   - **瞬时交互与状态浮层 (`Omni-Ray` / `Notifications` / `Toast` / `Micro-OSD` / `Power` / `Polkit`)**：
     - 所有快捷键唤起的交互浮层统一使用 `KeyboardMode::Exclusive` + `present()` + 初始焦点锁定，关闭时立即切回 `KeyboardMode::None`；`QuickDeck`、`AiDrawer` 与 `Notifications` 抽屉外层 `GtkRevealer` 统一采用 `Crossfade` 过渡以避免动画期 Wayland dmabuf 重分配抖动。
     - `selandia-osd`：`Layer::Overlay` + `KeyboardMode::None` + **`0×0` 空 `cairo::Region` 输入区域**（配合启动期 `MicroOsdSurface` 样本预热及 `20×20` `1.25×` 整数取色对比环），鼠标点击 100% 穿透、键盘焦点永不丢失。
     - `selandia-osd|toast|notifications|omniray|polkit|ai|deck`：在 Niri `layer-rules.kdl`（静态结构与隐私规则）中统一声明 `block-out-from "screencast"`，动态圆角/阴影/模糊令牌由 `theme.kdl` 独占管理，录屏与屏幕共享时自动隐蔽敏感通知、快捷面板、剪贴板、AI 对话与密码框。
     - **Omni-Ray 与通知中心增强**：`Omni-Ray` 后台每 20 秒增量检测 XDG `.desktop` 目录变更并经 `DesktopAppsUpdated` 刷新应用图标（由 `BoundedIconCache` 256 上限 LRU 有界管理），内置数学/单位换算与半透明棋盘格 CSS 色彩/OKLCH 预览色卡，剪贴板支持二次确认清理未置顶记录；`NotificationDrawer` 支持 `Ctrl+F` 实时检索过滤与二次确认清空。
     - **守护进程、Systemd 强健性与应用隔离**：`selandia-shell.service` 运行于 `Slice=session.slice`，启用 `ConditionEnvironment=WAYLAND_DISPLAY` + `ConditionEnvironment=NIRI_SOCKET`、`KillMode=process` + `OOMPolicy=continue` 与 `Restart=on-failure` (`StartLimitBurst=5`/`30s`)；`10-gpu-render-guard.conf` 通过 `/usr/bin/bash @RENDERGUARD@` 兼容含单引号与空格的工作区路径；通过 Omni-Ray / Dock 启动的桌面应用经 `systemd-run --user --scope --slice=app.slice --quiet --collect` 隔离运行，重启或重载 `selandia-shell` 绝不误杀用户应用。
     - **原生动态壁纸、截图标注、登录器与硬件灯效（12-Crate 原生套件）**：
       - **壁纸引擎 (`selandia-wallpaperd`)**：原生 `zwlr_layer_shell_v1` (`namespace="selandia-wallpaper"`) + 直连 `libmpv` FFI（`vo=libmpv` + Intel Arc VA-API 零拷贝）+ `EGL 1.5` / `GLES 3.2` 300ms 三次缓出 GPU 交叉淡入，经 `$XDG_RUNTIME_DIR/selandia-wallpaperd.sock` NDJSON IPC 控制并原生推送 `video_eof` 播完切换事件（零外部子进程）；`niri/conf/layer-rules.kdl` 将 `selandia-wallpaper` 与 `selandia-wallpaper-crossfade` 嵌入 Niri Overview 背景层。
       - **原生截图与识字 (`selandia-capture`)**：基于 `selandia-wayland` 纯 Rust `zwlr_screencopy_manager_v1` 引擎与 `namespace="selandia-capture"` 全屏冻结浮层（在 `layer-rules.kdl` 中禁用模糊/圆角/阴影/隐私遮罩以保证像素级精准预览），内置 Niri 窗口边缘 12px 磁吸、8× 放大镜取色、10 种矢量标注与马赛克/模糊隐私脱敏、以及一键离线 Tesseract OCR（彻底取代 `grim` + `slurp` + `satty`）。
       - **登录界面 (`selandia-greeter`)**：面向 `greetd` 的原生 Wayland 登录器（`greetd_ipc` + `/usr/local/bin/selandia-greeter`），复用 `selandia-lock` 的 4K 三角抖动磨砂玻璃渲染、PAM 交互与单语文案。
       - **硬件灯效与无线鼠标 (`selandia-rgb`)**：零常驻进程的纯 Rust Linux `hidraw` 控制器，原生接管主板 ENE MS-ARGB (`0cf2:7750`) 主题同步与 Razer DeathAdder V3 HyperSpeed (`1532:00c5`) 电量/DPI/回报率/休眠配置（配合 `systemd/udev/99-selandia-rgb.rules` `uaccess` 规则实现非特权访问）。
     - **门户路由与 4K 合成调优**：`portals/niri-portals.conf` 优先路由 `xdg-desktop-portal-gnome`（并保留 `wlr` 回退）；`appearance.kdl` 与 `theme.kdl` 同步 18 预设配色 `insert-hint` 渐变、4K 160Hz 毛玻璃核（`passes 3; offset 3.5; noise 0.018; saturation 1.16`）与默认 `alacritty.toml` `0.95` 透明度，`windows.kdl` 与 `window-rules-games.kdl` 精细区分 `selandia-capture` 独立编辑窗、Steam 子窗口、锚定式浏览器画中画与 Arc B580 VRR 规则。

---

## 2. 12-Crate 原生工作区拓扑

| 类别 | Crate | 职责 |
| :--- | :--- | :--- |
| 核心库 (4) | `selandia-ipc` | `SNYX` 8 字节帧头双编码（Bincode / JSON）Unix Socket 协议 |
| 核心库 (4) | `selandia-design` | 18 预设 × 深浅（36 态）WCAG AAA 令牌、GTK 4.24 CSS 与跨应用同步器（Niri、Alacritty、Qt6ct/KDE `Fusion` + `Papirus`、Neovim `SIGUSR1`、Yazi v26.9.1） |
| 核心库 (4) | `selandia-sys` | Niri IPC、PipeWire/PulseAudio、NetworkManager/BlueZ/SNI D-Bus、DDC/CI、PAM、`selandia-wallpaperd` / `selandia-capture` 编排与 7 层硬件体检 |
| 核心库 (4) | `selandia-wayland` | 纯 Rust Wayland 协议层（剪贴板、虚拟键鼠、空闲抑制、Gamma 色温、背景模糊与 `zwlr_screencopy_manager_v1` 帧缓冲捕获） |
| 原生组件 (8) | `selandia-shell` | 常驻空间桌面守护进程（十大 Layer-Shell 图层与单进程状态中枢） |
| 原生组件 (8) | `selandia-studio` | 10 大控制域 GTK4/Libadwaita 浮动系统设置工作台（`com.selandianyx.Studio`） |
| 原生组件 (8) | `selandia-ctl` | `<0.5ms` Unix Socket CLI 控制器与 5 阶段 Chaos Monkey 压测器 |
| 原生组件 (8) | `selandia-lock` | 原生 `ext-session-lock-v1` + `libpam` 4K 会话锁屏 |
| 原生组件 (8) | `selandia-wallpaperd` | 原生 `zwlr_layer_shell_v1` + `libmpv` FFI + `EGL/GLES 3.2` 动态壁纸守护进程 |
| 原生组件 (8) | `selandia-greeter` | 原生 Wayland `greetd` 登录界面（4K 磨砂玻璃，匹配 `selandia-lock` 视觉规范） |
| 原生组件 (8) | `selandia-capture` | 原生 `zwlr_screencopy_manager_v1` 截图、磁吸选区、矢量标注、隐私脱敏与离线 OCR 套件 |
| 原生组件 (8) | `selandia-rgb` | 零常驻纯 Rust `hidraw` ARGB 灯效与 Razer HyperSpeed 鼠标控制器 |

---

## 3. Wayland 协议与系统接口矩阵

| 协议 / 系统接口 | 版本 | 承载 Crate | 用途 |
| :--- | :--- | :--- | :--- |
| `zwlr_layer_shell_v1` | v5 | `selandia-shell` / `selandia-wallpaperd` / `selandia-capture` / `selandia-greeter` | 承载桌面空间图层、原生 GPU 壁纸层、冻结截图浮层与 `greetd` 登录层 |
| `ext_session_lock_manager_v1` | v1 | `selandia-lock` | 合成器级安全锁屏（三缓冲 SHM、三角 PDF 抖动浅色玻璃、磨砂错误胶囊、`--corner-profile`），热插拔自动补锁 |
| `wp_fractional_scale_manager_v1` + `wp_viewporter` | v1 | `selandia-lock` / `selandia-greeter` / `selandia-wallpaperd` / `gtk4` | `1.25×` 4K (`3840×2160`) 物理像素点对点锐利渲染 |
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
- **全生态跨应用配色同步**：单次主题重载同步输出 Niri `theme.kdl`、`alacritty.toml`、`qt6ct` + `kdeglobals`（`Fusion` 风格 + `Papirus-Dark`/`Papirus-Light` 图标）、Neovim `~/.config/nvim/lua/selandia_palette.lua`（并向运行实例发送 `SIGUSR1` 热重载）及 Yazi v26.9.1 `~/.config/yazi/theme.toml`。
- **纯净单语排版规范 (`UiLocale`)**：`zh_CN` 模式下仅允许纯中文与技术专有名词缩写（如 `Wi-Fi`、`PipeWire`、`VRR`、`NVMe`、`Fcitx5`），严禁中英双语拼接；`en_US` 模式下严禁残留任何中日韩字符。
- **等宽数字防抖动**：所有时钟、百分比、温度、频率与功耗标签强制启用 `font-feature-settings: "tnum" 1, "zero" 1;`。
