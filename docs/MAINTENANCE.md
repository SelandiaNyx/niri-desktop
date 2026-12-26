# NiriDesk · 日常维护、隔离测试与故障排查 (Maintenance)

> 关联治理与仓库地图：[../AGENTS.md](../AGENTS.md) · [FILE_MAP.md](FILE_MAP.md) · [ARCHITECTURE.md](ARCHITECTURE.md)

---

## 1. 日常配置修改与自检流程

`~/.config/niri` 以符号链接指向本仓库的 `niri/` 目录。Niri 26.04 会在 KDL 文件保存后自动热加载合成器配置，但为防止语法错误影响运行会话，任何手动编辑后均应运行：

```bash
./check.sh --config         # <2s 完成 config.kdl + preview.kdl + workspaces.kdl + custom-{window-rules,binds}.kdl + local.kdl + niri-greeter.kdl 校验、FileChooser=gtk;、5/5 悬浮岛规则对等、155 条键位去重、43 项 Rust 永久门禁（含空文件 / `<=800`&`<=500` 行 / `.unwrap()` / 桩代码 / Rule 1 / `fs::read*` / `FS_WRITE` / `FS_COPY` / `FILE_CREATE` / `thread::spawn` / `CMD_OUTPUT` / `BARE_CMD` / `BIDI_PARITY` / `UNSAFE_API` / `ENV_MUT` / `TEMP_DIR` / `SAFETY:` / `PROCESS_EXIT` / `UNCHECKED_MEM` / `FLOAT_PARTIAL_CMP` / `DBG_ABORT` / `UNREACHABLE_MACRO` / `STATIC_MUT` / `DEPRECATED_HOME_DIR` / `PROD_PANIC_MACRO` / `SET_CURRENT_DIR` / `ALLOW_WARNINGS` / `LIBC_SYSTEM_EXEC` / `LIBC_UNSAFE_C_API` / `BIND_ALL_INTERFACES` / `INLINE_ASM` / `BLANKET_INNER_ALLOW` / `LIBC_PROC_INTERCEPT` / `UNSAFE_TRAIT` / `EXPOSED_PROVENANCE` / `PANIC_SET_HOOK` / `SYMBOL_EXPORT_ATTR` / `EXTERN_SYSTEM_ABI` / `MANUALLY_DROP` / `WORLD_WRITABLE_PERM` / `UNSPECIFIED_BIND` / `HINT_BLACK_BOX` / `DEV_MEM_ACCESS`）/ 0 Python / 活跃文档完整性，22 脚本 shellcheck（含 tools/lib/ 12 库）、hostile-path systemd-analyze 及无损脚本自检矩阵
./check.sh --tests          # clippy -D warnings + 14-crate（5 库 + 9 二进制）全工作区测试（最新计数见 ../VALIDATION.md）+ 全部 8 个支持 --self-test 的原生组件（lock / shell / wallpaperd / stage 10/10 / greeter / capture / rgb / studio）
./control.sh clean-cache    # 清理过期 Cargo 调试构建缓存（优先 cargo-sweep --time 14，否则安全清理 target/debug 并保留 target/release）
./control.sh repair         # install 的等价修复别名（重建链接与用户单元并刷新渲染守护）
./control.sh status         # 检查全部 9 个 ~/.local/bin 软链接与源码过期状态、systemd 单元模板漂移、可选工具及系统级 cutover 状态
./control.sh print-cutover  # 仅只读核查可选系统级文件（greeter、udev 规则、greetd、snapper drop-in、THP tmpfiles）与扩展 drop-in（ZRAM 50-niridesk.conf、99-niridesk-studio.conf、BT Experimental）并打印手动 sudo 指引
```

> **机器本地 Niri KDL 工作流**：`niri/monitor.kdl`、`niri/conf/display-settings.kdl`、`niri/conf/render-guard.kdl` 与 `niri/conf/xe-vrr-matches.conf` 均已 git-ignore，仓库仅追踪硬件无关的 `*.example` 模板。换机或排障时按需从对应 `.example` 复制启用；运行 `tools/system_optimize.sh --dry-run` 时，脚本已不再将 `bluez-utils` 与 `brightnessctl` 标为可清理旧包（`grim`/`slurp`/`satty` 注明为 `niridesk-capture` 缺失时的可选旧版回退）。

### 热重载、侧栏形态、停靠边、语言与守护进程管理
- **热重载主题、侧栏形态、停靠边与跨应用配色**：在 Niri 中按 **`Super+Ctrl+R`**，或执行：
  ```bash
  niridesk-ctl reload
  niridesk-ctl theme-reload --preset miku_blueprint --dark --edge left --eye-care comfort --opacity 0.95 --font-scale 1.0
  niridesk-ctl rail-style floating_islands --telemetry   # 热切换 floating_islands | unified_spine 及可选 --telemetry / --no-telemetry
  niridesk-ctl dock-edge top          # 即时切换侧栏至 left | right | top | bottom
  niridesk-ctl locale toggle          # 即时在 zh_CN（纯中文）与 en_US（纯英文）间切换
  niridesk-ctl theme-toggle           # 直切深浅配色
  niridesk-ctl night-light-toggle     # 直切夜览色温
  niridesk-ctl mode focus             # 一键桌面场景模式（focus | gaming | presentation | eco | undo）
  niridesk-ctl windows                # 直开 Omni-Ray 模糊窗口切换（Ctrl+W 关闭）
  niridesk-ctl commands               # 直开 Omni-Ray 命令面板（27 OS 动作 + 109 Studio 设置项）
  niridesk-ctl cast status            # 查看活跃 Niri 26.04 投屏流状态（动态/固定）
  niridesk-ctl cast window [id]       # 动态投屏切至焦点或指定窗口
  niridesk-ctl cast monitor [output]  # 动态投屏切至当前或指定显示器
  niridesk-ctl cast clear             # 清空动态投屏目标画面
  niridesk-ctl cast stop <session-id> # 按 session_id 停止单路 PipeWire 投屏
  niridesk-ctl cast stop-all          # 停止全部可停止的 PipeWire 投屏会话
  niridesk-ctl workspace rename <name> [--workspace <ref>]  # 运行时临时重命名工作区（不写盘）
  niridesk-ctl workspace unname [<ref>]                     # 清除工作区临时名称
  niridesk-ctl overview-toggle        # 切换 Niri 原生总览视图
  niridesk-ctl studio appearance --card appearance-stage-policy  # 直达 Domain 1 Phase 2 舞台驻留与 GTK4 渲染器策略卡片
  niridesk-ctl completions fish       # 生成原生 shell 补全（bash | fish | zsh；control.sh 与 PKGBUILD 自动安装）
  ```
- **深跳直达 Studio 指定域与卡片（`OpenStudioCard`）**：
  ```bash
  niridesk-ctl studio performance-gaming --card perf-scx-silicon   # 唤醒 Studio 并自动切换至对应子标签、滚动定位并高亮卡片
  niridesk-ctl studio configs-audit --card configs-portable-bundle # 直达 Domain 10 便携迁移包卡片
  niridesk-studio --tab packages-security --card pkg-flatpak-sandbox # 也可直接携带 --tab / --card 启动或激活单实例
  ```
- **AI 侧栏、原生截图/识字、渲染守护、硬件外设与录屏**：
  ```bash
  niridesk-ctl ai                                       # 切换 AI 助手侧栏 (Super+A)
  niridesk-ctl ocr                                      # 原生选区识字并写入剪贴板 (Super+Shift+O)
  niridesk-capture region --annotate --copy --save      # 原生磁吸选区截图 + 10 工具矢量标注与脱敏
  niridesk-capture edit /path/to/image.png --copy       # 独立打开原生截图编辑器
  ./tools/niri-render-guard.sh --dry-run --config niri/conf/render-guard.kdl  # 只读预演多卡渲染节点守护
  niridesk-rgb probe --json                             # 只读枚举主板 ARGB 与 Razer HyperSpeed hidraw 设备
  niridesk-rgb rgb sync-theme --dry-run                 # 预览将当前 NiriDesk 主题色同步至主板 ARGB
  niridesk-rgb rgb mode focus --dry-run                 # 预览按桌面场景模式同步灯效（Track 1B）
  niridesk-ctl record toggle                            # 启停 GPU 硬件屏幕录制 (Super+Shift+R)
  niridesk-ctl record status                            # 查询当前屏幕录制状态
  ```
- **查看空间守护进程状态与实时日志**：
  ```bash
  niridesk-ctl status
  niridesk-ctl ping
  niridesk-ctl doctor                                  # 只读健康诊断（零 sudo、不唤醒 D3cold 副卡）
  niridesk-ctl doctor --bundle ./niridesk-doctor.tar.gz # 导出零隐私脱敏 .tar.gz 排障诊断包（0600、tar 头 uid/gid=0）
  systemctl --user status niridesk-shell.service
  journalctl --user -u niridesk-shell.service -f
  ```
- **监听实时 IPC 事件广播流与安全重启守护进程**：
  ```bash
  niridesk-ctl events --count 20
  systemctl --user restart niridesk-shell.service       # 绝不中断 Niri 会话或 app.slice 用户应用
  ```

---

## 2. All-in-One Studio 运维、Polkit 提权与故障隔离

`niridesk-studio` 已将常见日常排障与系统级调优统一收束在 11 页（`Home` 总览 + 10 大模块化分段子标签控制域）内（后端模块化拆分与完整隔离矩阵见 [FILE_MAP.md](FILE_MAP.md)）：

- **全系统配置文件、`/etc` 事务编辑、`.pacnew`、会话环境变量与便携迁移包（Domain 10 `ConfigsAudit`）**：
  - `ConfigFilesManager`（位于 `crates/niridesk-sys/src/system_ops/config_manager/`）统一管理 **Niri 模块**（含独立隔离的 `conf/render-guard.kdl`、`conf/custom-binds.kdl` 与 `conf/custom-window-rules.kdl`）、**桌面应用配置**（含 `MangoHud.conf`、WirePlumber/PipeWire 护盾 drop-in、`52-niridesk-echo-cancel.conf`、`60-niridesk-proxy.conf` 与 `61-niridesk-user-env.conf`）与 **系统 `/etc` 配置**（`pacman.conf`、`makepkg.conf`、`mkinitcpio.conf`、`zram-generator.conf`（注：新配置优先写入隔离 drop-in `/etc/systemd/zram-generator.conf.d/50-niridesk.conf`）、`99-niridesk-thp-madvise.conf`、`99-niridesk-studio.conf`、`99-niridesk-blacklist.conf`、`greetd`、`hosts`、`environment` 及动态发现的 `sysctl.d`/`tmpfiles.d`/`modprobe.d`/`udev/rules.d`，`/etc/fstab` 始终只读保护）。
  - 保存前必经统一 Diff 预览与语法校验（KDL 调用 `niri validate -c`，并校验 SPA-JSON / `modules-load` / `modprobe` / 环境变量 syntax）；系统文件经标准 `pkexec` Polkit 鉴权写回；每次写入自动备份至 `${XDG_STATE_HOME:-~/.local/state}/niridesk/config-backups/` 支持在 Sub-tab 4 (`backup_reset/`) 浏览预览、清理与一键撤销。
  - **Arch `.pacnew`/`.pacsave` 治理与模块黑名单 (`arch_maintenance/`)**：Home 注意力横幅与 Domain 10 Sub-tab 3 (`pacnew-resolver`) 提供深度受限 `/etc` 扫描与统一 Diff，经二次确认 + Polkit 备份后合并或移除（自动屏蔽 `shadow`/`passwd`/`sudoers`/`polkit-1`/`crypttab` 等关键认证文件）；Sub-tab 1 (`kernel_modules/`) 可只读浏览 `/proc/modules`、隔离管理 `/etc/modules-load.d/99-niridesk-studio.conf` 与 `/etc/modprobe.d/99-niridesk-blacklist.conf`（禁止拉黑核心引导/存储/输入模块），并独立以 `0600` 原子管理 `~/.config/environment.d/61-niridesk-user-env.conf`。
  - **深化 7 层健康体检 (`health_audit/`) 与便携 `.tar.gz` 迁移包 (`arch_mirrors_bundle/`)**：Layer 6 纳入 `/etc/*.pacnew`/`.pacsave` 残余审计，Layer 7 纳入 `conf/{custom-window-rules,custom-binds,render-guard}.kdl` 结构校验及 `60`/`61` 会话环境 drop-in 校验；**恢复出厂默认 (`restore_factory_defaults_transactional`)** 保留全部硬件与自定义守卫文件；Sub-tab 4 的 `configs-portable-bundle` 支持按显式白名单导出可移植 `.tar.gz`（排除机器专属显示器/渲染守卫、`shell.db`/密钥与 `/etc`），导入前执行双阶段 `tar -tzf`/`-tzvf` 防 Tar-Slip/符号链接审查、`0700` 暂存、全树 `niri validate -c` 与 `config-backups/` 自动快照。
- **高采样率 USB、游戏音频防爆音护盾与 PipeWire 回声消除（Domain 4 `AudioCapture`）**：
  - `crates/niridesk-sys/src/audio_guard/` 动态探测 `>= 96 kHz` USB ALSA 播放节点，生成独立用户 drop-in `~/.config/wireplumber/wireplumber.conf.d/51-niridesk-usb-audio-guard.conf` 等比放大 `api.alsa.headroom` / `period-size`（保持 `~10.67 ms` 余量而不触碰 `48 kHz` 设备），并在 `~/.config/pipewire/pipewire-pulse.conf.d/51-niridesk-wine-audio.conf` 为 Wine/游戏设置 `512/48000` 安全缓冲地板。
  - `crates/niridesk-sys/src/audio_profiles/` 负责动态声卡配置文件/蓝牙编码切换与隔离 drop-in `~/.config/pipewire/pipewire.conf.d/52-niridesk-echo-cancel.conf`（WebRTC 回声消除/降噪，内置 `flags = [ ifexists nofail ]`）。
  - 若需临时排查，可在 Studio 一键关闭或直接移除对应独立 drop-in，完全不影响 PipeWire 主进程与其他音频配置。
- **网络代理、`/etc/hosts` 隔离区块与个性化窗口规则（Domain 5 & Domain 9）**：
  - `net_advanced/` 将会话代理隔离写入 `~/.config/environment.d/60-niridesk-proxy.conf`（停用即移除），并将 `/etc/hosts` 自定义域名严格限定在 `# BEGIN NIRIDESK HOSTS` .. `# END NIRIDESK HOSTS` 区间内备份后经 Polkit 原子更新。
  - `window_rules/` 将 Studio 定制的单应用窗口规则隔离写回 `niri/conf/custom-window-rules.kdl`（全树 `niri validate -c` 门禁，不影响 `windows.kdl` 与 `window-rules-games.kdl`）。
- **Systemd 服务、定时器、SMART/fstab、硬件拓扑与资源监控 Pro（Domain 6 & Domain 7）**：
  - Domain 7 支持 User (`--user`) 与 System (`Polkit`) 服务及 `.timer` 定时任务启停/立即触发（内置核心服务与核心定时器防误停护盾）、`systemctl cat` 定义 Popover、`systemd-analyze` 启动耗时定位、`smartctl`/NVMe 健康与只读 `/etc/fstab` 检验、一键跳转 `journalctl` 与 Btrfs Snapper 快照管理。
  - Domain 6 内置 **零子进程网络 RX/TX 与物理盘 Read/Write + IOPS 双波形 (`resource_io/`，仅本子标签可见时激活)**、**可检索 PCIe/IOMMU/USB 硬件设备树与一键复制零 PII 脱敏 Markdown 诊断报告 (`device_tree/`)**、2 秒实时刷新任务管理器（`/proc/<pid>` 详情、线程/cgroup、非特权/`pkexec` `nice` 调优、`SIGSTOP`/`SIGCONT` 挂起恢复，以及 **零特权单进程 Disk I/O、有界 `/proc/<pid>/fd` 与 TCP/UDP 套接字检视**），以及通用多厂商 GPU/APU 分流、Waydroid LXC cgroup v2 `cpuset.cpus` 绑核与 **统一单应用启动配方 (`app_launch_profiles.json`)**。
- **Flatpak 沙箱、实时容器与 Arch 镜像源测速（Domain 8 `PackagesSecurity`）**：
  - `flatpak_containers/` 通过非特权 `flatpak override --user` 管理单应用网络/IPC/Wayland/X11/音频/GPU/设备/文件系统权限，并支持一键重置至上游默认而不触发 `pkexec`；同时提供 Live Docker/Podman 容器 `Start`/`Stop`/`Restart` + 80 行脱敏日志及 Waydroid Android 应用启动。
  - `arch_mirrors_bundle/` 对 `/etc/pacman.d/mirrorlist` 执行有界 `curl` 延迟测速（离线环境平滑标注不可达）并在保留注释头前提下经备份 + Polkit 安全优选排序写回；`repo_upgrade/` 内置 **38 项核心受保护包护盾** (`PROTECTED_CORE_PACKAGES`) 防止误卸载，`firewall_ports/` 同时支持 `UFW` 与 `firewalld` (`--remove-port`) 规则删除。
  - 无线外设授权：Studio Domain 6 (`wireless_battery/`) 可通过 Polkit 一键安装仅限定鼠标 HID 接口 (`03/01/02`) 的 `/etc/udev/rules.d/65-niridesk-rgb.rules` 与开启 `BlueZ Experimental = true`。

---

## 3. 隔离嵌套预览与 5 阶段 Chaos Monkey 测试

开发调试或执行压测时，**严禁直接对正式宿主会话注入虚拟键鼠或高频洪水通知**。请始终使用 `niri/preview.kdl`（该配置刻意不加载 `conf/01-startup.kdl` 与本机边缘硬件覆盖，并禁用 `recent-windows` 防止 `Mod=Alt` 时 `Alt+Tab` 冲突，不会污染宿主 `systemd --user` 或正式 D-Bus 环境）。模块化压测器（`crates/niridesk-ctl/src/monkey/`）除原有 5 阶段外，已扩展 **Stage 1B**（`malformed_ipc.rs`：`24` 项畸形 IPC 帧头/尾随字节探测、`33` 项 `OpenStudioCard` ID 校验探测（`16` 合法 + `17` 非法）与 `DesktopMode` 校验探测）与 **Stage 5A**（`stage5_themes_edges/`：`FloatingIslands <-> UnifiedSpine` × 4 `DockEdge` × `show_telemetry` 矩阵），并在 `warmup_ops` 覆盖全浮层族且在基线/Stage 5/终态通过 `wait_for_reclaim_settled` 等待延迟 unmap 与 `350ms` `unrealize`/`malloc_trim(0)` 稳态回收；Stage 2 涵盖 Omni-Ray 逐级 `Esc` 校验及 `AxisSource::Wheel` 规范滚轮帧序，且 `niridesk-shell` 通过 `pending_unmaps` 帧时钟守卫防止快速翻转表面时触发 EGL mid-frame unmap 死锁：

```bash
# 1. 启动独立嵌套 Niri 预览窗口（内部 Mod 键自动映射为 Alt，按 Ctrl+Alt+Escape 退出）
niri --config niri/preview.kdl

# 2. 在嵌套 Niri 的 WAYLAND_DISPLAY、私有 D-Bus 与临时 Socket (--ephemeral 不写宿主 ~/.config) 下运行完整 5 阶段压测
dbus-run-session -- bash -c '
  export NIRIDESK_PRIVATE_PROBE=1
  sock="$(mktemp -u /tmp/niridesk-monkey-XXXXXX.sock)"
  ./target/release/niridesk-shell --ephemeral --socket "$sock" &
  shell_pid=$!
  trap "kill $shell_pid 2>/dev/null || true; rm -f $sock" EXIT
  for _ in {1..40}; do ./target/release/niridesk-ctl --socket "$sock" ping >/dev/null 2>&1 && break; sleep 0.05; done
  ./target/release/niridesk-ctl --socket "$sock" monkey --wayland-input --rounds 1 --report /tmp/monkey-report.json
'
```

---

## 4. 锁屏、休眠唤醒与有界探测规范

1. **会话锁故障兜底 (`Super+L`)**：
   - `niridesk-ctl lock` 首先以 `400ms` 超时向 `niridesk-shell.sock` 请求 `LockSession`；一旦守护进程未启动或超时，立即在同一进程内直接 `execvp` 原生 `niridesk-lock`，确保 `Super+L` 在任何极端状态下均能瞬间锁屏。
   - 若需单独验证本机 PAM、单语文案与 Wayland `ext-session-lock-v1` 链路健康度（不实际锁住屏幕），执行：
     ```bash
     niridesk-lock --self-test --locale zh_CN
     niridesk-lock --self-test --locale en_US
     niridesk-lock --render-preview /tmp/lock-preview.png --corner-profile crisp
     ```
2. **屏幕休眠后主动亮屏**：
   - 按 **`Super+Ctrl+F12`** 可在锁屏或未锁屏状态下直接触发 Niri 26.04 原生 `power-on-monitors` 重新点亮 DPMS 输出。
3. **所有外部守护进程探测必须设置超时 (`timeout --kill-after=2s`)**：
   - 在脚本或终端诊断 D-Bus、`systemctl`、`pactl`、`nmcli`、`niri msg` 时，一律加装 `timeout --kill-after=2s 5s`，防止客户端在异常套接字 `poll()` 上无界挂起。

---

## 5. 全原生组件无头 `--self-test` 独立回归

全部 8 个面向界面/图形/硬件的原生二进制（全仓 9 个二进制中除 `niridesk-ctl` 外）均支持零副作用无头 `--self-test` 独立验证：

```bash
env -u WAYLAND_DISPLAY -u DISPLAY niridesk-lock --self-test
env -u WAYLAND_DISPLAY -u DISPLAY niridesk-wallpaperd --self-test
env -u WAYLAND_DISPLAY -u DISPLAY niridesk-stage --self-test
env -u WAYLAND_DISPLAY -u DISPLAY niridesk-greeter --self-test
env -u WAYLAND_DISPLAY -u DISPLAY niridesk-capture --self-test
env -u WAYLAND_DISPLAY -u DISPLAY niridesk-rgb --self-test
niridesk-shell --self-test
niridesk-studio --self-test
```
