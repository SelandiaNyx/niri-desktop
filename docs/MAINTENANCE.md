# Selandia Nyx · 日常维护、隔离测试与故障排查 (Maintenance)

## 1. 日常配置修改与自检流程

`~/.config/niri` 以符号链接指向本仓库的 `niri/` 目录。Niri 26.04 会在 KDL 文件保存后自动热加载合成器配置，但为防止语法错误破坏运行会话，任何手动编辑后均应运行：

```bash
./check.sh --config   # <1s 完成 config.kdl + preview.kdl 校验与全部脚本 shellcheck 检查
```

### 热重载与守护进程管理
- **热重载主题与跨应用配色**：在 Niri 中按 **`Super+Ctrl+R`**（或执行 `selandia-ctl reload` / `selandia-ctl theme-reload --preset nyx_architectural --dark`）。无需重启 Niri 合成器或关闭任何已打开的应用窗口。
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

## 2. KDL 配置快照与事务恢复

`selandia-studio` 的第 6 域 **快捷键与配置快照 (`KeybindsConfig`)** 内置 `NiriSnapshotManager`：
- 修改任意模块化 `niri/conf/*.kdl` 前均强制通过 `niri validate -c` 门禁校验，校验失败自动原子回滚，绝不写入残损文件。
- 支持一键创建带时间戳的全量 `.kdl` 快照（保存在 `${XDG_STATE_HOME:-~/.local/state}/selandia-niri/snapshots/`），并可随时校验恢复至任意历史快照。

---

## 3. 隔离嵌套预览与 5 阶段 Chaos Monkey 测试

开发调试或执行破坏性压测时，**严禁直接对正式宿主会话注入虚拟键鼠或高频洪水通知**。请始终使用 `niri/preview.kdl`（该配置刻意不加载 `conf/01-startup.kdl`，不会污染宿主 `systemd --user` 或正式 D-Bus 环境）：

```bash
# 1. 启动独立嵌套 Niri 预览窗口（内部 Mod 键自动映射为 Alt，按 Alt+Shift+Escape 或 Mod+Alt+Escape 退出）
niri --config niri/preview.kdl

# 2. 在私有 D-Bus 与临时 Socket (--ephemeral 不写宿主 ~/.config) 下运行完整 5 阶段 Chaos Monkey 压测
dbus-run-session -- bash -c '
  sock="$(mktemp -u /tmp/selandia-monkey-XXXXXX.sock)"
  ./target/release/selandia-shell --ephemeral --socket "$sock" &
  shell_pid=$!
  trap "kill $shell_pid 2>/dev/null || true; rm -f $sock" EXIT
  for _ in {1..40}; do ./target/release/selandia-ctl --socket "$sock" ping >/dev/null 2>&1 && break; sleep 0.05; done
  ./target/release/selandia-ctl --socket "$sock" monkey --rounds 1 --report /tmp/monkey-report.json
'
```

---

## 4. 锁屏、休眠唤醒与有界探测规范

1. **会话锁故障兜底 (`Super+L`)**：
   - `selandia-ctl lock` 首先以 `400ms` 超时向 `selandia-shell.sock` 请求 `LockSession`；一旦守护进程未启动或超时，立即在同一进程内直接 `execvp` 原生 `selandia-lock`，确保 `Super+L` 在任何极端状态下均能瞬间锁屏。
   - 若需单独验证本机 PAM 与 Wayland `ext-session-lock-v1` 链路健康度（不实际锁住屏幕），执行：
     ```bash
     selandia-lock --self-test
     selandia-lock --render-preview /tmp/lock-preview.png
     ```
2. **屏幕休眠后主动亮屏**：
   - 按 **`Super+Ctrl+F12`** 可在锁屏或未锁屏状态下直接触发 Niri 26.04 原生 `power-on-monitors` 重新点亮 DPMS 输出。
3. **所有外部守护进程探测必须设置超时 (`timeout --kill-after=2s`)**：
   - 在脚本或终端诊断 D-Bus、`systemctl`、`pactl`、`nmcli`、`niri msg` 时，一律加装 `timeout --kill-after=2s 5s`，防止客户端在异常套接字 `poll()` 上无界挂起。
