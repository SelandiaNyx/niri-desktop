# NiriDesk · 架构演进与工程交接文档 (Handover)

> **工程治理与仓库地图**：改动代码或配置前请先阅读 [AGENTS.md](AGENTS.md)（三大最高工程准则）、[docs/FILE_MAP.md](docs/FILE_MAP.md)（全仓 14-Crate、模块化子系统与分布式故障隔离地图）、[docs/ROADMAP.md](docs/ROADMAP.md) 与 [CHANGELOG.md](CHANGELOG.md)。

## 原生 Rust + GTK4 空间桌面架构全景

### 一、 架构概览
NiriDesk 采用 **14 个纯 Rust 2024 Cargo 工作区 Crate（5 大核心库 + 9 个原生可执行组件）** 与 **纯 Bash 会话/生命周期脚本** 构建面向 **所有 `x86_64` Arch Linux 系发行版及任意硬件拓扑** 的 Wayland 原生空间桌面栈，运行于 **Arch Linux (`Niri >= 26.04`, `GTK >= 4.12` [参考校准机 `4.24`], `gtk4-layer-shell >= 1.0`, `libadwaita >= 1.5` [仅 Studio])**：

| 架构维度 | 原生工程实现 |
| :--- | :--- |
| 常驻桌面守护进程 | 双进程协同架构：`niridesk-shell`（GTK4 + Tokio 事件循环，默认 `UiGtkRendererPreference::VulkanFirst` + `StageUiResidencePolicy::BalancedResident`，支持 `EcoOnDemand` 30s 空闲深度回收与 `UltraLowLatency` 浮层保留；已移除冗余 `libadwaita` 链接、设 `MALLOC_ARENA_MAX=2`、惰性 `LRU(2)` CSS、无启动预热、隐藏浮层 `350ms` `unrealize`/`malloc_trim(0)` 回收，隐藏态 0% 硬件遥测轮询；通过 `systemd-run --user --scope --slice=app.slice` 隔离 Studio 与桌面应用）+ `niridesk-stage --role full`（零 GTK 单 `EGL/GLES 3.2` 光学舞台） |
| 快捷键 RPC 调度延迟 | **`< 0.5 ms`**（`niri/scripts/desktop` 直接 `exec` `niridesk-ctl`，8 字节帧头 `b"ND"` + 版本 + 编码 + 小端长度，`Bincode`/`Json` Unix Socket） |
| 侧栏布局与停靠形态 | **Spatial Glass v2 光学多段悬浮岛 `Spatial Rail`**（正式会话默认由 `niridesk-stage --role full` 经单边 `niridesk-stage-rail` 承载 5 岛与 `UnifiedSpine` 渲染、Pango/Cairo `dlopen` 文字图集、Hash 增量 HiDPI SNI 托盘图标槽与严格 Idle 0 FPS，接管后自动挂起并 `unrealize` GTK4 5 岛；Stage 退出/`--ephemeral`/`NIRIDESK_DISABLE_STAGE_RAIL=1` 时无缝自动回退至 GTK4 5 岛独立 Layer-Shell 表面），支持四向即时重排、滚轮工作区/音量直控、独立 `Layer::Overlay` `DBusMenu` 托盘右键菜单与无线电量状态 |
| 系统设置工作台 | **11 页 All-in-One Studio (`niridesk-studio`)**：`Home` 系统总览（含**新手 5 项就绪引导条 `onboarding_strip.rs`**、一键修复、`.pacnew` 横幅与 **一键桌面场景模式 `modes_card.rs`**）+ 10 大分段子标签控制域（含 EDID 三态选择器 `monitors_canvas.rs`、总览与手势 `niri_overview_gestures.rs`、双轨命名工作区 `named_workspaces_ui.rs`、Niri 26.04 动态投屏控制 `screencast_control.rs`、Domain 1「桌面 + 锁屏」双联预览 +「终端与外壳」、Domain 3 置顶 **`Fcitx5` 输入法工作台**、Domain 8 **AUR 助手引导 + 迁移助手**、**19 套** WCAG AAA 预设），`<60ms` 非阻塞呈现 + `Ctrl+K` / `--card` 子标签感知深跳转（`widgets=22,454`, `max_domain_min_w=706`, `jump_cards_audited = 101` / `99` 唯一卡片） |
| 命令面板与快捷联动 | **Omni-Ray `>` 命令与设置面板**（覆盖 **26 项即时 OS 动作** [含 Niri 26.04 投屏/总览与 5 项桌面模式直切] + **99 项 Studio 设置项**）、前缀模式（`:` 表情 / `;` 片段 / `.` 文件快跳 / `!` 进程 / 模糊窗口 `Ctrl+W` / 剪贴板 2.0）与 **Quick Deck 2.0 一键深跳转**，统一经 `OpenStudioCard` IPC 直达指定标签与卡片 |
| 界面语言体系 | `UiLocale::{ZhCn, EnUs}` 纯净单语实时切换（内建 `validate_single_language_copy` 编译/自检门禁） |
| 运行时包依赖 | 全仓 `*.py = 0`，核心依赖全部来自 Arch 官方仓库（0 必需 AUR 包，0 `bindgen`/`cmake` 构建依赖） |

---

### 二、 14-Crate 原生工作区职责边界

#### 核心库 Crate（5 个）

0. **`crates/niridesk-backdrop/`**（`v0.2.0` 新增）：零 GTK 共享 Cairo / Pango / GdkPixbuf 磨砂背景、3-pass 盒式模糊、三角 PDF 抖动、对比度光晕、居中排版与电池徽章渲染库，消除 `niridesk-lock` 与 `niridesk-greeter` ~1,611 行重复代码，并与 `niridesk-design` 严格隔离以防污染 `niridesk-stage`。

1. **`crates/niridesk-ipc/`**：
   - 基于 `$XDG_RUNTIME_DIR/niridesk-shell.sock`（`0600` 权限，陈旧套接字安全重绑）的 8 字节帧头（`[b'N', b'D', version, codec, len_le0..4]`，小端序 `u32` 长度上限 `8 MiB`，`Bincode` 启用 `.reject_trailing_bytes()` 拒收尾随垃圾字节，异步读取从 `64 KiB` 渐进扩容）双编码（`WireCodec::Bincode` 默认路径 + `WireCodec::Json` 调试兼容）RPC 与 `SubscribeEvents` 实时事件流；并在 `stage.rs` 定义零 `tokio` 的 `niridesk-stage` NDJSON 协议（含 `ClearWallpaper`、`SyncRailState`、`UploadTrayIcon`、`StageEvent::{RailAction, NeedTrayIcon}` 与 RFC 4648 base64 RGBA8 编解码）。
   - 定义 `UiLocale`、`DockEdge`、`RailStyle`（`FloatingIslands` 默认 / `UnifiedSpine`）、11 页 `StudioTab`（`Home` + 10 域，兼容 25+ 历史别名）、`ShellSurface`、扩展 `DaemonRequest`（含 `SetRailStyle { style, show_telemetry }`、`OpenStudioCard { tab, card_id }` 与 `is_valid_studio_card_id` `^[a-z0-9_-]{1,64}$` 校验、`ReloadTheme`、`SetDockEdge`、`SetLocale`、`ScreenRecordToggle`、`OcrCapture`、`SetClockTimezone`）及 `ShellStateSnapshot` 完整状态快照协议。
2. **`crates/niridesk-design/`**：
   - 定义 `ArchitecturalCrisp` (`48px`)、`SoftTactile` (`52px`)、`TechnicalChamfer` (`44px`) 三大几何原型与 **19 套深/浅双模预设（38 种组合，含低噪哑光 `dusk_material`「暮岚星蓝」）**。
   - 内置 IEC 61966-2-1 相对亮度与 WCAG AAA (`>= 7.0:1`) 二分对比度求解器、`apca.rs` (`0.0.98G-4g` 内部感知辅助)、`css_flatten.rs`（预乘 Alpha OKLab 静态展平为 **GTK 4.12 纯实色 CSS 方言**，0 `var(--*)`/0 `color-mix()`/0 `:root`/0 `@media`）、`color_field/`（`Wu + OKLab WSMeans` 五候选种子提取、OKLCH 测地阻尼与切镜检测、供 `niridesk-shell` 与 `niridesk-wallpaperd` 共用的 SHA-256 磁盘缓存与 8 情绪变体求解器）、光学中性霜环模式 (`#ffffff94` / `#101e247a`)、单语文案合规校验器 (`i18n::validate_single_language_copy`)、在 `GtkCssProvider` 实测通过 **114 态 × 2 矩阵** 与 **19 套极端毛玻璃对比度矩阵** **0 错误 0 警告** 的样式表生成器，以及防祖先/目标符号链接穿透的 **模块化 5 子模块 `writers/`（31 文件双极性事务级跨生态同步器 `write_cross_app_themes_pair`）**。
3. **`crates/niridesk-wayland/`**：
   - 纯 Rust Wayland 协议层（0 `bindgen` / 0 `cmake`）：`ext_data_control_manager_v1` / `zwlr_data_control_manager_v1` 剪贴板捕获与密码管理器隐私过滤、`zwp_virtual_keyboard_manager_v1` 终端感知自动粘贴、`zwlr_virtual_pointer_manager_v1`、`ext_idle_notifier_v1` v2、`zwp_idle_inhibit_manager_v1`、`zwlr_gamma_control_manager_v1` 色温 LUT、`ext_background_effect_manager_v1` 模糊，以及 `zwlr_screencopy_manager_v1` + `zxdg_output_manager_v1` 零子进程帧缓冲捕获。
4. **`crates/niridesk-sys/`**：
   - **Niri 26.04 原生 IPC 与 KDL 引擎 (`niri.rs`)**：直连 `$NIRI_SOCKET` 解析窗口/工作区/输出流、`NiriSnapshotManager` 与 `atomic_write_kdl_validated`。
   - **模块化系统运维与配置中心 (`system_ops/` 7 子模块)**：`kdl_and_prefs`、`notification_rules`、`gaming_and_affinity`（动态 CPU 拓扑 + Waydroid LXC cgroup v2 绑核 + MangoHud 4 预设）、`storage_and_packages`、`config_manager`（含 `60-niridesk-proxy.conf`、`61-niridesk-user-env.conf`、`52-niridesk-echo-cancel.conf`、`99-niridesk-studio.conf`、`99-niridesk-blacklist.conf` 在内的全 OS 三分类配置、符号链接逃逸防护与撤销）、`health_audit`（深化 Layer 6 `.pacnew`/`.pacsave` 与 Layer 7 6 态密钥环解锁诊断、Niri/会话隔离 drop-in 校验的 7 层体检 + 保留用户守卫的事务级出厂恢复）与 **`keyring_audit`**（基于 D-Bus `org.freedesktop.Secret.Service` / `Collection::Locked` 的 6 态密钥环诊断：`NotInstalled`/`ServiceInactive`/`LoginCollectionMissing`/`Locked`/`Unlocked`/`Indeterminate`，及与 Polkit 体检严格独立的 `/etc/pam.d/{greetd,greetd-greeter,passwd}` 幂等备份+Polkit 自动解锁修复）。
   - **模块化应用启动器与速算器 (`apps_and_store/` 11 模块)**：`desktop_scanner`、`frecency_rank`、`launch_spec`（通用多厂商 GPU 路由 + `AppLaunchProfile` 配方 + `app.slice` 启动）、`omniray_colors`、`omniray_eval`、`state_store` 与 4 个测试模块。
   - **底层安全与特权边界原语 (`fs_safe.rs` & `polkit.rs`)**：`fs_safe.rs` 提供 `getpwuid_r` 可信用户/家目录查询、严格 XDG 目录解析、`0o700` 私有目录校验、`O_NOFOLLOW`/`create_new` 原子写入与 PNG/JPEG/WebP 魔数校验；`polkit.rs` 提供 `env_clear()` 清洗环境变量的 `pkexec` 封装、统一 `PkexecError` 区分取消/失败/超时，以及带超时杀除和字节上限的同步/异步子进程捕获。
   - **模块化软件商店与网络防线 (`app_store_and_netsec/` 6 模块)**：`catalog_store`（6 大类 77 款主流 Arch/AUR 精选应用，保留原始软件名、`Yazi` 归类至文件与办公）、`repo_upgrade`（实时仓/AUR 搜索 + **38 项核心包护盾 `PROTECTED_CORE_PACKAGES`** + Snapper 预快照安全滚更）、`firewall_ports`（`ss -H -tulpn` + UFW/firewalld 增删含 `--remove-port`）、`account_greeter`（`chsh` + `greetd` 壁纸同步）与单元测试。
   - **模块化壁纸与创意工坊引擎 (`wallpaper_engine/` 9 核心模块 + 4 测试模块)**：协同原生 `niridesk-wallpaperd` NDJSON IPC (`wallpaperd_client`)、`mpvpaper` JSON IPC 自动回退 (`mpv_ipc` + `external_backends`) 与 `linux-wallpaperengine`，支持逐输出覆盖 (`outputs.<connector>`)、Niri `>= 92%` 遮挡暂停、智能静音与播完 `VideoEof` 切歌。
   - **全系统底层子系统后端群**：
     - `flatpak_containers.rs`（Flatseal 风格 `flatpak override --user` 沙箱治理、Live Docker/Podman 容器生命周期与 80 行日志、Waydroid Android 应用启动器）；
     - `device_tree.rs`（零子进程 PCIe/IOMMU & USB 硬件拓扑、零 PII 脱敏诊断报告生成、`app_launch_profiles.json` 单应用启动配方）；
     - `arch_mirrors_bundle.rs` & `aur_onboarding.rs` & `fcitx5_manager.rs` & `terminal_config.rs`（Arch mirrorlist 延迟测速 + 5 地区 HTTPS 预设、AUR 助手 `paru-bin`/`yay-bin` 新手引导与 AUR RPC v5 过期/移出包迁移、官方 Arch Fcitx5 套装 Polkit 一键安装与全功能无损配置/Electron Wayland IME 隔离区块、多终端 Alacritty/Foot/Kitty/Ghostty/WezTerm 默认切换与独立覆写文件治理、隔离 `61-niridesk-user-env.conf` 会话环境、防 Tar-Slip 便携 `.tar.gz` 迁移包导出/预览/导入）；
     - `resource_io.rs`（零子进程 `/proc/net/dev` & `/proc/diskstats` 吞吐/IOPS 采样与单进程 Disk I/O、有界 FD/Socket 检视）；
     - `hardware.rs` & `hardware_control.rs` & `deep_kernel.rs` & `wireless_battery.rs`（通用多厂商 GPU/APU/CPU 动态枚举含 **`amdgpu` `drm-engine-*`/`gpu_busy_percent`/`pp_dpm_sclk` 与有界 `nvidia-smi` 800ms/8KiB 回退**、实时 `sched_ext`/`scx`、PCIe/ReBAR/VA-API/Vulkan、`hwmon` 风扇温度矩阵、USB 防休眠、电池上限、`logind` **`50-niridesk-power.conf`**、隔离 ZRAM **`/etc/systemd/zram-generator.conf.d/50-niridesk.conf`**、多源无线电量与 **Polkit 安装仅鼠标 HID 的 `65-niridesk-rgb.rules`**）；
     - `arch_maintenance.rs` & `kernel_tunables.rs` & `systemd_ctrl.rs` & `timers_smart.rs` & `process_ctrl.rs`（`.pacnew` 扫描合并、`/proc/modules` 与 `modules-load.d`/`modprobe.d`、ZRAM/THP/sysctl、Systemd 服务与定时器、SMART/只读 `fstab`）；
     - `audio.rs` & `audio_guard.rs` & `audio_profiles.rs` & `brightness.rs` & `desktop_appearance.rs` & `input_devices.rs` & `net_control.rs` & `net_advanced.rs` & `window_rules.rs` & `system_identity.rs` & `autostart.rs` & `dbus_services.rs` & `sni_tray.rs` & `ai.rs` & `capture.rs` & `db.rs` & `pam.rs` & `telemetry.rs`。

#### 原生桌面与系统组件 Crate（9 个可执行组件）

5. **`crates/niridesk-shell/`**：
   - 统一 `org.niridesk.Shell` 空间守护进程，将调度核、后端桥与交互表面全面模块化：
     - `src/backend/`（7 模块）：`mod`、`dbus_bridge`、`audio_brightness`、`telemetry_workers`、`wallpaper`、`launchers`（`systemd-run --user --scope --slice=app.slice` Studio 隔离与 `--tab`/`--card` 传递）与 `tests`。
     - `src/daemon/`（9 模块）：`mod`、`surfaces_lifecycle`（帧时钟感知延迟 offscreen unmap `surface_is_frame_preparing`/`pending_unmaps` + next-idle `wl_region` 掩码 + 策略驱动 `unrealize` + `open_studio_card`）、`stage_rail_bridge`（`StageRailState` 去重同步、FNV-1a Hash 增量 HiDPI SNI 图标渲染与 `UploadTrayIcon`、17 项 `StageRailAction` 分发、`StageUiResidencePolicy::EcoOnDemand` 30s 深度回收）、`theme_engine`、`domain_pipelines`、`ui_events`、`ipc_dispatch`、`runtime` 与 `tests`。
     - `src/surfaces/`：模块化 `rail/`（11 模块，含 `islands.rs` 5 岛原生悬浮侧栏/Stage 接管挂起回退、`tooltip_pill.rs` **`200ms` 双行语义悬停软件识别胶囊** [与 GTK4 回退层 100% 同步] 及 `sni_tray_ui.rs::present_standalone_menu` 独立 `Layer::Overlay` `DBusMenu` 浮层）、`quick_deck/`（8 模块）、`omniray/`（6 模块，含 `>` 命令面板 21 OS 动作 + 96 Studio 设置项）、`ai_drawer/`（5 模块，含 `gio::spawn_blocking` 离主线程脱敏诊断芯片），以及 `notifications`、`osd`、`toast`、`power`、`polkit`、`wallpaper`。
6. **`crates/niridesk-studio/`**：
   - `org.niridesk.Studio`（显示器自适应浮动窗口 `960×640..1280×840`，默认 `1280×840`，`niri/conf/windows.kdl` 动态放行尺寸），涵盖 `Home` 总览（含新手 5 项就绪引导条 `home-onboarding`）+ 10 大全模块化控制域目录（`src/domains/*`），统一采用三层表面层级（`.nd-domain-card` -> 无边框发丝线 `.nd-list`/`.nd-row`、多列 `.nd-tile`、内凹 `.nd-inset`）、`build_domain_frame` 单行 Context Bar、`build_segmented` 1-of-N 分段单选与 `GtkRevealer` 渐进折叠 `build_disclosure`（保持完整父子链供 `Ctrl+K` 自动展开与单语审计），并通过 `--self-test` 锁定全 11 域双语横向最小宽预算（`max_domain_min_w = 706px <= 728px`）与 `96` 项深跳转锚点。
7. **`crates/niridesk-ctl/`**：
   - `current_thread` Tokio + `Bincode` `<0.5ms` 命令行控制器，支持全部 11 页 `StudioTab`、`rail-style` (`bar-style`) 与 `studio <tab> --card <id>` 深跳转、25+ 兼容别名以及 `ai`、`ocr`、`record`、`dock-edge`、`locale`、`theme-reload`、`lock` 兜底；压测套件已模块化拆分至 **`src/monkey/`（10 子模块：`mod`、`types`、`helpers`、`malformed_ipc`、`stage1_surfaces`、`stage2_input`、`stage3_dbus_sni`、`stage4_clipboard`、`stage5_themes_edges`、`tests`）**，新增 **Stage 1B**（`24` 项畸形 IPC 帧头/尾随字节探测 + `22` 项 `OpenStudioCard` ID 校验探测）与 **Stage 5A**（`FloatingIslands <-> UnifiedSpine` × 4 `DockEdge` × `show_telemetry` 矩阵）。
8. **`crates/niridesk-lock/`**：
   - 原生 `ext-session-lock-v1` + `wp-fractional-scale-v1` + 三缓冲 `wl_shm` + Cairo/Pango + `libxkbcommon` + `libpam` 4K 会话锁，支持 `zh_CN` / `en_US` 纯净单语日期与提示、`prctl(PR_SET_DUMPABLE, 0)`、密码内存清零、`PAM_SERVICE_CANDIDATES` 三级回退以及 `--self-test` / `--render-preview`。
9. **`crates/niridesk-wallpaperd/`**：
   - 原生 `zwlr_layer_shell_v1` (`namespace="niridesk-wallpaper"`) + 直连 `libmpv` FFI + `EGL 1.5` / `GLES 3.2` 300ms GPU 交叉淡入动态壁纸守护进程，经 `$XDG_RUNTIME_DIR/niridesk-wallpaperd.sock` NDJSON IPC 控制并原生推送 `video_eof` 播完切换事件。
10. **`crates/niridesk-greeter/`**：
    - 原生 Wayland `greetd` 登录管理器界面，复用 `niridesk-lock` 磨砂玻璃与单语引擎，无常规账号时安全回退至纯输入用户名模式 (`DEFAULT_GREETER_USER = ""`)。
11. **`crates/niridesk-capture/`**：
    - 原生 `zwlr_screencopy_manager_v1` 全屏冻结截图、12px Niri 窗口磁吸、8× 放大镜取色、10 种矢量标注/脱敏与离线 Tesseract OCR 套件。
12. **`crates/niridesk-rgb/`**：
    - 零常驻纯 Rust Linux `hidraw` 主板 ARGB (`0cf2:7750` / `0416:5021`) 与 Razer DeathAdder V3 HyperSpeed (`1532:00c5` 无线 / `1532:00c4` 有线) 控制器；`65-niridesk-rgb.rules` 将 `1532:*` `uaccess` ACL 严格收束至鼠标 HID 接口 (`bInterfaceClass=03 / SubClass=01 / Protocol=02`)，避免暴露键盘原始 HID，缺硬件时零错误安全跳过。
13. **`crates/niridesk-stage/`（Phase 2 Milestone 1–3 光学舞台：静态壁纸 + 单边光学 `Spatial Rail` 全接管）**：
    - 零 GTK4 / 零 `libadwaita` / 零 `libmpv` / 零 `gdk-pixbuf` / 零 `libglycin` / 零 `tiny-skia` 的 **`1.7 MiB`** 单 `EGL 1.5 / GLES 3.2` 原生 Wayland 光学舞台进程（支持 `--role wallpaper|full` 与 `$XDG_RUNTIME_DIR/niridesk-stage.sock` 零 `tokio` 非阻塞 NDJSON IPC 服务，运行时 `dlopen` `libpng16`/`libturbojpeg`/`libwebp` 与 Pango/Cairo `512×512` LRU 文字图集 + 5×7 ASCII 回退）：内置 `main_device` 显式验卡（0 副卡打开）、强制 `eglSwapInterval(0)` + 每表面 `wl_surface::frame` 严格事件驱动 **Idle 0 FPS** 调度（实机 4K 5 秒静置 `0` CPU ticks）、4K 静态壁纸 + 单紧贴边栏光学 `Spatial Rail`（命名空间 `niridesk-stage-rail` 规避 Niri 岛间透明缝隙双模糊、`FloatingIslands`/`UnifiedSpine` × 4 向停靠、48 槽 Hash 增量 HiDPI 品牌/应用/Symbolic/SNI 图标纹理槽缓存、全指针/滚轮交互回传、`ClearWallpaper` 保持 Rail 存活）、1/4 Dual-Kawase 模糊 + `64×36` 异步 PBO `ColorFieldUpdated` 推送、解析弹簧 + 强制 `adaptive_fade` Squircle (`p=4`) Snell 折射（Niri 窗口贴边严格归 `0.0`）、被动 `node.passive=true` PipeWire FFT 与 **9/9** 无头 `--self-test`。
    - **⚠️ 多显示器 Per-Output 架构搁置说明（Deferred · 待物理副屏硬件）**：当前 `niridesk-stage` 仍为单静态壁纸表面 + 单 Rail 表面（创建 Layer Surface 时 `wl_output = None`）。面向异构刷新率/分数 DPI 双屏的完整 `OutputManager`（逐屏独立 `Layer::Background` / `wp_fractional_scale_v1` / 独立帧回调 / Rail `Primary|Focused|All` 策略 / 物理热插拔冒烟）**当前因无第二台物理显示器可验证，已明确置为搁置（Deferred / Unverified）状态**，待具备真实双屏硬件后再实施与实机验收。

---

### 三、 Niri 配置、Portal 与生命周期脚本

- **`niri/config.kdl` & `niri/preview.kdl`**：
  - `niri/conf/layer-rules.kdl` 与 `niri/theme/theme.kdl` 统一覆盖 `^niridesk-rail(-[a-z]+)?$`（全部 5 座悬浮岛）、`niridesk-deck`、`niridesk-island`、`niridesk-ai`、`niridesk-omniray`、`niridesk-notifications`、`niridesk-toast`、`niridesk-osd`、`niridesk-power`、`niridesk-polkit`、`niridesk-wallpaper`、`niridesk-capture` 图层规则，并对敏感浮层启用 `block-out-from "screencast"` 录屏隐私遮蔽；`niri/conf/binds/media-system.kdl` 绑定 `Mod+M` 直切灵动岛。
  - **机器本地配置与模板隔离**：`niri/monitor.kdl`、`niri/conf/display-settings.kdl`、`niri/conf/render-guard.kdl` 与 `niri/conf/xe-vrr-matches.conf` 均已被 `.gitignore` 取消追踪，仅提交硬件无关的 `*.example` 模板（`monitor.kdl.example`、`conf/display-settings.kdl.example`、`conf/render-guard.kdl.example`、`conf/xe-vrr-matches.conf.example`）；`niri/conf/input.kdl` 与 `niri-greeter.kdl` 默认光标主题为官方 `Adwaita`。
  - `niri/conf/render-guard.kdl`、`niri/conf/custom-binds.kdl`、`niri/conf/custom-window-rules.kdl`、`niri/conf/local.kdl` 四向物理隔离 (`optional=true`)，确保任何边缘配置缺失或受损均零交叉爆炸半径；`niri/preview.kdl` 禁用 `recent-windows` 规避嵌套预览 `Mod=Alt` 时的 `Alt+Tab` 冲突。
- **`portals/niri-portals.conf`**：显式固定 `org.freedesktop.impl.portal.FileChooser=gtk;`，确保无 Nautilus 的 `minimal` 安装同样拥有可用文件选择器。
- **`niri/scripts/`、`tools/`、`bootstrap.sh`、`control.sh`、`check.sh`**：
  - 全套 **10 个**纯 Bash/POSIX 脚本（含共享 GPU 拓扑分类库 **`tools/lib-gpu-topology.sh`**，被 `tools/niri-render-guard.sh` 与 `niri/scripts/gpu-run` 共同 `source`；`gpu-run` 对专有 NVIDIA PRIME offload 省略 `DRI_PRIME`），通过 `bash -n` 与 `shellcheck --severity=warning` 零警告门禁；`control.sh` 修复了 Bash 5.3 `patsub_replacement` 单元渲染问题并支持 `repair` 别名与扩展版 `print-cutover`（含 `zram-generator.conf.d/50-niridesk.conf`、`99-niridesk-studio.conf`、Bluetooth `Experimental = true`）。
- **Phase 0 + Phase 1 + Waves 2–12 + Phase 2 Milestone 1–3 演进与当前验证基线**：
  - **`v0.2.0` 验证基线（2026-12-22）**：全仓 **`388` 个 `.rs` 文件**（`380` 非空 `crates/*/src`、`347` 生产文件、**`155` 条唯一键位**、**`0` `.py`**、**`0` `libddcutil`**）、GTK `>= 4.12` / Adw `>= 1.5` ABI 底线、全工作区 **`1,014` 项测试全绿**（`1014 passed / 0 failed / 0 ignored`）；`check.sh --config`（含 `niri/conf/workspaces.kdl`）、`clippy -D warnings`、严格 `ldd` 零污染门禁、**8 端 `--self-test`**（含 `niridesk-stage` 9/9 与 `niridesk-studio` 19 预设 / 152 CSS / 22,454 控件 / 11,403 双语字符串 / `max_domain_min_w=706` / 101 跳转锚点）全绿。
  - **`v0.2.0` 3 轮无头隔离 Chaos Monkey（`gamescope --backend headless -W 1920 -H 1080 -r 240` + `ENABLE_GAMESCOPE_WSI=0` + 嵌套 `niri/preview.kdl` + 私有 `dbus-run-session`，宿主后台仍有 Waydroid `libili.azurlane` 约 `65%` CPU 负载）**：`3,863 ops`、`9.757 s`、`p50=0.165 ms`、`p95=4.487 ms`、`p99=7.995 ms`、`Stage 1..5` 全部 `passed=true`、`RSS delta=+6,148 KiB`、`FD delta=+0`、`24/24` 畸形 IPC、`25/25` `OpenStudioCard`、`CastClearTarget` + `ToggleOverview` 探针、`wayland_keyboard_gate=true`、`0 B` stderr、`0` GTK/Niri 警告。`prof8` 逐 RPC 画像证实全部 `SetRailStyle`/`SetDockEdge`/`ReloadTheme`/`ThemeCycleStep` 均 `<= 4.1 ms`；唯一峰值 `max=79.980 ms` 发生在 `DesktopMode(eco)` 重建 `unrealize` 后 `niridesk-osd` 的 Vulkan swapchain 时（受后台 `libili.azurlane` GPU 负载拉长）。
  - **`v0.2.0` 实机联合进程审计**：`niridesk-shell` PID `146521`（`PSS=72.38 MiB`、`Private_Dirty=50.83 MiB`、`dmabuf_fds=0`、`ping=0.119 ms`）+ `niridesk-stage --role full` PID `146547`（`PSS=32.07 MiB`、`Private_Dirty=21.85 MiB`、`dmabuf_fds=5`、仅主卡 `/dev/dri/renderD129`、启动期 5s `2` ticks / 稳态 `1` tick），合并 **`PSS=104.45 MiB`**、`journalctl` 0 警告。
  - **2026-12-22 All-in-One Studio 新手闭环与状态栏双行识别升级（Hydrogen 前端 + Helium 后端）**：新增 `aur_onboarding.rs`（`paru-bin`/`yay-bin` 引导、5 地区 HTTPS 镜像预设与 AUR RPC v5 过期/移出包迁移）、`fcitx5_manager.rs` + 置顶 `fcitx5_studio.rs`（官方 Arch 拼音/Rime 一键装好 + 精细设置 + `bootstrap.sh` 无损起步 `profile`）、`terminal_config.rs` + Domain 1 第 5 子标签 `terminal_studio.rs`（跨 Alacritty/Foot/Kitty/Ghostty/WezTerm + 实时预览 + 隔离覆写）、Home 5 项自动折叠新手就绪引导条 `onboarding_strip.rs`，以及 `sni_tray.rs` 异步 PID/`/proc` 识别 + `tooltip_pill.rs` `200ms` 双行语义悬停胶囊（并顺带修复 `stage_rail_bridge.rs` 中重复推送 `telem_{cpu,gpu,mem}` 图标槽的既有缺陷）。
  - **2026-12-21 状态栏 Instrument Strip 遥测重构（Opus 5.5 设计 + Flash 执行）+ 进程内 `librsvg-2.so.2` SVG 光栅化快速通道后 3 轮无头隔离 Chaos Monkey（`gamescope --backend headless -r 240` + 嵌套 `niri/preview.kdl` + 私有 `dbus-run-session`，`passed=true`）**：`3,856 ops`、`9.121 s`、`p50=0.127 ms`、`p95=4.180 ms`、`p99=8.101 ms`、**全局 `max=48.377 ms`**、`RSS delta=+8,200 KiB`、`FD delta=+0`、**`19/19` 预设（含 `dusk_material`，`114` 次热切）**、`24/24` 畸形 IPC 与 `22/22` `OpenStudioCard` 探测通过、`0 B` stderr、`0` GTK/Niri 警告。
  - **Phase 2 Milestone 3 实机接管总账（4K@160Hz `DP-6` `1.25×`，真实 `niridesk-shell + niridesk-stage --role full` 联跑，`niridesk-wallpaperd` 未运行）**：
    - `niridesk-stage --role full`（`1.7 MiB`，48 槽 HiDPI 品牌/应用/Symbolic/SNI 图标缓存 + Niri `ext_background_effect_v1` 真实时窗口毛玻璃）统一接管 `niridesk-wallpaper` + 单边光学 `niridesk-stage-rail`（`swap_interval = 0`、`main_device_matches = true`、仅绑定主卡 `/dev/dri/renderD129`、0 副卡 FD、`5s` 空闲 `0` CPU ticks）：`PSS = 32.84 MiB`、`Private_Dirty = 24.30 MiB`、`DMA-BUF = 3 (36.00 MiB)`（4K 壁纸 `32 MiB` + 单边 Rail `2×2 MiB`）。
    - `niridesk-shell`（默认 `UiGtkRendererPreference::VulkanFirst` + `StageUiResidencePolicy::BalancedResident`）在 Stage 接管后挂起并 `unrealize` 全部 5 座 GTK4 Rail 岛与 GTK4 壁纸：`PSS = 65.47 MiB`（较 M2 `98.49 MiB` `-33.5%`）、`Private_Dirty = 45.28 MiB`（较 M2 `73.54 MiB` `-38.4%`）、**`DMA-BUF = 0 (0.00 MiB)`**（较 M2 `7 FDs` 降为 `0`）。
    - **全系统合并总账（`niridesk-shell + niridesk-stage`）**：**`PSS = 98.31 MiB`**（较 M2 `119.13 MiB` `-17.5%`）、**`Private_Dirty = 69.58 MiB`**（较 M2 `89.14 MiB` `-21.9%`）、**`DMA-BUF = 3 FDs (36.00 MiB)`**（较 M2 `8 FDs` `-62.5%`）。
  - **Phase 2 Milestone 3 3 轮冷启隔离 Chaos Monkey（默认 `VulkanFirst`，连续 2 轮 `passed=true`）**：确认轮 `3852 ops`、`7.83 s`、`p50=0.105 ms`、`p95=2.229 ms`、`p99=6.937 ms`、**`Stage 5 p99=24.21 ms`**、**全局 `max=47.204 ms`**、`RSS delta=+4,648 KiB`、`FD delta=+0`、`24/24` 畸形 IPC 与 `22/22` `OpenStudioCard` 探测通过、`0` GTK/Niri 警告、`0 B` stderr。
  - **Waves 2–9 核心新增模块与体验闭环**：
    - **Dynamic Island 灵动岛媒体胶囊 (`niridesk-island`, `Mod+M`)**：模块化 `surfaces/dynamic_island/{mod,tests}.rs` + 共享 `surfaces/mpris_shared.rs`；同时升级 `niridesk-stage` 光学侧栏与 GTK4 兜底侧栏中央媒体胶囊（`Playing`/`Paused`/`Stopped` 全态保留并带 `2px` 底部进度微条），支持点击固定展开 / `180ms` 悬停展开（`550ms` 悬停转固定防误关窗）、中键播放/暂停、可拖拽进度条 + MPRIS `Seeked` D-Bus 实时同步、**播放中显示 `±15s` 快退/快进 vs 暂停/播完后自动切换上一首/下一首**，以及 `Space`/`←`/`→`/`Esc` 快捷键与失焦自动收起；`niridesk-ctl island` 与三端 Shell 补全同步覆盖。
    - **Windows 风格分组树状任务管理器 (`niridesk-sys/process_tree.rs` + `niridesk-studio/task_manager_tree.rs`)**：`ProcessSampler` 新增零额外开销 `ppid`、`cgroup` 与用户态 `/proc/<pid>/smaps_rollup` 真实按比例内存 PSS 采样（特权进程优雅降级 `VmRSS`）；5 阶段并查集引擎跨 cgroup scope（含 `app-*-<pid>.scope` + `run-p<pid>-*.scope` 跨 scope 根 PID 桥接与 Steam 独立游戏 scope 隔离）、Waydroid 容器、`.desktop` 身份与 `PPid` 链将多进程软件聚合为可展开树，直接展示真实总 CPU/内存/DRM GPU 占用并支持整组绑核/暂停/恢复/安全终止及一键切换平铺视图。
    - **Quick Deck 2.0**：可折叠 PipeWire 单应用混音 (`per_app_mixer.rs`)、麦克风静音胶囊、MPRIS 2.0 进度条/多播放器/共享 `mpris_shared.rs` 有界 CPU `MemoryTexture` (`LRU(4)`) 封面、`Instant` 零空转番茄钟/20-20-20 护眼计时 (`focus_timer.rs`) 同步至 Rail 环境胶囊。
    - **Smart Notifications 2.0**：模块化 `surfaces/notifications/{mod,grouping,otp_extract,dnd_schedule,tests}.rs`、应用折叠堆叠、双语 2FA/OTP 一键复制胶囊（UTF-8 `\u{3000}` 全角空白安全边界）、定时 DND 贪睡 + 静默时段手动覆盖锁存、一键静音应用；限宽/限行 Toast 绘制与有界 OTP 扫描将 Stage 3 `120–135 ms` 绘制阻塞降至 **`7.54 ms`**。
    - **Omni-Ray Power Modes 2.0 & 剪贴板 2.0**：`:` 350+ 双语表情/颜文字 (`omniray_emoji.rs`)、`;` 故障隔离片段 (`omniray_snippets.rs`)、`.` 有界异步 `$HOME` 文件快跳 (`power_modes.rs`)、`!` UID 过滤 `/proc` 进程管理、Unix 时间戳/时区求值、模糊窗口模式 (`Ctrl+W` 关闭)、剪贴板 2.0（`Ctrl+P` 固定、`All/Pinned/Text/Links/Images` 分类过滤、异步内联 `tesseract` 图片 OCR 与安全本地粘贴转换 `clipboard_ops.rs`），以及 `>` 命令面板（**21 项 OS 动作含 5 项桌面模式直切 + 89 项 Studio 设置项**）。
    - **动态色彩生态 2.0 & 桌面场景模式**：`.ndtheme` 可移植主题包 (`theme_pack.rs`)、3 级 WCAG AAA + APCA `|Lc|` 对比度护盾、持久化 `hue_nudge_deg`/`chroma_scale`、`ColorFieldDamper` + 自适应 `edge_luma_p95` 遮罩、零网络本地时钟/NOAA 太阳昼夜调度 (`day_night_schedule.rs`，含手动覆盖锁存)、一键桌面模式（`desktop_modes.rs` + Home `modes_card.rs` + OSD + `niridesk-rgb` 最佳努力联动）、壁纸防重复洗牌 `ShuffleDeck` (`shuffle_bag.rs`) 与 4 条验证通过的窗口规则启动模板 + 运行中 Niri 窗口一键取样 (`window_rules_ui.rs`)。
    - **Capture / Power / Lock / Greeter / RGB / CTL**：`niridesk-capture` 悬浮贴图 (`pin_window.rs`) + 异步离线二维码/OCR (`qr_scan.rs`)；模块化 `surfaces/power/{mod,inhibitors,tests}.rs`（`/proc/uptime`、`systemd-inhibit` 横幅、UEFI 重启、3s 可取消倒计时）；`niridesk-lock` (`media_status.rs`) 与 `niridesk-greeter` (`power_badge.rs`) **双端移除未用 `gtk4`/`gdk4` 依赖改用 `gdk-pixbuf`（`0` `libgtk`/`libgdk-4` 链接）**；`niridesk-rgb` Track 1B 动态同步与 `rgb mode`；`niridesk-ctl` 直达子命令（`windows`/`commands`/`theme-toggle`/`night-light-toggle`/`mode`）、原生 `bash`/`fish`/`zsh` 补全 (`completions.rs`，由 `control.sh` 与 PKGBUILD 自动安装) 及 Wave 2–5 Monkey 探针。
  - **Wave 12 Stage-5 GL DMA-BUF 三步回收与主循环减负（`wayland_bridge.rs` / `theme_engine.rs` / `rail` / `ui_events.rs` / `ipc_dispatch.rs`）**：零 `unsafe`、`LOW` 优先级 `GdkGLContext` 瞬态切换 + 队列泵送回收 Mesa `dri2_wl` 滞留 `4 MiB` 弹窗及改尺寸 Rail `/dmabuf:` FD（非 GL 后端静默 no-op）；消除 `SetDockEdge`/`SetRailStyle` 双重条带重建、隐藏 `QuickDeck`/`NotificationDrawer` 急切重建与 `DesktopMode` 中间 OSD 闪烁。
  - **Wave 12 后 3 轮冷启隔离 Chaos Monkey 实测（连续 `11/11` 次 `passed=true`）**：确认轮 `3851 ops`、`p50=0.127 ms`、`p95=2.319 ms`、`p99=5.354 ms`、**`Stage 3 max=9.35 ms`**、**`Stage 5 p99=14.36 ms`**、**全局 `max=25.363 ms`**、`RSS delta=+11,600 KiB`、`FD delta=+2`（11 轮全部 `<= +4`）、`24/24` 畸形 IPC 与 `22/22` `OpenStudioCard` 探测通过、`0` GTK/Niri 警告、`0 B` stderr。

---

### 四、 持续维护铁律
1. **硬件零写死与通用 Arch 适配红线**：严禁写死宿主 CPU 核心布局、GPU PCI BDF、显示器接口名（如 `DP-6`）或用户名路径（`AGENTS.md` 规则 1）。
2. **无 `bindgen` / `cmake` 构建红线**：新增系统绑定保持纯 Rust `#[repr(C)]` FFI 或 `wayland-protocols*` crate。
3. **GTK 4.12 展平 CSS 零警告红线**：严禁引入浏览器专属 CSS 属性以及 GTK 4.16+ `var(--*)`/`color-mix()`/`:root`/`@media`；样式变更必须通过 `cargo test -p niridesk-design` 的 `gtk4::CssProvider` **114 态 × 2 矩阵**零警告测试与 19 预设/8 动态变体 WCAG 对比度校验。
4. **纯净单语红线**：任何面向用户的文案均须通过 `niridesk_design::tr(locale, zh, en)` 提供，并通过 `validate_single_language_copy` 的 `ZhCn` / `EnUs` 双模零违规测试。
5. **Niri KDL 校验门禁**：任何 `niri/**/*.kdl` 修改提交前必须通过 `niri validate -c niri/config.kdl` 与 `niri validate -c niri/preview.kdl`。
6. **高内聚模块化与分布式隔离红线**：严禁回流巨型上帝文件或跨文件耦合配置；新增系统能力必须拆分至专职模块并同步更新 [docs/FILE_MAP.md](docs/FILE_MAP.md) 与相关文档（`AGENTS.md` 规则 3）。
