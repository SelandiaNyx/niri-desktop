# Selandia Nyx · Arch Linux 原生 Rust + GTK4 空间桌面架构 (Niri 26.04+)

**Selandia Nyx** 是面向 **Arch Linux (`linux-zen`, Wayland, Niri ≥ 26.04)** 从零构建的纯原生 **Rust 2024 + GTK 4.24 + `gtk4-layer-shell` 1.3 + `libadwaita` 1.10** 空间桌面环境（**0 行 Python 代码、0 第三方顶栏/通知/锁屏/剪贴板守护进程**）。

通过单一常驻空间守护进程 `selandia-shell`、6 域空间工作台 `selandia-studio`、`<0.5ms` 极速控制器 `selandia-ctl` 与原生 `ext-session-lock-v1` + `libpam` 4K 会话锁 `selandia-lock`，彻底取代旧版 75,776 行 Python/GTK3 及 11 个常驻外部进程（`eww`、`anyrun`、`swaync`、`swaybg`、`swayidle` ×2、`swaylock`、`wl-paste` ×2、`cliphist`、`wlsunset`）。

---

## 1. 核心架构亮点 · Architectural Highlights

### 1.1 Nyx 空间范式与 `1.25×` 整数物理像素网格
- **100% 纵向像素零损耗**：摒弃传统三段式水平顶栏（占用 `3072×56 = 172,032 px²` 且工作区方向与 Niri 纵向堆叠存在 90° 轴向错位），采用左侧无限 Fitts 停靠边 **`Nyx Rail` (`48 × 1728` 逻辑像素 = `60 × 2160` 精确整数物理像素 @ `1.25×`)**，将全部 `1728px` 纵向视口完整还给代码编辑器与双栏分屏（两列 `0.5` 宽度在 `16px` 间距下各得精确 `1488px = 1860` 物理像素，零亚像素模糊）。
- **二维空间微缩映射 (2D Spatial Minimap)**：`Nyx Rail` 纵向工作区胶囊与 Niri 纵向工作区切换同轴运动，焦点工作区内部实时渲染横向滚动列指示点 (`WorkspaceColumnPips`)。按 `Super+J` 可一键切换沉浸式 Zen 自动隐藏。
- **三大真实结构原型（拒绝“只换配色的假主题”）**：
  1. **`ArchitecturalCrisp`（默认 · 建筑制图）**：`48px` 贴边脊柱、`12/8/6/4px` 锐利圆角、`1px` 发丝线边框 + `2px` 强调色脊线。
  2. **`SoftTactile`（冰川/樱花触感）**：`52px` 悬浮内缩栏、`14/10/999px` 胶囊圆角、柔和环境阴影与宽裕 `16px` 网格。
  3. **`TechnicalChamfer`（黑曜石/赛博遥测 HUD）**：`44px` 紧凑仪表条、`4/2/0px` 工业倒角、`3px` 遥测脊线、零模糊高帧率渲染。
  - 内置 6 套精选深/浅双模预设（12 组组合），全部通过 IEC 61966-2-1 **WCAG AAA (`≥ 7.0:1`)** 二分对比度求解器与 `JetBrainsMono Nerd Font` OpenType `tnum` 等宽数字校验，并原子同步 Niri `theme.kdl`、Alacritty `.toml`、GTK 3/4 `gtk.css` 与 Fcitx5 `selandia-nyx` 矢量皮肤。

### 1.2 零外部守护进程 · 全栈原生 Wayland 与系统引擎
| 桌面能力 | 原生 Rust 实现模块 | 已淘汰的旧组件 |
| :--- | :--- | :--- |
| 空间侧栏、快捷控制舱、OSD、电源面板 | `selandia-shell` (`gtk4-layer-shell` 1.3 + `ext-background-effect-v1` 原生模糊) | `eww`、`LD_PRELOAD` `input_region.rs`、`island.py`、`power_menu.py` |
| 应用启动器、窗口跳转、速算与视觉剪贴板 | `selandia-shell` **Omni-Ray** (`760×480` 左列表 + 右实时富预览) | `anyrun`、`clipboard_menu.py` |
| Wayland 剪贴板监听与终端感知自动粘贴 | `selandia-wayland` (`ext-data-control-v1` / `zwlr-data-control-v1` + `zwp-virtual-keyboard-v1`) | `wl-paste --watch` ×2、`cliphist`、`wl-clip-persist` |
| D-Bus 通知服务器、防录屏弹窗与日历抽屉 | `selandia-shell` (`zbus` `org.freedesktop.Notifications` + SQLite WAL 持久化) | `swaync`、`swaync-client` |
| 原生 GPU 交叉淡入壁纸层 | `selandia-shell` (`Layer::Background` 双缓冲 `GtkPicture` 交叉渐变 + 可选 `mpvpaper`/WE 托管) | `swaybg`、`wallpaper.py` |
| 空闲三级调度、睡眠抑制与硬件色温夜览 | `selandia-wayland` (`ext-idle-notify-v1` v2、`zwp-idle-inhibit-v1`、`zwlr-gamma-control-v1` LUT) | `swayidle` ×2、`wlsunset` |
| 4K 零泄漏会话锁与 PAM 异步鉴权 | `selandia-lock` (`ext-session-lock-v1` + `libpam` FFI + `PR_SET_DUMPABLE=0` + 内存清零) | `swaylock`、`lock_client.py` |
| 6 域空间设置工作台 | `selandia-studio` (`libadwaita` 1.10、`1120×760`、`Ctrl+K` 中英双语瞬时跳转) | 25 页臃肿 `panel.py` |
| `<0.5ms` IPC 控制器与 5 阶段混沌猴压测 | `selandia-ctl` (8 字节帧头 `Bincode` / `Json` 双编码 Unix Socket RPC) | 308 行 Python 重入脚本 |

---

## 2. Cargo 工作区拓扑 · Workspace Architecture

```text
Selandia's Niri/
├── crates/
│   ├── selandia-ipc/      # 8-byte framed Bincode/Json Unix socket RPC & SubscribeEvents 广播协议
│   ├── selandia-design/   # 3 种结构原型 × 6 套 WCAG AAA 深浅预设、GTK4 4.24 零警告 CSS 与跨应用原子写出器
│   ├── selandia-sys/      # Niri 26.04 IPC/KDL、Intel Arc B580 xe ioctl+fdinfo、PipeWire/libpulse、DDC/CI、zbus、PAM、SQLite WAL
│   ├── selandia-wayland/  # 纯 Rust data-control 剪贴板、virtual-keyboard/pointer、ext-idle-notify-v1、gamma-control LUT
│   ├── selandia-shell/    # 常驻空间桌面守护进程 (Nyx Rail, Quick Deck, Omni-Ray, Notifications, Toast, 0x0 OSD, Wallpaper, Power, Polkit)
│   ├── selandia-studio/   # 6 域空间设置工作台 (Visual, Display, Audio, Network/BT, Performance/Arc B580, Keybinds/Snapshots)
│   ├── selandia-ctl/      # <0.5ms 命令行控制器、零 Python 应用启动器、原生屏幕取色与 5 阶段确定性 Chaos Monkey 测试套件
│   └── selandia-lock/     # 原生 ext-session-lock-v1 + wp-fractional-scale-v1 + Cairo/Pango + libpam 4K 锁屏引擎
├── niri/
│   ├── config.kdl         # Niri >= 26.04 模块化主配置清单
│   ├── preview.kdl        # 隔离嵌套预览与 Chaos Monkey 专用配置（不触碰宿主 systemd/D-Bus）
│   ├── conf/              # 模块化环境、输入、布局、动画、原生图层/窗口规则、Arc B580 游戏 VRR 规则与快捷键
│   ├── scripts/           # 零 Python 纯 Bash 脚本：desktop (18 行极薄 exec 包装)、start-session、gpu-run
│   ├── theme/             # selandia-design 同步生成的 theme.kdl 与 alacritty.toml
│   └── assets/            # 精选矢量徽标、锁屏背景与主题素材
├── systemd/               # selandia-niri.target、selandia-shell.service.in 与 niri.service GPU 渲染节点守护 drop-in
├── portals/               # xdg-desktop-portal-wlr + gtk 路由配置
├── tools/                 # niri-render-guard.sh (零 Python PCI 拓扑守护) 与 system_optimize.sh (包清理审计)
├── packages.txt           # 纯 Arch 官方仓库依赖清单（0 必需 AUR 包，附精确 sudo pacman -Rn 清理清单）
├── control.sh             # 零 Python 桌面生命周期管理脚本 (install/build/update/status/check/uninstall/print-sudo-cleanup)
├── install.sh             # 兼容安装快捷入口（转发至 control.sh）
└── check.sh               # 零 Python 全量校验门禁 (--config / --tests / all)
```

详细架构与协议契约见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。

---

## 3. 快速部署与生命周期管理 · Lifecycle & Deployment

请以**普通桌面用户**运行（切勿 `sudo ./control.sh`；所有命令均**不会擅自自动执行 `sudo`**）：

```bash
./control.sh install              # 编译 release 二进制、原子链接 ~/.local/bin 并部署 Niri 与 systemd 用户服务
./control.sh build                # 仅编译 cargo build --workspace --release 并更新 ~/.local/bin 软链接
./control.sh status               # 只读审计 Arch 依赖包、Rust 二进制、配置软链接与 systemd 单元状态
./control.sh check                # 运行完整自检 (niri validate + shellcheck + clippy -D warnings + cargo test + lock self-test)
./control.sh print-sudo-cleanup   # 检查旧包逆向依赖并输出精确的 sudo pacman -Rn 清理命令（绝不自动执行 sudo）
./control.sh uninstall --dry-run  # 预览卸载与原备份恢复计划
```

### 托管部署路径
- `~/.local/bin/{selandia-shell,selandia-studio,selandia-ctl,selandia-lock}` $\rightarrow$ `target/release/*`
- `~/.config/niri` $\rightarrow$ `<repo>/niri`
- `~/.config/systemd/user/selandia-niri.target` $\rightarrow$ `<repo>/systemd/selandia-niri.target`
- `~/.config/systemd/user/selandia-shell.service`（由 `systemd/selandia-shell.service.in` 生成）
- `~/.config/systemd/user/niri.service.d/10-gpu-render-guard.conf`（指向零 Python 的 `tools/niri-render-guard.sh`）
- `~/.config/xdg-desktop-portal/niri-portals.conf` & `~/.config/xdg-desktop-portal-wlr/config`

### 清理已被原生架构淘汰的旧软件包
确认切换完成后，可运行 `./control.sh print-sudo-cleanup` 查看本机逆向依赖安全列表，并在终端手动执行（始终使用 `-Rn`，严禁 `-Rns` 级联误删系统服务）：

```bash
sudo pacman -Rn -- eww gtk-layer-shell anyrun swaync swaybg swayidle swaylock cliphist wlsunset
```

完整安装、可选视频壁纸依赖（`mpvpaper` / `linux-wallpaperengine-git`）及回退说明见 [docs/INSTALL.md](docs/INSTALL.md)。

---

## 4. 快捷键速查 · Spatial Keybindings

`Super`（嵌套预览下为 `Alt`）驱动全套 `<0.5ms` `selandia-ctl` IPC 动作，100% 保持肌肉记忆兼容：

| 快捷键 | 功能说明 | 底层路由 (`selandia-ctl`) |
| :--- | :--- | :--- |
| **`Super+Space`** | **Omni-Ray** 应用/窗口/速算启动器 | `selandia-ctl launcher` |
| **`Super+V`** / `Super+Shift+V` | **Omni-Ray** 视觉剪贴板（回车自动粘贴） / 清空未固定记录 | `selandia-ctl clipboard` / `clipboard-clear` |
| **`Super+I`** | **6 域空间工作台 (`selandia-studio`)**（支持 `Ctrl+K` 全局搜索） | `selandia-ctl studio` |
| **`Super+A`** | **快捷控制舱 (`Quick Control Deck`)** | `selandia-ctl quick` |
| **`Super+N`** | **通知中心与月历抽屉** | `selandia-ctl notifications` |
| **`Super+J`** | 切换左侧 **Nyx Rail** 常驻 / Zen 沉浸隐藏 | `selandia-ctl bar-toggle` |
| **`Super+/`** / `Super+Shift+/` | Studio 快捷键速查与配置快照页 / Niri 原生快捷键浮层 | `selandia-ctl shortcuts` / `show-hotkey-overlay` |
| **`Super+L`** | 原生 `ext-session-lock-v1` + PAM 4K 会话锁（守护进程不可达时直调兜底） | `selandia-ctl lock` |
| **`Ctrl+Alt+Delete`** | 零输入框 5 键触感电源面板 (`L/S/E/R/P/Esc`) | `selandia-ctl power` |
| **`Super+Return`** / `Super+T` | 启动终端（Alacritty，自动加载当前动态主题） | `selandia-ctl launch terminal` |
| **`Super+E` / `W` / `C`** | 文件管理器 / 浏览器 / 代码编辑器 | `selandia-ctl launch files/browser/editor` |
| **`Super+Ctrl+P`** / `Super+Ctrl+Shift+P` | 循环切换四档性能模式 (`Eco/Balanced/Perf/Gaming`) / 开关自动游戏识别 | `selandia-ctl perf-cycle` / `perf-toggle-auto` |
| **`Super+Ctrl+I`** | 开关 Wayland 空闲与睡眠唤醒锁 (`Stay Awake`) | `selandia-ctl idle-toggle` |
| **`Super+Ctrl+T`** | 切换壁纸（原生 GPU 420ms 交叉渐变） | `selandia-ctl wallpaper` |
| **`Super+Ctrl+R`** | 热重载桌面主题与样式 | `selandia-ctl reload` |
| **`Super+Shift+S`** / `Print` | Niri 原生交互截图 / 全屏截图 | Niri `screenshot` / `screenshot-screen` |
| **`Super+Shift+C`** | Niri 原生屏幕像素取色 + 剪贴板写入 + 色卡微距 OSD | `selandia-ctl color-pick` |
| **`XF86Audio*` / `XF86MonBrightness*`** | 锁屏可用的 PipeWire 音量/静音与 DDC/CI 硬件亮度调节（零抢焦点点击穿透 OSD） | `selandia-ctl volume ...` / `brightness ...` |

---

## 5. 6 域空间工作台 · 6-Domain Spatial Studio (`selandia-studio`)

遵循 Hick 定律，将旧版 25 个碎片化标签页精炼为 **6 个正交空间域**（信息熵降低 54%）：

1. **视觉与主题工坊 (`VisualThemes`)**：三大结构原型实时切换、6 套 WCAG AAA 深浅预设与护眼色温、侧栏停靠边（`Left`/`Right`/`Top`）与异步缩略图壁纸画廊。
2. **显示与滚动视口 (`DisplayLayout`)**：Cairo 交互式多显示器画布（`DP-6` `3840×2160@160Hz`、`1.25×`、按需 VRR、安全自动回退确认）、DDC/CI 硬件亮度、硬件色温夜览（`2500K–6500K`）与 Niri 滚动列宽/间距调节。
3. **音频与混音路由 (`AudioStreams`)**：PipeWire 输出/输入设备路由、`150%` 增益开关、`256/512/1024` 低延迟音频量子切换，以及单应用实时混音流与目标声卡路由。
4. **网络与蓝牙连接 (`NetworkBluetooth`)**：纯 `zbus` NetworkManager Wi-Fi 扫描/连接/信号强度管理与 BlueZ 蓝牙适配器、配对连接及耳机实时电量胶囊。
5. **性能与锐炫硬件舱 (`PerformanceHardware`)**：**Intel Core Ultra 7 270K Plus** 与 **Intel Arc B580 (`xe`)** 实时 Cairo 平滑面积波形图（`DRM_IOCTL_XE_DEVICE_QUERY` 单次无特权 ioctl 读取精确 `11.93 GiB` 整卡显存、`/proc/<pid>/fdinfo` 真实引擎忙占比、`energy1_input` 实时板载功耗、核心/显存温度与风扇转速；窗口隐藏时自动挂起轮询实现 **0% 空闲 CPU**），以及四档性能调度与自动游戏联动（详见 [docs/GPU_MONITORING.md](docs/GPU_MONITORING.md)）。
6. **快捷键与配置快照 (`KeybindsConfig`)**：递归解析 `niri/config.kdl` 的实时按键矩阵、模块化 KDL 代码检视器、`niri validate -c` 原子校验保存与可逆时间戳快照管理。

---

## 6. 验证与 5 阶段 Chaos Monkey 自动化压测

```bash
./check.sh --config   # 校验 niri/config.kdl & preview.kdl、0 Python 检查、全部脚本 bash -n + shellcheck 零警告
./check.sh --tests    # RUSTFLAGS="-D warnings" cargo clippy + 全工作区单元/并发集成测试 + selandia-lock --self-test
./check.sh            # 全量配置 + 编译测试 + 运行时依赖 + 当前活跃 Niri 会话健康检查
```

在隔离嵌套 `niri --config niri/preview.kdl` 与私有 `dbus-daemon --session` 沙箱中，`selandia-ctl monkey` 执行确定性 `Xoshiro256**` 5 阶段混沌猴压测（`640+` 随机高频表面翻转与 8 客户端并发 RPC、`310+` 原生 Wayland 虚拟键鼠输入与 OSD/Toast 零抢焦点校验、`120` 条畸形 Pango/UTF-8/Variant D-Bus 通知洪峰、`56` 组损坏图像/NUL/2MiB 剪贴板模糊注入、`30` 轮全结构原型热切换与 RSS/FD 泄漏门禁）。详见 [docs/MAINTENANCE.md](docs/MAINTENANCE.md) 与 [VALIDATION.md](VALIDATION.md)。
