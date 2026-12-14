# Selandia Nyx · 日常维护、隔离测试与故障排查 (Maintenance)

## 1. 日常配置修改与自检流程

`~/.config/niri` 以符号链接指向本仓库的 `niri/` 目录。Niri 26.04 会在 KDL 文件保存后自动热加载合成器配置，但为防止语法错误影响运行会话，任何手动编辑后均应运行：

```bash
./check.sh --config         # <2s 完成 config.kdl + preview.kdl + niri-greeter.kdl 校验、include 与键位去重、shellcheck、systemd-analyze 及无损脚本自检矩阵
./check.sh --tests          # clippy -D warnings + 12-crate 全工作区测试 + 全部原生组件 --self-test（lock / shell / wallpaperd / greeter / capture / rgb / studio）
./control.sh status         # 检查全部 8 个 ~/.local/bin 软链接与源码过期状态、systemd 单元模板漂移、可选工具及系统级部署状态
./control.sh print-cutover  # 仅只读核查可选系统级文件（/usr/local/bin/selandia-greeter、udev 规则、greetd、snapper drop-in）并打印手动 sudo 指引
```

### 热重载、停靠边、语言与守护进程管理
- **热重载主题、停靠边与跨应用配色**：在 Niri 中按 **`Super+Ctrl+R`**，或执行：
  ```bash
  selandia-ctl reload
  selandia-ctl theme-reload --preset miku_blueprint --dark --edge left --eye-care comfort --opacity 0.95 --font-scale 1.0
  selandia-ctl dock-edge top          # 即时切换侧栏至 left | right | top | bottom
  selandia-ctl locale toggle          # 即时在 zh_CN（纯中文）与 en_US（纯英文）间切换
  ```
- **AI 侧栏、原生截图/识字、动态壁纸、硬件灯效与录屏**：
  ```bash
  selandia-ctl ai                                       # 切换 AI 助手侧栏 (Super+A)
  selandia-ctl ocr                                      # 原生选区识字并写入剪贴板 (Super+Shift+O，调用 selandia-capture + tesseract)
  selandia-capture region --annotate --copy --save      # 原生磁吸选区截图 + 10 工具矢量标注与脱敏
  selandia-capture edit /path/to/image.png --copy       # 独立打开原生截图编辑器
  selandia-rgb probe --json                             # 只读枚举主板 ENE MS-ARGB 与 Razer HyperSpeed hidraw 设备
  selandia-rgb rgb sync-theme --dry-run                 # 预览将当前 Selandia 主题色同步至主板 ARGB
  selandia-ctl record toggle                            # 启停 GPU 硬件屏幕录制 (Super+Shift+R)
  selandia-ctl record status                            # 查询当前屏幕录制状态
  ```
- **查看空间守护进程状态与实时日志**：
  ```bash
  selandia-ctl status
  selandia-ctl ping
  systemctl --user status selandia-shell.service
  journalctl --user -u selandia-shell.service -f
  ```
- **监听实时 IPC 事件广播流**：
  ```bash
  selandia-ctl events --count 20
  ```
- **重启空间守护进程（不中断 Niri 会话与应用）**：
  ```bash
  systemctl --user restart selandia-shell.service
  ```

---

## 2. 配置文件编辑、Diff 备份与 7 层健康体检

`selandia-studio` 的第 10 域 **配置与系统诊断 (`ConfigsAudit`)** 内置 `ConfigFilesManager` 与 `run_seven_layer_health_audit`：
- 修改任意模块化 `niri/conf/*.kdl` 或桌面配置前均展示统一 Diff 预览，并对 Niri 配置强制通过 `niri validate -c` 门禁校验，保存时自动写入时间戳备份至 `${XDG_STATE_HOME:-~/.local/state}/selandia-niri/config-backups/`，支持一键撤销最近一次变更。
- 支持一键执行 7 层桌面健康体检（合成器与显示输出、Intel Arc B580 `xe` `temp1..=20` 显卡与驱动、音频与多媒体、D-Bus 会话与 XDG 桌面门户、网络与安全、存储与内核参数、Niri 配置完整性）及事务级恢复默认设置。

---

## 3. 隔离嵌套预览与 5 阶段 Chaos Monkey 测试

开发调试或执行压测时，**严禁直接对正式宿主会话注入虚拟键鼠或高频洪水通知**。请始终使用 `niri/preview.kdl`（该配置刻意不加载 `conf/01-startup.kdl`，不会污染宿主 `systemd --user` 或正式 D-Bus 环境）：

```bash
# 1. 启动独立嵌套 Niri 预览窗口（内部 Mod 键自动映射为 Alt，按 Ctrl+Alt+Escape 退出）
niri --config niri/preview.kdl

# 2. 在嵌套 Niri 的 WAYLAND_DISPLAY、私有 D-Bus 与临时 Socket (--ephemeral 不写宿主 ~/.config) 下运行完整 5 阶段压测
dbus-run-session -- bash -c '
  export SELANDIA_PRIVATE_PROBE=1
  sock="$(mktemp -u /tmp/selandia-monkey-XXXXXX.sock)"
  ./target/release/selandia-shell --ephemeral --socket "$sock" &
  shell_pid=$!
  trap "kill $shell_pid 2>/dev/null || true; rm -f $sock" EXIT
  for _ in {1..40}; do ./target/release/selandia-ctl --socket "$sock" ping >/dev/null 2>&1 && break; sleep 0.05; done
  ./target/release/selandia-ctl --socket "$sock" monkey --wayland-input --rounds 1 --report /tmp/monkey-report.json
'
```

---

## 4. 锁屏、休眠唤醒与有界探测规范

1. **会话锁故障兜底 (`Super+L`)**：
   - `selandia-ctl lock` 首先以 `400ms` 超时向 `selandia-shell.sock` 请求 `LockSession`；一旦守护进程未启动或超时，立即在同一进程内直接 `execvp` 原生 `selandia-lock`，确保 `Super+L` 在任何极端状态下均能瞬间锁屏。
   - 若需单独验证本机 PAM、单语文案与 Wayland `ext-session-lock-v1` 链路健康度（不实际锁住屏幕），执行：
     ```bash
     selandia-lock --self-test --locale zh_CN
     selandia-lock --self-test --locale en_US
     selandia-lock --render-preview /tmp/lock-preview.png --corner-profile crisp
     ```
2. **屏幕休眠后主动亮屏**：
   - 按 **`Super+Ctrl+F12`** 可在锁屏或未锁屏状态下直接触发 Niri 26.04 原生 `power-on-monitors` 重新点亮 DPMS 输出。
3. **所有外部守护进程探测必须设置超时 (`timeout --kill-after=2s`)**：
   - 在脚本或终端诊断 D-Bus、`systemctl`、`pactl`、`nmcli`、`niri msg` 时，一律加装 `timeout --kill-after=2s 5s`，防止客户端在异常套接字 `poll()` 上无界挂起。

---

## 5. Phase 4 可选系统级切换与组件自检

项目日常运行全部位于用户态（`~/.local/bin`、`~/.config`），无需 root 权限。如需启用原生 `greetd` 登录界面、非特权主板/鼠标 `hidraw` 权限或 `snapper-cleanup` 锁冲突重试，可先运行只读检查：

```bash
./control.sh print-cutover
```

受管控的可选系统路径与仓库模板对照（脚本**绝不自动执行 `sudo`**，所有写入均需手动核对后执行）：
- `/usr/local/bin/selandia-greeter` $\leftarrow$ `target/release/selandia-greeter`
- `/etc/udev/rules.d/65-selandia-rgb.rules` $\leftarrow$ `systemd/udev/65-selandia-rgb.rules`
- `/etc/greetd/config.toml` & `/etc/greetd/niri-greeter.kdl` $\leftarrow$ `systemd/greetd/{config.toml,niri-greeter.kdl}`
- `/etc/systemd/system/snapper-cleanup.service.d/10-retry-lock.conf` $\leftarrow$ `systemd/system/snapper-cleanup-retry.conf`
- `/etc/tmpfiles.d/99-selandia-thp-madvise.conf` $\leftarrow$ `systemd/tmpfiles/99-selandia-thp-madvise.conf`（在 `linux-zen` 等默认开启 `THP=always` 的内核上切回 `madvise`，避免 Wine/Proton/Unity 游戏发生跨核 TLB shootdown 抖动）

4 个 Phase 4 原生组件均支持零副作用无头 `--self-test` 独立回归：
```bash
env -u WAYLAND_DISPLAY -u DISPLAY selandia-wallpaperd --self-test
env -u WAYLAND_DISPLAY -u DISPLAY selandia-greeter --self-test
env -u WAYLAND_DISPLAY -u DISPLAY selandia-capture --self-test
env -u WAYLAND_DISPLAY -u DISPLAY selandia-rgb --self-test
```
