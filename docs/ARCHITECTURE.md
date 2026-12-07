# Selandia Nyx · 空间架构与协议规范 (Architecture)

## 1. 空间人机交互设计 (Nyx Spatial HCI)

在 `3840×2160 @ 1.25×`（逻辑分辨率 `3072×1728`）的 16:9 宽屏上，纵向像素是代码阅读与分屏排版的稀缺瓶颈，而横向空间由 Niri 的无限滚动条带自然延展：

1. **左侧贴边脊柱 `Nyx Rail` (`selandia-rail`)**：
   - 默认锚定 `LEFT | TOP | BOTTOM`，宽度在三大结构原型下分别为 `48px` (`60px` 物理像素)、`52px` (`65px` 物理像素) 与 `44px` (`55px` 物理像素)——全部严格对齐 `4px × 1.25 = 5px` 整数物理像素网格，彻底消除 Vulkan/NGL 亚像素发虚。
   - **同轴二维微缩导航**：纵向胶囊映射 Niri 纵向工作区堆栈（`01`, `02`, `03`…），当前工作区胶囊内横向渲染滚动列圆点 (`WorkspaceColumnPips`)，实现直觉零转换的二维空间定位。
   - **无限 Fitts 边缘 (`x = 0`)**：鼠标向左甩动无需减速制动即可命中启动器、工作区、时钟抽屉、音量滚轮、快捷控制舱与电源按钮。
2. **渐进式披露表面层级 (Progressive Disclosure)**：
   - **Tier 0 (`Nyx Rail`)**：常驻低噪点核心状态（工作区/列、等宽数字堆叠时钟、活动胶囊、音频/网络/性能触发器）。
   - **Tier 1 (`Quick Control Deck` · `selandia-deck`)**：`384px` 侧边抽屉，提供 `100%/150%` 音量滑块（内联声卡展开）、DDC/CI 亮度滑块（内联 `4200K` 夜览）、Wi-Fi SSID / 蓝牙设备内联展开网格、四档性能与 `AUTO` 开关、结构原型深浅即时切换、MPRIS 媒体卡及按需激活的 Core Ultra 7 + Arc B580 实时遥测条。
   - **Tier 2 (`6-Domain Spatial Studio` · `selandia-studio`)**：`1120×760` 标准浮动窗口（`com.selandianyx.Studio`），确保 GTK4 原生文件/字体对话框正常堆叠，内置 `Ctrl+K` 中英双语瞬时设置跳转。
   - **瞬时浮层 (`Omni-Ray` / `Notifications` / `Toast` / `Micro-OSD` / `Power` / `Polkit`)**：
     - `selandia-omniray` (`760×480`)：`320px` 虚拟化列表 + `440px` 实时富预览（应用详情与独显启动、剪贴板全文/色卡/高清图片预览 + `zwp_virtual_keyboard_v1` 自动粘贴、窗口直达、速算器）。
     - `selandia-osd`：`Layer::Overlay` + `KeyboardMode::None` + **`0×0` 空 `cairo::Region` 输入区域**，鼠标点击 100% 穿透、键盘焦点永不丢失。
     - `selandia-osd|toast|notifications|omniray|polkit`：在 Niri `layer-rules.kdl` 与 `theme.kdl` 中统一声明 `block-out-from "screencast"`，录屏与屏幕共享时自动隐蔽敏感验证码、剪贴板与密码框。

---

## 2. Wayland 协议与系统接口矩阵

| 协议 / 系统接口 | 版本 | 承载 Crate | 用途 |
| :--- | :--- | :--- | :--- |
| `zwlr_layer_shell_v1` | v5 | `selandia-shell` (`gtk4-layer-shell`) | 承载 Rail、Deck、Omni-Ray、Notifications、Toast、OSD、Power、Polkit、Wallpaper 九大空间图层 |
| `ext_session_lock_manager_v1` | v1 | `selandia-lock` | 合成器级安全锁屏，热插拔新显示器自动补锁，PAM 通过前绝不解锁 |
| `wp_fractional_scale_manager_v1` + `wp_viewporter` | v1 | `selandia-lock` / `gtk4` | `1.25×` 4K (`3840×2160`) 物理像素点对点锐利渲染 |
| `ext_data_control_manager_v1` / `zwlr_data_control_manager_v1` | v1 / v2 | `selandia-wayland` | 零辅助进程事件驱动剪贴板捕获（16 MiB 上限，`O_NONBLOCK` 管道，自动忽略密码管理器 `secret`） |
| `zwp_virtual_keyboard_manager_v1` | v1 | `selandia-wayland` / `selandia-ctl` | 剪贴板回车自动粘贴（终端 `Ctrl+Shift+V` / GUI `Ctrl+V`）及 Monkey 键盘压测 |
| `zwlr_virtual_pointer_manager_v1` | v2 | `selandia-wayland` / `selandia-ctl` | Monkey 自动化移动、点击与滚轮压测（无需外置 `wtype`） |
| `ext_idle_notifier_v1` + `zwp_idle_inhibit_manager_v1` | v2 / v1 | `selandia-wayland` | 锁屏 / 息屏 (`PowerOffMonitors`) / 挂起三级空闲定时器与常亮唤醒抑制 |
| `zwlr_gamma_control_manager_v1` | v1 | `selandia-wayland` | `2500K–6500K` sRGB 感知色温硬件 Gamma LUT（无损替代 `wlsunset`） |
| `ext_background_effect_manager_v1` | v1 | `selandia-wayland` & Niri KDL | Niri 26.04 原生合成器毛玻璃模糊 (`blur` + `xray`) |
| `$NIRI_SOCKET` JSON IPC | 26.04 | `selandia-sys` | 解析 `{"Ok": ...}` 信封、`EventStream` 实时工作区/窗口列状态与动态输出配置 |

---

## 3. IPC 双编码帧协议 (`selandia-ipc`)

- **传输端点**：`$XDG_RUNTIME_DIR/selandia-shell.sock`（Unix Domain Stream Socket，文件权限 `0600`）。
- **8 字节帧头**：
  - `bytes[0..3]`：魔数 `b"SNYX"`
  - `bytes[3]`：协议版本 `PROTOCOL_VERSION` (`1`) + 编码标志（`0x01 = Bincode`，`0x02 = Json`）
  - `bytes[4..8]`：大端序 `u32` 负载字节长度（严格上限保护防 OOM）
- **性能特征**：`selandia-ctl` 使用单线程 `current_thread` Tokio 运行时与默认 `Bincode` 编码，单次 CLI 启动 + Unix Socket 往返中位耗时 **`< 0.5 ms`**。

---

## 4. GTK 4.24.2 样式表铁律 (`selandia-design`)

GTK 4.24 `CssProvider` 并非浏览器引擎。`selandia-design` 严守以下经验验证规范，确保全部 12 组深浅预设 **0 错误、0 警告**：
- **严禁输出非法 Web 属性**：`width`、`height`、`max-width`、`max-height`、`gap`、`display`、`position`、`z-index`、`overflow`、`text-overflow`、`white-space`、`cursor`、`pointer-events`、`user-select`。
- **尺寸与间距实现**：CSS 仅使用 `min-width` / `min-height` 与 `border-spacing`；组件约束通过 Rust `set_size_request`、`AdwClamp`、`set_ellipsize`、`set_overflow(Overflow::Hidden)` 与 `set_cursor_from_name` 设置。
- **阴影防裁切**：`GtkRevealer` 动画期间外层节点会裁切溢出阴影，所有环境投影统一施加在 `GtkRevealer` 内部留有外边距的子容器上。
- **等宽数字防抖动**：所有时钟、百分比、温度、频率与功耗标签强制启用 `font-feature-settings: "tnum" 1, "zero" 1;`。
