# Selandia Nyx · 全仓库文件职责与分布式故障隔离地图 (`FILE_MAP.md`)

> **导航入口**：本文档遵循 [../AGENTS.md](../AGENTS.md) **规则 1 / 2 / 3** 编写，面向初次接手本项目的人类开发者与 AI 代理，提供全仓库目录结构、12 个 Rust Crate（重点覆盖 `selandia-sys` 与 `selandia-studio` `Home` + 10 大控制域）、分布式 Niri KDL 配置树、User/System Drop-in 模板，以及**分布式故障爆炸半径隔离矩阵**的权威地图。
> 关联文档：[README.md](../README.md) · [ARCHITECTURE.md](ARCHITECTURE.md) · [GPU_MONITORING.md](GPU_MONITORING.md) · [INSTALL.md](INSTALL.md) · [MAINTENANCE.md](MAINTENANCE.md)

---

## 1. 顶层脚本、构建清单与治理文档

| 路径 | 职责与边界 | 关键约束 / 安全红线 |
| :--- | :--- | :--- |
| `AGENTS.md` | 项目最高工程准则（规则 1：全 `x86_64` Arch 系与任意硬件通用适配；规则 2：All-in-One Studio 统一控制中枢；规则 3：高内聚模块化、分布式配置隔离与完备注释文档） | 所有改动提交前必查三项自检 |
| `Cargo.toml` / `Cargo.lock` | 12-Crate Rust 2024 Workspace 定义与离线锁文件 | 禁止引入需要 `bindgen`/`cmake` 的重型构建依赖 |
| `bootstrap.sh` | **从最小化 Arch Linux 一键直达完整桌面引导安装器**（支持交互 4 档套装选择及 `--profile minimal\|desktop\|gaming\|creator`、`--yes`、`--dry-run`、`--no-greeter`、`--no-reboot`、`--no-packages`、`--offline`）：动态探测 CPU 微码与 Intel/AMD/NVIDIA 显卡驱动、自动启用 `[multilib]`、完整 `pacman -Syu --needed` 安装桌面/中文输入法/常用 GUI 软件、编译安装全套 Rust 二进制与用户态配置、自动检测 `>= 96 kHz` USB 声卡生成防爆音护盾、并安全部署 `greetd`/udev/THP/ZRAM/`sysctl`/`UFW` 与系统服务 | 严禁 `pacman -Sy <pkg>`；完整保留宿主既有 ZRAM/UFW 配置；支持 `--dry-run` 零副作用预演 |
| `control.sh` | 零 Python 生命周期管理器（`bootstrap`/`install`/`build`/`update`/`status`/`doctor`/`check`/`uninstall`/`print-sudo-cleanup`/`print-cutover`） | 仅 `bootstrap` 经用户确认后执行特权安装；日常命令绝不自动执行 `sudo`，不破坏 `~/.local/state/selandia-niri/` |
| `install.sh` | 兼容旧习惯的极薄入口脚本，直接转发至 `control.sh` | 仅转发参数，不持有独立安装逻辑 |
| `check.sh` | 零 Python 确定性验证门禁（`--config` / `--tests` / `all`）：Niri KDL 校验、0 `.py` 扫描、`shellcheck`、`systemd-analyze`、Clippy `-D warnings`、Workspace 单测、7 组件 `--self-test`、动态 PCI GPU 枚举检查 | 严禁写死特定宿主机 PCI 地址或显示器名称 |
| `packages.txt` | 纯 Arch 官方仓库核心依赖清单（0 必需 AUR 包，0 Python/GTK3）与可选 `extra`/硬件增强包注释清单 | 与 `control.sh` / `tools/system_optimize.sh` 联动检查 |
| `tools/niri-render-guard.sh` | `niri.service` `ExecStartPre` 主渲染卡拓扑守护脚本：动态扫描 `/dev/dri/by-path/pci-*-render`、`sysfs` APU/dGPU 拓扑（Intel/AMD/NVIDIA 通用探测）与连接状态，生成并维护 `niri/conf/render-guard.kdl`（并自动剥离旧版 `conf/local.kdl` 残留块） | 状态一致时 0 磁盘写入；单卡/无独显主机自动解除锁定；仅在实际主卡使用 `xe` 时注入 VRR 规避 |
| `tools/system_optimize.sh` | 冗余旧桌面包逆向依赖审计（`--dry-run` / `--porcelain-cleanup`）与可选官方增强包安装脚本（仅 `--execute` 才交互式执行 `sudo pacman`） | 清理严格使用 `pacman -Rn`，禁止 `-Rns` 与 `pacman -Sy <pkg>` |
| `README.md` | 项目总览、12-Crate 拓扑、快捷键速查、All-in-One Studio 11 页（`Home` + 10 域）能力与压测入口 | 保持通用 Arch Linux 视角与零失效链接 |
| `HANDOVER.md` / `VALIDATION.md` | 架构演进交接备忘与 5 阶段 Chaos Monkey 验证规范 | 仅用于工程基线与验收参考 |

---

## 2. 12-Crate Rust 原生工作区地图 (`crates/`)

### 2.1 四大核心库 Crate

1. **`crates/selandia-ipc/`** — `$XDG_RUNTIME_DIR/selandia-shell.sock` 双编码 Unix Socket IPC 协议
   - `src/framing.rs`：8 字节帧头（`b"SNYX"` + 版本/编码标志 + 大端长度上限校验）。
   - `src/protocol.rs`：`DaemonRequest` / `DaemonResponse`、`ShellStateSnapshot`、`StudioTab`（`Home` 系统总览 + 10 大控制域共 11 页及历史别名）、`DockEdge`、`UiLocale`、`SubscribeEvents` 事件流。
   - `src/transport.rs`：异步 Unix Socket 服务端监听（`0600` 权限与陈旧套接字安全重绑）与 `<0.5ms` 客户端。
   - `src/lib.rs`：协议公开导出入口。
2. **`crates/selandia-design/`** — 设计令牌、WCAG AAA 对比度求解、GTK4 CSS 与跨应用同步器
   - `src/tokens.rs`：三大结构几何原型（`ArchitecturalCrisp` / `SoftTactile` / `TechnicalChamfer`）与语义色板令牌。
   - `src/presets.rs`：18 套精选深/浅双模预设（36 种组合）。
   - `src/contrast.rs`：IEC 61966-2-1 相对亮度与 WCAG AAA (`>= 7.0:1`) 二分对比度求解器。
   - `src/i18n.rs`：`tr(locale, zh, en)` 与纯净单语文案校验器（`validate_single_language_copy`）。
   - `src/gtk_css.rs`：在 GTK `4.24.2` `CssProvider` 下 36 态 0 错误/0 警告的共享 CSS 生成器。
   - **`src/writers/`（5 子模块，31 文件事务级跨生态同步器）**：
     - `src/writers/mod.rs`：`ThemeTargetPaths` 路径布局、`write_cross_app_themes` 31 文件防符号链接穿透事务编排与向后兼容 `pub use` 重导出门面。
     - `src/writers/atomic_io.rs`：`DesignWriteError`、写入前目录/目标符号链接排斥、`fsync` + `rename` 原子写、共享配置受管块合并器（`MANAGED_BEGIN`..`MANAGED_END`）与 TOML/INI/Lua 转义原语。
     - `src/writers/niri_gtk_qt.rs`：Niri `theme.kdl`、KDE `kdeglobals`、Qt6ct（`qt6ct.conf` + 22 角色调色板）、GTK 3/4 `settings.ini` 无损合并及 `gsettings` 门户同步。
     - `src/writers/terminals_editors.rs`：Alacritty `alacritty.toml`、Fish `selandia_theme.fish`、Neovim `selandia_palette.lua`（`/proc` 校验当前 UID 后 `SIGUSR1` 热重载）与 Yazi v26.9.1 `theme.toml`。
     - `src/writers/im_media_monitors.rs`：Fcitx5 `classicui` 矢量主题包 + `classicui.conf`、`btop` 主题与配置、`cava` 主题及 `mpv` OSD/OSC 受管块渲染。
   - `src/lib.rs`：设计系统公开入口。
3. **`crates/selandia-wayland/`** — 纯 Rust Wayland 协议层（0 `bindgen` / 0 `cmake`）
   - `src/clipboard.rs`：`ext_data_control_manager_v1` / `zwlr_data_control_manager_v1` 事件驱动剪贴板捕获（16 MiB 上限与密码管理器隐私过滤）。
   - `src/virtual_input.rs`：`zwp_virtual_keyboard_manager_v1`（自动粘贴与压测）与 `zwlr_virtual_pointer_manager_v1`。
   - `src/idle_and_effects.rs`：`ext_idle_notifier_v1` v2、`zwp_idle_inhibit_manager_v1`、`zwlr_gamma_control_manager_v1`（2500K–6500K 硬件 LUT）与 `ext_background_effect_manager_v1`。
   - `src/screencopy.rs`：`zwlr_screencopy_manager_v1` + `zxdg_output_manager_v1` 零子进程帧缓冲捕获与多屏旋转/缩放裁剪。
   - `src/lib.rs`：Wayland 协议后端导出入口。
4. **`crates/selandia-sys/`** — 系统底层 FFI、D-Bus、硬件遥测、持久化与全系统控制中心后端

#### `crates/selandia-sys/src/` 全模块职责详解

| 模块路径 | 职责范围与核心 API | 托管路径 / 协议 | 边界与不负责事项 |
| :--- | :--- | :--- | :--- |
| `system_ops/mod.rs` | `system_ops` 门面导出层：声明 6 个子模块、共享 `SystemOpsError` 与 `pub(crate)` 原子写/暂存/路径/单元校验辅助工具，并完整重导出全部公开 API | 无独立配置文件 | 不直接承载业务逻辑；确保上层 crate 零破坏兼容 |
| `system_ops/kdl_and_prefs.rs` | `InputSettingsKdl`、`DesktopSettingsKdl`、`AppearanceConfigFile`、`LanguageConfigFile`、`DefaultAppRole` (`xdg-mime`) 与 IANA 时区读写 | `conf/{input,desktop-settings,language}.kdl`、`theme/theme.kdl`、`~/.config/mimeapps.list` | 不触碰 `render-guard.kdl`、`custom-binds.kdl`、`local.kdl` |
| `system_ops/notification_rules.rs` | SwayNC 兼容单应用通知正则/紧急度过滤规则引擎 `NotificationRuleEngine` 与 CRUD | SQLite `state.db` (`notification_rules`) | 不负责 D-Bus 通知服务监听（由 `selandia-shell` 托管） |
| `system_ops/gaming_and_affinity.rs` | `/proc` 进程采样 (`ProcessSampler`)、单应用显卡路由 (`gpu_app_prefs.json`)、动态 CPU 拓扑探测 (`CpuTopologyInfo`)、用户/特权进程绑核、Waydroid LXC cgroup v2 `cpuset.cpus` 绑核、`scx-scheds`/`GameMode` 探测、MangoHud 4 预设切换 (`Minimal`/`Horizontal`/`Detailed`/`Full`) | `~/.config/MangoHud/MangoHud.conf`、`$XDG_STATE_HOME/selandia-niri/{gpu_app_prefs,cpu_affinity_prefs}.json`、`/var/lib/waydroid/lxc/waydroid/config` | 进程 `nice`/`SIGSTOP`/`SIGCONT`/详情归 `process_ctrl.rs` |
| `system_ops/storage_and_packages.rs` | 分区挂载/NVMe 温度、`UDisks2` 挂载弹出、缓存/回收站安全清理、`systemd` 只读服务列表与用户态单元启停、`journalctl` 结构化日志查询、只读 `pacman` 清单、容器/虚拟化与安全状态探测 | `/proc/mounts`、`/var/lib/pacman/local`、`UDisks2` D-Bus、`journalctl` | 系统级 systemd 启用/禁用/Boot 分析/Snapper 归 `systemd_ctrl.rs`；Polkit 防火墙/容器控制归 `autostart.rs` |
| `system_ops/config_manager.rs` | 全 OS 三分类配置编辑器 `ConfigFilesManager`（Niri 模块含 `niri.render_guard`、`niri.custom_binds` 与 `niri.custom_window_rules` / 桌面应用配置 / 系统 `/etc` via Polkit）、统一 Diff、`niri validate`/TOML/JSON 门禁、时间戳备份与一键撤销 | `niri/conf/*.kdl`、`$XDG_CONFIG_HOME/*`、`/etc/*`、`$XDG_STATE_HOME/selandia-niri/config-backups/` | 不修改 `/etc/fstab`（仅只读保护） |
| `system_ops/health_audit.rs` | 7 层只读系统健康体检 `run_seven_layer_health_audit` 与事务级恢复出厂默认 `restore_factory_defaults_transactional` | 检查全栈；出厂恢复刻意保留 `conf/render-guard.kdl`、`conf/custom-binds.kdl`、`conf/custom-window-rules.kdl`、`conf/local.kdl`、`monitor.kdl` | 不在体检中自动修改系统或触发 `sudo` |
| `arch_maintenance.rs` | 有界 `/etc` `*.pacnew`/`*.pacsave` 扫描器（深度上限 4，跳过无权限目录）、统一 Diff 与 Polkit 事务合并/移除；零子进程 `/proc/modules` 内核模块浏览器；独立 `modules-load.d`/`modprobe.d` 黑名单治理（保护 `CRITICAL_PROTECTED_MODULES`）；本地 `.bak` 归档浏览器与安全清理 | `/etc/**/*.pac{new,save}`、`/proc/modules`、`/etc/modules-load.d/99-selandia-studio.conf`、`/etc/modprobe.d/99-selandia-blacklist.conf`、`$XDG_STATE_HOME/selandia-niri/config-backups/` | 严禁自动覆写 `shadow`/`passwd`/`sudoers`/`polkit-1`/`crypttab`；严禁拉黑核心引导/存储/输入模块 |
| `desktop_appearance.rs` | Fontconfig UI/等宽/Nerd Font 动态枚举 (`fc-list`)、全 XDG 图标与光标主题扫描（0 硬编码主题名）、无损 GTK3/GTK4 `settings.ini` 写回、`gsettings` 门户同步及经 `niri validate -c` 门禁的光标设置 | `$XDG_CONFIG_HOME/gtk-{3,4}.0/settings.ini`、`$XDG_DATA_HOME/icons`、`/usr/share/icons`、`niri/conf/input.kdl` | 不负责跨生态色板与 CSS 生成（归 `selandia-design::writers`） |
| `input_devices.rs` | 零子进程 `/proc/bus/input/devices` 输入硬件分类检测（键盘/鼠标/触控板/手柄/数位板，过滤 ACPI/ALSA 噪音）、`Fcitx5` 在线诊断（`/proc` PID + `~/.config/fcitx5/profile`）与安全重启/配置启动、5 类扩展 XDG MIME 默认应用 (`xdg-mime`) | `/proc/bus/input/devices`、`$XDG_CONFIG_HOME/fcitx5/profile`、`~/.config/mimeapps.list` | 不触碰核心 4 类 `DefaultAppRole` 或 `/etc` 配置 |
| `audio_profiles.rs` | `pactl -f json list cards` 声卡配置文件切换器与蓝牙编码探测/切换（`LDAC`/`aptX HD`/`aptX`/`AAC`/`SBC-XQ`/`SBC`/`HFP`）、PipeWire 内置 WebRTC 回声消除/降噪 drop-in 治理（启用后平滑 `try-restart` 用户 `pipewire.service`）与只读 `EasyEffects` 探测 | `$XDG_CONFIG_HOME/pipewire/pipewire.conf.d/52-selandia-echo-cancel.conf`、`pactl` | 不负责音量/流混音/量子（归 `audio.rs`）或 USB/Wine 防爆音护盾（归 `audio_guard.rs`） |
| `net_advanced.rs` | `NetworkManager` 已保存连接枚举/连接/自启/安全删除 (`nmcli`)、WireGuard 接口与 Peer 只读探测（`wg show all dump` + `/sys/class/net/*/uevent` 回退）、隔离用户会话代理 drop-in、无损 `/etc/hosts` 隔离区块管理（备份 + Polkit） | `$XDG_CONFIG_HOME/environment.d/60-selandia-proxy.conf`、`/etc/hosts` (`# BEGIN SELANDIA HOSTS` .. `# END SELANDIA HOSTS`)、`nmcli`/`wg` | 绝不暴露 WireGuard 私钥/预共享密钥；不触碰标记区间外 `/etc/hosts` 内容 |
| `timers_smart.rs` | User (`--user`) + System (`Polkit`) `systemd` `.timer` 定时任务管理与立即触发（保护核心系统/keyring 定时器）、物理盘 SMART/NVMe 只读探测（sysfs + `lsblk -J` + 无特权 `smartctl`）、严格只读 `/etc/fstab` 与 `/proc/mounts`/`/proc/swaps` 交叉校验 | `systemd` 定时器、`/sys/block/{nvme*,sd*,vd*}`、`/etc/fstab`（仅只读） | 严禁写入 `/etc/fstab` 或禁用核心安全定时器 |
| `window_rules.rs` | 隔离的 Niri 可视化自定义窗口规则引擎（写入前验证正则/透明度/防 KDL 注入并暂存全树 `niri validate -c`）、SQLite 通知历史读取器（`shell.db`）与 `D-Bus`/`notify-send` 测试通知派发器 | `niri/conf/custom-window-rules.kdl` (`// BEGIN SELANDIA CUSTOM WINDOW RULES` .. `// END SELANDIA CUSTOM WINDOW RULES`)、`$XDG_STATE_HOME/selandia-niri/shell.db` | 不触碰 `windows.kdl`、`window-rules-games.kdl`、`render-guard.kdl`、`custom-binds.kdl`、`local.kdl` |
| `app_store_and_netsec.rs` | 6 大类 32 款精选官方 GUI 软件商店（零子进程 `/var/lib/pacman/local` 安装探测）、实时 Arch 仓库/AUR 搜索 (`pacman`/`paru`/`yay -Ss`)、Polkit 官方软件一键安装与安全卸载（保护 18 个核心包、严禁 `-Rns`）、支持更新前自动 Snapper 快照的安全全系统滚更、`ss -tulpn` 实时监听端口与进程归属探测、UFW/firewalld 端口规则读写与增删、用户账户/登录 Shell (`chsh`) 与 `greetd` 登录壁纸同步 | `/var/lib/pacman/local`、`/etc/ufw/*`、`/etc/shells`、`/usr/share/backgrounds/selandia-greeter.jpg` | 绝不使用 `pacman -Sy <pkg>` 或 `-Rns`；仅官方仓库包直走 Polkit，AUR 提供清晰辅助 |
| `deep_kernel.rs` | 实时 `sched_ext` (`scx_lavd`/`scx_bpfland`/`scx_rusty`/`scx_flash`/EEVDF) 内核调度器探测与 Polkit 热切换（无损写入 `/etc/default/scx` + 服务切换）、CPU 调速器 / EPP / Intel & AMD 睿频实时控制、GPU PCIe 链路速度与带宽 / ReBAR / Vulkan ICD / VA-API 驱动深度探测、GRUB 与 `systemd-boot` 引导器及已装内核清单 + 默认启动内核切换 + 一键创建 Snapper 快照 | `/etc/default/scx`、`/sys/devices/system/cpu/cpufreq/*`、`/sys/bus/pci/devices/*`、`/etc/default/grub`、`/boot/loader/loader.conf` | 所有写操作仅限白名单键值并经 Polkit 鉴权；不支持的硬件/引导器优雅降级为只读 |
| `hardware_control.rs` | 全系统 `hwmon` 温度与风扇 RPM 传感器矩阵（跳过休眠设备与异常值）、USB 外设防自动休眠断连管理器（写独立 `/etc/udev/rules.d/66-selandia-usb-no-autosuspend.rules` + `udevadm` 重载）、笔记本电池充电上限控制（含 `tmpfiles.d` 开机持久化）、`logind` 电源键/合盖策略 drop-in、可视化 `zram-generator.conf` 配置器与 `systemd-oomd`/`fstrim.timer` 维护单元开关 | `/sys/class/hwmon/*`、`/sys/bus/usb/devices/*`、`/etc/udev/rules.d/66-selandia-usb-no-autosuspend.rules`、`/etc/systemd/logind.conf.d/60-selandia-power.conf`、`/etc/systemd/zram-generator.conf` | 无电池的台式机自动降级提示；独立 udev/logind drop-in 绝不覆盖发行版默认配置 |
| `wireless_battery.rs` | 通用多源无线外设电量引擎：融合 `UPower` D-Bus、内核 `/sys/class/power_supply/*` (`scope=Device`)、`BlueZ Battery1` 与通用只读 Razer `hidraw` (`0x1532`) 90 字节电量查询（去重排序），并识别无标准 HID 电量接口的 2.4GHz 私有接收器，提供 Polkit 一键开启 `BlueZ Experimental` 蓝牙电量与通用 `65-selandia-rgb.rules` `uaccess` 权限安装 | `org.freedesktop.UPower`、`/sys/class/power_supply/*`、`org.bluez.Battery1`、`/dev/hidraw*`、`/etc/bluetooth/main.conf`、`/etc/udev/rules.d/65-selandia-rgb.rules` | 严格只读探测绝不向未知 HID 发送写命令；`0600` 无权限设备优雅提示一键授权而不报错崩溃 |
| `audio_guard.rs` | 通用高采样率（`>= 96 kHz`）USB ALSA 等比缓冲护盾（按采样率保持 `~10.67 ms` 余量，不伤 `48 kHz` 设备）与 Wine/游戏 `pipewire-pulse` `512/48000` 防爆音下限 | `~/.config/wireplumber/wireplumber.conf.d/51-selandia-usb-audio-guard.conf`、`~/.config/pipewire/pipewire-pulse.conf.d/51-selandia-wine-audio.conf` | 不修改系统 `/etc/pipewire` |
| `autostart.rs` | 合并 XDG 自启扫描与开关、动态主机防火墙检测与 Polkit 启停（`ufw`/`firewalld`）、白名单容器服务控制（`docker`/`podman`/`waydroid-container`/`libvirtd`）、安全终端清理命令构造 | `/etc/xdg/autostart`、`$XDG_CONFIG_HOME/autostart` | 不自动执行高危 `pacman -Rns` |
| `kernel_tunables.rs` | 只读 sysfs/procfs 探测、`THP madvise`、`sysctl` VM/游戏参数、`pacman.conf` (`ParallelDownloads`/`Color`) 无损修补与备份 + Polkit 写回 | `/etc/tmpfiles.d/99-selandia-thp-madvise.conf`、`/etc/sysctl.d/99-selandia-studio.conf`、`/etc/pacman.conf` | 严格白名单键值校验，不整文件盲写 `/etc/pacman.conf` |
| `net_control.rs` | 多网卡 IPv4/IPv6/网关/DNS 探测、`NetworkManager` 5 档一键 DNS 预设切换、`sshd`/`tailscaled` Polkit 启停与用户级 `xdg-desktop-portal` 重启 | `nmcli`、`/sys/class/net`、`/etc/resolv.conf` | 严格校验连接名与白名单远程服务单元 |
| `process_ctrl.rs` | `/proc/<pid>` 深度剖析（线程数、PPID、nice、cgroup、RSS）、非特权 `setpriority` 与 `pkexec renice` 回退、`SIGSTOP`/`SIGCONT` 暂停恢复 | `/proc/<pid>/{status,stat,cgroup,cmdline,exe}` | 严禁操作 `pid <= 1`、跨 UID 进程或自进程 |
| `system_identity.rs` | OS/内核/架构/语言环境只读探测、RFC-1123 主机名 (`hostnamectl`) 与 NTP (`timedatectl`) 控制、Studio 可视化自定义快捷键读写（含旧 `local.kdl` 无缝迁移） | `niri/conf/custom-binds.kdl`（兼容读 `conf/local.kdl`）、`/etc/os-release` | `save_custom_keybinds_validated` 写入前必经暂存整树 `niri validate` |
| `systemd_ctrl.rs` | Session (`--user`) + System (`Polkit`) 全功能单元控制、关键系统单元防误停/防禁用保护、`systemctl cat` 32 KiB 检视、`systemd-analyze time/blame` 启动耗时分析、Snapper 只读快照概览 | `systemd` 用户与系统总线、`/etc/snapper/configs` | 禁止 `stop`/`disable` PID1/D-Bus/udev/Polkit/logind/NetworkManager |
| `niri.rs` | 异步 `$NIRI_SOCKET` JSON IPC 客户端、自动重连 `EventStream`、`NiriSnapshotManager` 与 `atomic_write_kdl_validated` | `$NIRI_SOCKET`、`niri/conf/display-settings.kdl` | 不持有桌面图层 UI |
| `hardware.rs` | 全平台 CPU/内存/ZRAM/NVMe/磁盘/网络与通用多厂商 GPU 动态枚举（`xe` ioctl、`i915`、`amdgpu`、`nvidia`/`nouveau`）、多厂商核显/独显/Ryzen APU 分类器（`GpuKind`、`classify_gpu_kind`、`parse_pci_bdf`、`format_dri_prime_pci_tag`）及 `fdinfo` 引擎负载采样 | `/sys/bus/pci/devices`、`/dev/dri/renderD*`、`/proc/<pid>/fdinfo/*` | 采样与分类前检查 `runtime_status != "suspended"`，0 写死 PCI 槽位且不唤醒休眠独显 |
| `audio.rs` | `libpulse.so` FFI + `pactl subscribe` 事件流、输出/输入/单应用混音控制、`pw-metadata` 动态与安全 `512` 游戏量子控制 | `libpulse`、`pactl`、`pw-metadata` | 不写 WirePlumber 磁盘配置（由 `audio_guard.rs` 负责） |
| `brightness.rs` | `/sys/class/backlight` 笔记本内建背光与 `libddcutil.so.5` (`VCP 0x10`) 合并节流调光引擎 | `/sys/class/backlight/*`、`/dev/i2c-*` | 缺省外接显示器或无 I2C 权限时优雅降级 |
| `dbus_services.rs` | 纯 `zbus` 异步客户端：`NetworkManager`、`BlueZ`（含电量）、`PowerProfiles`/`PerfOrchestrator`、`MPRIS`、`Logind` 锁/抑制器与 `PolkitAgent` | 系统与会话 D-Bus | 不直接渲染 UI |
| `sni_tray.rs` | 原生 `StatusNotifierWatcher` (`org.kde`/`org.freedesktop`)、`StatusNotifierHost`、`ARGB32` 像素转换与递归 `com.canonical.dbusmenu` | 会话 D-Bus SNI 协议 | 不负责 GTK 托盘按钮控件创建 |
| `wallpaper_engine/mod.rs` | 壁纸引擎门面导出层：`WallpaperError`、共享受限文件读取/私密原子写辅助及 5 个子模块向后兼容 `pub use` 重导出 | 无独立配置文件 | 不直接承载渲染或状态细节 |
| `wallpaper_engine/state.rs` | 无损 `wallpaper.json` 模式（`#[serde(flatten)]`）、逐输出连接器覆盖（`outputs.<connector>`）、队列增删改及 `WallpaperFitMode` 几何裁剪计算 | `$XDG_STATE_HOME/selandia-niri/wallpaper.json` | 不直接启动外部进程或扫描磁盘目录 |
| `wallpaper_engine/scanner.rs` | 固定 `~/Pictures/Wallpapers` SHA-256 去重导入/扫描、Steam `libraryfolders.vdf` 发现与 Workshop `431960` `project.json` 有界安全解析 | `~/Pictures/Wallpapers`、Steam `libraryfolders.vdf` / `431960` | 拒绝符号链接目录及 `>2 MiB` 清单 |
| `wallpaper_engine/scene_props.rs` | 交互式 `<project_dir>/project.json -> general.properties` 解析（BOM 剥离、本地化、HTML 净化、`bool`/`slider`/`combo`/`color`/`textinput`） | Workshop `project.json` | 不持久化覆盖值（覆盖值归 `state.rs`） |
| `wallpaper_engine/policies.rs` | 库筛选（保留本地壁纸不受工坊分级隐藏）、Niri `>= 92%` 窗口遮挡判定、PipeWire/`PerfMode::Gaming` 智能静音与 `PlaylistScheduler` 防重复洗牌调度 | 纯策略计算（0 磁盘/进程副作用） | 不直接调度进程或 IPC |
| `wallpaper_engine/controller.rs` | `WallpaperBackendController` 统筹 `selandia-wallpaperd` NDJSON IPC（主引擎）、`mpvpaper` JSON IPC 自动回退热切、`linux-wallpaperengine` 场景/网页启动与动态 DRM 输出发现 | `$XDG_RUNTIME_DIR/selandia-wallpaperd.sock`、`/sys/class/drm/card*-*/status` | 绝不写死显示器端口名；不向 `selandia-wallpaperd` 发自动 `SIGSTOP` |
| `apps_and_store.rs` | XDG `.desktop` 扫描、SQLite 常用度排序、Omni-Ray 速算/单位/色值解析、基于 `discover_gpus()` 的通用多厂商 GPU 路由分流（`resolve_gpu_env_overrides`：NVIDIA `__NV_PRIME_RENDER_OFFLOAD`+`DRI_PRIME=1`，Intel/AMD `DRI_PRIME=pci-...`+唯一 `MESA_VK_DEVICE_SELECT`）及 `systemd-run --user --scope` 启动 | `/usr/share/applications`、`~/.local/share/applications` | 不修改系统 `.desktop` 文件；单卡/无匹配拓扑优雅退回默认直启 |
| `ai.rs` | SQLite WAL 多轮 AI 会话、SSRF 安全校验证与 OpenAI/Gemini/DeepSeek/Ollama 流式请求及取消句柄 | `state.db` (`ai_*`)、`curl` | 严禁泄露密钥至日志 |
| `capture.rs` | `selandia-capture` 编排、`gpu-screen-recorder` 硬件录屏、Tesseract 离线识字（`chi_sim+eng` 回退 `eng`）、24 色取色环形历史 | `$XDG_STATE_HOME/selandia-niri/color-swatches.json` | 像素级选区覆盖层由 `selandia-capture` 独立进程绘制 |
| `db.rs` | SQLite 3.54 WAL 持久化引擎（剪贴板、通知、应用频率、AI 会话/消息、色板、通知规则） | `$XDG_STATE_HOME/selandia-niri/state.db` | 仅管理持久化层 |
| `pam.rs` | Linux-PAM `libpam.so` 直接 FFI 与三级无特权回退链（`selandia-lock` -> `swaylock` -> `login`） | `/etc/pam.d/{selandia-lock,swaylock,login}` | 不持有密码明文超过认证生命周期 |
| `telemetry.rs` | `/proc/self` RSS/FD 内存句柄审计与 D-Bus 名称校验辅助 | `/proc/self/statm`、`/proc/self/fd` | 仅用于混沌压测与健康监控 |

### 2.2 八大原生桌面与守护组件 Crate

1. **`crates/selandia-shell/`** — 常驻空间桌面守护进程 (`com.selandianyx.Shell`，核心结构：`main.rs`、`cli.rs`、`lib.rs`、`backend.rs`、`state.rs`、`notifications_dbus.rs`、`wayland_bridge.rs`、`tests/daemon_ipc_and_monkey.rs`)
   - **`src/daemon/` 全部 8 个模块化子系统**（由原巨型总控拆分）：
     - `daemon/mod.rs`：`ShellCoordinator` 结构体、表面组装 (`build`)、状态谓词及向后兼容 `pub use` 重导出门面。
     - `daemon/surfaces_lifecycle.rs`：Layer-Shell 表面呈现/退役、`KeyboardMode` 双缓冲合并、帧时钟延迟 offscreen unmap 与 `wl_region` 点击穿透掩码、同级浮层互斥、Niri 感知 Studio `Mod+I` 生命周期、显示器热插拔重绑与合成器模糊同步。
     - `daemon/theme_engine.rs`：有界 LRU `GtkCssProvider` 缓存、实时主题/护眼/圆角/停靠边/语言热切换、`appearance.json`/`language.json` 持久化与 16ms 延迟展示层 CSS 级联清理。
     - `daemon/domain_pipelines.rs`：剪贴板 SQLite WAL 写入与启动、SwayNC 规则评估与 D-Bus 通知同步、混合壁纸 `650ms` 交接、录屏/OCR 反馈及 AI 多轮流式管道。
     - `daemon/ui_events.rs`：GTK4 主线程 `UiEvent` 总分发器（面板切换、PipeWire/亮度/夜览、Wi-Fi/蓝牙/无线电量、SNI 托盘、Polkit/电源动作及后台快照同步）。
     - `daemon/ipc_dispatch.rs`：Unix Socket `DaemonRequest` -> `DaemonResponse` 调度器与实时 GTK4 `MonkeyProbe` 压测执行器。
     - `daemon/runtime.rs`：启动期 EGL/GSK 着色器预热、`--self-test`、`--render-showcase` 与生产态 Tokio + GTK4 守护主循环（`SIGTERM`/`SIGINT` 优雅退出与 WAL checkpoint）。
     - `daemon/tests.rs`：集成 GTK4 + `ShellCoordinator` 验证套件（10 空间表面纯单语文案、四向 `DockEdge` 重排、`Mod+I` 切换、规则引擎与无线电量同步）。
   - **`src/surfaces/` 全部 11 个模块**：
     - `mod.rs`：图层生命周期与通用锚定/过渡协调。
     - `rail.rs`：四向自适应 `Nyx Rail`（工作区列点、运行窗口栏、SNI 系统托盘、**无线外设电量胶囊**、录屏状态胶囊）。
     - `quick_deck.rs`：快捷控制面板（音量/声卡、亮度/夜览、Wi-Fi/蓝牙、**无线外设电量卡片**、4 档性能模式、主题切换、MPRIS、按需 CPU/GPU 波形）。
     - `ai_drawer.rs`：原生 AI 助手侧栏抽屉（多轮会话、模型预设、流式输出、剪贴板/系统上下文注入）。
     - `omniray.rs`：Omni-Ray 应用启动器、窗口直达、数学/单位/色彩速算器与视觉剪贴板。
     - `notifications.rs`：全键盘导航通知中心与月历抽屉（`Ctrl+F` 检索、规则联动）。
     - `osd.rs`：零点击穿透 `0×0` 输入区域 `Micro-OSD`（含取色对比环）。
     - `toast.rs`：瞬时桌面通知气泡与操作按钮。
     - `power.rs`：5 键触感电源面板（锁屏/挂起/注销/重启/关机）。
     - `polkit.rs`：原生 Wayland Polkit 鉴权提示表面。
     - `wallpaper.rs`：GTK4 壁纸交叉淡入与后端桥接层。
2. **`crates/selandia-studio/`** — All-in-One 系统设置工作台 (`com.selandianyx.Studio`，核心：`main.rs`、`lib.rs`、`window.rs`、`runtime.rs`、`search_jump.rs`、`style.rs`、`i18n_helpers.rs`)
   - **`src/domains/` 系统总览首页 + 全部 10 大模块化控制域 + 协调器**：
     - `mod.rs`：`DomainCoordinator`（代际取消 `spawn_scoped`、卡片滚动闪烁锚点、**子标签感知跳转 `register_card_in_subtab`**、主题/语言/跳转钩子），以及可复用的**页内分段子标签工作区 `build_subtab_bar` / `build_subtab_workspace`**（消除超长纵向滚动）。
     - `home_dashboard/{mod,hero_overview,auto_fixes,quick_tiles}.rs` (**Home，默认落地页**)：`hero_overview` 整机 2×4 概览（OS/内核/CPU 动态拓扑/主 GPU 与多卡数/内存与系统盘/会话/运行时长）；`auto_fixes` 7 层体检一键修复条（THP `madvise`、高采样率 USB 防爆音护盾、主机防火墙）、**有界只读 `/etc` `.pacnew`/`.pacsave` 提醒横幅（一键跳转 Domain 10 `"pacnew-resolver"`）**与无线外设电量权限/BlueZ 修复；`quick_tiles` 2×4 快捷控制磁贴 + 头部无线电量芯片 + **4 磁贴实时 Wave 1–2 子系统遥测条（`VPN`/`系统代理`/`Echo-Cancel`/`Systemd 定时器`）** + 2×2 快速直达工作台。
     - `appearance/{mod,themes_presets,shell_layout,fonts_sync,identity_account}.rs` (**Domain 1，4 分段子标签工作区**)：**主题与配色** (`themes_presets.rs`：3 结构原型 + 18 套 WCAG AAA 深浅预设/护眼/透明度/字号/排版预览)、**侧栏、语言与动效** (`shell_layout.rs`：四向 `Nyx Rail`/纯净中英切换/圆角/减弱动效/Niri 动画与毛玻璃)、**字体、图标与生态同步** (`fonts_sync.rs`：**Fontconfig UI/等宽与 Nerd Font 探测、XDG 图标与光标主题/大小 (`conf/input.kdl` + GTK `settings.ini` + `gsettings`)** + 9 目标跨生态同步矩阵)、**系统身份、账户与登录** (`identity_account.rs`：OS/RFC-1123 主机名/NTP/双时区时钟 + 用户账户/`chsh` + 一键同步 `greetd` 登录壁纸)。
     - `wallpapers/{mod,gallery,scene_controls,playlist_schedule,output_policies}.rs` (**Domain 2，4 分段子标签工作区**)：**壁纸画廊** (`gallery.rs`：本地 `~/Pictures/Wallpapers` SHA-256 去重导入 + Steam Workshop `431960` 画廊/96 缩略图 LRU)、**画面与交互参数** (`scene_controls.rs`：填充/焦点/缩放/模糊补边与动态场景 `project.json` 交互属性编辑器)、**播放列表与定时** (`playlist_schedule.rs`：队列排序清空/定时与播完 EOF 切换/防重复洗牌)、**多屏分配与智能策略** (`output_policies.rs`：**动态多显示器逐屏壁纸与填充覆盖 `outputs.<connector>`** + 全屏遮挡自动暂停与 PipeWire/游戏智能静音)。
     - `display_input/{mod,monitors_canvas,lighting_color,niri_layout,input_devices_ui,apps_peripherals}.rs` (**Domain 3，5 分段子标签工作区**)：**显示与画布** (`monitors_canvas.rs`：Cairo 交互式多显示器画布与 10s 自动回退)、**亮度与护眼** (`lighting_color.rs`：DDC/CI 与内建背光 + `2500K–6500K` 硬件夜览)、**布局与动效** (`niri_layout.rs`：Niri 平铺列宽/间隙/焦点环与动效倍率)、**输入与硬件设备** (`input_devices_ui.rs`：键鼠触控板与手势 + **实时 `/proc/bus/input/devices` 输入硬件检测器** + **`Fcitx5` 在线诊断与安全重启/配置**)、**默认应用与灯效** (`apps_peripherals.rs`：4 核心 + **5 扩展媒体/PDF/归档默认应用 (`xdg-mime`)** + 主板 ARGB 与 Razer 无线鼠标外设控制)。
     - `audio_capture/{mod,devices_profiles,mixer_guard,capture_record,ocr_colors}.rs` (**Domain 4，4 分段子标签工作区**)：**设备与配置文件** (`devices_profiles.rs`：PipeWire 输出/麦克风与 `150%` 增益 + **声卡配置文件与蓝牙编码切换 (`LDAC`/`aptX`/`AAC`/`SBC-XQ`/`SBC`/`HFP`)** + **隔离 PipeWire WebRTC 回声消除/降噪 (`52-selandia-echo-cancel.conf`) 与 `EasyEffects` 状态探测**)、**混音与防爆音护盾** (`mixer_guard.rs`：安全 `512` 游戏量子 + 通用 `>= 96 kHz` USB & Wine 防爆音护盾 + 单应用混音流)、**截图与硬件录屏** (`capture_record.rs`：原生 `selandia-capture` 截图与 `gpu-screen-recorder` 录屏)、**识字与取色历史** (`ocr_colors.rs`：离线 Tesseract OCR 与 24 色取色板)。
     - `network_remote/{mod,wifi_interfaces,vpn_proxy_hosts,bluetooth_devices,remote_services}.rs` (**Domain 5，4 分段子标签工作区**)：**网络与连接** (`wifi_interfaces.rs`：Wi-Fi 扫描连接、活跃网卡 IP/网关/DNS 与 5 档快速 DNS 预设、**NetworkManager 已保存配置管理**)、**VPN、代理与 Hosts** (`vpn_proxy_hosts.rs`：**WireGuard 隧道与 NM VPN 状态** + **隔离用户代理 `~/.config/environment.d/60-selandia-proxy.conf`** + **可视化 `/etc/hosts` 隔离区块 (`# BEGIN SELANDIA HOSTS`) 管理**)、**蓝牙与设备** (`bluetooth_devices.rs`：BlueZ 适配器/配对与电量)、**远程与门户** (`remote_services.rs`：`sshd`/`tailscaled` Polkit 启停与 `XDG Portal` 重启)。
     - `performance_gaming/{mod,silicon_scx,hwmon_usb_power,wireless_battery,gaming_affinity,task_manager}.rs` (**Domain 6，5 分段子标签工作区**)：**性能与调度** (`silicon_scx.rs`：4 档性能模式 + 实时 `sched_ext`/`scx` 内核调度器热切换 + CPU 调速器/EPP/睿频开关)、**监控与传感器** (`silicon_scx.rs` + `hwmon_usb_power.rs`：CPU+GPU 波形 + GPU PCIe/ReBAR/Vulkan/VA-API 硬件深度条 + 全系统 `hwmon` 温度与风扇 RPM 矩阵)、**游戏与绑核** (`gaming_affinity.rs`：MangoHud 4 预设 + 单应用 GPU 路由 + P/E/HT/Waydroid 绑核)、**任务管理器** (`task_manager.rs`：2s 实时刷新/`nice`/`SIGSTOP`/cgroup)、**外设与电源** (`wireless_battery.rs` + `hwmon_usb_power.rs`：无线外设电量中心 + 一键 `BlueZ Experimental`/`udev uaccess` 修复 + 空闲电源 + USB 防休眠断连 + 笔记本电池充电上限 + `logind` 电源键/合盖策略)。
     - `storage_services/{mod,disks_mounts,zram_maint,boot_kernels,systemd_units,timers_panel,journal_logs}.rs` (**Domain 7，4 分段子标签工作区，6 子模块**)：**磁盘与内存优化** (`disks_mounts.rs` + `zram_maint.rs`：磁盘挂载/NVMe/UDisks2 + **物理盘 SMART/NVMe 健康与只读 `/etc/fstab` 检验** + 可视化 ZRAM 压缩配置器与 `systemd-oomd`/`fstrim.timer` 开关 + 缓存清理)、**内核引导与快照** (`boot_kernels.rs`：GRUB/`systemd-boot` 已装内核与默认启动内核切换 + Snapper 快照概览与一键立即创建快照)、**系统服务与定时任务** (`systemd_units.rs` + `timers_panel.rs`：User+System Polkit Systemd 管理器 + **User+System `.timer` 定时任务管理与立即触发** + `systemd-analyze` 启动耗时分析)、**实时系统日志** (`journal_logs.rs`：`journalctl` 结构化日志检视器)。
     - `packages_security/{mod,shared,app_store,repo_upgrade,installed_autostart,firewall_ports,containers}.rs` (**Domain 8，5 分段子标签工作区，6 子模块**)：**精选软件商店** (`app_store.rs`：6 大类 32 款常用 GUI 软件一键 Polkit 安装/卸载)、**仓库与滚更** (`repo_upgrade.rs`：更新前自动 Snapper 快照安全全系统滚更 + 实时 Arch 仓库/AUR 搜索 + 包统计与清理)、**已装软件与自启** (`installed_autostart.rs`：桌面应用统一控制行 + XDG 自启 + pacman 浏览器)、**防火墙与端口** (`firewall_ports.rs`：主机防火墙开关 + 实时监听端口与进程归属表 + 可视化 UFW/firewalld 端口规则增删 + 隐私/密钥环)、**容器与虚拟化** (`containers.rs`：Docker/Podman/Waydroid/Libvirt Polkit 控制)。
     - `notifications_keybinds/{mod,notif_rules,keybinds_matrix,window_rules_ui}.rs` (**Domain 9，3 分段子标签工作区**)：**通知规则与历史** (`notif_rules.rs`：单应用通知正则/紧急度规则 CRUD、快捷勿扰/清空、**SQLite 通知历史 (`shell.db`) 与实时测试通知发送**)、**快捷键管理与矩阵** (`keybinds_matrix.rs`：可视化自定义 Niri 快捷键管理器含冲突检测并隔离写回 `conf/custom-binds.kdl` + 可搜索全局 `<kbd>` 矩阵)、**应用窗口规则** (`window_rules_ui.rs`：**可视化 Niri 单应用窗口规则构建器**，校验后隔离写入 `conf/custom-window-rules.kdl`)。
     - `configs_audit/{mod,kernel_modules,config_editor,pacnew_audit,backup_reset}.rs` (**Domain 10，4 分段子标签工作区**)：**内核与模块调优** (`kernel_modules.rs`：THP `madvise`/`sysctl` VM 与游戏预设/`pacman.conf` 调优 + **零子进程 `/proc/modules` 浏览器与隔离 `/etc/modules-load.d/99-selandia-studio.conf` / `/etc/modprobe.d/99-selandia-blacklist.conf` drop-in 治理**)、**全系统配置编辑** (`config_editor.rs`：全 OS 三分类配置编辑器含 Polkit 编辑 `/etc`、统一 Diff、语法校验、备份与撤销)、**健康体检与 Pacnew** (`pacnew_audit.rs`：7 层只读健康体检 + **Arch `.pacnew`/`.pacsave` 扫描器、Diff 预览与 Polkit 事务合并/清理**)、**备份与出厂重置** (`backup_reset.rs`：KDL 快照与两步出厂恢复 + **本地 `.bak` 配置备份归档浏览器**)。
3. **`crates/selandia-ctl/`** — `<0.5ms` CLI 控制器与 5 阶段 `Xoshiro256**` Chaos Monkey 压测器（`main.rs`、`lib.rs`、`cli.rs`、`actions.rs`、`monkey.rs`、`mock_daemon.rs`、`wayland_input.rs`）。
4. **`crates/selandia-lock/`** — 原生 `ext-session-lock-v1` + `libpam` + `PR_SET_DUMPABLE=0` 会话锁（`main.rs`、`lib.rs`、`renderer.rs`、`security.rs`、`state_loader.rs`、`wayland_locker.rs`、`xkb.rs`、`build.rs`）。
5. **`crates/selandia-wallpaperd/`** — 原生 `zwlr_layer_shell_v1` + `libmpv` FFI + `EGL/GLES 3.2` 动态壁纸引擎（`main.rs`、`lib.rs`、`daemon.rs`、`ipc.rs`、`mpv_player.rs`、`renderer.rs`、`crossfade.rs`、`fit.rs`、`image_decode.rs`、`ffi/{mod,egl,gles,mpv,pixbuf}.rs`、`build.rs`）。
6. **`crates/selandia-greeter/`** — 原生 Wayland `greetd` 登录管理器界面（`main.rs`、`lib.rs`、`config.rs`、`ipc.rs`、`power.rs`、`renderer.rs`、`session.rs`、`wayland_greeter.rs`、`build.rs`、`tests/greeter_integration.rs`，无常规登录账户时自动退回纯输入提示 `DEFAULT_GREETER_USER = ""`）。
7. **`crates/selandia-capture/`** — 原生 `zwlr_screencopy_manager_v1` 截图、窗口 12px 磁吸、8× 放大镜取色、10 工具矢量标注、隐私脱敏与离线 OCR（`main.rs`、`lib.rs`、`cli.rs`、`overlay.rs`、`annotations.rs`、`niri_snap.rs`、`output.rs`、`theme.rs`、`error.rs`、`self_test.rs`）。
8. **`crates/selandia-rgb/`** — 零常驻纯 Rust Linux `hidraw` 主板 ARGB (`0cf2:7750` / `0416:5021`) 与 Razer DeathAdder V3 HyperSpeed (`1532:00c5`) 控制器（`main.rs`、`lib.rs`、`cli.rs`、`probe.rs`、`hidraw.rs`、`descriptor.rs`、`ene_argb.rs`、`razer.rs`、`theme_sync.rs`、`error.rs`）。

---

## 3. 分布式 Niri KDL 配置树 (`niri/`)

`niri/config.kdl` 与 `niri/preview.kdl` 按严格顺序组合模块化配置；其中后置覆盖与边缘特性完全物理隔离：

| 相对路径 (`niri/`) | 职责与管理方式 | 顺序与隔离说明 |
| :--- | :--- | :--- |
| `config.kdl` | 正式桌面 Niri >= 26.04 模块化入口清单 | **`conf/display-settings.kdl` 必须排第 1**（Niri 采纳首个匹配输出）；**`theme/theme.kdl` 必须在 `conf/desktop-settings.kdl` 之后** |
| `preview.kdl` | 隔离嵌套预览与 Chaos Monkey 专用入口 | **刻意不加载 `conf/01-startup.kdl` 与边缘硬件/本地覆盖**，防止污染宿主 `systemd --user` 与 D-Bus |
| `conf/display-settings.kdl` | Studio 显示与输入域实时写回的显示器配置 | `include optional=true`；排首位确保覆盖手动 `monitor.kdl` |
| `monitor.kdl` | 用户手写显示器兜底默认配置 | 仅在 `display-settings.kdl` 未匹配或缺失时生效 |
| `conf/00-environment.kdl` | Wayland / Qt6ct / Fcitx5 `text-input-v3` / Electron 原生环境变量 | 不覆盖 `DISPLAY`（交给 `xwayland-satellite`） |
| `conf/01-startup.kdl` | 会话自启 `niri/scripts/start-session` 与截屏默认路径、`prefer-no-csd` | 仅由正式 `config.kdl` 加载 |
| `conf/input.kdl` | 键鼠触控板重复率、光标主题、手势 | 与 `conf/desktop-settings.kdl` 解耦 |
| `conf/appearance.kdl` | 外观汇总入口（引入 `layout.kdl`、`animations.kdl`、`layer-rules.kdl`）+ 全局模糊与 Overview 缩放 | 聚合空间外观基础规则 |
| `conf/layout.kdl` / `conf/animations.kdl` / `conf/layer-rules.kdl` | 滚动平铺几何、弹簧动画、静态 Layer-Shell 隐私遮罩与原生壁纸嵌入规则 | 静态结构规则与 `theme/theme.kdl` 动态令牌分离 |
| `conf/workspaces.kdl` | 动态数字工作区说明与可选命名工作区模板 | 保持默认动态编号，不浪费空占位 |
| `conf/windows.kdl` | Studio、终端、Portal、`selandia-capture`、视频播放器、Steam 子窗、画中画与密码器隐私窗规则 | 通用跨硬件应用窗口行为 |
| `conf/window-rules-games.kdl` | 通用跨显卡全屏游戏与启动器规则（AMD/Intel/NVIDIA 默认按需 VRR） | 不含单一显卡驱动规避（特定驱动规避已隔离到 `render-guard.kdl`） |
| `conf/binds.kdl` | 快捷键模块化索引 | 引入 `conf/binds/*.kdl` |
| `conf/binds/{apps,windows,workspaces,media-system}.kdl` | 分域快捷键绑定（应用/浮层、窗口列、工作区/多屏、截图/OCR/录屏/音量/亮度/电源） | 全仓零重复键位，经 `./check.sh --config` 自动去重校验 |
| `conf/render-guard.kdl` | **独立边缘文件**：由 `tools/niri-render-guard.sh` 在会话前自动维护的主渲染节点与特定驱动规避（如 Intel `xe` EBUSY VRR workaround） | 与 `local.kdl`、`custom-binds.kdl`、`custom-window-rules.kdl` 物理隔离；删除或重建不影响其他任何模块 |
| `conf/custom-binds.kdl` | **独立边缘文件**：由 Studio Domain 9 (`system_identity.rs`) 独占管理的可视化自定义快捷键 | 写前全树 `niri validate`；独立受管标记块，出厂重置不抹除 |
| `conf/custom-window-rules.kdl` | **独立边缘文件**：由 Studio Domain 9 (`window_rules.rs`) 独占管理的可视化单应用窗口规则（`// BEGIN SELANDIA CUSTOM WINDOW RULES` .. `// END SELANDIA CUSTOM WINDOW RULES`） | `include optional=true`；写前全树 `niri validate`；与 `windows.kdl`/`window-rules-games.kdl`/`local.kdl` 物理隔离，出厂重置不抹除 |
| `conf/local.kdl` | **独立边缘文件**：纯用户手动个性化覆盖项（不再混放 render-guard、custom-binds 或 Studio custom-window-rules） | 仅供用户自由扩展 |
| `conf/desktop-settings.kdl` | Studio 管理的输入/焦点跟随/间隙覆盖项 | 由 `system_ops::kdl_and_prefs` 原子维护 |
| `theme/theme.kdl` / `theme/alacritty.toml` | `selandia-design` 同步生成的权威主题令牌与终端配色 | 出厂即可运行；主题重载时原子更新 |
| `conf/language.kdl` | Studio 语言状态镜像注释文件 | 辅助配置审计一致性 |
| `scripts/{desktop,gpu-run,start-session}` | 零 Python 极薄 POSIX/Bash 启动与分流脚本 | `desktop` `<0.2ms` 转发 `selandia-ctl`；`gpu-run` 动态枚举多厂商 PCI GPU 与 APU 拓扑注入 `DRI_PRIME` / `MESA_VK_DEVICE_SELECT` / NVIDIA Offload |

---

## 4. 托管用户态与系统级 Drop-in 模板 (`systemd/`、`portals/` 与运行时配置)

| 模板 / 运行时路径 | 安装目标 | 作用与安全边界 |
| :--- | :--- | :--- |
| `systemd/selandia-niri.target` | `~/.config/systemd/user/selandia-niri.target` | 绑定 Niri 会话目标，拉起 `selandia-shell.service` |
| `systemd/selandia-shell.service.in` | `~/.config/systemd/user/selandia-shell.service` | `Slice=session.slice`、`KillMode=process`、`OOMPolicy=continue`（防止重启守护进程误杀 `app.slice` 应用） |
| `systemd/niri.service.d/10-gpu-render-guard.conf.in` | `~/.config/systemd/user/niri.service.d/10-gpu-render-guard.conf` | `ExecStartPre` 调用 `tools/niri-render-guard.sh` 校验 `render-guard.kdl` |
| `portals/niri-portals.conf` & `xdg-desktop-portal-wlr.conf` | `~/.config/xdg-desktop-portal*/` | 优先路由 `gnome` 门户并保留 `wlr`/`gtk` 回退 |
| `systemd/greetd/{config.toml,niri-greeter.kdl}` | `/etc/greetd/`（可选手动 cutover） | 通用 Wayland 登录合成器（不写死特定显示器输出名） |
| `systemd/udev/65-selandia-rgb.rules` | `/etc/udev/rules.d/65-selandia-rgb.rules`（可选） | `uaccess` 规则赋予当前登录用户主板 ARGB 与 Razer 鼠标非特权访问 |
| `systemd/tmpfiles/99-selandia-thp-madvise.conf` | `/etc/tmpfiles.d/99-selandia-thp-madvise.conf`（可选 / Studio 一键） | 开机将 THP 设为 `madvise`、`defrag=defer+madvise`，使用 `w-` 优雅忽略不支持的内核 |
| `systemd/system/snapper-cleanup-retry.conf` | `/etc/systemd/system/snapper-cleanup.service.d/10-retry-lock.conf`（可选） | Btrfs Snapper 锁冲突有界重试（300s 内最多 3 次） |
| 运行时生成：`wireplumber/wireplumber.conf.d/51-selandia-usb-audio-guard.conf` | `~/.config/wireplumber/wireplumber.conf.d/` | Studio Domain 4 按 `>= 96 kHz` USB 设备动态生成，仅匹配高速率 USB 节点 |
| 运行时生成：`pipewire/pipewire-pulse.conf.d/51-selandia-wine-audio.conf` | `~/.config/pipewire/pipewire-pulse.conf.d/` | Studio Domain 4 生成，为 Wine/游戏流设置 `512/48000` 最小缓冲地板 |
| 运行时生成：`pipewire/pipewire.conf.d/52-selandia-echo-cancel.conf` | `~/.config/pipewire/pipewire.conf.d/52-selandia-echo-cancel.conf` | Studio Domain 4 (`audio_profiles.rs`) 生成，启用 PipeWire 内置 WebRTC 回声消除/降噪（`flags = [ ifexists nofail ]`），仅平滑重载用户 `pipewire.service` |
| 运行时生成：`environment.d/60-selandia-proxy.conf` | `~/.config/environment.d/60-selandia-proxy.conf` | Studio Domain 5 (`net_advanced.rs`) 生成，以 `0600` 原子写入隔离会话级 HTTP/HTTPS/SOCKS5/`NO_PROXY` 变量；停用时自动删除 |
| 运行时按需：`/etc/sysctl.d/99-selandia-studio.conf` | `/etc/sysctl.d/99-selandia-studio.conf`（Polkit / `bootstrap.sh` 可选） | Studio Domain 10 (`kernel_tunables.rs`) 写入的 VM/游戏 `sysctl` 预设（绝不覆盖宿主机其他 `sysctl.d`） |
| 运行时按需：`/etc/udev/rules.d/66-selandia-usb-no-autosuspend.rules` & `/etc/systemd/logind.conf.d/60-selandia-power.conf` | `/etc/udev/rules.d/` & `/etc/systemd/logind.conf.d/`（Polkit） | Studio Domain 6 (`hardware_control.rs`) 生成的独立 USB 防休眠与 `logind` 电源键/合盖策略 drop-in |
| 运行时按需：`/etc/modules-load.d/99-selandia-studio.conf` & `/etc/modprobe.d/99-selandia-blacklist.conf` | `/etc/modules-load.d/` & `/etc/modprobe.d/`（Polkit） | Studio Domain 10 (`arch_maintenance.rs`) 管理的内核模块开机加载与模块黑名单（保护核心引导/存储/输入模块，写前备份） |
| 运行时受管区块：`/etc/hosts (# BEGIN SELANDIA HOSTS)` | `/etc/hosts`（Polkit 局部修补） | Studio Domain 5 (`net_advanced.rs`) 仅更新 `# BEGIN SELANDIA HOSTS` .. `# END SELANDIA HOSTS` 区块内的本地域名映射，原样保留发行版与手工条目并在写前备份 |

---

## 5. 分布式故障隔离与爆炸半径矩阵（Rule 3.2 证明表）

下表记录每一项边缘组件发生**缺失、权限不足、格式损坏或被单独禁用**时的真实影响范围，确保**零交叉爆炸半径（Zero Cross-Blast Radius）**：

| 边缘组件 / 文件 | 唯一归属模块 | 缺失 / 禁用 / 损坏时的影响 | 是否波及其他边缘功能或核心桌面 | 隔离与一键恢复路径 |
| :--- | :--- | :--- | :--- | :--- |
| `niri/conf/render-guard.kdl` | `tools/niri-render-guard.sh` | 仅失去多卡主渲染节点固定或 `xe` 特定 VRR 规避 | **否**（`optional=true`；绝不影响 `custom-binds.kdl`、`local.kdl` 或单卡启动） | 删除文件或重跑 `./tools/niri-render-guard.sh` 自动重建 |
| `niri/conf/custom-binds.kdl` | `selandia_sys::system_identity` | 仅用户自定义的额外快捷键失效 | **否**（`optional=true`；写前必经全树 `niri validate`，核心 `binds/*.kdl` 零影响） | Studio Domain 9 删除单条或清空文件即复原 |
| `niri/conf/custom-window-rules.kdl` | `selandia_sys::window_rules` | 仅 Studio 定制的单应用浮动/透明/规则失效 | **否**（`optional=true`；写前必经全树 `niri validate -c`，内置 `windows.kdl`/`window-rules-games.kdl` 零影响） | Studio Domain 9 删除规则或清空/删除该文件即复原 |
| `niri/conf/local.kdl` | 用户个人手写覆盖 | 仅用户自写覆盖失效 | **否**（已与 `render-guard` / `custom-binds` / `custom-window-rules` 物理剥离） | Studio ConfigEditor 一键撤销备份或清空 |
| `niri/conf/window-rules-games.kdl` | 通用游戏规则 | 仅特定游戏全屏/VRR 规则回退默认窗口管理 | **否**（不影响桌面应用规则、核心合成器与 `selandia-shell`） | Studio ConfigEditor 恢复备份 |
| `51-selandia-usb-audio-guard.conf` & `51-selandia-wine-audio.conf` | `selandia_sys::audio_guard` | 仅取消高速率 USB 等比余量与 Wine 512 地板 | **否**（48 kHz 耳机、PipeWire 主进程与其他音频流完全不受影响） | Studio Domain 4 一键开关或删除 `~/.config/{wireplumber,pipewire}` drop-in |
| `52-selandia-echo-cancel.conf` | `selandia_sys::audio_profiles` | 仅移除 PipeWire 虚拟 WebRTC 回声消除/降噪节点 | **否**（内置 `flags = [ ifexists nofail ]`，缺模块时 PipeWire 静默跳过，绝不拖垮主音频流） | Studio Domain 4 关闭开关或删除该 drop-in 后重启用户 `pipewire.service` |
| `~/.config/environment.d/60-selandia-proxy.conf` | `selandia_sys::net_advanced` | 仅新启动的用户会话应用不再继承 Studio 代理环境变量 | **否**（停用即自动删除，绝不干扰同级 `environment.d/*.conf` 或系统网络栈） | Studio Domain 5 关闭代理开关或直接删除该文件 |
| `/etc/hosts` (`# BEGIN SELANDIA HOSTS` 区块) | `selandia_sys::net_advanced` | 仅 Studio 添加的本地域名映射失效 | **否**（严格限定仅操作标记区间，原样保留 `localhost` 与手工条目；畸形未闭合标记直接拒绝写入） | Studio Domain 5 清空列表应用，或从 `config-backups/etc.hosts/` 一键恢复 |
| `99-selandia-thp-madvise.conf` & `99-selandia-studio.conf` (`sysctl.d`) | `selandia_sys::kernel_tunables` | 仅回退内核默认 THP / `vm.*` 参数 | **否**（`tmpfiles` 使用 `w-` 安全忽略；备份保留在 `config-backups/`） | Studio Domain 10 切换预设或删除单个 `/etc` drop-in |
| `/etc/modules-load.d/99-selandia-studio.conf` & `/etc/modprobe.d/99-selandia-blacklist.conf` | `selandia_sys::arch_maintenance` | 仅取消 Studio 追加的开机模块加载或模块黑名单 | **否**（内置 `CRITICAL_PROTECTED_MODULES` 防误拉黑护盾，独立 `99-*` drop-in 绝不改写发行版模块规则） | Studio Domain 10 移除条目、从 `config-backups/` 还原或删除对应 `99-*` 文件 |
| `selandia-rgb` & `65-selandia-rgb.rules` | `crates/selandia-rgb` + Domain 3 | 仅主板 ARGB 与 Razer 鼠标配置卡片隐藏或提示无权限 | **否**（零常驻进程；绝不阻塞显示设置、Shell 或 Studio 启动） | 按 `./control.sh print-cutover` 补装 udev 规则或直接忽略 |
| Waydroid LXC `cpuset` 绑核 | `system_ops::gaming_and_affinity` | 仅影响 Waydroid 容器内核核心分配 | **否**（无 Waydroid 时卡片自动降级隐藏，不触碰宿主进程绑核） | 在 Studio Domain 6 重新选择“全部核心”即可还原 |
| `~/.config/MangoHud/MangoHud.conf` | `system_ops::gaming_and_affinity` | 仅游戏内 MangoHud HUD 样式恢复默认 | **否**（无 `mangohud` 时仅提示未安装，零影响其他性能设置） | Studio Domain 6 一键切换 4 档预设或删改单文件 |
| `selandia-wallpaperd` / `selandia-capture` | 独立进程二进制 | 各自崩溃仅影响壁纸/截图，由 IPC 降级或重启 | **否**（独立进程边界，绝不拖垮 `selandia-shell`、`niri` 或应用进程树） | 直接重触发快捷键或自动回退备用后端 |
| `snapper-cleanup-retry.conf` | 系统可选 drop-in | 仅取消 Snapper 锁冲突自动重试 | **否**（非 Btrfs/无 Snapper 系统自动跳过，Domain 7 优雅降级） | 移除 `/etc/systemd/system/snapper-cleanup.service.d/10-retry-lock.conf` |
| `66-selandia-usb-no-autosuspend.rules` & `60-selandia-power.conf` | `selandia_sys::hardware_control` | 仅恢复 USB 自动挂起或 `logind` 默认按键/合盖策略 | **否**（独立 drop-in 文件，绝不触碰发行版 `/usr/lib` 规则或其他外设） | Studio Domain 6 子标签页一键还原或删除单个文件 |
| `/etc/default/scx` & `scx.service` | `selandia_sys::deep_kernel` | 仅回退 Linux 内核默认 `EEVDF` 调度器 | **否**（内核原生保障安全回退；无 `scx-scheds` 时界面自动降级置灰） | Studio Domain 6 切回 `EEVDF` 即可零风险还原 |
