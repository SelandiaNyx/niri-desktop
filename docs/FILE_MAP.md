# NiriDesk · 全仓库文件职责与分布式故障隔离地图 (`FILE_MAP.md`)

> **导航入口**：本文档遵循 [../AGENTS.md](../AGENTS.md) **规则 1 / 2 / 3** 编写，面向初次接手本项目的人类开发者与 AI 代理，提供全仓库目录结构、13 个 Rust Crate（重点覆盖 `niridesk-sys`、`niridesk-stage` 与 `niridesk-studio` `Home` + 10 大控制域）、分布式 Niri KDL 配置树、User/System Drop-in 模板，以及**分布式故障爆炸半径隔离矩阵**的权威地图。
> 关联文档：[README.md](../README.md) · [ARCHITECTURE.md](ARCHITECTURE.md) · [GPU_MONITORING.md](GPU_MONITORING.md) · [INSTALL.md](INSTALL.md) · [MAINTENANCE.md](MAINTENANCE.md)

---

## 1. 顶层脚本、构建清单与治理文档

| 路径 | 职责与边界 | 关键约束 / 安全红线 |
| :--- | :--- | :--- |
| `AGENTS.md` | 项目最高工程准则（规则 1：全 `x86_64` Arch 系与任意硬件通用适配；规则 2：All-in-One Studio 统一控制中枢；规则 3：高内聚模块化、分布式配置隔离与完备注释文档） | 所有改动提交前必查三项自检 |
| `Cargo.toml` / `Cargo.lock` | 13-Crate Rust 2024 Workspace 定义与离线锁文件（`gtk4/gdk4 v4_12`、`libadwaita v1_5`、`gtk4-layer-shell 0.9.0` 最低 ABI 底线；含 `[profile.dev]` `line-tables-only`/`unpacked`、`[profile.release.package.niridesk-studio] opt-level = "s"` 与 `[profile.release-fast]` 增量档位） | 禁止引入需要 `bindgen`/`cmake` 的重型构建依赖；不添加 `.cargo/config.toml` 或外部 `lld` 依赖 |
| `bootstrap.sh` | **从最小化 Arch Linux 一键直达完整桌面引导安装器**（支持交互 4 档套装选择及 `--profile minimal\|desktop\|gaming\|creator`、`--yes`、`--dry-run`、`--no-greeter`、`--no-reboot`、`--no-packages`、`--offline`）：动态探测 CPU 微码与 Intel/AMD/NVIDIA 显卡驱动、自动启用 `[multilib]`、完整 `pacman -Syu --needed` 安装桌面/中文输入法/常用 GUI 软件、编译安装全套 Rust 二进制与用户态配置、自动检测 `>= 96 kHz` USB 声卡生成防爆音护盾、并安全部署 `greetd`/udev/THP/ZRAM/`sysctl`/`UFW` 与系统服务 | 严禁 `pacman -Sy <pkg>`；完整保留宿主既有 ZRAM/UFW 配置；支持 `--dry-run` 零副作用预演 |
| `control.sh` | 零 Python 生命周期管理器（`bootstrap`/`install`/`repair`/`build`/`update`/`status`/`doctor`/`check`/`clean-cache`/`uninstall`/`print-sudo-cleanup`/`print-cutover`；`clean-cache` 优先调用 `cargo-sweep --time 14`，未装时安全清理 `target/debug` 并保留 `target/release`；`print-cutover` 额外只读检查 `zram-generator.conf.d/50-niridesk.conf`、`99-niridesk-studio.conf` 与 Bluetooth `Experimental = true`；单元渲染器免疫 Bash 5.3 `patsub_replacement`） | 仅 `bootstrap` 经用户确认后执行特权安装；日常命令绝不自动执行 `sudo`，不破坏 `~/.local/state/niridesk/` |
| `install.sh` | 兼容旧习惯的极薄入口脚本，直接转发至 `control.sh` | 仅转发参数，不持有独立安装逻辑 |
| `check.sh` | 零 Python 确定性验证门禁（`--config` / `--tests` / `all`）：Niri KDL 校验（含无本地文件全新克隆验证与 `preview.kdl` 禁用 `recent-windows`）、0 `.py` 扫描、**10 个**脚本 `shellcheck`、5/5 悬浮岛命名空间对等、**154** 条唯一键位、**347** `.rs` / **340** 非空 `crates/*/src` / **319** 生产文件门禁、`packages.txt` ↔ `bootstrap.sh` 套装一致、`FileChooser=gtk;`、Rule 1 扫描、hostile-path `systemd-analyze`、Clippy `-D warnings`、**916** 项单测、**8 组件** `--self-test`（含 `niridesk-stage` 9/9）、`niri-render-guard.sh` 越界防护与 `gpu-run` NVIDIA offload 检查（`ddcutil` 为可选 `[INFO]` 探测） | 严禁写死特定宿主机 PCI 地址或显示器名称 |
| `packages.txt` | 纯 Arch 官方仓库核心依赖清单（**45** 个必需包，`ddcutil` 移至可选增强行 + **36** 条 `# bootstrap {core,gui,gaming,creator}` 套装注释含 `upower`，0 必需 AUR 包，0 Python/GTK3） | 与 `bootstrap.sh` / `control.sh` / `check.sh` 联动校验 |
| `packaging/` | Arch Linux `x86-64` 基准打包目录：`arch/niridesk/{PKGBUILD,niridesk.install}`（源码构建）与 `aur/niridesk-bin/{PKGBUILD,.SRCINFO,niridesk.install}`（预编译包），统一装至 `/usr/bin`、`/usr/lib/systemd/user`、`/usr/lib/{udev/rules.d,tmpfiles.d}` 与 `/usr/share/niridesk` | 绝不覆写 `~/.config/niri` 或 `/etc/greetd`；`ddcutil` 归入 `optdepends` |
| `.github/workflows/` | 3 条 GitHub Actions 流水线：`ci.yml`（Arch 校验/单测/零 `libddcutil`/无头自检）、`release.yml`（`x86-64` `.tar.zst` + `makepkg` + `repo-add` + 条件可选 GPG/Pages）与 `abi-canary.yml`（每周 Arch Rolling SONAME 与 GTK 4.12 / Adw 1.5 符号金丝雀） | 无未配置远端 Secrets 时安全跳过 GPG/Pages 不报错 |
| `tools/lib-gpu-topology.sh` | **共享只读 PCI GPU 拓扑分类库**：提供单一真源 `read_sysfs_line` 与 `classify_pci_gpu_kind`，被 `tools/niri-render-guard.sh` 与 `niri/scripts/gpu-run` 共同 `source` | 仅只读 sysfs，绝不打开 `/dev/dri/*` 或唤醒 `D3cold` 休眠独显 |
| `tools/niri-render-guard.sh` | `niri.service` `ExecStartPre` 主渲染卡拓扑守护脚本（复用 `tools/lib-gpu-topology.sh`）：动态扫描 `/dev/dri/by-path/pci-*-render`、`sysfs` APU/dGPU 拓扑与连接状态，维护 git-ignore 的 `niri/conf/render-guard.kdl`；无硬编码游戏名单，仅在主卡为 `xe`、未设 `NIRIDESK_DISABLE_XE_VRR_QUIRK=1` 且存在可选 `conf/xe-vrr-matches.conf` 时过滤并经 `niri validate -c` 后注入规避 | 状态一致时 0 磁盘写入；单卡/无独显主机自动解除锁定；KDL 越界/畸形行自动丢弃 |
| `tools/system_optimize.sh` | 冗余旧桌面包逆向依赖审计（`--dry-run` / `--porcelain-cleanup`；已移除活跃依赖 `bluez-utils` 与 `brightnessctl`，`grim`/`slurp`/`satty` 注明为可选旧版回退）与可选官方增强包安装脚本（仅 `--execute` 才交互式执行 `sudo pacman`） | 清理严格使用 `pacman -Rn`，禁止 `-Rns` 与 `pacman -Sy <pkg>` |
| `README.md` | 项目总览、13-Crate 拓扑、快捷键速查、All-in-One Studio 11 页（`Home` + 10 域）能力与压测入口 | 保持通用 Arch Linux 视角与零失效链接 |
| `HANDOVER.md` / `VALIDATION.md` | 架构演进交接备忘与 5 阶段 Chaos Monkey 验证规范 | 仅用于工程基线与验收参考 |
| `docs/superpowers/specs/2026-12-18-spatial-glass-v2-multi-island-design.md` | Spatial Glass v2 多段悬浮岛架构与全栈光学/对比度设计规格书 | 设计基线参考（实际微仪表高度等以源码 `d995301` 为准） |

---

## 2. 13-Crate Rust 原生工作区地图 (`crates/`)

### 2.1 四大核心库 Crate

1. **`crates/niridesk-ipc/`** — `$XDG_RUNTIME_DIR/niridesk-shell.sock` 双编码 Unix Socket IPC 协议
   - `src/framing.rs`：8 字节帧头（2 字节魔数 **`b"ND"`** + 1 字节版本 + 1 字节编码标志 + **小端序 `u32`** 长度，上限 `8 MiB`；`Bincode` `.reject_trailing_bytes()` 拒收尾随字节，异步读取从 `64 KiB` 渐进扩容）。
   - `src/protocol.rs`：`DaemonRequest` / `DaemonResponse`（含 `DaemonRequest::OpenStudioCard { tab, card_id }`、`DaemonRequest::SetRailStyle { style, show_telemetry }` 与 `is_valid_studio_card_id` `^[a-z0-9_-]{1,64}$` 校验）、`ShellStateSnapshot`、`StudioTab`（`Home` 系统总览 + 10 大控制域共 11 页及历史别名）、`DockEdge`、`RailStyle`（`FloatingIslands` 默认多段悬浮岛 / `UnifiedSpine` 经典连续侧栏）、`UiLocale`、`SubscribeEvents` 事件流。
   - `src/transport.rs`：异步 Unix Socket 服务端监听（`0600` 权限与陈旧套接字安全重绑）与 `<0.5ms` 客户端。
   - `src/stage.rs`：零 `tokio` 的 `niridesk-stage` NDJSON 协议契约（`StageRole::{Wallpaper,Full}`、`StageDisplayPrefs`、`StageRailState`、`StageRailAction`、`StageRequest::{LoadWallpaper,ClearWallpaper,SyncRailState,UploadTrayIcon,...}`、`StageResponse::Pong`、`StageEvent::{ColorFieldUpdated,AdaptiveFadeChanged,RailAction,NeedTrayIcon}` 及 RFC 4648 base64 RGBA8 编解码）。
   - `src/lib.rs`：协议公开导出入口。
2. **`crates/niridesk-design/`** — 设计令牌、WCAG AAA 对比度求解、GTK4 CSS 与跨应用同步器
   - `src/tokens.rs`：三大结构几何原型（`ArchitecturalCrisp` / `SoftTactile` / `TechnicalChamfer`，含多段悬浮岛 `island_radius_px`/`island_margin_px`/`island_gap_px` 几何参数）与深/浅双模 6 级严格单调光学色阶令牌。
   - `src/presets.rs`：18 套精选深/浅双模预设（36 种组合）与校准分层毛玻璃/编辑不透明光学透明档位。
   - `src/contrast.rs`：IEC 61966-2-1 相对亮度、OKLab/OKLCH 恒定色相色域映射、`ΔE_oklab` 与 WCAG AAA (`>= 7.0:1`) 二分对比度求解器。
   - `src/apca.rs`：公开 `0.0.98G-4g` 极性感知对比度 (`apca_lc` / `apca_abs_lc`) 内部可读性辅助器（WCAG 2.1 AAA 仍为权威合规底线）。
   - `src/css_flatten.rs`：纯 Rust 预乘 Alpha OKLab `color-mix()` 与 `var(--nd-*)` 展平器，统一输出 GTK 4.12 兼容实色 CSS 方言（0 `:root` / 0 `@media` / 0 `var(--*)` / 0 `color-mix()`）。
   - `src/theme_pack.rs`：便携 `.ndtheme` 主题包编解码、校验与防符号链接穿透导入导出（持久化 `hue_nudge_deg`/`chroma_scale`）。
   - `src/day_night_schedule.rs`：零网络本地时钟与 NOAA 太阳升落昼夜极性调度器（含极昼/极夜安全边界与 `0600` 原子持久化，供 `niridesk-shell` 实时执行）。
   - **`src/color_field/`（4 子模块）**：`quantize.rs`（`64×36` 降采样 + 四边 `p95` 亮度 `edge_luma_p95` + Wu + OKLab WSMeans 显著性 5 种子提取）、`damping.rs`（`ColorFieldDamper` OKLCH 测地阻尼、Bhattacharyya 切镜检测、低彩度色相锁）、`cache.rs`（纯 Rust SHA-256 与供 `niridesk-shell`/`niridesk-wallpaperd` 共用的磁盘缓存提取器）、`mod.rs`（8 情绪变体 OKLCH 恒定色相求解器、3 级 WCAG AAA + APCA `|Lc|` 对比度护盾与 ANSI ±12° 色相走廊保护）。
   - `src/i18n.rs`：`tr(locale, zh, en)` 与纯净单语文案校验器（`validate_single_language_copy`）。
   - `src/gtk_css.rs`：在 `GtkCssProvider` 下通过 **108 态 × 2 矩阵**与 **18 预设极端毛玻璃矩阵** 0 错误/0 警告的共享 GTK 4.12 展平样式表生成器。
   - **`src/writers/`（5 子模块，31 文件双极性事务级跨生态同步器）**：
     - `src/writers/mod.rs`：`ThemeTargetPaths` 路径布局、`write_cross_app_themes_pair`（31 文件双极性防符号链接穿透事务编排，动态主题零静默回退）与兼容 `write_cross_app_themes` 门面。
     - `src/writers/atomic_io.rs`：`DesignWriteError`、写入前目录/目标符号链接排斥、`fsync` + `rename` 原子写、共享配置受管块合并器（`MANAGED_BEGIN`..`MANAGED_END`）与 TOML/INI/Lua 转义原语。
     - `src/writers/niri_gtk_qt.rs`：Niri `theme.kdl`、KDE `kdeglobals`、Qt6ct（`qt6ct.conf` + 22 角色调色板）、GTK 3/4 `settings.ini` 无损合并及 `gsettings` 门户同步。
     - `src/writers/terminals_editors.rs`：Alacritty `alacritty.toml`、Fish `niridesk_theme.fish`、Neovim `niridesk_palette.lua`（`/proc` 校验当前 UID 后 `SIGUSR1` 热重载）与 Yazi v26.9.1 `theme.toml`。
     - `src/writers/im_media_monitors.rs`：Fcitx5 `classicui` 矢量主题包 + `classicui.conf`、`btop` 主题与配置、`cava` 主题及 `mpv` OSD/OSC 受管块渲染。
   - `src/lib.rs`：设计系统公开入口。
3. **`crates/niridesk-wayland/`** — 纯 Rust Wayland 协议层（0 `bindgen` / 0 `cmake`）
   - `src/clipboard.rs`：`ext_data_control_manager_v1` / `zwlr_data_control_manager_v1` 事件驱动剪贴板捕获（16 MiB 上限与密码管理器隐私过滤）。
   - `src/virtual_input.rs`：`zwp_virtual_keyboard_manager_v1`（自动粘贴与压测）与 `zwlr_virtual_pointer_manager_v1`。
   - `src/idle_and_effects.rs`：`ext_idle_notifier_v1` v2、`zwp_idle_inhibit_manager_v1`、`zwlr_gamma_control_manager_v1`（2500K–6500K 硬件 LUT）与 `ext_background_effect_manager_v1`。
   - `src/screencopy.rs`：`zwlr_screencopy_manager_v1` + `zxdg_output_manager_v1` 零子进程帧缓冲捕获与多屏旋转/缩放裁剪。
   - `src/lib.rs`：Wayland 协议后端导出入口。
4. **`crates/niridesk-sys/`** — 系统底层 FFI、D-Bus、硬件遥测、持久化与全系统控制中心后端

#### `crates/niridesk-sys/src/` 全模块职责详解

| 模块路径 | 职责范围与核心 API | 托管路径 / 协议 | 边界与不负责事项 |
| :--- | :--- | :--- | :--- |
| `system_ops/mod.rs` | `system_ops` 门面导出层：声明 6 个子模块、共享 `SystemOpsError` 与 `pub(crate)` 原子写/暂存/路径/单元校验辅助工具，并完整重导出全部公开 API | 无独立配置文件 | 不直接承载业务逻辑；确保上层 crate 零破坏兼容 |
| `system_ops/kdl_and_prefs.rs` | `InputSettingsKdl`、`DesktopSettingsKdl`、`AppearanceConfigFile`、`LanguageConfigFile`、`DefaultAppRole` (`xdg-mime`) 与 IANA 时区读写 | `conf/{input,desktop-settings,language}.kdl`、`theme/theme.kdl`、`~/.config/mimeapps.list` | 不触碰 `render-guard.kdl`、`custom-binds.kdl`、`local.kdl` |
| `system_ops/notification_rules.rs` | SwayNC 兼容单应用通知正则/紧急度过滤规则引擎 `NotificationRuleEngine` 与 CRUD | SQLite `state.db` (`notification_rules`) | 不负责 D-Bus 通知服务监听（由 `niridesk-shell` 托管） |
| `system_ops/gaming_and_affinity.rs` | `/proc` 进程采样 (`ProcessSampler`)、单应用显卡路由 (`gpu_app_prefs.json`)、动态 CPU 拓扑探测 (`CpuTopologyInfo`)、用户/特权进程绑核、Waydroid LXC cgroup v2 `cpuset.cpus` 绑核、`scx-scheds`/`GameMode` 探测、MangoHud 4 预设切换 (`Minimal`/`Horizontal`/`Detailed`/`Full`) | `~/.config/MangoHud/MangoHud.conf`、`$XDG_STATE_HOME/niridesk/{gpu_app_prefs,cpu_affinity_prefs}.json`、`/var/lib/waydroid/lxc/waydroid/config` | 进程 `nice`/`SIGSTOP`/`SIGCONT`/详情归 `process_ctrl.rs` |
| `system_ops/storage_and_packages.rs` | 分区挂载/NVMe 温度、`UDisks2` 挂载弹出、缓存/回收站安全清理、`systemd` 只读服务列表与用户态单元启停、`journalctl` 结构化日志查询、只读 `pacman` 清单、容器/虚拟化与安全状态探测 | `/proc/mounts`、`/var/lib/pacman/local`、`UDisks2` D-Bus、`journalctl` | 系统级 systemd 启用/禁用/Boot 分析/Snapper 归 `systemd_ctrl.rs`；Polkit 防火墙/容器控制归 `autostart.rs` |
| `system_ops/config_manager.rs` | 全 OS 三分类配置编辑器 `ConfigFilesManager`（Niri 模块含 `niri.render_guard`、`niri.custom_binds` 与 `niri.custom_window_rules` / 桌面应用配置含 `app.niridesk_proxy`、`app.niridesk_user_env` (`61-niridesk-user-env.conf`) 与 `app.pipewire_echo_cancel` / 系统 `/etc` via Polkit 含 `etc.modules_load_niridesk` 与 `etc.modprobe_blacklist_niridesk` 5 项隔离 drop-in）、统一 Diff、`niri validate`/SPA-JSON/`modules-load`/`modprobe`/env/TOML/JSON 门禁、符号链接逃逸拒绝、时间戳备份与一键撤销 | `niri/conf/*.kdl`、`$XDG_CONFIG_HOME/*`（`60`/`61` env drop-in 保持 `0600`）、`/etc/*`、`$XDG_STATE_HOME/niridesk/config-backups/` | 不修改 `/etc/fstab`（仅只读保护）与认证凭据文件 |
| `system_ops/health_audit.rs` | 7 层只读系统健康体检 `run_seven_layer_health_audit`（深化 Layer 6 `/etc/*.pacnew`/`.pacsave` 残余检查 `scan_pac_files` 与 Layer 7 Niri 隔离 KDL 守卫 `conf/{custom-window-rules,custom-binds,render-guard}.kdl` 结构校验及 `60-niridesk-proxy.conf`/`61-niridesk-user-env.conf` 校验）与事务级恢复出厂默认 `restore_factory_defaults_transactional` | 检查全栈；出厂恢复刻意保留 `conf/render-guard.kdl`、`conf/custom-binds.kdl`、`conf/custom-window-rules.kdl`、`conf/local.kdl`、`monitor.kdl` | 不在体检中自动修改系统或触发 `sudo` |
| `arch_maintenance.rs` | 有界 `/etc` `*.pacnew`/`*.pacsave` 扫描器（深度上限 4，跳过无权限目录）、统一 Diff 与 Polkit 事务合并/移除；零子进程 `/proc/modules` 内核模块浏览器；独立 `modules-load.d`/`modprobe.d` 黑名单治理（保护 `CRITICAL_PROTECTED_MODULES`）；本地 `.bak` 归档浏览器与安全清理 | `/etc/**/*.pac{new,save}`、`/proc/modules`、`/etc/modules-load.d/99-niridesk-studio.conf`、`/etc/modprobe.d/99-niridesk-blacklist.conf`、`$XDG_STATE_HOME/niridesk/config-backups/` | 严禁自动覆写 `shadow`/`passwd`/`sudoers`/`polkit-1`/`crypttab`；严禁拉黑核心引导/存储/输入模块 |
| `desktop_appearance.rs` | Fontconfig UI/等宽/Nerd Font 动态枚举 (`fc-list`)、全 XDG 图标与光标主题扫描（0 硬编码主题名）、无损 GTK3/GTK4 `settings.ini` 写回、`gsettings` 门户同步及经 `niri validate -c` 门禁的光标设置 | `$XDG_CONFIG_HOME/gtk-{3,4}.0/settings.ini`、`$XDG_DATA_HOME/icons`、`/usr/share/icons`、`niri/conf/input.kdl` | 不负责跨生态色板与 CSS 生成（归 `niridesk-design::writers`） |
| `input_devices.rs` | 零子进程 `/proc/bus/input/devices` 输入硬件分类检测（键盘/鼠标/触控板/手柄/数位板，过滤 ACPI/ALSA 噪音）、`Fcitx5` 在线诊断（`/proc` PID + `~/.config/fcitx5/profile`）与安全重启/配置启动、5 类扩展 XDG MIME 默认应用 (`xdg-mime`) | `/proc/bus/input/devices`、`$XDG_CONFIG_HOME/fcitx5/profile`、`~/.config/mimeapps.list` | 不触碰核心 4 类 `DefaultAppRole` 或 `/etc` 配置 |
| `audio_profiles.rs` | `pactl -f json list cards` 声卡配置文件切换器与蓝牙编码探测/切换（`LDAC`/`aptX HD`/`aptX`/`AAC`/`SBC-XQ`/`SBC`/`HFP`）、PipeWire 内置 WebRTC 回声消除/降噪 drop-in 治理（启用后平滑 `try-restart` 用户 `pipewire.service`）与只读 `EasyEffects` 探测 | `$XDG_CONFIG_HOME/pipewire/pipewire.conf.d/52-niridesk-echo-cancel.conf`、`pactl` | 不负责音量/流混音/量子（归 `audio.rs`）或 USB/Wine 防爆音护盾（归 `audio_guard.rs`） |
| `net_advanced.rs` | `NetworkManager` 已保存连接枚举/连接/自启/安全删除 (`nmcli`)、WireGuard 接口与 Peer 只读探测（`wg show all dump` + `/sys/class/net/*/uevent` 回退）、隔离用户会话代理 drop-in、无损 `/etc/hosts` 隔离区块管理（备份 + Polkit） | `$XDG_CONFIG_HOME/environment.d/60-niridesk-proxy.conf`、`/etc/hosts` (`# BEGIN NIRIDESK HOSTS` .. `# END NIRIDESK HOSTS`)、`nmcli`/`wg` | 绝不暴露 WireGuard 私钥/预共享密钥；不触碰标记区间外 `/etc/hosts` 内容 |
| `timers_smart.rs` | User (`--user`) + System (`Polkit`) `systemd` `.timer` 定时任务管理与立即触发（保护核心系统/keyring 定时器）、物理盘 SMART/NVMe 只读探测（sysfs + `lsblk -J` + 无特权 `smartctl`）、严格只读 `/etc/fstab` 与 `/proc/mounts`/`/proc/swaps` 交叉校验 | `systemd` 定时器、`/sys/block/{nvme*,sd*,vd*}`、`/etc/fstab`（仅只读） | 严禁写入 `/etc/fstab` 或禁用核心安全定时器 |
| `window_rules.rs` | 隔离的 Niri 可视化自定义窗口规则引擎（写入前验证正则/透明度/防 KDL 注入并暂存全树 `niri validate -c`）、SQLite 通知历史读取器（`shell.db`）与 `D-Bus`/`notify-send` 测试通知派发器 | `niri/conf/custom-window-rules.kdl` (`// BEGIN NIRIDESK CUSTOM WINDOW RULES` .. `// END NIRIDESK CUSTOM WINDOW RULES`)、`$XDG_STATE_HOME/niridesk/shell.db` | 不触碰 `windows.kdl`、`window-rules-games.kdl`、`render-guard.kdl`、`custom-binds.kdl`、`local.kdl` |
| `fs_safe.rs` | 安全 POSIX 文件系统与身份原语：`getpwuid_r` 可信用户/家目录查询（`ERANGE` 重试）、严格 XDG 解析、`0o700` 私有非符号链接目录、`O_NOFOLLOW`/`create_new` 原子写入与 PNG/JPEG/WebP 魔数校验 | `$XDG_*`、用户私有状态与临时目录 | 不负责特权 `pkexec` 执行（归 `polkit.rs`）；严禁回退至全局可写 `/tmp/*` |
| `polkit.rs` | 加固 Polkit (`pkexec`) 与有界子进程执行原语：统一 `PkexecError`（区分缺失/取消 `126`/鉴权失败 `127`/超时）、`env_clear()` 清洗环境、同步/异步超时杀除与 stdout/stderr 字节上限 | `pkexec` 及受控外部 CLI | 不定义业务策略或 UI 对话框；绝不隐式调用 Shell |
| `app_store_and_netsec/` (**6 子模块**：`mod.rs`、`catalog_store.rs`、`repo_upgrade.rs`、`firewall_ports.rs`、`account_greeter.rs`、`tests.rs`) | `mod.rs` 共享有界子进程/Polkit 原语与门面重导出；`catalog_store` 6 大类 32 款精选官方 GUI 软件商店（零子进程 `/var/lib/pacman/local`）；`repo_upgrade` 实时 `pacman`/`paru`/`yay -Ss` 搜索、**38 核心包保护卸载 (`PROTECTED_CORE_PACKAGES`)** 与 Snapper 预快照安全滚更；`firewall_ports` `ss -H -tulpn` 端口探测与 UFW/firewalld 规则读写（含 `firewalld` `--remove-port` 删除）；`account_greeter` `chsh` 与 `greetd` 壁纸同步 | `/var/lib/pacman/local`、`/etc/ufw/*`、`/etc/shells`、`/usr/share/backgrounds/niridesk-greeter.jpg` | 绝不使用 `pacman -Sy <pkg>` 或 `-Rns`；仅官方仓库包直走 Polkit，AUR 提供清晰辅助 |
| `flatpak_containers.rs` | Flatseal 风格 Flatpak 应用枚举与可视化权限治理（非特权 `flatpak override --user` 读写与一键重置）、独立 `app.slice` 启动、实时 Docker/Podman 容器生命周期（`Start`/`Stop`/`Restart` + 80 行脱敏日志）与 Waydroid 已装 Android 应用扫描及独立启动 | `~/.local/share/flatpak/overrides/*`、`flatpak`、`docker`/`podman`、`waydroid` | 缺失二进制或未启动服务时优雅降级；严格校验反向域名/容器名防短横线注入；不接管 systemd 服务（归 `autostart.rs`）与 Waydroid LXC 绑核 |
| `device_tree.rs` | 零子进程 PCIe/IOMMU 与 USB 硬件设备树拓扑引擎（`/sys/bus/{pci,usb}/devices` + 有界 `/usr/share/hwdata/{pci,usb}.ids` 解析，0 `lspci`/`lsusb`）、零 PII 脱敏 Markdown 系统诊断报告生成器 (`generate_sanitized_diagnostic_report`) 与单应用统一启动配方存储 (`app_launch_profiles.json`：`gamemode`/`mangohud`/`force_wayland`/`custom_env`) | `/sys/bus/{pci,usb}/devices/*`、`/usr/share/hwdata/{pci,usb}.ids`、`$XDG_STATE_HOME/niridesk/app_launch_profiles.json` | 绝不调用 `lspci`/`lsusb`/`pkexec`；绝不读取硬件序列号或 `machine-id`；严格过滤 `LD_*`/`PATH`/`BASH_ENV` 与换行/NUL，以 `0o600` 原子写入 |
| `arch_mirrors_bundle.rs` | Arch `/etc/pacman.d/mirrorlist` 无损解析与有界 `curl` 延迟测速重排（拒绝保存 0 启用镜像，备份后 Polkit `install -Dm0644`）、隔离用户会话环境变量管理 (`61-niridesk-user-env.conf`, `0600`) 与防 Tar-Slip 便携迁移包 `.tar.gz` 导出/预览/事务导入（双阶段 `-tzf`/`-tzvf` 与 `niri validate -c` 门禁） | `/etc/pacman.d/mirrorlist`、`$XDG_CONFIG_HOME/environment.d/61-niridesk-user-env.conf`、`niridesk-bundle.json` | 绝不触碰 `60-niridesk-proxy.conf`；迁移包严格排除 `monitor.kdl`、`display-settings.kdl`、`render-guard.kdl`、`local.kdl`、`shell.db`/AI 密钥与 `/etc`；仅在 `0o700` 暂存目录解压 |
| `resource_io.rs` | 零子进程实时网络与物理块设备吞吐/IOPS 采样器 (`ResourceIoSampler` 解析 `/proc/net/dev`、`/sys/class/net`、`/proc/diskstats` 与 `/sys/block` 物理整盘，0 硬编码网卡/盘符) 及单进程 I/O、有界 `/proc/<pid>/fd`（上限 `256`）与 `/proc/net/{tcp,tcp6,udp,udp6}` 活跃套接字检视器 (`inspect_process_resources`) | `/proc/net/dev`、`/proc/diskstats`、`/sys/block/*`、`/proc/<pid>/{io,fd}`、`/proc/net/{tcp,tcp6,udp,udp6}` | 绝不调用 `iotop`/`iftop`/`ss`/`lsof`/`iostat`/`sudo`/`pkexec`；跨权限进程遇到 `EACCES`/`EPERM` 优雅回报受限状态 |
| `deep_kernel.rs` | 实时 `sched_ext` (`scx_lavd`/`scx_bpfland`/`scx_rusty`/`scx_flash`/EEVDF) 内核调度器探测与 Polkit 热切换（无损写入 `/etc/default/scx` + 服务切换）、CPU 调速器 / EPP / Intel & AMD 睿频实时控制、GPU PCIe 链路速度与带宽 / ReBAR / Vulkan ICD / VA-API 驱动深度探测、GRUB 与 `systemd-boot` 引导器及已装内核清单 + 默认启动内核切换 + 一键创建 Snapper 快照 | `/etc/default/scx`、`/sys/devices/system/cpu/cpufreq/*`、`/sys/bus/pci/devices/*`、`/etc/default/grub`、`/boot/loader/loader.conf` | 所有写操作仅限白名单键值并经 Polkit 鉴权；不支持的硬件/引导器优雅降级为只读 |
| `hardware_control.rs` | 全系统 `hwmon` 温度与风扇 RPM 传感器矩阵（跳过休眠设备与异常值）、USB 外设防自动休眠断连管理器（写独立 `/etc/udev/rules.d/66-niridesk-usb-no-autosuspend.rules` + `udevadm` 重载）、笔记本电池充电上限控制（含 `tmpfiles.d` 开机持久化）、`logind` 电源键/合盖策略 drop-in (**`50-niridesk-power.conf`**)、可视化 ZRAM 隔离 drop-in (**`/etc/systemd/zram-generator.conf.d/50-niridesk.conf`**，只读探测旧版 `zram-generator.conf`) 与 `systemd-oomd`/`fstrim.timer` 维护单元开关 | `/sys/class/hwmon/*`、`/sys/bus/usb/devices/*`、`/etc/udev/rules.d/66-niridesk-usb-no-autosuspend.rules`、`/etc/systemd/logind.conf.d/50-niridesk-power.conf`、`/etc/systemd/zram-generator.conf.d/50-niridesk.conf` | 无电池的台式机自动降级提示；独立 udev/logind/zram drop-in 绝不覆盖发行版默认配置 |
| `wireless_battery.rs` | 通用多源无线外设电量引擎：融合 `UPower` D-Bus、内核 `/sys/class/power_supply/*` (`scope=Device`)、`BlueZ Battery1` 与通用只读 Razer `hidraw` (`0x1532`) 90 字节电量查询（去重排序），并识别无标准 HID 电量接口的 2.4GHz 私有接收器，提供 Polkit 一键开启 `BlueZ Experimental` 蓝牙电量与安装**仅匹配 Razer 鼠标 HID 接口 (`03/01/02`)** 的 `65-niridesk-rgb.rules` `uaccess` 规则 | `org.freedesktop.UPower`、`/sys/class/power_supply/*`、`org.bluez.Battery1`、`/dev/hidraw*`、`/etc/bluetooth/main.conf`、`/etc/udev/rules.d/65-niridesk-rgb.rules` | 严格只读探测绝不向未知 HID 发送写命令；`0600` 无权限设备优雅提示一键授权而不报错崩溃 |
| `audio_guard.rs` | 通用高采样率（`>= 96 kHz`）USB ALSA 等比缓冲护盾（按采样率保持 `~10.67 ms` 余量，不伤 `48 kHz` 设备）与 Wine/游戏 `pipewire-pulse` `512/48000` 防爆音下限 | `~/.config/wireplumber/wireplumber.conf.d/51-niridesk-usb-audio-guard.conf`、`~/.config/pipewire/pipewire-pulse.conf.d/51-niridesk-wine-audio.conf` | 不修改系统 `/etc/pipewire` |
| `autostart.rs` | 合并 XDG 自启扫描与开关、动态主机防火墙检测与 Polkit 启停（`ufw`/`firewalld`）、白名单容器服务控制（`docker`/`podman`/`waydroid-container`/`libvirtd`）、安全终端清理命令构造 | `/etc/xdg/autostart`、`$XDG_CONFIG_HOME/autostart` | 不自动执行高危 `pacman -Rns` |
| `kernel_tunables.rs` | 只读 sysfs/procfs 探测、`THP madvise`、`sysctl` VM/游戏参数、`pacman.conf` (`ParallelDownloads`/`Color`) 无损修补与备份 + Polkit 写回 | `/etc/tmpfiles.d/99-niridesk-thp-madvise.conf`、`/etc/sysctl.d/99-niridesk-studio.conf`、`/etc/pacman.conf` | 严格白名单键值校验，不整文件盲写 `/etc/pacman.conf` |
| `net_control.rs` | 多网卡 IPv4/IPv6/网关/DNS 探测、`NetworkManager` 5 档一键 DNS 预设切换、`sshd`/`tailscaled` Polkit 启停与用户级 `xdg-desktop-portal` 重启 | `nmcli`、`/sys/class/net`、`/etc/resolv.conf` | 严格校验连接名与白名单远程服务单元 |
| `process_ctrl.rs` | `/proc/<pid>` 深度剖析（线程数、PPID、nice、cgroup、RSS）、非特权 `setpriority` 与 `pkexec renice` 回退、`SIGSTOP`/`SIGCONT` 暂停恢复 | `/proc/<pid>/{status,stat,cgroup,cmdline,exe}` | 严禁操作 `pid <= 1`、跨 UID 进程或自进程 |
| `system_identity.rs` | OS/内核/架构/语言环境只读探测、RFC-1123 主机名 (`hostnamectl`) 与 NTP (`timedatectl`) 控制、Studio 可视化自定义快捷键读写（含旧 `local.kdl` 无缝迁移） | `niri/conf/custom-binds.kdl`（兼容读 `conf/local.kdl`）、`/etc/os-release` | `save_custom_keybinds_validated` 写入前必经暂存整树 `niri validate` |
| `systemd_ctrl.rs` | Session (`--user`) + System (`Polkit`) 全功能单元控制、关键系统单元防误停/防禁用保护、`systemctl cat` 32 KiB 检视、`systemd-analyze time/blame` 启动耗时分析、Snapper 只读快照概览 | `systemd` 用户与系统总线、`/etc/snapper/configs` | 禁止 `stop`/`disable` PID1/D-Bus/udev/Polkit/logind/NetworkManager |
| `niri.rs` | 异步 `$NIRI_SOCKET` JSON IPC 客户端、自动重连 `EventStream`、`NiriSnapshotManager` 与 `atomic_write_kdl_validated` | `$NIRI_SOCKET`、`niri/conf/display-settings.kdl` | 不持有桌面图层 UI |
| `hardware.rs` | 全平台 CPU/内存/ZRAM/NVMe/磁盘/网络与通用多厂商 GPU 动态枚举（`xe` ioctl、`i915`、`amdgpu` `drm-engine-*` + `gpu_busy_percent` + `pp_dpm_sclk`、有界 `nvidia-smi` `800ms`/`8KiB` 回退、`nouveau`）、多厂商核显/独显/Ryzen APU 分类器（`GpuKind`、`classify_gpu_kind`、`parse_pci_bdf`、`format_dri_prime_pci_tag`）及 `fdinfo` 引擎负载采样 | `/sys/bus/pci/devices`、`/dev/dri/renderD*`、`/proc/<pid>/fdinfo/*` | 采样与分类前检查 `runtime_status != "suspended"`，0 写死 PCI 槽位且不唤醒休眠独显（`nvidia-smi` 亦跳过休眠卡） |
| `audio.rs` | `libpulse.so` FFI + `pactl subscribe` 事件流（关闭订阅通道时同步杀除并回收 `pactl` 子进程杜绝 cgroup 孤儿泄漏）、输出/输入/单应用混音控制、`pw-metadata` 动态与安全 `512` 游戏量子控制 | `libpulse`、`pactl`、`pw-metadata` | 不写 WirePlumber 磁盘配置（由 `audio_guard.rs` 负责） |
| `brightness.rs` | `/sys/class/backlight` 笔记本内建背光与零硬链接按需 `ddcutil` CLI (`VCP 0x10`，独立进程组超时回收、动态 `/dev/i2c-*` 扫描与 30s 冷却退避) 合并节流调光引擎 | `/sys/class/backlight/*`、`/dev/i2c-*`、按需 `ddcutil` | 缺失 `ddcutil`、外接显示器或无 I2C 权限时零报错优雅降级，全仓 0 `libddcutil.so.*` 依赖 |
| `dbus_services.rs` | 纯 `zbus` 异步客户端：`NetworkManager`、`BlueZ`（含电量）、`PowerProfiles`/`PerfOrchestrator`、`MPRIS`、`Logind` 锁/抑制器与 `PolkitAgent` | 系统与会话 D-Bus | 不直接渲染 UI |
| `sni_tray.rs` | 原生 `StatusNotifierWatcher` (`org.kde`/`org.freedesktop`)、`StatusNotifierHost`、`ARGB32` 像素转换与递归 `com.canonical.dbusmenu` | 会话 D-Bus SNI 协议 | 不负责 GTK 托盘按钮控件创建 |
| `desktop_modes.rs` | 一键桌面场景模式引擎（`Focus` / `Gaming` / `Presentation` / `Eco`）+ 原子 Undo 快照持久化（`desktop-mode-snapshot.json`），联动 OSD 与最佳努力 `niridesk-rgb` 灯效同步 | `$XDG_STATE_HOME/niridesk/desktop-mode-snapshot.json` | 缺失 `niridesk-rgb` 或对应硬件时安全跳过 |
| `wallpaper_engine/` (**11 个核心模块 + `tests` 测试套件**：含 `stage_client.rs` & `shuffle_bag.rs`) | 模块化壁纸与创意工坊引擎：`mod.rs`、`state.rs`、`scanner.rs`、`scene_props.rs`、`policies.rs`、`shuffle_bag.rs`（反重复洗牌袋）、**`stage_client.rs`（`niridesk-stage` 零 EGL 依赖异步 IPC 会话、`close_range` 净句柄拉起与静态 PNG/JPG/WebP 接管）**、`wallpaperd_client.rs`、`external_backends.rs`、`mpv_ipc.rs`、`controller.rs` + `tests.rs` & `tests/{mpv_ipc,playlist_and_scenes,stage_e2e,wallpaperd_e2e}.rs` | `$XDG_STATE_HOME/niridesk/wallpaper.json`、`$XDG_RUNTIME_DIR/niridesk-{stage,wallpaperd}.sock`、`/sys/class/drm/card*-*/status`、`~/Pictures/Wallpapers`、Steam `431960` | 绝不写死显示器端口名；绝不向 `niridesk-stage` / `niridesk-wallpaperd` / `linux-wallpaperengine` 自动发送 `SIGSTOP`；新渲染器先启动后停旧渲染器；不支持格式自动回退 GTK4 |
| `apps_and_store/` (**13 个模块**：含新增 `omniray_emoji.rs` & `omniray_snippets.rs`) | `mod.rs` 门面导出；`desktop_scanner.rs`；`frecency_rank.rs`；`launch_spec.rs`；`omniray_colors.rs`；`omniray_eval.rs`（含 Unix 时间戳/时区换算）；`omniray_emoji.rs`（`.rodata` 350+ 双语表情/颜文字检索）；`omniray_snippets.rs`（故障隔离用户文本片段）；`state_store.rs` + 测试模块 | `/usr/share/applications`、`~/.local/share/applications`、`$XDG_STATE_HOME/niridesk/*.json` | 不修改系统 `.desktop` 文件；单卡/无匹配拓扑优雅退回默认直启；过滤非法 `custom_env` |
| `ai.rs` | SQLite WAL 多轮 AI 会话、SSRF 安全校验证与 OpenAI/Gemini/DeepSeek/Ollama 流式请求及取消句柄 | `state.db` (`ai_*`)、`curl` | 严禁泄露密钥至日志 |
| `capture.rs` | `niridesk-capture` 编排、`gpu-screen-recorder` 硬件录屏、Tesseract 离线识字（`chi_sim+eng` 回退 `eng`）、24 色取色环形历史 | `$XDG_STATE_HOME/niridesk/color-swatches.json` | 像素级选区覆盖层由 `niridesk-capture` 独立进程绘制 |
| `db.rs` | SQLite 3.55 WAL 持久化引擎（剪贴板、通知、应用频率、AI 会话/消息、色板、通知规则；`>=16 KiB` 剪贴板 BLOB 自动内容寻址外置为 `0600` `clipboard_blobs/` 文件并在迁移后 `VACUUM` 瘦身） | `$XDG_STATE_HOME/niridesk/shell.db` & `clipboard_blobs/` | 仅管理持久化层 |
| `pam.rs` | Linux-PAM `libpam.so` 直接 FFI 与三级无特权回退链（`niridesk-lock` -> `swaylock` -> `login`） | `/etc/pam.d/{niridesk-lock,swaylock,login}` | 不持有密码明文超过认证生命周期 |
| `telemetry.rs` | `/proc/self` RSS/FD 内存句柄审计与 D-Bus 名称校验辅助 | `/proc/self/statm`、`/proc/self/fd` | 仅用于混沌压测与健康监控 |

### 2.2 九大原生桌面与守护组件 Crate

1. **`crates/niridesk-shell/`** — 常驻空间桌面守护进程 (`org.niridesk.Shell`，核心结构：`main.rs`、`cli.rs`、`lib.rs`、`state.rs`、`notifications_dbus.rs`、`wayland_bridge.rs`、`tests/daemon_ipc_and_monkey.rs`)
   - **`src/backend/` 全部 7 个模块化子系统**（由原巨型 `backend` 拆分）：
     - `backend/mod.rs`：`BackendHandle`、`spawn_backend_hub`、cancel-safe `tokio::select!` 调度器 `run_backend_worker` 与有序关闭清理 `shutdown_backend_resources`。
     - `backend/dbus_bridge.rs`：`org.freedesktop.Notifications`、SNI `StatusNotifierWatcher` & `DBusMenu`、`NetworkManager`、`BlueZ`、`MPRIS`、`systemd-logind` 与 `PolkitAgent`。
     - `backend/audio_brightness.rs`：PipeWire/PulseAudio 订阅与控制（严格先停订阅通道再回收 `pactl` 杜绝孤儿）、sysfs/DDC-CI 亮度控制与持久化 `niridesk-wl-gamma` 线程夜览 LUT。
     - `backend/telemetry_workers.rs`：Niri `$NIRI_SOCKET` 实时流、4 档 `PerfOrchestrator`、按需 `HardwareMonitor`、锁无关合并无线电池探测、`.desktop` mtime 轮询与 Wayland 剪贴板/空闲守护。
     - `backend/wallpaper.rs`：混合壁纸后端协调（`niridesk-wallpaperd`/`mpvpaper`/`linux-wallpaperengine`/静态淡入）、开机晚挂载重试与零延迟 `VideoEof` 切歌。
     - `backend/launchers.rs`：`niridesk-studio` 托管启动器（通过 `systemd-run --user --scope --slice=app.slice --quiet --collect` 物理隔离至独立 `app.slice` cgroup，转发 `--tab`/`--card` 并安全回收）、独立 `niridesk-lock` 启动器、`gpu-screen-recorder`、OCR、取色、AI 流式请求与常驻 `niridesk-theme-sync` 线程。
     - `backend/tests.rs`：异步后端几何、ephemeral 退出、壁纸动作与 Studio `app.slice` 隔离单测。
   - **`src/daemon/` 全部 9 个模块化子系统**（由原巨型总控拆分）：
     - `daemon/mod.rs`：`ShellCoordinator` 结构体、表面组装 (`build`)、状态谓词及向后兼容 `pub use` 重导出门面。
     - `daemon/surfaces_lifecycle.rs`：Layer-Shell 表面呈现/退役、`KeyboardMode` 双缓冲合并、**帧时钟感知延迟 offscreen unmap**（`surface_is_frame_preparing` / `surface_has_incomplete_frame` / `pending_unmaps` 防止 Wayland 帧准备期销毁 swapchain 死锁）、next-idle `wl_region` 点击穿透掩码与 **策略感知空闲浮层 `WidgetExt::unrealize` + `malloc_trim(0)` 显存/堆回收**、同级浮层互斥、Niri 感知 Studio `Mod+I` 及 `open_studio_card` 深跳转聚焦生命周期、显示器热插拔重绑与合成器模糊同步。
     - `daemon/stage_rail_bridge.rs`：**Phase 2 Milestone 3 Stage 光学侧栏桥接器**：构造去重元数据快照 `StageRailState`（含 FNV-1a Hash-only SNI 托盘项，绝不携带像素数组）、按需处理 `StageEvent::NeedTrayIcon` 渲染物理 HiDPI 直通 RGBA8 图标并下发 `UploadTrayIcon`、穷尽分发 17 项 `StageRailAction`（含托盘独立 `DBusMenu` 弹出）、以及实现 `StageUiResidencePolicy`（`BalancedResident` / `EcoOnDemand` 30s 空闲深度回收 / `UltraLowLatency`）。
     - `daemon/theme_engine.rs`：惰性有界 `LRU(2)` `GtkCssProvider` 缓存（取消启动期 36 份预解析）、实时主题/护眼/圆角/停靠边/语言/舞台驻留策略热切换、`appearance.json`/`language.json` 持久化与 16ms 延迟展示层 CSS 级联清理。
     - `daemon/domain_pipelines.rs`：剪贴板 SQLite WAL 写入与启动、SwayNC 规则评估与 D-Bus 通知同步、混合壁纸 `650ms` 交接、录屏/OCR 反馈及 AI 多轮流式管道。
     - `daemon/ui_events.rs`：GTK4 主线程 `UiEvent` 总分发器（面板切换、PipeWire/亮度/夜览、Wi-Fi/蓝牙/无线电量、SNI 托盘、Polkit/电源动作、`OpenStudioCard` 深跳转及后台快照同步）。
     - `daemon/ipc_dispatch.rs`：Unix Socket `DaemonRequest` -> `DaemonResponse` 调度器（含 `DaemonRequest::OpenStudioCard` 校验与分发）与实时 GTK4 `MonkeyProbe` 压测执行器。
     - `daemon/runtime.rs`：按需预热（默认关闭启动 8 浮层预热，仅 `NIRIDESK_PREWARM_OVERLAYS=1` 启用）、`--self-test`、`--render-showcase` 与生产态 Tokio + GTK4 守护主循环（`SIGTERM`/`SIGINT` 优雅退出与 WAL checkpoint）。
     - `daemon/tests.rs`：集成 GTK4 + `ShellCoordinator` 验证套件（10 空间表面纯单语文案、四向 `DockEdge` 重排、`Mod+I` 与 `OpenStudioCard` 深跳转、`pending_unmaps` 保护与无线电量同步）。
   - **`src/surfaces/` 全部模块化图层子系统**：
     - `mod.rs`：图层生命周期、帧时钟状态探测辅助 (`surface_is_frame_preparing` / `surface_has_incomplete_frame`) 与通用锚定/过渡协调。
     - `rail/` (**9 子模块**：`mod.rs`、`islands.rs`、`workspaces.rs`、`running_apps.rs`、`telemetry.rs`、`sni_tray_ui.rs`、`status_pills.rs`、`layout_reflow.rs`、`tests.rs`)：Spatial Glass v2 多段悬浮岛四向自适应 `Spatial Rail`（`islands.rs` 托管 5 个独立合成器原生 Layer-Shell 窗口 `niridesk-rail` / `-apps` / `-center` / `-telemetry` / `-end`，由 `center` 单表面持有唯一 `auto_exclusive_zone_enable()`、其余兄弟表面 `exclusive_zone = -1` 避免多倍保留，支持岛间 100% 原始壁纸透出与穿透点击、显示器跨度预算防重叠、`GdkSurface::connect_layout` 响应式偏移跟踪，以及 `FloatingIslands <-> UnifiedSpine` 零重建热切换；工作区支持空工作区自动折叠为微点 `.nd-ws-dot` 与 `110ms` 离散滚轮步进；4 格硬件遥测内嵌 `3px` Cairo 实时微仪表条（`telemetry.rs` `set_content_height(3)`，规范/注释目标 `2px`）并支持右键深跳 Studio）。
     - `quick_deck/` (**8 子模块**：`mod.rs`、`audio_brightness.rs`、`connectivity.rs`、`power_theme.rs`、`media_telemetry.rs`、`per_app_mixer.rs` [可折叠 PipeWire 单应用混音器与麦克风静音胶囊]、`focus_timer.rs` [`Instant` 零空转番茄钟/20-20-20 护眼计时器，同步至 Rail 环境胶囊]、`tests.rs`)。
     - `ai_drawer/` (**5 子模块**：`mod.rs`、`settings_panel.rs`、`chat_view.rs`、`context_chips.rs`、`tests.rs`)：AI 助手侧栏 2.0（提示词芯片、代码块复制胶囊、33ms 流式气泡、`gio::spawn_blocking` 离主线程零 PII 硬件诊断上下文芯片）。
     - `omniray/` (**6 子模块**：`mod.rs`、`commands_catalog.rs` [**21 项即时 OS 动作含 5 项桌面模式直切 + 89 项 Studio 设置项**]、`query_engine.rs` [`:` `;` `.` `!` 前缀与模糊窗口 `Ctrl+W` 关闭]、`power_modes.rs` [有界异步 `$HOME` 文件快跳与 UID 过滤 `/proc` 进程管理]、`clipboard_ops.rs` [剪贴板 2.0 `Ctrl+P` 固定、分类过滤、异步内联 `tesseract` 图片 OCR 与安全本地粘贴转换]、`list_rendering.rs`)。
     - `notifications/` (**5 子模块**：`mod.rs`、`grouping.rs` [应用折叠堆叠]、`otp_extract.rs` [双语 2FA/OTP 有界头尾提取，UTF-8 `\u{3000}` 全角空白安全边界]、`dnd_schedule.rs` [定时 DND 贪睡与静默时段手动覆盖锁存]、`tests.rs` [含 `120×16KiB` `<5ms` 回归测试])。
     - `osd.rs`：零点击穿透 `0×0` 输入区域 `Micro-OSD`（含桌面模式切换 OSD、取色对比环与 `350ms` 退隐回收）。
     - `toast.rs`：瞬时桌面通知气泡（限宽/限行防绘制阻塞、`7.54ms` Stage 3 稳态）、2FA/OTP 复制胶囊与 `350ms` 退隐回收。
     - `power/` (**3 子模块**：`mod.rs`、`inhibitors.rs`、`tests.rs`)：5 键触感电源面板（`/proc/uptime`、`systemd-inhibit` 阻止横幅、UEFI 固件重启与 3s 可取消倒计时）。
     - `polkit.rs`：原生 Wayland Polkit 鉴权提示表面。
     - `wallpaper.rs`：GTK4 壁纸交叉淡入与后端桥接层。
2. **`crates/niridesk-studio/`** — All-in-One 系统设置工作台 (`org.niridesk.Studio`，核心：`main.rs`、`lib.rs`、`window.rs`、`runtime.rs`、`search_jump.rs`、`style.rs`、`i18n_helpers.rs`；支持 `--tab <slug>` 与 `--card <id>` 单实例深跳转直达)
   - **`src/domains/` 系统总览首页 + 全部 10 大模块化控制域 + 协调器**：
     - `mod.rs`：`DomainCoordinator`（代际取消 `spawn_scoped`、卡片滚动闪烁锚点、**子标签感知跳转 `register_card_in_subtab`**、`bind_stack_motion` 减弱动效联动、主题/语言/跳转钩子），以及统一复用的**页内分段子标签工作区 `build_subtab_bar` / `build_subtab_workspace` / `create_subtab_scroller`**（消除跨页双重 Clamp 与边距漂移）与 `build_empty_state` 反馈原语。
     - `home_dashboard/{mod,hero_overview,auto_fixes,quick_tiles,modes_card}.rs` (**Home，默认落地页**)：新增 `modes_card.rs` 一键桌面模式（Focus/Gaming/Presentation/Eco + Undo 快照与 RGB 联动）。
     - `appearance/{mod,themes_presets,dynamic_remix,theme_packs_schedule,shell_layout,stage_policy,fonts_sync,identity_account}.rs` (**Domain 1，4 分段子标签工作区**)：新增 `theme_packs_schedule.rs`（`.ndtheme` 主题包导入导出、`hue_nudge_deg`/`chroma_scale` 持久化与 NOAA 本地昼夜极性调度）与 **`stage_policy.rs` (`appearance-stage-policy`：`StageUiResidencePolicy` 与 `UiGtkRendererPreference` 策略卡片 + 安全用户态 `niridesk-shell.service` 重启)**。
     - `wallpapers/{mod,gallery,scene_controls,playlist_schedule,output_policies}.rs` (**Domain 2，4 分段子标签工作区**)：**壁纸画廊** (`gallery.rs`：本地 `~/Pictures/Wallpapers` SHA-256 去重导入 + Steam Workshop `431960` 画廊/96 缩略图 LRU)、**画面与交互参数** (`scene_controls.rs`：填充/焦点/缩放/模糊补边与动态场景 `project.json` 交互属性编辑器)、**播放列表与定时** (`playlist_schedule.rs`：队列排序清空/定时与播完 EOF 切换/防重复洗牌)、**多屏分配与智能策略** (`output_policies.rs`：**动态多显示器逐屏壁纸与填充覆盖 `outputs.<connector>`** + 全屏遮挡自动暂停与 PipeWire/游戏智能静音)。
     - `display_input/{mod,monitors_canvas,lighting_color,niri_layout,input_devices_ui,apps_peripherals}.rs` (**Domain 3，5 分段子标签工作区**)：**显示与画布** (`monitors_canvas.rs`：Cairo 交互式多显示器画布与 10s 自动回退)、**亮度与护眼** (`lighting_color.rs`：DDC/CI 与内建背光 + `2500K–6500K` 硬件夜览)、**布局与动效** (`niri_layout.rs`：Niri 平铺列宽/间隙/焦点环与动效倍率)、**输入与硬件设备** (`input_devices_ui.rs`：键鼠触控板与手势 + **实时 `/proc/bus/input/devices` 输入硬件检测器** + **`Fcitx5` 在线诊断与安全重启/配置**)、**默认应用与灯效** (`apps_peripherals.rs`：4 核心 + **5 扩展媒体/PDF/归档默认应用 (`xdg-mime`)** + 主板 ARGB 与 Razer 无线鼠标外设控制)。
     - `audio_capture/{mod,devices_profiles,mixer_guard,capture_record,ocr_colors}.rs` (**Domain 4，4 分段子标签工作区**)：**设备与配置文件** (`devices_profiles.rs`：PipeWire 输出/麦克风与 `150%` 增益 + **声卡配置文件与蓝牙编码切换 (`LDAC`/`aptX`/`AAC`/`SBC-XQ`/`SBC`/`HFP`)** + **隔离 PipeWire WebRTC 回声消除/降噪 (`52-niridesk-echo-cancel.conf`) 与 `EasyEffects` 状态探测**)、**混音与防爆音护盾** (`mixer_guard.rs`：安全 `512` 游戏量子 + 通用 `>= 96 kHz` USB & Wine 防爆音护盾 + 单应用混音流)、**截图与硬件录屏** (`capture_record.rs`：原生 `niridesk-capture` 截图与 `gpu-screen-recorder` 录屏)、**识字与取色历史** (`ocr_colors.rs`：离线 Tesseract OCR 与 24 色取色板)。
     - `network_remote/{mod,wifi_interfaces,vpn_proxy_hosts,bluetooth_devices,remote_services}.rs` (**Domain 5，4 分段子标签工作区**)：**网络与连接** (`wifi_interfaces.rs`：Wi-Fi 扫描连接、活跃网卡 IP/网关/DNS 与 5 档快速 DNS 预设、**NetworkManager 已保存配置管理**)、**VPN、代理与 Hosts** (`vpn_proxy_hosts.rs`：**WireGuard 隧道与 NM VPN 状态** + **隔离用户代理 `~/.config/environment.d/60-niridesk-proxy.conf`** + **可视化 `/etc/hosts` 隔离区块 (`# BEGIN NIRIDESK HOSTS`) 管理**)、**蓝牙与设备** (`bluetooth_devices.rs`：BlueZ 适配器/配对与电量)、**远程与门户** (`remote_services.rs`：`sshd`/`tailscaled` Polkit 启停与 `XDG Portal` 重启)。
     - `performance_gaming/{mod,silicon_scx,io_monitor,hwmon_usb_power,device_tree_ui,wireless_battery,gaming_affinity,task_manager}.rs` (**Domain 6，5 分段子标签工作区，7 子模块 + `mod.rs`**)：**性能与调度** (`silicon_scx.rs`：4 档性能模式 + 实时 `sched_ext`/`scx` 内核调度器热切换 + CPU 调速器/EPP/睿频开关)、**监控与传感器** (`silicon_scx.rs` + `io_monitor.rs` + `hwmon_usb_power.rs` + `device_tree_ui.rs`：CPU+GPU 波形 + GPU PCIe/ReBAR/Vulkan/VA-API 硬件深度条 + **`perf-net-disk-io` 零子进程网络 RX/TX 与物理盘 Read/Write + IOPS 实时双曲线（仅本子标签可见时激活 1.5s 采样）** + 全系统 `hwmon` 温度与风扇 RPM 矩阵 + **`perf-device-tree` 可检索 PCIe/IOMMU/USB 硬件树与一键复制脱敏 Markdown 诊断报告**)、**游戏与绑核** (`gaming_affinity.rs`：MangoHud 4 预设 + 单应用 GPU 路由 + P/E/HT/Waydroid 绑核 + **统一单应用启动配方 `GameMode`/`MangoHud`/`Force Wayland`/`custom_env` 写入 `app_launch_profiles.json`**)、**任务管理器** (`task_manager.rs`：2s 实时刷新/`nice`/`SIGSTOP`/cgroup + **零特权单进程 Disk I/O、有界 `/proc/<pid>/fd` 分类与活跃 TCP/UDP 套接字检视器**)、**外设与电源** (`wireless_battery.rs` + `hwmon_usb_power.rs`：无线外设电量中心 + 一键 `BlueZ Experimental`/`udev uaccess` 修复 + 空闲电源 + USB 防休眠断连 + 笔记本电池充电上限 + `logind` 电源键/合盖策略)。
     - `storage_services/{mod,disks_mounts,zram_maint,boot_kernels,systemd_units,timers_panel,journal_logs}.rs` (**Domain 7，4 分段子标签工作区，6 子模块 + `mod.rs`**)：**磁盘与内存优化** (`disks_mounts.rs` + `zram_maint.rs`：磁盘挂载/NVMe/UDisks2 + **物理盘 SMART/NVMe 健康与只读 `/etc/fstab` 检验** + 可视化 ZRAM 压缩配置器与 `systemd-oomd`/`fstrim.timer` 开关 + 缓存清理)、**内核引导与快照** (`boot_kernels.rs`：GRUB/`systemd-boot` 已装内核与默认启动内核切换 + Snapper 快照概览与一键立即创建快照)、**系统服务与定时任务** (`systemd_units.rs` + `timers_panel.rs`：User+System Polkit Systemd 管理器 + **User+System `.timer` 定时任务管理与立即触发** + `systemd-analyze` 启动耗时分析)、**实时系统日志** (`journal_logs.rs`：`journalctl` 结构化日志检视器)。
     - `packages_security/{mod,shared,app_store,repo_upgrade,installed_autostart,flatpak_sandbox,firewall_ports,containers}.rs` (**Domain 8，5 分段子标签工作区，7 子模块 + `mod.rs`**)：**精选软件商店** (`app_store.rs`：6 大类 32 款常用 GUI 软件一键 Polkit 安装/卸载)、**仓库与滚更** (`repo_upgrade.rs`：更新前自动 Snapper 快照安全全系统滚更 + 实时 Arch 仓库/AUR 搜索 + 包统计清理 + **`pkg-mirrorlist` Arch 镜像源延迟测速重排与 Polkit 写回**)、**已装软件与自启** (`installed_autostart.rs` + `flatpak_sandbox.rs`：桌面应用统一控制行 + XDG 自启 + pacman 浏览器 + **`pkg-flatpak-sandbox` 内置 Flatseal 风格 Flatpak 应用管理与可视化沙箱权限开关**)、**防火墙与端口** (`firewall_ports.rs`：主机防火墙开关 + 实时监听端口与进程归属表 + 可视化 UFW/firewalld 端口规则增删 + 隐私/密钥环)、**容器与虚拟化** (`containers.rs`：`pkg-containers` Docker/Podman/Waydroid/Libvirt Polkit 控制 + **`pkg-live-containers` 实时 Docker/Podman 容器启停重启与 80 行日志及 Waydroid Android 子应用启动器**)。
     - `notifications_keybinds/{mod,notif_rules,keybinds_matrix,window_rules_ui}.rs` (**Domain 9，3 分段子标签工作区**)：`window_rules_ui.rs` 新增 **4 条验证通过的一键窗口规则启动模板**（游戏全屏、画中画浮动、录屏隐私等）。
     - `configs_audit/{mod,kernel_modules,config_editor,pacnew_audit,backup_reset}.rs` (**Domain 10，4 分段子标签工作区**)：**内核与模块调优** (`kernel_modules.rs`：THP `madvise`/`sysctl` VM 与游戏预设/`pacman.conf` 调优 + 零子进程 `/proc/modules` 浏览器与隔离 `99-niridesk-studio.conf`/`99-niridesk-blacklist.conf` drop-in 治理 + **`configs-user-env` 隔离用户会话环境变量编辑器 `61-niridesk-user-env.conf`**)、**全系统配置编辑** (`config_editor.rs`：全 OS 三分类配置编辑器含 Polkit 编辑 `/etc`、统一 Diff、语法校验、备份与撤销)、**健康体检与 Pacnew** (`pacnew_audit.rs`：7 层只读健康体检 + Arch `.pacnew`/`.pacsave` 扫描器、Diff 预览与 Polkit 事务合并/清理)、**备份与出厂重置** (`backup_reset.rs`：KDL 快照与两步出厂恢复 + 本地 `.bak` 配置备份归档浏览器 + **`configs-portable-bundle` 便携式 `.tar.gz` 跨机迁移配置包导出、防 Tar-Slip 预览与校验导入**)。
3. **`crates/niridesk-ctl/`** — `<0.5ms` CLI 控制器、原生补全与 5 阶段 `Xoshiro256**` Chaos Monkey 压测器（`main.rs`、`lib.rs`、`cli.rs`、`actions.rs`、`completions.rs`、`mock_daemon.rs`、`wayland_input.rs`）
   - 新增 `windows`/`commands`/`theme-toggle`/`night-light-toggle`/`mode <focus|gaming|presentation|eco|undo>` 直达触发与原生 `bash`/`fish`/`zsh` 补全 (`completions.rs`，由 `control.sh` 与 Arch/AUR PKGBUILDs 自动安装)。
   - **`src/monkey/`（10 个子模块）**：含 Stage 1B、Stage 5A 与 Wave 2–5 探针。
4. **`crates/niridesk-lock/`** — 原生 `ext-session-lock-v1` + `libpam` + `PR_SET_DUMPABLE=0` 会话锁（`media_status.rs` 承载 MPRIS 正在播放、动态多电池与 Caps-Lock/XKB 胶囊；已移除未用 `gtk4`/`gdk4` 依赖改用 `gdk-pixbuf`）。
5. **`crates/niridesk-wallpaperd/`** — 原生 `zwlr_layer_shell_v1` + `libmpv` FFI + `EGL/GLES 3.2` 动态壁纸引擎（`color_sample.rs` 共享 SHA-256 静态抽色缓存 + 视频首帧 `64×36` FBO 采样）。
6. **`crates/niridesk-greeter/`** — 原生 Wayland `greetd` 登录管理器界面（`power_badge.rs` 动态多电池徽章；已移除未用 `gtk4`/`gdk4` 依赖改用 `gdk-pixbuf`）。
7. **`crates/niridesk-capture/`** — 原生 `zwlr_screencopy_manager_v1` 截图、窗口磁吸、矢量标注、**Pin-to-Screen 悬浮贴图 (`pin_window.rs`)** 与 **异步离线二维码/OCR (`qr_scan.rs`)**。
8. **`crates/niridesk-rgb/`** — 零常驻纯 Rust Linux `hidraw` 主板 ARGB 与 Razer 无线鼠标控制器（Track 1B 动态主题同步与 `rgb mode`）。
9. **`crates/niridesk-stage/`（Phase 2 Milestone 1–3 光学舞台：`23` 个 `.rs`）** — 零 GTK / 零 `libmpv` / 零 `tiny-skia` 单 `EGL/GLES 3.2` 光学舞台（`1.6 MiB`），模块化结构：`main.rs`、`lib.rs`、`cli.rs`（`--role wallpaper|full`）、`ipc_server.rs`（零 `tokio` 单循环非阻塞 `0600` NDJSON 服务端）、`physics.rs`（解析弹簧 + `AdaptiveRefractionController` 强制 `adaptive_fade`）、`layout.rs`（单紧贴边栏显式 `exclusive_zone`、扫描线圆角 `build_squircle_blur_rects` 与仅胶囊 `build_input_rects`）、`shaders.rs`（零 `dFdx`/`dFdy` GLSL 320 es + 完整壁纸自适应缩放/模糊补边 + UI 叠加着色器 + CPU SDF 校验）、`egl_device.rs`（`main_device` 显式验卡 + 强制 `eglSwapInterval(0)`）、`gpu_pipeline.rs`（4K 静态壁纸 + 1/4 Dual-Kawase + `64×36` 异步 PBO + 256 B `std140` UBO + 光学 Rail 叠加合成）、**`rail/{mod,icon_cache,layout,input,state,gl_overlay}.rs`（单边光学 `Spatial Rail`：`FloatingIslands` 5 岛与 `UnifiedSpine` 4 向停靠布局、Hash 增量 HiDPI SNI 图标纹理槽缓存、指针点击/悬停/滚轮交互路由与 GLES 叠加管线）**、`wayland_host.rs`（每表面 `wl_surface::frame` 严格事件驱动 **Idle 0 FPS**、独立 `niridesk-stage-rail` 命名空间防 Niri 岛间透明缝隙双模糊、`wp_presentation v2`、`ClearWallpaper` 保持 Rail 存活与 `--smoke-nested`）、`self_test.rs`（**9/9** 无头验证）与 `ffi/{mod,egl,gles,pipewire,image_io,text_atlas}.rs`（零 `bindgen` FFI + 被动 `node.passive=true` PipeWire FFT + 运行时 `libpng16`/`libturbojpeg`/`libwebp` 解码 + **`dlopen` Pango/Cairo `512×512` LRU 文字图集与 5×7 ASCII 回退**）。

---

## 3. 分布式 Niri KDL 配置树 (`niri/`)

`niri/config.kdl` 与 `niri/preview.kdl` 按严格顺序组合模块化配置；其中后置覆盖与边缘特性完全物理隔离：

| 相对路径 (`niri/`) | 职责与管理方式 | 顺序与隔离说明 |
| :--- | :--- | :--- |
| `config.kdl` | 正式桌面 Niri >= 26.04 模块化入口清单 | **`conf/display-settings.kdl` 必须排第 1**（Niri 采纳首个匹配输出）；**`theme/theme.kdl` 必须在 `conf/desktop-settings.kdl` 之后** |
| `preview.kdl` | 隔离嵌套预览与 Chaos Monkey 专用入口 | **刻意不加载 `conf/01-startup.kdl` 与边缘硬件/本地覆盖**，并禁用 `recent-windows`（避免 `Mod=Alt` 下 `Alt+Tab` 冲突） |
| `conf/display-settings.kdl.example`（真实 `conf/display-settings.kdl` 已 git-ignore） | Studio 显示与输入域实时写回的机器本地显示器配置模板 | `include optional=true`；排首位确保覆盖手动 `monitor.kdl`；新克隆无此文件仍可合法验证 |
| `monitor.kdl.example`（真实 `monitor.kdl` 已 git-ignore） | 用户手写机器本地显示器兜底模板 | `include optional=true`；仅在 `display-settings.kdl` 未匹配或缺失时生效 |
| `conf/00-environment.kdl` | Wayland / Qt6ct / Fcitx5 `text-input-v3` / Electron 原生环境变量 | 不覆盖 `DISPLAY`（交给 `xwayland-satellite`） |
| `conf/01-startup.kdl` | 会话自启 `niri/scripts/start-session` 与截屏默认路径、`prefer-no-csd` | 仅由正式 `config.kdl` 加载 |
| `conf/input.kdl` | 键鼠触控板重复率、默认官方 **`Adwaita`** 光标主题、手势 | 与 `conf/desktop-settings.kdl` 解耦 |
| `conf/appearance.kdl` | 外观汇总入口（引入 `layout.kdl`、`animations.kdl`、`layer-rules.kdl`）+ 全局模糊与 Overview 缩放 | 聚合空间外观基础规则 |
| `conf/layout.kdl` / `conf/animations.kdl` / `conf/layer-rules.kdl` | 滚动平铺几何、弹簧动画、静态 Layer-Shell 隐私遮罩与原生壁纸嵌入规则 | 静态结构规则与 `theme/theme.kdl` 动态令牌分离 |
| `conf/workspaces.kdl` | 动态数字工作区说明与可选命名工作区模板 | 保持默认动态编号，不浪费空占位 |
| `conf/windows.kdl` | Studio、终端、Portal、`niridesk-capture`、视频播放器、Steam 子窗、画中画与密码器隐私窗规则 | 通用跨硬件应用窗口行为 |
| `conf/window-rules-games.kdl` | 通用跨显卡全屏游戏与启动器规则（AMD/Intel/NVIDIA 默认按需 VRR） | 不含单一显卡驱动规避（特定驱动规避已隔离到 `render-guard.kdl`） |
| `conf/binds.kdl` | 快捷键模块化索引 | 引入 `conf/binds/*.kdl` |
| `conf/binds/{apps,windows,workspaces,media-system}.kdl` | 分域快捷键绑定（应用/浮层、窗口列、工作区/多屏、截图/OCR/录屏/音量/亮度/电源） | 全仓零重复键位，经 `./check.sh --config` 自动去重校验 |
| `conf/render-guard.kdl.example`（真实 `conf/render-guard.kdl` 已 git-ignore） | **独立机器本地边缘文件模板**：由 `tools/niri-render-guard.sh` 在会话前自动维护的主渲染节点与可选 Intel `xe` 规避 | `include optional=true`；与 `local.kdl`、`custom-binds.kdl`、`custom-window-rules.kdl` 物理隔离；删除或重建不影响其他模块 |
| `conf/xe-vrr-matches.conf.example`（真实 `conf/xe-vrr-matches.conf` 已 git-ignore） | **可选 Intel `xe` VRR EBUSY 匹配规则模板**：供遇卡顿主机自填 `match ...` 行（脚本无硬编码个人游戏名单） | 仅在主显示显卡为 `xe` 且未设 `NIRIDESK_DISABLE_XE_VRR_QUIRK=1` 时过滤校验后并入 `render-guard.kdl` |
| `conf/custom-binds.kdl` | **独立边缘文件**：由 Studio Domain 9 (`system_identity.rs`) 独占管理的可视化自定义快捷键 | 写前全树 `niri validate`；独立受管标记块，出厂重置不抹除 |
| `conf/custom-window-rules.kdl` | **独立边缘文件**：由 Studio Domain 9 (`window_rules.rs`) 独占管理的可视化单应用窗口规则（`// BEGIN NIRIDESK CUSTOM WINDOW RULES` .. `// END NIRIDESK CUSTOM WINDOW RULES`） | `include optional=true`；写前全树 `niri validate`；与 `windows.kdl`/`window-rules-games.kdl`/`local.kdl` 物理隔离，出厂重置不抹除 |
| `conf/local.kdl` | **独立边缘文件**：纯用户手动个性化覆盖项（不再混放 render-guard、custom-binds 或 Studio custom-window-rules） | 仅供用户自由扩展 |
| `conf/desktop-settings.kdl` | Studio 管理的输入/焦点跟随/间隙覆盖项 | 由 `system_ops::kdl_and_prefs` 原子维护 |
| `theme/theme.kdl` / `theme/alacritty.toml` | `niridesk-design` 同步生成的权威主题令牌（`^niridesk-rail(-[a-z]+)?$` 覆盖 5 座悬浮岛）与终端配色 | 出厂即可运行；主题重载时原子更新 |
| `conf/language.kdl` | Studio 语言状态镜像注释文件（当前仅注释/保留给后续覆写） | 辅助配置审计一致性 |
| `scripts/{desktop,gpu-run,start-session}` | 零 Python 极薄 POSIX/Bash 启动与分流脚本 | `desktop` `<0.2ms` 转发 `niridesk-ctl`；`gpu-run` 复用 `tools/lib-gpu-topology.sh`，对 Mesa 注入 `DRI_PRIME`/`MESA_VK_DEVICE_SELECT`，对专有 NVIDIA PRIME offload **省略 `DRI_PRIME`**；`start-session` 最多等待 `5s` `graphical-session.target` |

---

## 4. 托管用户态与系统级 Drop-in 模板 (`systemd/`、`portals/` 与运行时配置)

| 模板 / 运行时路径 | 安装目标 | 作用与安全边界 |
| :--- | :--- | :--- |
| `systemd/niridesk-niri.target` | `~/.config/systemd/user/niridesk-niri.target` | 绑定 Niri 会话目标，拉起 `niridesk-shell.service` |
| `systemd/niridesk-shell.service.in` | `~/.config/systemd/user/niridesk-shell.service` | `Slice=session.slice`、`Environment=MALLOC_ARENA_MAX=2`、`KillMode=process`、`OOMPolicy=continue`（防止重启守护进程误杀 `app.slice` 应用） |
| `systemd/niri.service.d/10-gpu-render-guard.conf.in` | `~/.config/systemd/user/niri.service.d/10-gpu-render-guard.conf` | `ExecStartPre` 调用 `tools/niri-render-guard.sh` 校验 `render-guard.kdl` |
| `portals/niri-portals.conf` & `xdg-desktop-portal-wlr.conf` | `~/.config/xdg-desktop-portal*/` | 优先路由 `gnome` 门户并显式固定 **`FileChooser=gtk;`**（保障无 Nautilus 的 `minimal` 安装可用），保留 `wlr`/`gtk` 回退 |
| `systemd/greetd/{config.toml,niri-greeter.kdl}` | `/etc/greetd/`（可选手动 cutover） | 通用 Wayland 登录合成器（不写死输出名；默认 `Adwaita` 光标；内置缺失/崩溃 `2s` 退避防 VT1 重启风暴） |
| `systemd/udev/65-niridesk-rgb.rules` | `/etc/udev/rules.d/65-niridesk-rgb.rules`（可选 / Studio 一键） | `uaccess` 规则赋予当前活跃会话主板 ARGB 及**仅限鼠标 HID 接口 (`03/01/02`)** 的 Razer 设备非特权访问（不暴露键盘 HID） |
| `systemd/tmpfiles/99-niridesk-thp-madvise.conf` | `/etc/tmpfiles.d/99-niridesk-thp-madvise.conf`（可选 / Studio 一键） | 开机将 THP 设为 `madvise`、`defrag=defer+madvise`，使用 `w-` 优雅忽略不支持的内核 |
| `systemd/system/snapper-cleanup-retry.conf` | `/etc/systemd/system/snapper-cleanup.service.d/10-retry-lock.conf`（可选） | Btrfs Snapper 锁冲突有界重试（300s 内最多 3 次） |
| 运行时生成：`wireplumber/wireplumber.conf.d/51-niridesk-usb-audio-guard.conf` | `~/.config/wireplumber/wireplumber.conf.d/` | Studio Domain 4 按 `>= 96 kHz` USB 设备动态生成，仅匹配高速率 USB 节点 |
| 运行时生成：`pipewire/pipewire-pulse.conf.d/51-niridesk-wine-audio.conf` | `~/.config/pipewire/pipewire-pulse.conf.d/` | Studio Domain 4 生成，为 Wine/游戏流设置 `512/48000` 最小缓冲地板 |
| 运行时生成：`pipewire/pipewire.conf.d/52-niridesk-echo-cancel.conf` | `~/.config/pipewire/pipewire.conf.d/52-niridesk-echo-cancel.conf` | Studio Domain 4 (`audio_profiles.rs`) 生成，启用 PipeWire 内置 WebRTC 回声消除/降噪（`flags = [ ifexists nofail ]`），仅平滑重载用户 `pipewire.service` |
| 运行时生成：`environment.d/60-niridesk-proxy.conf` | `~/.config/environment.d/60-niridesk-proxy.conf` | Studio Domain 5 (`net_advanced.rs`) & `ConfigFilesManager` (`app.niridesk_proxy`) 生成，以 `0600` 原子写入隔离会话级 HTTP/HTTPS/SOCKS5/`NO_PROXY` 变量；停用时自动删除 |
| 运行时生成：`environment.d/61-niridesk-user-env.conf` | `~/.config/environment.d/61-niridesk-user-env.conf` | Studio Domain 10 (`arch_mirrors_bundle.rs` & `ConfigFilesManager` `app.niridesk_user_env`) 管理，严格校验 POSIX 变量名与控制字符并以 `0600` 原子写入，与 `60-niridesk-proxy.conf` 完全互不干扰 |
| 运行时生成：`app_launch_profiles.json` | `$XDG_STATE_HOME/niridesk/app_launch_profiles.json` | Studio Domain 6 (`device_tree.rs` & `apps_and_store/launch_spec.rs`) 以 `0o600` 原子写入单应用 `gamemode`/`mangohud`/`force_wayland` 与校验后 `custom_env`（严格拒绝 `LD_*`/`PATH`/`BASH_ENV` 与换行/NUL） |
| 运行时托管：Flatpak 用户级覆写 (`~/.local/share/flatpak/overrides/*`) | `~/.local/share/flatpak/overrides/` | Studio Domain 8 (`flatpak_containers.rs`) 通过非特权 `flatpak override --user` 管理单应用网络/IPC/Wayland/X11/音频/GPU/设备/文件系统权限，不触发 `pkexec` 且不触碰系统级 `/var/lib/flatpak` |
| 运行时按需：便携迁移包 (`.tar.gz`) | 用户自选导出路径（默认 `~/niridesk-migration-*.tar.gz`） | Studio Domain 10 (`arch_mirrors_bundle.rs` & `backup_reset.rs`) 基于严格白名单 `PORTABLE_BUNDLE_ALLOWLIST` 打包可移植用户态配置（含 `niridesk-bundle.json`），排除机器专属硬件/显示器 KDL、`shell.db`/密钥、代理与 `/etc`；导入经双阶段 `tar -tzf`/`-tzvf` 防 Tar-Slip/符号链接审查、`0o700` 暂存、全树 `niri validate -c` 与 `config-backups/` 快照事务写回 |
| 运行时按需：`/etc/sysctl.d/99-niridesk-studio.conf` | `/etc/sysctl.d/99-niridesk-studio.conf`（Polkit / `bootstrap.sh` 可选） | Studio Domain 10 (`kernel_tunables.rs`) 写入的 VM/游戏 `sysctl` 预设（绝不覆盖宿主机其他 `sysctl.d`） |
| 运行时按需：`/etc/udev/rules.d/66-niridesk-usb-no-autosuspend.rules` & `/etc/systemd/logind.conf.d/50-niridesk-power.conf` & `/etc/systemd/zram-generator.conf.d/50-niridesk.conf` | `/etc/udev/rules.d/`、`/etc/systemd/logind.conf.d/` & `/etc/systemd/zram-generator.conf.d/`（Polkit / `bootstrap.sh` 可选） | Studio Domain 6 (`hardware_control.rs`) 生成的独立 USB 防休眠、`logind` 电源键/合盖策略与 ZRAM 隔离 drop-in（不覆盖旧版 `/etc/systemd/zram-generator.conf`） |
| 运行时按需：`/etc/modules-load.d/99-niridesk-studio.conf` & `/etc/modprobe.d/99-niridesk-blacklist.conf` | `/etc/modules-load.d/` & `/etc/modprobe.d/`（Polkit） | Studio Domain 10 (`arch_maintenance.rs`) 管理的内核模块开机加载与模块黑名单（保护核心引导/存储/输入模块，写前备份） |
| 运行时受管区块：`/etc/hosts (# BEGIN NIRIDESK HOSTS)` | `/etc/hosts`（Polkit 局部修补） | Studio Domain 5 (`net_advanced.rs`) 仅更新 `# BEGIN NIRIDESK HOSTS` .. `# END NIRIDESK HOSTS` 区块内的本地域名映射，原样保留发行版与手工条目并在写前备份 |

---

## 5. 分布式故障隔离与爆炸半径矩阵（Rule 3.2 证明表）

下表记录每一项边缘组件发生**缺失、权限不足、格式损坏或被单独禁用**时的真实影响范围，确保**零交叉爆炸半径（Zero Cross-Blast Radius）**：

| 边缘组件 / 文件 | 唯一归属模块 | 缺失 / 禁用 / 损坏时的影响 | 是否波及其他边缘功能或核心桌面 | 隔离与一键恢复路径 |
| :--- | :--- | :--- | :--- | :--- |
| `niri/conf/render-guard.kdl` | `tools/niri-render-guard.sh` | 仅失去多卡主渲染节点固定或 `xe` 特定 VRR 规避 | **否**（`optional=true`；绝不影响 `custom-binds.kdl`、`local.kdl` 或单卡启动） | 删除文件或重跑 `./tools/niri-render-guard.sh` 自动重建 |
| `niri/conf/custom-binds.kdl` | `niridesk_sys::system_identity` | 仅用户自定义的额外快捷键失效 | **否**（`optional=true`；写前必经全树 `niri validate`，核心 `binds/*.kdl` 零影响） | Studio Domain 9 删除单条或清空文件即复原 |
| `niri/conf/custom-window-rules.kdl` | `niridesk_sys::window_rules` | 仅 Studio 定制的单应用浮动/透明/规则失效 | **否**（`optional=true`；写前必经全树 `niri validate -c`，内置 `windows.kdl`/`window-rules-games.kdl` 零影响） | Studio Domain 9 删除规则或清空/删除该文件即复原 |
| `niri/conf/local.kdl` | 用户个人手写覆盖 | 仅用户自写覆盖失效 | **否**（已与 `render-guard` / `custom-binds` / `custom-window-rules` 物理剥离） | Studio ConfigEditor 一键撤销备份或清空 |
| `niri/conf/window-rules-games.kdl` | 通用游戏规则 | 仅特定游戏全屏/VRR 规则回退默认窗口管理 | **否**（不影响桌面应用规则、核心合成器与 `niridesk-shell`） | Studio ConfigEditor 恢复备份 |
| `51-niridesk-usb-audio-guard.conf` & `51-niridesk-wine-audio.conf` | `niridesk_sys::audio_guard` | 仅取消高速率 USB 等比余量与 Wine 512 地板 | **否**（48 kHz 耳机、PipeWire 主进程与其他音频流完全不受影响） | Studio Domain 4 一键开关或删除 `~/.config/{wireplumber,pipewire}` drop-in |
| `52-niridesk-echo-cancel.conf` | `niridesk_sys::audio_profiles` | 仅移除 PipeWire 虚拟 WebRTC 回声消除/降噪节点 | **否**（内置 `flags = [ ifexists nofail ]`，缺模块时 PipeWire 静默跳过，绝不拖垮主音频流） | Studio Domain 4 关闭开关或删除该 drop-in 后重启用户 `pipewire.service` |
| `~/.config/environment.d/60-niridesk-proxy.conf` | `niridesk_sys::net_advanced` / `config_manager` | 仅新启动的用户会话应用不再继承 Studio 代理环境变量 | **否**（停用即自动删除，绝不干扰 `61-niridesk-user-env.conf`、其他 `environment.d/*.conf` 或系统网络栈） | Studio Domain 5 关闭代理开关或直接删除该文件 |
| `~/.config/environment.d/61-niridesk-user-env.conf` | `niridesk_sys::arch_mirrors_bundle` / `config_manager` | 仅新启动的用户会话应用不再继承用户自定义会话环境变量 | **否**（`0600` 独立 drop-in，绝不干扰 `60-niridesk-proxy.conf` 或核心合成器） | Studio Domain 10 清空环境变量或删除该文件，或从 `config-backups/` 撤销 |
| `$XDG_STATE_HOME/niridesk/app_launch_profiles.json` | `niridesk_sys::device_tree` / `apps_and_store::launch_spec` | 仅单个桌面应用回退默认无 `gamemoderun`/`mangohud`/额外 `custom_env` 启动 | **否**（加载时逐条过滤非法环境变量并跳过损坏条，绝不阻断应用启动器或波及 `gpu_app_prefs.json`） | Studio Domain 6 重置对应应用配方或删除该 JSON 文件 |
| `~/.local/share/flatpak/overrides/`（`flatpak override --user`） | `niridesk_sys::flatpak_containers` | 仅目标 Flatpak 应用回到上游默认沙箱权限 | **否**（纯用户级 Flatpak 目录，不触碰 `/var/lib/flatpak`、宿主机 `.desktop` 与 Arch pacman 包） | Studio Domain 8 `flatpak_sandbox` 一键「重置覆写」或删除 `~/.local/share/flatpak/overrides/<app_id>` |
| 便携迁移包 `.tar.gz` (`niridesk-bundle.json`) | `niridesk_sys::arch_mirrors_bundle` | 导入拦截或文件缺失仅终止本次迁移而不写入任何目标配置 | **否**（双阶段 `tar -tzf`/`-tzvf` 拒绝路径穿越/符号链接、严格白名单与 `32 MiB`/`4 MiB`/256 项上限、`niri validate -c` 门禁、不覆盖 `monitor.kdl`/`display-settings.kdl`/`render-guard.kdl`/`local.kdl`） | 导入前自动快照至 `config-backups/`，可直接在 Domain 10 一键还原 |
| `/etc/hosts` (`# BEGIN NIRIDESK HOSTS` 区块) | `niridesk_sys::net_advanced` | 仅 Studio 添加的本地域名映射失效 | **否**（严格限定仅操作标记区间，原样保留 `localhost` 与手工条目；畸形未闭合标记直接拒绝写入） | Studio Domain 5 清空列表应用，或从 `config-backups/etc.hosts/` 一键恢复 |
| `99-niridesk-thp-madvise.conf` & `99-niridesk-studio.conf` (`sysctl.d`) | `niridesk_sys::kernel_tunables` | 仅回退内核默认 THP / `vm.*` 参数 | **否**（`tmpfiles` 使用 `w-` 安全忽略；备份保留在 `config-backups/`） | Studio Domain 10 切换预设或删除单个 `/etc` drop-in |
| `/etc/modules-load.d/99-niridesk-studio.conf` & `/etc/modprobe.d/99-niridesk-blacklist.conf` | `niridesk_sys::arch_maintenance` | 仅取消 Studio 追加的开机模块加载或模块黑名单 | **否**（内置 `CRITICAL_PROTECTED_MODULES` 防误拉黑护盾，独立 `99-*` drop-in 绝不改写发行版模块规则） | Studio Domain 10 移除条目、从 `config-backups/` 还原或删除对应 `99-*` 文件 |
| `niridesk-rgb` & `65-niridesk-rgb.rules` | `crates/niridesk-rgb` + Domain 3 | 仅主板 ARGB 与 Razer 鼠标配置卡片隐藏或提示无权限 | **否**（零常驻进程；绝不阻塞显示设置、Shell 或 Studio 启动） | 按 `./control.sh print-cutover` 补装 udev 规则或直接忽略 |
| Waydroid LXC `cpuset` 绑核 | `system_ops::gaming_and_affinity` | 仅影响 Waydroid 容器内核核心分配 | **否**（无 Waydroid 时卡片自动降级隐藏，不触碰宿主进程绑核） | 在 Studio Domain 6 重新选择“全部核心”即可还原 |
| `~/.config/MangoHud/MangoHud.conf` | `system_ops::gaming_and_affinity` | 仅游戏内 MangoHud HUD 样式恢复默认 | **否**（无 `mangohud` 时仅提示未安装，零影响其他性能设置） | Studio Domain 6 一键切换 4 档预设或删改单文件 |
| `niridesk-wallpaperd` / `niridesk-capture` | 独立进程二进制 | 各自崩溃仅影响壁纸/截图，由 IPC 降级或重启 | **否**（独立进程边界，绝不拖垮 `niridesk-shell`、`niri` 或应用进程树） | 直接重触发快捷键或自动回退备用后端 |
| `snapper-cleanup-retry.conf` | 系统可选 drop-in | 仅取消 Snapper 锁冲突自动重试 | **否**（非 Btrfs/无 Snapper 系统自动跳过，Domain 7 优雅降级） | 移除 `/etc/systemd/system/snapper-cleanup.service.d/10-retry-lock.conf` |
| `66-niridesk-usb-no-autosuspend.rules`、`50-niridesk-power.conf` & `zram-generator.conf.d/50-niridesk.conf` | `niridesk_sys::hardware_control` | 仅恢复 USB 自动挂起、`logind` 默认按键/合盖策略或 ZRAM 压缩配置 | **否**（独立 drop-in 文件，绝不触碰发行版 `/usr/lib` 规则或既有 `zram-generator.conf`） | Studio Domain 6/7 一键还原或删除单个文件 |
| `/etc/default/scx` & `scx.service` | `niridesk_sys::deep_kernel` | 仅回退 Linux 内核默认 `EEVDF` 调度器 | **否**（内核原生保障安全回退；无 `scx-scheds` 时界面自动降级置灰） | Studio Domain 6 切回 `EEVDF` 即可零风险还原 |
