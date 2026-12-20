# Selandia Nyx · 架构演进与工程交接文档 (Handover)

> **工程治理与仓库地图**：改动代码或配置前请先阅读 [AGENTS.md](AGENTS.md)（三大最高工程准则）与 [docs/FILE_MAP.md](docs/FILE_MAP.md)（全仓 12-Crate、模块化子系统与分布式故障隔离地图）。

## 原生 Rust + GTK4 空间桌面架构全景

### 一、 架构概览
Selandia Nyx 采用 **13 个纯 Rust 2024 Cargo 工作区 Crate（4 大核心库 + 9 个原生可执行组件）** 与 **纯 Bash 会话/生命周期脚本** 构建面向 **所有 `x86_64` Arch Linux 系发行版及任意硬件拓扑** 的 Wayland 原生空间桌面栈，运行于 **Arch Linux (`Niri >= 26.04`, `GTK >= 4.12` [参考校准机 `4.24`], `gtk4-layer-shell >= 1.0`, `libadwaita >= 1.5` [仅 Studio])**：

| 架构维度 | 原生工程实现 |
| :--- | :--- |
| 常驻桌面守护进程 | 单一 `selandia-shell` 进程（GTK4 + Tokio 事件循环，已移除冗余 `libadwaita` 链接、设 `MALLOC_ARENA_MAX=2`、惰性 `LRU(2)` CSS、无启动预热、隐藏浮层 `350ms` `unrealize`/`malloc_trim(0)` 回收，隐藏态 0% 硬件遥测轮询；通过 `systemd-run --user --scope --slice=app.slice` 隔离 Studio 与桌面应用） |
| 快捷键 RPC 调度延迟 | **`< 0.5 ms`**（`niri/scripts/desktop` 直接 `exec` `selandia-ctl`，8 字节帧头 `b"SN"` + 版本 + 编码 + 小端长度，`Bincode`/`Json` Unix Socket） |
| 侧栏布局与停靠形态 | **Spatial Glass v2 多段悬浮岛 `Nyx Rail`**（默认 5 岛独立 Layer-Shell 表面，岛间 100% 透出原始壁纸并支持穿透点击，可一键经 `SetRailStyle` / `selandia-ctl rail-style` 热切换至经典连续侧栏 `UnifiedSpine`），支持四向即时重排、空工作区微点折叠、滚轮工作区/音量直控、`3px` Cairo 微仪表负荷条（`telemetry.rs` `set_content_height(3)`，规范/注释目标 `2px`）、无线电量与原生 SNI 系统托盘 |
| 系统设置工作台 | **11 页 All-in-One Studio (`selandia-studio`)**：`Home` 系统总览（含一键修复、`.pacnew` 横幅与 **一键桌面场景模式 `modes_card.rs`**）+ 10 大分段子标签控制域，`<60ms` 非阻塞呈现 + `Ctrl+K` / `--card` 子标签感知深跳转（`jump_cards_audited = 90`） |
| 命令面板与快捷联动 | **Omni-Ray `>` 命令与设置面板**（覆盖 **21 项即时 OS 动作** [含 5 项桌面模式直切] + **88 项 Studio 设置项**）、前缀模式（`:` 表情 / `;` 片段 / `.` 文件快跳 / `!` 进程 / 模糊窗口 `Ctrl+W` / 剪贴板 2.0）与 **Quick Deck 2.0 一键深跳转**，统一经 `OpenStudioCard` IPC 直达指定标签与卡片 |
| 界面语言体系 | `UiLocale::{ZhCn, EnUs}` 纯净单语实时切换（内建 `validate_single_language_copy` 编译/自检门禁） |
| 运行时包依赖 | 全仓 `*.py = 0`，核心依赖全部来自 Arch 官方仓库（0 必需 AUR 包，0 `bindgen`/`cmake` 构建依赖） |

---

### 二、 12-Crate 原生工作区职责边界

#### 核心库 Crate（4 个）

1. **`crates/selandia-ipc/`**：
   - 基于 `$XDG_RUNTIME_DIR/selandia-shell.sock`（`0600` 权限，陈旧套接字安全重绑）的 8 字节帧头（`[b'S', b'N', version, codec, len_le0..4]`，小端序 `u32` 长度上限 `8 MiB`，`Bincode` 启用 `.reject_trailing_bytes()` 拒收尾随垃圾字节，异步读取从 `64 KiB` 渐进扩容）双编码（`WireCodec::Bincode` 默认路径 + `WireCodec::Json` 调试兼容）RPC 与 `SubscribeEvents` 实时事件流。
   - 定义 `UiLocale`、`DockEdge`、`RailStyle`（`FloatingIslands` 默认 / `UnifiedSpine`）、11 页 `StudioTab`（`Home` + 10 域，兼容 25+ 历史别名）、`ShellSurface`、扩展 `DaemonRequest`（含 `SetRailStyle { style, show_telemetry }`、`OpenStudioCard { tab, card_id }` 与 `is_valid_studio_card_id` `^[a-z0-9_-]{1,64}$` 校验、`ReloadTheme`、`SetDockEdge`、`SetLocale`、`ScreenRecordToggle`、`OcrCapture`、`SetClockTimezone`）及 `ShellStateSnapshot` 完整状态快照协议。
2. **`crates/selandia-design/`**：
   - 定义 `ArchitecturalCrisp` (`48px`)、`SoftTactile` (`52px`)、`TechnicalChamfer` (`44px`) 三大几何原型与 **18 套深/浅双模预设（36 种组合）**。
   - 内置 IEC 61966-2-1 相对亮度与 WCAG AAA (`>= 7.0:1`) 二分对比度求解器、`apca.rs` (`0.0.98G-4g` 内部感知辅助)、`css_flatten.rs`（预乘 Alpha OKLab 静态展平为 **GTK 4.12 纯实色 CSS 方言**，0 `var(--*)`/0 `color-mix()`/0 `:root`/0 `@media`）、`color_field/`（`Wu + OKLab WSMeans` 五候选种子提取、OKLCH 测地阻尼与切镜检测、供 `selandia-shell` 与 `selandia-wallpaperd` 共用的 SHA-256 磁盘缓存与 8 情绪变体求解器）、光学中性霜环模式 (`#ffffff94` / `#101e247a`)、单语文案合规校验器 (`i18n::validate_single_language_copy`)、在 `GtkCssProvider` 实测通过 **108 态 × 2 矩阵** 与 **18 套极端毛玻璃对比度矩阵** **0 错误 0 警告** 的样式表生成器，以及防祖先/目标符号链接穿透的 **模块化 5 子模块 `writers/`（31 文件双极性事务级跨生态同步器 `write_cross_app_themes_pair`）**。
3. **`crates/selandia-wayland/`**：
   - 纯 Rust Wayland 协议层（0 `bindgen` / 0 `cmake`）：`ext_data_control_manager_v1` / `zwlr_data_control_manager_v1` 剪贴板捕获与密码管理器隐私过滤、`zwp_virtual_keyboard_manager_v1` 终端感知自动粘贴、`zwlr_virtual_pointer_manager_v1`、`ext_idle_notifier_v1` v2、`zwp_idle_inhibit_manager_v1`、`zwlr_gamma_control_manager_v1` 色温 LUT、`ext_background_effect_manager_v1` 模糊，以及 `zwlr_screencopy_manager_v1` + `zxdg_output_manager_v1` 零子进程帧缓冲捕获。
4. **`crates/selandia-sys/`**：
   - **Niri 26.04 原生 IPC 与 KDL 引擎 (`niri.rs`)**：直连 `$NIRI_SOCKET` 解析窗口/工作区/输出流、`NiriSnapshotManager` 与 `atomic_write_kdl_validated`。
   - **模块化系统运维与配置中心 (`system_ops/` 6 子模块)**：`kdl_and_prefs`、`notification_rules`、`gaming_and_affinity`（动态 CPU 拓扑 + Waydroid LXC cgroup v2 绑核 + MangoHud 4 预设）、`storage_and_packages`、`config_manager`（含 `60-selandia-proxy.conf`、`61-selandia-user-env.conf`、`52-selandia-echo-cancel.conf`、`99-selandia-studio.conf`、`99-selandia-blacklist.conf` 在内的全 OS 三分类配置、符号链接逃逸防护与撤销）、`health_audit`（深化 Layer 6 `.pacnew`/`.pacsave` 与 Layer 7 Niri/会话隔离 drop-in 校验的 7 层体检 + 保留用户守卫的事务级出厂恢复）。
   - **模块化应用启动器与速算器 (`apps_and_store/` 11 模块)**：`desktop_scanner`、`frecency_rank`、`launch_spec`（通用多厂商 GPU 路由 + `AppLaunchProfile` 配方 + `app.slice` 启动）、`omniray_colors`、`omniray_eval`、`state_store` 与 4 个测试模块。
   - **底层安全与特权边界原语 (`fs_safe.rs` & `polkit.rs`)**：`fs_safe.rs` 提供 `getpwuid_r` 可信用户/家目录查询、严格 XDG 目录解析、`0o700` 私有目录校验、`O_NOFOLLOW`/`create_new` 原子写入与 PNG/JPEG/WebP 魔数校验；`polkit.rs` 提供 `env_clear()` 清洗环境变量的 `pkexec` 封装、统一 `PkexecError` 区分取消/失败/超时，以及带超时杀除和字节上限的同步/异步子进程捕获。
   - **模块化软件商店与网络防线 (`app_store_and_netsec/` 6 模块)**：`catalog_store`（32 款精选官方 GUI 应用）、`repo_upgrade`（实时仓/AUR 搜索 + **38 项核心包护盾 `PROTECTED_CORE_PACKAGES`** + Snapper 预快照安全滚更）、`firewall_ports`（`ss -H -tulpn` + UFW/firewalld 增删含 `--remove-port`）、`account_greeter`（`chsh` + `greetd` 壁纸同步）与单元测试。
   - **模块化壁纸与创意工坊引擎 (`wallpaper_engine/` 9 核心模块 + 4 测试模块)**：协同原生 `selandia-wallpaperd` NDJSON IPC (`wallpaperd_client`)、`mpvpaper` JSON IPC 自动回退 (`mpv_ipc` + `external_backends`) 与 `linux-wallpaperengine`，支持逐输出覆盖 (`outputs.<connector>`)、Niri `>= 92%` 遮挡暂停、智能静音与播完 `VideoEof` 切歌。
   - **全系统底层子系统后端群**：
     - `flatpak_containers.rs`（Flatseal 风格 `flatpak override --user` 沙箱治理、Live Docker/Podman 容器生命周期与 80 行日志、Waydroid Android 应用启动器）；
     - `device_tree.rs`（零子进程 PCIe/IOMMU & USB 硬件拓扑、零 PII 脱敏诊断报告生成、`app_launch_profiles.json` 单应用启动配方）；
     - `arch_mirrors_bundle.rs`（Arch mirrorlist 有界延迟测速重排、隔离 `61-selandia-user-env.conf` 会话环境、防 Tar-Slip 便携 `.tar.gz` 迁移包导出/预览/导入）；
     - `resource_io.rs`（零子进程 `/proc/net/dev` & `/proc/diskstats` 吞吐/IOPS 采样与单进程 Disk I/O、有界 FD/Socket 检视）；
     - `hardware.rs` & `hardware_control.rs` & `deep_kernel.rs` & `wireless_battery.rs`（通用多厂商 GPU/APU/CPU 动态枚举含 **`amdgpu` `drm-engine-*`/`gpu_busy_percent`/`pp_dpm_sclk` 与有界 `nvidia-smi` 800ms/8KiB 回退**、实时 `sched_ext`/`scx`、PCIe/ReBAR/VA-API/Vulkan、`hwmon` 风扇温度矩阵、USB 防休眠、电池上限、`logind` **`50-selandia-power.conf`**、隔离 ZRAM **`/etc/systemd/zram-generator.conf.d/50-selandia.conf`**、多源无线电量与 **Polkit 安装仅鼠标 HID 的 `65-selandia-rgb.rules`**）；
     - `arch_maintenance.rs` & `kernel_tunables.rs` & `systemd_ctrl.rs` & `timers_smart.rs` & `process_ctrl.rs`（`.pacnew` 扫描合并、`/proc/modules` 与 `modules-load.d`/`modprobe.d`、ZRAM/THP/sysctl、Systemd 服务与定时器、SMART/只读 `fstab`）；
     - `audio.rs` & `audio_guard.rs` & `audio_profiles.rs` & `brightness.rs` & `desktop_appearance.rs` & `input_devices.rs` & `net_control.rs` & `net_advanced.rs` & `window_rules.rs` & `system_identity.rs` & `autostart.rs` & `dbus_services.rs` & `sni_tray.rs` & `ai.rs` & `capture.rs` & `db.rs` & `pam.rs` & `telemetry.rs`。

#### 原生桌面与系统组件 Crate（9 个可执行组件）

5. **`crates/selandia-shell/`**：
   - 统一 `com.selandianyx.Shell` 空间守护进程，将调度核、后端桥与交互表面全面模块化：
     - `src/backend/`（7 模块）：`mod`、`dbus_bridge`、`audio_brightness`、`telemetry_workers`、`wallpaper`、`launchers`（`systemd-run --user --scope --slice=app.slice` Studio 隔离与 `--tab`/`--card` 传递）与 `tests`。
     - `src/daemon/`（8 模块）：`mod`、`surfaces_lifecycle`（帧时钟感知延迟 offscreen unmap `surface_is_frame_preparing`/`pending_unmaps` + next-idle `wl_region` 掩码 + `open_studio_card`）、`theme_engine`、`domain_pipelines`、`ui_events`、`ipc_dispatch`、`runtime` 与 `tests`。
     - `src/surfaces/`：模块化 `rail/`（9 模块，含 `islands.rs` 5 岛原生悬浮侧栏与热切换）、`quick_deck/`（6 模块，含升级示波器级 Cairo 波形与一键深跳 Studio 卡片）、`omniray/`（4 模块，含按屏幕高度自适应定位与 `>` 命令面板 87 Studio 卡片 + 14 OS 动作）、`ai_drawer/`（5 模块，含 `gio::spawn_blocking` 离主线程脱敏诊断芯片），以及 `notifications`、`osd`、`toast`、`power`、`polkit`、`wallpaper`。
6. **`crates/selandia-studio/`**：
   - `com.selandianyx.Studio` (`1120×760` `AdwApplicationWindow`)，涵盖 `Home` 总览 + 10 大全模块化控制域目录（`src/domains/*`）与页内分段子标签工作区（包裹非宽度传播横向 `GtkScrolledWindow` 杜绝 `en_US` 溢出），支持 `Ctrl+K` 子标签感知跳转与 `--tab` / `--card` 命令行及单实例深跳转直达。
7. **`crates/selandia-ctl/`**：
   - `current_thread` Tokio + `Bincode` `<0.5ms` 命令行控制器，支持全部 11 页 `StudioTab`、`rail-style` (`bar-style`) 与 `studio <tab> --card <id>` 深跳转、25+ 兼容别名以及 `ai`、`ocr`、`record`、`dock-edge`、`locale`、`theme-reload`、`lock` 兜底；压测套件已模块化拆分至 **`src/monkey/`（10 子模块：`mod`、`types`、`helpers`、`malformed_ipc`、`stage1_surfaces`、`stage2_input`、`stage3_dbus_sni`、`stage4_clipboard`、`stage5_themes_edges`、`tests`）**，新增 **Stage 1B**（`24` 项畸形 IPC 帧头/尾随字节探测 + `22` 项 `OpenStudioCard` ID 校验探测）与 **Stage 5A**（`FloatingIslands <-> UnifiedSpine` × 4 `DockEdge` × `show_telemetry` 矩阵）。
8. **`crates/selandia-lock/`**：
   - 原生 `ext-session-lock-v1` + `wp-fractional-scale-v1` + 三缓冲 `wl_shm` + Cairo/Pango + `libxkbcommon` + `libpam` 4K 会话锁，支持 `zh_CN` / `en_US` 纯净单语日期与提示、`prctl(PR_SET_DUMPABLE, 0)`、密码内存清零、`PAM_SERVICE_CANDIDATES` 三级回退以及 `--self-test` / `--render-preview`。
9. **`crates/selandia-wallpaperd/`**：
   - 原生 `zwlr_layer_shell_v1` (`namespace="selandia-wallpaper"`) + 直连 `libmpv` FFI + `EGL 1.5` / `GLES 3.2` 300ms GPU 交叉淡入动态壁纸守护进程，经 `$XDG_RUNTIME_DIR/selandia-wallpaperd.sock` NDJSON IPC 控制并原生推送 `video_eof` 播完切换事件。
10. **`crates/selandia-greeter/`**：
    - 原生 Wayland `greetd` 登录管理器界面，复用 `selandia-lock` 磨砂玻璃与单语引擎，无常规账号时安全回退至纯输入用户名模式 (`DEFAULT_GREETER_USER = ""`)。
11. **`crates/selandia-capture/`**：
    - 原生 `zwlr_screencopy_manager_v1` 全屏冻结截图、12px Niri 窗口磁吸、8× 放大镜取色、10 种矢量标注/脱敏与离线 Tesseract OCR 套件。
12. **`crates/selandia-rgb/`**：
    - 零常驻纯 Rust Linux `hidraw` 主板 ARGB (`0cf2:7750` / `0416:5021`) 与 Razer DeathAdder V3 HyperSpeed (`1532:00c5` 无线 / `1532:00c4` 有线) 控制器；`65-selandia-rgb.rules` 将 `1532:*` `uaccess` ACL 严格收束至鼠标 HID 接口 (`bInterfaceClass=03 / SubClass=01 / Protocol=02`)，避免暴露键盘原始 HID，缺硬件时零错误安全跳过。
13. **`crates/selandia-stage/`（Phase 2 Milestone 1–2 光学舞台底座与实时静态壁纸接管）**：
    - 零 GTK4 / 零 `libadwaita` / 零 `libmpv` / 零 `gdk-pixbuf` / 零 `libglycin` / 零 `tiny-skia` 的 **`1.35 MiB`** 单 `EGL 1.5 / GLES 3.2` 原生 Wayland 光学舞台进程（支持 `--role wallpaper|full` 与 `$XDG_RUNTIME_DIR/selandia-stage.sock` 零 `tokio` 非阻塞 NDJSON IPC 服务，运行时 `dlopen` `libpng16`/`libturbojpeg`/`libwebp` 零硬链接解码）：内置 `main_device` 显式验卡（0 副卡打开）、强制 `eglSwapInterval(0)` + 每表面 `wl_surface::frame` 调度（静息 `0.00%` CPU / `0` 杂散帧回调）、4K 静态壁纸（单 32 MiB DMA-BUF，上传后即释 CPU 缓冲）+ 1/4 Dual-Kawase 模糊 + `64×36` 异步 PBO `ColorFieldUpdated` 推送（0 `glFinish` 阻塞）、解析弹簧 + 强制 `adaptive_fade` Squircle (`p=4`) Snell 折射（实时联动 Niri 窗口贴边归零）、扫描线圆角 `ext_background_effect_v1` 模糊 + 仅胶囊 `set_input_region` + `exclusive_zone = rail_w + margin`、被动 `node.passive=true` PipeWire FFT 与 8/8 无头 `--self-test`。

---

### 三、 Niri 配置、Portal 与生命周期脚本

- **`niri/config.kdl` & `niri/preview.kdl`**：
  - `niri/conf/layer-rules.kdl` 与 `niri/theme/theme.kdl` 统一覆盖 `^selandia-rail(-[a-z]+)?$`（全部 5 座悬浮岛）、`selandia-deck`、`selandia-ai`、`selandia-omniray`、`selandia-notifications`、`selandia-toast`、`selandia-osd`、`selandia-power`、`selandia-polkit`、`selandia-wallpaper`、`selandia-capture` 图层规则，并对敏感浮层启用 `block-out-from "screencast"` 录屏隐私遮蔽。
  - **机器本地配置与模板隔离**：`niri/monitor.kdl`、`niri/conf/display-settings.kdl`、`niri/conf/render-guard.kdl` 与 `niri/conf/xe-vrr-matches.conf` 均已被 `.gitignore` 取消追踪，仅提交硬件无关的 `*.example` 模板（`monitor.kdl.example`、`conf/display-settings.kdl.example`、`conf/render-guard.kdl.example`、`conf/xe-vrr-matches.conf.example`）；`niri/conf/input.kdl` 与 `niri-greeter.kdl` 默认光标主题为官方 `Adwaita`。
  - `niri/conf/render-guard.kdl`、`niri/conf/custom-binds.kdl`、`niri/conf/custom-window-rules.kdl`、`niri/conf/local.kdl` 四向物理隔离 (`optional=true`)，确保任何边缘配置缺失或受损均零交叉爆炸半径；`niri/preview.kdl` 禁用 `recent-windows` 规避嵌套预览 `Mod=Alt` 时的 `Alt+Tab` 冲突。
- **`portals/niri-portals.conf`**：显式固定 `org.freedesktop.impl.portal.FileChooser=gtk;`，确保无 Nautilus 的 `minimal` 安装同样拥有可用文件选择器。
- **`niri/scripts/`、`tools/`、`bootstrap.sh`、`control.sh`、`check.sh`**：
  - 全套 **10 个**纯 Bash/POSIX 脚本（含共享 GPU 拓扑分类库 **`tools/lib-gpu-topology.sh`**，被 `tools/niri-render-guard.sh` 与 `niri/scripts/gpu-run` 共同 `source`；`gpu-run` 对专有 NVIDIA PRIME offload 省略 `DRI_PRIME`），通过 `bash -n` 与 `shellcheck --severity=warning` 零警告门禁；`control.sh` 修复了 Bash 5.3 `patsub_replacement` 单元渲染问题并支持 `repair` 别名与扩展版 `print-cutover`（含 `zram-generator.conf.d/50-selandia.conf`、`99-selandia-studio.conf`、Bluetooth `Experimental = true`）。
- **Phase 0 + Phase 1 + Waves 2–12 + Phase 2 Milestone 1–2 演进与当前验证基线**：
  - 全仓 **`338` 个 `.rs` 文件**（`331` 非空 `crates/*/src`、`310` 生产文件、**`154` 条唯一键位**、**`0` `.py`**、**`0` `libddcutil`**）、GTK `>= 4.12` / Adw `>= 1.5` ABI 底线、全工作区 **`902` 项测试全绿**（`902 passed / 0 failed / 0 ignored`）；`check.sh --config`、`clippy -D warnings` 与 **8 端 `--self-test`（含 `selandia-stage` 8/8）**全绿。
  - **Phase 2 Milestone 2 实机接管总账（4K@160Hz，真实 `selandia-shell + selandia-stage` 联跑）**：`selandia-stage --role wallpaper` 自动接管静态壁纸并推送 `64×36` PBO `ColorFieldUpdated` 与 Niri 窗口贴边 `adaptive_fade=0.0`；`selandia-shell` 退隐 `unrealize` GTK4 壁纸后其 DMA-BUF 由 **`65.56 MiB → 1.75 MiB`（-97.3%）**，`selandia-stage` 仅占 **`1 FD / 32.00 MiB`**（`15.24 MiB Private_Dirty` / `5` 线程 / `0` 副卡 FD），**全系统 4K DMA-BUF 总账再腰斩至 `33.75 MiB`（`11 FDs`，较 Phase 0 前 `206.64 MiB` 下降 `-83.7%`）**；全系统 `Private_Dirty = 81.15 MiB`（双上下文过渡态，Milestone 3 迁移 Rail 后将进一步下探至 `~52–56 MiB`）。
  - **Waves 2–9 核心新增模块与体验闭环**：
    - **Quick Deck 2.0**：可折叠 PipeWire 单应用混音 (`per_app_mixer.rs`)、麦克风静音胶囊、MPRIS 2.0 进度条/多播放器/有界 CPU `MemoryTexture` (`LRU(4)`) 封面、`Instant` 零空转番茄钟/20-20-20 护眼计时 (`focus_timer.rs`) 同步至 Rail 环境胶囊。
    - **Smart Notifications 2.0**：模块化 `surfaces/notifications/{mod,grouping,otp_extract,dnd_schedule,tests}.rs`、应用折叠堆叠、双语 2FA/OTP 一键复制胶囊（UTF-8 `\u{3000}` 全角空白安全边界）、定时 DND 贪睡 + 静默时段手动覆盖锁存、一键静音应用；限宽/限行 Toast 绘制与有界 OTP 扫描将 Stage 3 `120–135 ms` 绘制阻塞降至 **`7.54 ms`**。
    - **Omni-Ray Power Modes 2.0 & 剪贴板 2.0**：`:` 350+ 双语表情/颜文字 (`omniray_emoji.rs`)、`;` 故障隔离片段 (`omniray_snippets.rs`)、`.` 有界异步 `$HOME` 文件快跳 (`power_modes.rs`)、`!` UID 过滤 `/proc` 进程管理、Unix 时间戳/时区求值、模糊窗口模式 (`Ctrl+W` 关闭)、剪贴板 2.0（`Ctrl+P` 固定、`All/Pinned/Text/Links/Images` 分类过滤、异步内联 `tesseract` 图片 OCR 与安全本地粘贴转换 `clipboard_ops.rs`），以及 `>` 命令面板（**21 项 OS 动作含 5 项桌面模式直切 + 88 项 Studio 设置项**）。
    - **动态色彩生态 2.0 & 桌面场景模式**：`.nyxtheme` 可移植主题包 (`theme_pack.rs`)、3 级 WCAG AAA + APCA `|Lc|` 对比度护盾、持久化 `hue_nudge_deg`/`chroma_scale`、`ColorFieldDamper` + 自适应 `edge_luma_p95` 遮罩、零网络本地时钟/NOAA 太阳昼夜调度 (`day_night_schedule.rs`，含手动覆盖锁存)、一键桌面模式（`desktop_modes.rs` + Home `modes_card.rs` + OSD + `selandia-rgb` 最佳努力联动）、壁纸防重复洗牌 `ShuffleDeck` (`shuffle_bag.rs`) 与 4 条验证通过的窗口规则启动模板 (`window_rules_ui.rs`)。
    - **Capture / Power / Lock / Greeter / RGB / CTL**：`selandia-capture` 悬浮贴图 (`pin_window.rs`) + 异步离线二维码/OCR (`qr_scan.rs`)；模块化 `surfaces/power/{mod,inhibitors,tests}.rs`（`/proc/uptime`、`systemd-inhibit` 横幅、UEFI 重启、3s 可取消倒计时）；`selandia-lock` (`media_status.rs`) 与 `selandia-greeter` (`power_badge.rs`) **双端移除未用 `gtk4`/`gdk4` 依赖改用 `gdk-pixbuf`（`0` `libgtk`/`libgdk-4` 链接）**；`selandia-rgb` Track 1B 动态同步与 `rgb mode`；`selandia-ctl` 直达子命令（`windows`/`commands`/`theme-toggle`/`night-light-toggle`/`mode`）、原生 `bash`/`fish`/`zsh` 补全 (`completions.rs`，由 `control.sh` 与 PKGBUILD 自动安装) 及 Wave 2–5 Monkey 探针。
  - **Wave 12 Stage-5 GL DMA-BUF 三步回收与主循环减负（`wayland_bridge.rs` / `theme_engine.rs` / `rail` / `ui_events.rs` / `ipc_dispatch.rs`）**：零 `unsafe`、`LOW` 优先级 `GdkGLContext` 瞬态切换 + 队列泵送回收 Mesa `dri2_wl` 滞留 `4 MiB` 弹窗及改尺寸 Rail `/dmabuf:` FD（非 GL 后端静默 no-op）；消除 `SetDockEdge`/`SetRailStyle` 双重条带重建、隐藏 `QuickDeck`/`NotificationDrawer` 急切重建与 `DesktopMode` 中间 OSD 闪烁。
  - **Wave 12 后 3 轮冷启隔离 Chaos Monkey 实测（连续 `11/11` 次 `passed=true`）**：确认轮 `3851 ops`、`p50=0.127 ms`、`p95=2.319 ms`、`p99=5.354 ms`、**`Stage 3 max=9.35 ms`**、**`Stage 5 p99=14.36 ms`**、**全局 `max=25.363 ms`**、`RSS delta=+11,600 KiB`、`FD delta=+2`（11 轮全部 `<= +4`）、`24/24` 畸形 IPC 与 `22/22` `OpenStudioCard` 探测通过、`0` GTK/Niri 警告、`0 B` stderr。

---

### 四、 持续维护铁律
1. **硬件零写死与通用 Arch 适配红线**：严禁写死宿主 CPU 核心布局、GPU PCI BDF、显示器接口名（如 `DP-6`）或用户名路径（`AGENTS.md` 规则 1）。
2. **无 `bindgen` / `cmake` 构建红线**：新增系统绑定保持纯 Rust `#[repr(C)]` FFI 或 `wayland-protocols*` crate。
3. **GTK 4.12 展平 CSS 零警告红线**：严禁引入浏览器专属 CSS 属性以及 GTK 4.16+ `var(--*)`/`color-mix()`/`:root`/`@media`；样式变更必须通过 `cargo test -p selandia-design` 的 `gtk4::CssProvider` **108 态 × 2 矩阵**零警告测试与 18 预设/8 动态变体 WCAG 对比度校验。
4. **纯净单语红线**：任何面向用户的文案均须通过 `selandia_design::tr(locale, zh, en)` 提供，并通过 `validate_single_language_copy` 的 `ZhCn` / `EnUs` 双模零违规测试。
5. **Niri KDL 校验门禁**：任何 `niri/**/*.kdl` 修改提交前必须通过 `niri validate -c niri/config.kdl` 与 `niri validate -c niri/preview.kdl`。
6. **高内聚模块化与分布式隔离红线**：严禁回流巨型上帝文件或跨文件耦合配置；新增系统能力必须拆分至专职模块并同步更新 [docs/FILE_MAP.md](docs/FILE_MAP.md) 与相关文档（`AGENTS.md` 规则 3）。
