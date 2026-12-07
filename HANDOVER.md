# Selandia Nyx · 架构演进与工程交接文档 (Handover)

## 原生 Rust + GTK4 空间桌面架构全景

### 一、 架构概览
Selandia Nyx 采用 **8 个纯 Rust 2024 Cargo 工作区 Crate** 与 **纯 Bash 会话/生命周期脚本**构建完整的 Wayland 原生桌面栈，运行于 **Arch Linux (`linux-zen`, Niri ≥ 26.04, GTK 4.24, `gtk4-layer-shell` 1.3, `libadwaita` 1.10)**：

| 架构维度 | 原生工程实现 |
| :--- | :--- |
| 常驻桌面守护进程 | 单一 `selandia-shell` 进程（GTK4 + Tokio 事件循环，隐藏态 0% 硬件遥测轮询） |
| 快捷键 RPC 调度延迟 | **`< 0.5 ms`**（`niri/scripts/desktop` 直接 `exec` `selandia-ctl`，8 字节帧头 `Bincode` Unix Socket） |
| 侧栏布局与停靠形态 | **`Nyx Rail`** 支持 `Left` / `Right` / `Top` / `Bottom` 四向即时重排，集成工作区列映射、运行中应用栏与原生 SNI 系统托盘 |
| 系统设置工作台 | **10 大控制域 (`selandia-studio`)**，`<60ms` 非阻塞窗口呈现 + 异步系统状态水合 |
| 界面语言体系 | `UiLocale::{ZhCn, EnUs}` 纯净单语实时切换（内建 `validate_single_language_copy` 编译/自检门禁） |
| 运行时包依赖 | 全仓 `*.py = 0`，核心依赖全部来自 Arch 官方仓库（0 必需 AUR 包） |

---

### 二、 8-Crate 原生工作区职责边界

1. **`crates/selandia-ipc`**：
   - 基于 `$XDG_RUNTIME_DIR/selandia-shell.sock`（`0600` 权限，陈旧套接字安全重绑）的 8 字节帧头双编码（`WireCodec::Bincode` 默认路径 + `WireCodec::Json` 调试兼容）RPC 与 `SubscribeEvents` 实时事件流。
   - 定义 `UiLocale`、`DockEdge`、10 域 `StudioTab`（兼容 25+ 历史别名）、`ShellSurface::AiDrawer`、扩展 `DaemonRequest::ReloadTheme`、`SetDockEdge`、`SetLocale`、`ScreenRecordToggle`、`OcrCapture` 与 `ShellStateSnapshot` 完整状态快照协议。
2. **`crates/selandia-design`**：
   - 定义 `ArchitecturalCrisp` (`48px`)、`SoftTactile` (`52px`)、`TechnicalChamfer` (`44px`) 三大几何原型与 **18 套深/浅双模预设（36 种组合）**。
   - 内置 IEC 61966-2-1 相对亮度与 WCAG AAA (`≥ 7.0:1`) 二分对比度求解器、单语文案合规校验器 (`i18n::validate_single_language_copy`)、在 `GTK 4.24.2` `CssProvider` 实测 **0 错误 0 警告** 的样式表生成器，以及防符号链接穿透的 **9 应用原子写出器**（Niri `theme.kdl`、GTK 3/4 `gtk.css`、Qt6/KDE `qt6ct` & `kdeglobals`、Alacritty `.toml`、Fcitx5 `selandia-nyx` 皮肤、`btop`、`cava`、`mpv`、`Fish`）。
3. **`crates/selandia-sys`**：
   - **Niri 26.04 原生 IPC 与 KDL 引擎**：直连 `$NIRI_SOCKET` 解析窗口/工作区/输出流、`InputSettingsKdl` & `DesktopSettingsKdl` 原子写回与 `niri validate -c` 门禁。
   - **SNI 系统托盘与 DBusMenu (`sni_tray.rs`)**：托管 `org.kde/freedesktop.StatusNotifierWatcher` 与 `StatusNotifierHost`，解码网络序 `ARGB32` `IconPixmap`，解析递归 `com.canonical.dbusmenu` 菜单树，并通过 `NameOwnerChanged` 自动清理断连托盘项。
   - **动态壁纸与创意工坊引擎 (`wallpaper_engine.rs`)**：无损读写 `wallpaper.json`，扫描 Steam Workshop `431960` 资源库，协同原生交叉渐变、`mpvpaper` 与 `linux-wallpaperengine`，提供全屏/最大化遮挡 `SIGSTOP`/`SIGCONT` 0% 负载自动暂停与 PipeWire/游戏自动静音。
   - **AI 多轮会话与流式引擎 (`ai.rs` & `db.rs`)**：SQLite WAL `ai_conversations` / `ai_messages` 持久化、SSRF 防护与密钥脱敏的 SSE / Ollama NDJSON 流式请求及即时取消句柄。
   - **截图、GPU 录屏与离线 OCR (`capture.rs`)**：`slurp` + `grim` + `satty` 管线、`gpu-screen-recorder` VA-API 录制控制器、`tesseract` (`chi_sim+eng` 自动回退 `eng`) 离线屏幕识字与 24 色取色环形历史。
   - **硬件遥测与系统运维 (`hardware.rs` & `system_ops.rs`)**：Intel Core Ultra 7 270K Plus + Arc B580 (`xe` `DRM_IOCTL_XE_DEVICE_QUERY` 精确显存与 `fdinfo` 引擎利用率)、`/proc` 进程采样与单应用显卡分流、SwayNC 兼容通知规则引擎、`systemd`/`journalctl`/UDisks2/`pacman` 只读探测、三分类配置 Diff/备份/撤销管理器、7 层桌面健康体检与事务级恢复默认配置。
4. **`crates/selandia-wayland`**：
   - 纯 Rust Wayland 协议层（无需 `bindgen` / `cmake`）：`ext_data_control_manager_v1` / `zwlr_data_control_manager_v1` 剪贴板捕获与密码管理器隐私过滤、`zwp_virtual_keyboard_manager_v1` 终端感知自动粘贴、`zwlr_virtual_pointer_manager_v1`、`ext_idle_notifier_v1` v2、`zwp_idle_inhibit_manager_v1`、`zwlr_gamma_control_manager_v1` 色温 LUT 与 `ext_background_effect_manager_v1`。
5. **`crates/selandia-lock`**：
   - 原生 `ext-session-lock-v1` + `wp-fractional-scale-v1` + 双缓冲 `wl_shm` + Cairo/Pango + `libxkbcommon` + `libpam` 4K 会话锁，支持 `zh_CN` / `en_US` 纯净单语日期与提示、`prctl(PR_SET_DUMPABLE, 0)`、密码内存清零、`PAM_SERVICE_CANDIDATES` 三级回退以及 `--self-test` / `--render-preview`。
6. **`crates/selandia-shell`**：
   - 统一 `com.selandianyx.Shell` 空间守护进程，所有快捷键唤起的交互表面统一采用 `KeyboardMode::Exclusive` + `present()` + 焦点锁定，承载四向自适应 `Nyx Rail`（含运行中应用栏、SNI 托盘、录屏胶囊）、`AI Assistant Drawer` (`selandia-ai`)、`Quick Control Deck` (`selandia-deck`)、`Omni-Ray` (`selandia-omniray`)、全键盘导航 `Notification & Calendar Drawer` (`selandia-notifications`)、`Toast`、点击穿透 `Micro-OSD`、动态壁纸层、电源面板与 Polkit 鉴权窗口。
7. **`crates/selandia-studio`**：
   - `com.selandianyx.Studio` (`1120×760` `AdwApplicationWindow`)，覆盖全部 10 大控制域、18 套预设与 9 应用同步、四向侧栏与中英单语即时切换、`--self-test` 全组件树单语校验与 `--render-screenshots`。
8. **`crates/selandia-ctl`**：
   - `current_thread` Tokio + `Bincode` `<0.5ms` 命令行控制器，支持全部 10 大 `StudioTab` 与 25+ 兼容别名以及 `ai`、`ocr`、`record`、`dock-edge`、`locale`、增强版 `theme-reload`；内置锁屏直调兜底、无 TTY 终端包装启动器、Niri 取色管线与 5 阶段 `selandia-ctl monkey` 自动化混沌压测套件。

---

### 三、 Niri 配置与生命周期脚本

- **`niri/config.kdl` & `niri/preview.kdl`**：
  - `niri/conf/layer-rules.kdl` 与 `niri/theme/theme.kdl` 统一覆盖 `selandia-rail`、`selandia-deck`、`selandia-ai`、`selandia-omniray`、`selandia-notifications`、`selandia-toast`、`selandia-osd`、`selandia-power`、`selandia-polkit`、`selandia-wallpaper` 图层规则，并对 `osd|toast|notifications|omniray|polkit|ai` 启用 `block-out-from "screencast"` 录屏隐私遮蔽。
  - `niri/conf/binds/apps.kdl` 与 `niri/conf/binds/media-system.kdl` 绑定 `Mod+A` (`ai`)、`Mod+Shift+A` (`quick`)、`Mod+Shift+O` (`ocr`)、`Mod+Shift+R` (`record`)，全配置零快捷键冲突。
- **`niri/scripts/`、`tools/`、`control.sh`、`check.sh`**：
  - 全套纯 Bash 脚本，通过 `bash -n` 与 `shellcheck --severity=warning` 零警告门禁；`control.sh` 全程绝不自动执行 `sudo`，`pacman` 操作严守 Arch 防部分升级规范（严禁 `pacman -Sy`）。

---

### 四、 持续维护铁律
1. **无 `bindgen` / `cmake` 构建红线**：新增系统绑定保持纯 Rust `#[repr(C)]` FFI 或 `wayland-protocols*` crate。
2. **GTK 4.24.2 CSS 零警告红线**：严禁引入浏览器专属 CSS 属性；样式变更必须通过 `cargo test -p selandia-design` 的 `gtk4::CssProvider` 36 态零警告测试。
3. **纯净单语红线**：任何面向用户的文案均须通过 `selandia_design::tr(locale, zh, en)` 提供，并通过 `validate_single_language_copy` 的 `ZhCn` / `EnUs` 双模零违规测试。
4. **Niri KDL 校验门禁**：任何 `niri/**/*.kdl` 修改提交前必须通过 `niri validate -c niri/config.kdl` 与 `niri validate -c niri/preview.kdl`。
