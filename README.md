# Selandia Nyx · Arch Linux 原生 Rust + GTK4 空间桌面环境 (Niri 26.04+)

**Selandia Nyx** 是面向 **Arch Linux (`linux-zen`, Wayland, Niri ≥ 26.04)** 构建的纯原生 **Rust 2024 + GTK 4.24 + `gtk4-layer-shell` 1.3 + `libadwaita` 1.10** 空间桌面环境（全仓无 Python 运行时依赖，无需额外第三方状态栏、通知、锁屏或剪贴板后台服务）。

整套桌面由常驻空间守护进程 `selandia-shell`、10 大控制域系统设置工作台 `selandia-studio`、`<0.5ms` 命令行控制器 `selandia-ctl` 与原生 `ext-session-lock-v1` + `libpam` 4K 会话锁 `selandia-lock` 协同组成。

---

## 1. 核心架构特性

### 1.1 Nyx 四向自适应侧栏与 `1.25×` 整数物理像素网格
- **四向即时重排 (`Left` / `Right` / `Top` / `Bottom`)**：`Nyx Rail` 默认停靠于屏幕左侧（`48 × 1728` 逻辑像素 = `60 × 2160` 精确整数物理像素 @ `1.25×`），完整保留 `1728px` 纵向视口供代码编辑与双栏分屏使用；同时支持通过 `selandia-ctl dock-edge <left|right|top|bottom>` 或 Studio 外观页一键实时切换至左侧、右侧、顶部或底部，所有子组件朝向与抽屉锚点即时自适应。
- **二维空间工作区、运行中应用栏与原生 SNI 系统托盘**：`Nyx Rail` 集成 Niri 工作区与横向滚动列指示点 (`WorkspaceColumnPips`)、多显示器热插拔自适应重绑（`Wallpaper` 与 `Rail` 随 `monitors().items-changed` 实时迁移）、实时运行窗口图标栏（支持左键聚焦/轮换、中键关闭、右键快捷菜单）、原生 Freedesktop/KDE `StatusNotifierWatcher` + `com.canonical.dbusmenu` 系统托盘（支持 `IconName` 与 `IconPixmap` ARGB32 内存纹理渲染）以及硬件录屏状态胶囊。按 `Super+J` 可一键切换沉浸自动隐藏。
- **纯净单语界面实时切换 (`zh_CN` / `en_US`)**：全桌面图层、锁屏、Studio 10 大控制域及 CLI 输出均严格遵循单一语言排版规范（简体中文模式纯中文呈现，English 模式纯英文呈现），支持 `selandia-ctl locale <zh_CN|en_US|toggle>` 实时热切换。
- **三大结构几何原型、18 套 WCAG AAA 预设与 9 应用跨生态同步**：
  1. **`ArchitecturalCrisp`（建筑锐角）**：`48px` 贴边侧栏、`12/8/6/4px` 几何圆角、`1px` 细边框与 `2px` 强调脊线。
  2. **`SoftTactile`（温润触感）**：`52px` 悬浮内缩侧栏、`14/10/999px` 胶囊圆角与柔和环境投影。
  3. **`TechnicalChamfer`（工程切角）**：`44px` 紧凑仪表栏、`4/2/0px` 工业切角与 `3px` 遥测脊线。
  - 内置 **18 套精选深/浅双模预设（36 种组合）**，全部通过 IEC 61966-2-1 **WCAG AAA (`≥ 7.0:1`)** 对比度校验，支持自定义面板透明度（`65%–100%`）与字号缩放（`85%–135%`），并原子同步 **Niri、GTK 3/4、Qt6/KDE (`qt6ct`/`kdeglobals`)、Alacritty、Fcitx5、btop、cava、mpv、Fish** 9 类桌面应用配置。

### 1.2 原生 Wayland 与系统能力矩阵
| 桌面子系统 | 原生 Rust 实现模块 | 核心技术规格 |
| :--- | :--- | :--- |
| 空间侧栏、快捷控制面板、OSD、电源面板 | `selandia-shell` | `gtk4-layer-shell` 1.3、`Crossfade` 零重分配表面预热（含 OSD 预热与 `20×20` 取色环）、`KeyboardMode::Exclusive` 与 `0×0` 点击穿透 OSD |
| 应用启动器、窗口直达、速算与视觉剪贴板 | `selandia-shell` (**Omni-Ray**) | `760×480` 双栏虚拟化列表、20 秒 `.desktop` 热刷新与 `BoundedIconCache` (256 上限)、数学/单位换算、半透明棋盘格 CSS/OKLCH 色卡预览与自动粘贴 |
| AI 助手侧栏 (`Super+A`) | `selandia-shell` (`selandia-ai`) & `selandia-sys::ai` | `420px` 贴边图层抽屉、SQLite WAL 多轮会话管理、OpenAI/Gemini/DeepSeek/Ollama 流式输出 |
| D-Bus 通知中心、应用规则引擎与月历抽屉 | `selandia-shell` & `selandia-sys` | `org.freedesktop.Notifications`、SwayNC 兼容正则/紧急度过滤规则、`Ctrl+F` 实时检索与全键盘导航 (`j/k/d/c/Esc`) |
| 原生系统托盘 (`SNI` + `DBusMenu`) | `selandia-sys::sni_tray` & `selandia-shell` | `org.kde/freedesktop.StatusNotifierWatcher`、`ARGB32` 像素转换、递归 `DBusMenu`、`NameOwnerChanged` 自动回收 |
| 动态壁纸与创意工坊引擎 | `selandia-sys::wallpaper_engine` & `selandia-shell` | 原生 GPU 交叉淡入、外置视频/场景时 `suspend_for_external` 自动释放显存、`mpvpaper` 零重启 IPC 切源/音量倍速与“播完切换” |
| 屏幕识字 (`OCR`)、GPU 录屏与屏幕取色 | `selandia-sys::capture` & `selandia-ctl` | `slurp` + `grim` + `tesseract` (`chi_sim+eng`) 离线识字、`gpu-screen-recorder` VA-API 硬件录制、24 色历史色板 |
| 空闲调度、唤醒抑制与硬件色温夜览 | `selandia-wayland` | `ext-idle-notify-v1` v2、`zwp-idle-inhibit-v1`、`zwlr-gamma-control-v1` (`2500K–6500K`) |
| 4K 会话锁与 PAM 异步鉴权 | `selandia-lock` | `ext-session-lock-v1`、`wp-fractional-scale-v1`、三缓冲 SHM、三角 PDF 抖动浅色磨砂玻璃、磨砂错误提示胶囊、`--corner-profile` 与 `PR_SET_DUMPABLE=0` |
| 10 大控制域系统设置工作台 | `selandia-studio` | `libadwaita` 1.10、`<60ms` 瞬时窗口呈现、异步后台硬件探测、中英纯净单语实时重绘 |
| `<0.5ms` IPC 控制器与 5 阶段混沌压测 | `selandia-ctl` | 8 字节帧头 `Bincode`/`Json` Unix Socket RPC、真实 Wayland 虚拟键盘门禁与 D-Bus/SNI 压测套件 |

---

## 2. Cargo 工作区拓扑

```text
Selandia's Niri/
├── crates/
│   ├── selandia-ipc/      # 8-byte framed Bincode/Json Unix socket RPC、10 域 StudioTab、UiLocale 与 SubscribeEvents 协议
│   ├── selandia-design/   # 3 种几何原型 × 18 套 WCAG AAA 深浅预设、单语文案校验器、GTK4 4.24 CSS 与 9 应用原子写出器
│   ├── selandia-sys/      # Niri 26.04 IPC/KDL、Arc B580 xe 遥测、PipeWire、DDC/CI、SNI/DBusMenu、壁纸引擎、AI 流、截图录屏 OCR、7 层体检
│   ├── selandia-wayland/  # 纯 Rust data-control 剪贴板、virtual-keyboard/pointer、ext-idle-notify-v1、gamma-control LUT
│   ├── selandia-shell/    # 常驻空间守护进程 (Nyx Rail, Quick Deck, AI Drawer, Omni-Ray, Notifications, Toast, OSD, Wallpaper, Power, Polkit)
│   ├── selandia-studio/   # 10 大控制域系统设置工作台 (com.selandianyx.Studio)
│   ├── selandia-ctl/      # <0.5ms 命令行控制器、应用启动器、屏幕取色与 5 阶段确定性 Chaos Monkey 测试套件
│   └── selandia-lock/     # 原生 ext-session-lock-v1 + wp-fractional-scale-v1 + Cairo/Pango + libpam 4K 锁屏引擎
├── niri/
│   ├── config.kdl         # Niri >= 26.04 模块化主配置清单
│   ├── preview.kdl        # 隔离嵌套预览与 Chaos Monkey 专用配置（不触碰宿主 systemd/D-Bus）
│   ├── conf/              # 模块化环境、输入、布局 (`insert-hint`)、动画、图层隐私规则、Arc B580 游戏 VRR 规则与快捷键
│   ├── scripts/           # 零 Python 脚本：desktop (POSIX sh 极薄包装)、start-session、gpu-run
│   ├── theme/             # selandia-design 同步生成的默认 theme.kdl（含 18 预设同步 insert-hint）与 alacritty.toml (0.95 透明度)
│   └── assets/            # 矢量徽标、锁屏背景与主题素材
├── systemd/               # selandia-niri.target、selandia-shell.service.in (`OOMPolicy=continue` + `NIRI_SOCKET`) 与 GPU 渲染守护 drop-in
├── portals/               # xdg-desktop-portal-gnome 优先并回退 wlr + gtk 的门户路由配置
├── tools/                 # niri-render-guard.sh (PCI 拓扑守护) 与 system_optimize.sh (包清理审计)
├── packages.txt           # 纯 Arch 官方仓库依赖清单（含 curl/grim/slurp/tesseract 与 xdg-desktop-portal-gnome，0 必需 AUR 包）
├── control.sh             # 桌面生命周期管理脚本 (install/build/update/status/check/uninstall/print-sudo-cleanup)
├── install.sh             # 兼容安装快捷入口（转发至 control.sh）
└── check.sh               # 全量校验门禁 (--config / --tests / all)
```

详细架构与协议契约见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。

---

## 3. 快速部署与生命周期管理

请以**普通桌面用户**运行（切勿 `sudo ./control.sh`；所有脚本均**不会擅自自动执行 `sudo`**）：

```bash
./control.sh install              # 编译 release 二进制、原子链接 ~/.local/bin 并部署 Niri 与 systemd 用户服务
./control.sh build                # 仅编译 cargo build --workspace --release 并更新 ~/.local/bin 软链接
./control.sh status               # 只读审计 Arch 依赖包、Rust 二进制、配置软链接与 systemd 单元状态
./control.sh check                # 运行完整自检 (niri validate + 147 键位去重 + shellcheck + systemd-analyze + clippy + tests + 三端 self-test)
./control.sh print-sudo-cleanup   # 检查逆向依赖并输出精确的 sudo pacman -Rn 清理命令（绝不自动执行 sudo）
./control.sh uninstall --dry-run  # 预览卸载与备份恢复计划
```

完整安装、可选增强工具（`mpvpaper`、`linux-wallpaperengine-git`、`gpu-screen-recorder`、`tesseract`）及回退说明见 [docs/INSTALL.md](docs/INSTALL.md)。

---

## 4. 快捷键速查

`Super`（嵌套预览下为 `Alt`）驱动全套 `<0.5ms` `selandia-ctl` IPC 动作：

| 快捷键 | 功能说明 | 底层路由 (`selandia-ctl`) |
| :--- | :--- | :--- |
| **`Super+Space`** | **Omni-Ray** 应用/窗口/速算启动器 | `selandia-ctl launcher` |
| **`Super+V`** / `Super+Shift+V` | **Omni-Ray** 视觉剪贴板（回车自动粘贴） / 清空未固定记录 | `selandia-ctl clipboard` / `clipboard-clear` |
| **`Super+A`** | **AI 助手侧栏 (`AI Assistant Drawer`)** | `selandia-ctl ai` |
| **`Super+Shift+A`** | **快捷控制面板 (`Quick Control Deck`)** | `selandia-ctl quick` |
| **`Super+I`** | **Studio 系统设置工作台 (`selandia-studio`)**（支持 `Ctrl+K` 搜索） | `selandia-ctl studio` |
| **`Super+N`** | **通知中心与月历抽屉**（支持 `j/k/d/c/Esc` 全键盘操控） | `selandia-ctl notifications` |
| **`Super+J`** | 切换 **Nyx Rail** 常驻显示 / 自动隐藏 | `selandia-ctl bar-toggle` |
| **`Super+/`** / `Super+Shift+/` | Studio 通知规则与快捷键矩阵页 / Niri 原生快捷键浮层 | `selandia-ctl shortcuts` / `show-hotkey-overlay` |
| **`Super+L`** | 原生 `ext-session-lock-v1` + PAM 4K 会话锁（守护进程不可达时直调兜底） | `selandia-ctl lock` |
| **`Ctrl+Alt+Delete`** | 5 键触感电源面板 (`L/S/E/R/P/Esc`) | `selandia-ctl power` |
| **`Super+Return`** / `Super+T` | 启动终端（Alacritty，自动加载当前动态主题） | `selandia-ctl launch terminal` |
| **`Super+E` / `W` / `C`** | 文件管理器 / 浏览器 / 代码编辑器 | `selandia-ctl launch files/browser/editor` |
| **`Super+Shift+S`** / `Print` | Niri 原生交互截图 / 全屏截图 | Niri `screenshot` / `screenshot-screen` |
| **`Super+Shift+C`** | Niri 原生屏幕像素取色 + 剪贴板写入 + 色卡 OSD | `selandia-ctl color-pick` |
| **`Super+Shift+O`** | 选区离线屏幕识字 (`OCR`) 并自动复制至剪贴板 | `selandia-ctl ocr` |
| **`Super+Shift+R`** | 切换 GPU 硬件屏幕录制 (`gpu-screen-recorder`) | `selandia-ctl record` |
| **`Super+Ctrl+P`** / `Super+Ctrl+Shift+P` | 循环切换四档性能模式 / 开关自动游戏识别 | `selandia-ctl perf-cycle` / `perf-toggle-auto` |
| **`Super+Ctrl+I`** | 开关 Wayland 空闲唤醒锁 | `selandia-ctl idle-toggle` |
| **`Super+Ctrl+T`** | 切换壁纸播放列表 | `selandia-ctl wallpaper` |
| **`Super+Ctrl+R`** | 热重载桌面主题与跨应用配色 | `selandia-ctl reload` |
| **`XF86Audio*` / `XF86MonBrightness*`** | 锁屏可用的 PipeWire 音量/静音与 DDC/CI 硬件亮度调节 | `selandia-ctl volume ...` / `brightness ...` |
| **`Super+\``** / **`Super+Ctrl+Shift+PgUp/PgDn`** | 切换至上一工作区 / 将整列移至上/下一工作区 | Niri `focus-workspace-previous` / `move-column-to-workspace-*` |
| **`Super+,`** / **`Super+.`** / **`Super+Alt+C`** | 收入右侧窗口 / 移出底部窗口 / 居中所有可见列 | Niri `consume-window-into-column` / `expel-window-from-column` / `center-visible-columns` |
| **`Super+Ctrl+Home/End`** / **`Super+Alt+Shift+R`** | 移动列至首列/末列 / 重置窗口高度（另有 `Super+Ctrl+横纵滚轮` 移动列） | Niri `move-column-to-first/last` / `reset-window-height` |

---

## 5. 10 大控制域系统设置工作台 (`selandia-studio`)

1. **外观与主题 (`Appearance`)**：三大几何原型、18 套 WCAG AAA 深浅预设、护眼模式、四向侧栏停靠边（`Left`/`Right`/`Top`/`Bottom`）、界面语言（简体中文 / English）、面板透明度与字号缩放，以及 9 类应用跨生态主题同步。
2. **壁纸与创意工坊 (`Wallpapers`)**：兼容 `wallpaper.json` 与 Steam Workshop `431960` 资源库扫描、分类/播放列表筛选、精选 `playlist.items` 队列管理与二次确认**清空播放列表**、`BoundedLruCache` 96 张缩略图有界缓存、音量滑块静音暗化实时热调、定时与**播完切换**（静态图/场景自动回落定时间隔）及全屏/游戏智能静音。
3. **显示与输入 (`DisplayInput`)**：Cairo 交互式多显示器画布（`DP-6` `3840×2160@160Hz`、`1.25×`、VRR、10 秒安全自动回退）、DDC/CI 硬件亮度、色温夜览、Niri 滚动布局与动画、鼠标/触控板/键盘重复率/XKB 布局、Fcitx5 及 `xdg-mime` 默认应用设置。
4. **音频与录屏 (`AudioCapture`)**：PipeWire 输出/输入设备路由、`150%` 增益开关（超 `100%` `nyx-badge-warn` 警示与静音视觉暗化反馈）、低延迟音频周期、单应用混音流，以及截图 + `satty` 标注、`gpu-screen-recorder` 硬件录屏、`tesseract` 离线屏幕识字与 24 色取色历史。
5. **网络与远程 (`NetworkRemote`)**：纯 `zbus` NetworkManager Wi-Fi 扫描/连接、有线/VPN 管理、BlueZ 蓝牙设备与电量卡片，以及 SSH、Tailscale 与远程桌面门户状态检查。
6. **性能与游戏 (`PerformanceGaming`)**：四档性能模式与自动游戏联动、**Intel Core Ultra 7 270K Plus + Intel Arc B580 (`xe`)** 实时 Cairo 面积波形图、单应用核显/独显分流配置 (`gpu_app_prefs.json`)、`scx-scheds`/GameMode 状态、实时进程与显存任务管理器以及空闲电源定时器（详见 [docs/GPU_MONITORING.md](docs/GPU_MONITORING.md)）。
7. **存储与服务 (`StorageServices`)**：磁盘挂载与 NVMe 温度、UDisks2 移动存储挂载/弹出、缩略图与回收站清理、`systemd` 用户/系统服务管理以及 `journalctl` 实时日志过滤检视器。
8. **软件与安全 (`PackagesSecurity`)**：Arch 软件包只读概览、可选增强工具一键终端安装指令生成、容器与虚拟化（Docker / Podman / Waydroid / Libvirt）探测以及防火墙、Polkit、密钥环与录屏隐私状态。
9. **通知与快捷键 (`NotificationsKeybinds`)**：单应用通知正则/紧急度过滤规则增删改查，以及递归解析 `niri/config.kdl` 的可搜索可视化快捷键矩阵。
10. **配置与系统诊断 (`ConfigsAudit`)**：三分类配置文件编辑器（内置统一 Diff 预览、`niri validate -c` 语法门禁、时间戳自动备份与一键撤销）、7 层桌面系统健康体检以及事务级恢复出厂默认配置。

---

## 6. 验证与 5 阶段 Chaos Monkey 自动化压测

```bash
./check.sh --config   # 校验 niri/config.kdl & preview.kdl、include 完整性、147 键位无重复、0 Python、shellcheck 零警告、systemd-analyze 及无损脚本自检矩阵
./check.sh --tests    # RUSTFLAGS="-D warnings" cargo clippy + 全工作区测试 + selandia-lock / selandia-shell / selandia-studio --self-test
./check.sh            # 全量配置 + 编译测试 + 运行时依赖 + 当前活跃 Niri 会话健康检查
```

在隔离嵌套 `niri --config niri/preview.kdl` 与私有 `dbus-daemon --session` 沙箱中，`selandia-ctl monkey` 执行确定性 `Xoshiro256**` 5 阶段混沌压测：覆盖 `640+` 次高频图层翻转与 8 客户端并发 RPC、真实 Wayland `zwp_virtual_keyboard_v1` 硬件键码控制门禁与 OSD/Toast 零抢焦点校验、`120` 条畸形 D-Bus 通知洪峰与 4 项 `SNI`+`DBusMenu` 系统托盘注册/断连自动回收、`56` 组二进制/损坏图像/2MiB 剪贴板模糊注入，以及四向停靠边、中英双语和 18 套预设 × 深浅（`36` 态）热切换与 RSS/FD 泄漏门禁。详见 [docs/MAINTENANCE.md](docs/MAINTENANCE.md) 与 [VALIDATION.md](VALIDATION.md)。
