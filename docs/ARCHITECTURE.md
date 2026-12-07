# Selandia Nyx · 空间架构与协议规范 (Architecture)

## 1. 空间人机交互设计 (Nyx Spatial HCI)

面向 `3840×2160 @ 1.25×`（逻辑分辨率 `3072×1728`）高刷宽屏工作流，Selandia Nyx 采用四向自适应边缘侧栏与渐进式分层抽屉体系：

1. **四向自适应侧栏 `Nyx Rail` (`selandia-rail`)**：
   - 默认停靠 `LEFT | TOP | BOTTOM`（在三大结构原型下宽度分别为 `48px`、`52px`、`44px`，严格对齐 `1.25×` 整数物理像素网格），并支持随时实时重排至 `Right`、`Top` 或 `Bottom`（水平停靠时高度为 `44px`，所有子容器自动切换为水平流式排布，时钟自动由纵向堆叠切换为单行等宽排布）。
   - **工作区列映射与运行中应用栏**：同轴渲染 Niri 工作区胶囊与内部列指示点 (`WorkspaceColumnPips`)，紧随其后展示实时运行窗口图标栏（解析 XDG `.desktop` 图标，支持焦点高亮、多实例圆点、左键聚焦/轮换、中键关闭与右键菜单）。
   - **原生 SNI 系统托盘与录屏状态指示**：内置 `org.kde/freedesktop.StatusNotifierWatcher` + `com.canonical.dbusmenu` 宿主，支持主题图标名与网络序 `ARGB32` `IconPixmap` 实时纹理渲染；硬件录屏激活时动态显示 `.nyx-record-pill` 状态胶囊。
2. **渐进式披露表面层级 (Progressive Disclosure)**：
   - **Tier 0 (`Nyx Rail`)**：常驻核心状态、运行应用、系统托盘与边缘快速触发器。
   - **Tier 1 (`AI Assistant Drawer` `selandia-ai` & `Quick Control Deck` `selandia-deck`)**：
     - `selandia-ai` (`Mod+A`, `420px`)：跟随 `Nyx Rail` 停靠边锚定的原生 AI 助手抽屉，连接 SQLite 多轮对话历史与 OpenAI/Gemini/DeepSeek/Ollama 流式接口，支持附带剪贴板与系统状态上下文。
     - `selandia-deck` (`Mod+Shift+A`, `384px`)：提供 `100%/150%` 音量与声卡展开、DDC/CI 亮度与夜览、Wi-Fi / 蓝牙内联展开、四档性能模式、主题深浅切换、MPRIS 媒体控制及按需激活的 CPU/GPU 实时波形。
   - **Tier 2 (`10-Domain Selandia Studio` · `selandia-studio`)**：`1120×760` 独立浮动窗口（`com.selandianyx.Studio`），确保 GTK4 原生文件/字体对话框层级正常堆叠，覆盖外观、壁纸、显示输入、音频录屏、网络远程、性能游戏、存储服务、软件安全、通知快捷键、配置体检 10 大完整控制域。
   - **瞬时交互与状态浮层 (`Omni-Ray` / `Notifications` / `Toast` / `Micro-OSD` / `Power` / `Polkit`)**：
     - 所有快捷键唤起的交互浮层统一使用 `KeyboardMode::Exclusive` + `present()` + 初始焦点锁定，关闭时立即切回 `KeyboardMode::None`，确保 `Mod+Space`、`Mod+V`、`Mod+N`、`Mod+A` 打开即享 100% 纯键盘操控。
     - `selandia-osd`：`Layer::Overlay` + `KeyboardMode::None` + **`0×0` 空 `cairo::Region` 输入区域**，鼠标点击 100% 穿透、键盘焦点永不丢失。
     - `selandia-osd|toast|notifications|omniray|polkit|ai`：在 Niri `layer-rules.kdl` 与 `theme.kdl` 中统一声明 `block-out-from "screencast"`，录屏与屏幕共享时自动隐蔽敏感通知、剪贴板、AI 对话与密码框。

---

## 2. Wayland 协议与系统接口矩阵

| 协议 / 系统接口 | 版本 | 承载 Crate | 用途 |
| :--- | :--- | :--- | :--- |
| `zwlr_layer_shell_v1` | v5 | `selandia-shell` (`gtk4-layer-shell`) | 承载 Rail、Deck、AI Drawer、Omni-Ray、Notifications、Toast、OSD、Power、Polkit、Wallpaper 十大空间图层 |
| `ext_session_lock_manager_v1` | v1 | `selandia-lock` | 合成器级安全锁屏，热插拔新显示器自动补锁，PAM 通过前绝不解锁 |
| `wp_fractional_scale_manager_v1` + `wp_viewporter` | v1 | `selandia-lock` / `gtk4` | `1.25×` 4K (`3840×2160`) 物理像素点对点锐利渲染 |
| `ext_data_control_manager_v1` / `zwlr_data_control_manager_v1` | v1 / v2 | `selandia-wayland` | 事件驱动剪贴板捕获（16 MiB 上限，`O_NONBLOCK` 管道，自动过滤密码管理器隐私条目） |
| `zwp_virtual_keyboard_manager_v1` | v1 | `selandia-wayland` / `selandia-ctl` | 剪贴板回车自动粘贴（终端 `Ctrl+Shift+V` / GUI `Ctrl+V`）及 Monkey 真实键盘控制门禁 |
| `zwlr_virtual_pointer_manager_v1` | v2 | `selandia-wayland` / `selandia-ctl` | Monkey 自动化移动、点击与滚轮压测 |
| `ext_idle_notifier_v1` + `zwp_idle_inhibit_manager_v1` | v2 / v1 | `selandia-wayland` | 锁屏 / 息屏 (`PowerOffMonitors`) / 挂起三级空闲定时器与常亮唤醒抑制 |
| `zwlr_gamma_control_manager_v1` | v1 | `selandia-wayland` | `2500K–6500K` sRGB 感知色温硬件 Gamma LUT |
| `ext_background_effect_manager_v1` | v1 | `selandia-wayland` & Niri KDL | Niri 26.04 原生合成器毛玻璃模糊 (`blur` + `xray`) |
| `org.kde.StatusNotifierWatcher` + `com.canonical.dbusmenu` | SNI / v3 | `selandia-sys` / `selandia-shell` | 原生系统托盘宿主、ARGB32 图标解码、递归右键菜单与 `NameOwnerChanged` 生命周期管理 |
| `$NIRI_SOCKET` JSON IPC | 26.04 | `selandia-sys` | 解析 `{"Ok": ...}` 信封、`EventStream` 实时工作区/窗口列状态、取色与动态输出配置 |

---

## 3. IPC 双编码帧协议 (`selandia-ipc`)

- **传输端点**：`$XDG_RUNTIME_DIR/selandia-shell.sock`（Unix Domain Stream Socket，文件权限 `0600`）。
- **8 字节帧头**：
  - `bytes[0..3]`：魔数 `b"SNYX"`
  - `bytes[3]`：协议版本 `PROTOCOL_VERSION` (`1`) + 编码标志（`0x01 = Bincode`，`0x02 = Json`）
  - `bytes[4..8]`：大端序 `u32` 负载字节长度（严格上限保护防 OOM）
- **性能特征**：`selandia-ctl` 使用单线程 `current_thread` Tokio 运行时与默认 `Bincode` 编码，单次 CLI 启动 + Unix Socket 往返中位耗时 **`< 0.5 ms`**。

---

## 4. GTK 4.24.2 样式表与单语排版规范 (`selandia-design`)

- **GTK 4.24 CSS 零警告规范**：严禁输出 `width`、`height`、`max-width`、`max-height`、`gap`、`display`、`position`、`z-index`、`overflow`、`text-overflow`、`white-space`、`cursor`、`pointer-events`、`user-select` 等 Web 属性；CSS 仅使用 `min-width` / `min-height` 与 `border-spacing`，确保全部 18 套预设 × 深浅（36 态）在 `gtk4::CssProvider` 4.24.2 下 **0 错误、0 警告**。
- **纯净单语排版规范 (`UiLocale`)**：`zh_CN` 模式下仅允许纯中文与技术专有名词缩写（如 `Wi-Fi`、`PipeWire`、`VRR`、`NVMe`、`Fcitx5`），严禁中英双语拼接；`en_US` 模式下严禁残留任何中日韩字符。
- **等宽数字防抖动**：所有时钟、百分比、温度、频率与功耗标签强制启用 `font-feature-settings: "tnum" 1, "zero" 1;`。
