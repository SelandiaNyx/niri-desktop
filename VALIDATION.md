# Selandia Nyx · 验证门禁与压测规范 (Validation)

## 1. 自动化验证矩阵 (`./check.sh`)

Selandia Nyx 采用多层确定性验证门禁，所有检查均可在不干扰宿主正式桌面会话的前提下独立执行：

| 验证命令 | 覆盖范围与门禁标准 |
| :--- | :--- |
| `./check.sh --config` | 1. `niri validate -c niri/config.kdl`、`niri/preview.kdl`、`niri/conf/custom-window-rules.kdl` 与 `systemd/greetd/niri-greeter.kdl` (`exit 0`)，必选 `include` 完整性、`custom-window-rules.kdl` `optional=true` 隔离性、`preview.kdl` 纯净隔离性与 `binds/*.kdl` 零重复键位校验（147 条绑定）<br/>2. 全仓 `*.py` 扫描（强制 **0 个 Python 文件**）与生产 Rust 源码永久门禁（**0 空模块 / 0 `todo!()` / 0 `unimplemented!()` / 0 Rule 1 硬编码路径或 PCI 地址**）<br/>3. 主题、systemd 单元模板、XDG Portal、`bootstrap.sh` 与 `packages.txt` 完整性检查，并在隔离临时 `XDG_CONFIG_HOME` 中运行 **`systemd-analyze --user verify`** 校验渲染后的 `selandia-shell.service`、`selandia-niri.target` 与 `10-gpu-render-guard.conf`（含单引号路径转义）<br/>4. 全量 **9 个** `.sh` 与 `niri/scripts/*` 可执行权限、`bash -n` 语法与 `shellcheck --severity=warning`（**0 警告**）<br/>5. 无损脚本自检矩阵：`niri-render-guard.sh --dry-run`、`gpu-run --env dgpu/igpu/pci-*`、`system_optimize.sh --dry-run/--porcelain-cleanup`、`bootstrap.sh --dry-run --yes --profile desktop/gaming` 与 `control.sh --dry-run install/update/repair/uninstall/print-sudo-cleanup/print-cutover/bootstrap/status` |
| `./check.sh --tests` | 1. `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets --offline -- -D warnings`（**0 错误，0 警告**）<br/>2. `RUSTFLAGS="-D warnings" cargo test --workspace --offline`（全 **12 个工作区 Crate** 单元、IPC 协议、`ZhCn`/`EnUs` 单语文案校验、GTK4 CSS 18 套预设 36 态解析与 5 阶段模拟守护进程集成测试，**520+ 用例 0 失败**）<br/>3. **全 7 端原生组件 `--self-test` 门禁**：`selandia-lock`、`selandia-shell`（含 Omni-Ray 14+86 命令面板纯单语审计）、`selandia-wallpaperd`、`selandia-greeter`、`selandia-capture`、`selandia-rgb` 与 `selandia-studio`（活跃显示环境下校验 `Home` + 10 大控制域全控件纯单语文案、144 态 CSS 与 `1120×760` 渲染基线） |
| `./check.sh` (`all`) | 串联 `--config` + `--tests` + 28 项核心运行 CLI 工具与官方 Arch 运行时包完整性 (`pacman -Q`) + 活跃 Niri 会话实时健康探测（`niri msg outputs`、`selandia-niri.target`、`selandia-shell.service` 与 `<0.5ms` `selandia-ctl ping`） |

---

## 2. 5 阶段确定性 Chaos Monkey 压测套件 (`selandia-ctl monkey`)

为确保 `selandia-shell` 在高频交互、真实 Wayland 键盘输入、系统托盘热插拔、异常剪贴板负载与四向停靠/主题热切换下零崩溃、零焦点劫持、零内存与句柄泄漏，`selandia-ctl` 内置了基于 `Xoshiro256**` 伪随机数生成器的 5 阶段混沌压测引擎。

### 隔离执行方式（不触碰正式桌面会话）
在独立嵌套 `niri --config niri/preview.kdl` 与私有 `dbus-daemon --session` 中启动 `selandia-shell --ephemeral --socket <temp.sock>`，随后运行：

```bash
selandia-ctl --socket "$MONKEY_SOCK" monkey \
    --seed 0x5E1A4D1A20260100 \
    --rounds 1 \
    --dbus-address "$PRIVATE_DBUS_ADDR" \
    --wayland-input \
    --report /tmp/selandia-monkey-report.json
```

### 5 大压测阶段与验收阈值
1. **Stage 1 — 高频图层状态机与并发 RPC 洪峰 (`640 × rounds` 次操作)**：
   - 随机化 `Open / Close / Toggle` 全部图层表面（`Launcher`, `Clipboard`, `QuickDeck`, `AiDrawer`, `Studio` 10 大控制域切换, `Notifications`, `PowerMenu`, `Osd`），叠加 8 客户端 `Bincode` + `Json` 并发突发请求，校验收敛关闭一致性与 **`p99 < 16 ms`** 响应延迟。
2. **Stage 2 — 真实 Wayland `zwp_virtual_keyboard_v1` 键盘控制门禁与 OSD/Toast 零抢焦点验证 (`320+ × rounds` 次操作)**：
   - **真实 Wayland 硬件键码门禁（嵌套 Niri 会话激活时）**：
     - 打开 `Launcher` (`Mod+Space`)，注入真实 `KEY_A`、`KEY_L`、`KEY_DOWN`、`KEY_TAB` 与渐进式双 `KEY_ESC`（首次 `Esc` 清空查询保持开启，二次 `Esc` 通过真实键盘关闭 `selandia-omniray`）；
     - 打开 `Clipboard` (`Mod+V`)，注入真实 `KEY_DOWN`、`KEY_UP`、`KEY_ESC`，断言 `selandia-omniray` 通过真实键盘关闭；
     - 打开 `Notifications` (`Mod+N`)，注入真实 `KEY_DOWN`、`KEY_D`（断言 `snapshot.dnd_enabled` 勿扰状态翻转）、`KEY_D`（恢复原状态）、`KEY_RIGHT`（月历日期导航）、`KEY_ESC`，断言 `selandia-notifications` 通过真实键盘关闭；
     - 打开 `AiDrawer` (`Mod+A`)，注入真实 `KEY_ESC`，断言 `selandia-ai` 通过帧时钟安全路径通过真实键盘关闭（零 `GDK_FRAME_PREPARING` 警告）。
   - 叠加 `zwlr_virtual_pointer_manager_v1` 移动/点击/滚轮注入（严格按 `axis -> axis_source(Wheel) -> frame` 顺序发送，Niri 零 `AxisSource` 警告）、`InspectTree` 几何校验，以及连续 **50 次触发 `selandia-osd` / `selandia-toast` 断言键盘焦点零丢失**。
3. **Stage 3 — D-Bus 通知洪峰与 4 项 SNI 系统托盘注册/断连压测**：
   - 发送 **`120 × rounds` 条真实 `zbus` `org.freedesktop.Notifications.Notify` 调用**（覆盖空字符串、`>10 KB` 中日韩/Emoji/未闭合 Pango 标记、越界紧急度与异常 `Variant` 类型、`CloseNotification` 及 `NotificationsClear` 未读归零校验）。
   - **SNI 系统托盘混沌验证**：在隔离会话总线上启动 4 个独立连接，注册 4 项携带 `ARGB32` `IconPixmap` 像素数据的 `org.kde.StatusNotifierItem` + `com.canonical.dbusmenu` 对象至 `org.kde.StatusNotifierWatcher`，校验 `snapshot.tray_item_count >= 4`，随后主动断开连接并验证 `NameOwnerChanged` 将 `tray_item_count` 干净回收至基线。
4. **Stage 4 — 二进制与超大剪贴板模糊语料注入 (`56 × rounds` 次写入)**：
   - 注入 `0 B` 空负载、含 `NUL` 字节文本、非法 UTF-8 序列、截断/损坏的 PNG/WebP/JPEG 头、合法 CRC32+zlib `1×1` 与 `2×2` RGBA PNG、`2 MiB` 大文本块、重复 SHA-256 去重、`x-kde-passwordManagerHint` 隐私过滤与高频清空。
5. **Stage 5 — 四向 `DockEdge` 重排、双语切换与 18 套预设 × 深浅（`36` 态）热切换门禁**：
   - 依次执行 `SetDockEdge` (`Left -> Right -> Top -> Bottom -> Left`) 并逐步校验 `snapshot.rail_edge` 与 0 GTK/CSS 警告；
   - 执行 `SetLocale` (`en_US -> zh_CN`) 实时语言切换校验；
   - 遍历 `selandia-design` 全部 **18 套 WCAG AAA 预设 × 深/浅模式（36 次热切换）**，强制门禁：
     - **崩溃/Panic 数 = `0`**，守护进程 PID 全程不变；
     - **GTK 4.24.2 CSS 解析错误/警告数 = `0`**，`stderr = 0 bytes`；
     - **全部 5 阶段操作最大响应延迟 `max < 50 ms`**（3 轮隔离实测 `p50 ≈ 66 us`、`p99 ≈ 2.44 ms`、全局 **`max = 9.95 ms < 10 ms`**）；
     - **稳定态物理内存增量 `RSS delta <= +24,576 KiB`**（3 轮实测 **`+748 KiB` / `+0.7 MiB`**）；
     - **文件描述符增量 `FD delta <= +4`**（3 轮实测 `-3`）。

---

## 3. 硬件与系统基线实测记录 (`Linux 7.3.6-zen1-2-zen`, Niri `26.04`)

- **显示器与缩放网格**：`DP-6` (`P275MV PLUS`, `3840×2160 @ 160.000Hz`, `1.25×` 逻辑视口 `3072×1728`, `/dev/i2c-29` `libddcutil` VCP `0x10` 硬件调光约 `50ms` 响应)；4K 全局毛玻璃核为 `passes 3; offset 3.5; noise 0.018; saturation 1.16`（搭配 `xray true` 缓存与视频播放器/OBS 防闪烁 VRR 规则）。
- **双显卡拓扑**：
  - `card0` / `renderD129` (`0000:03:00.0`, `8086:e20b` **Intel Arc B580**, `xe` 驱动)：`DRM_IOCTL_XE_DEVICE_QUERY` 单次 ioctl 实测总显存 `12,809,404,416 B` (`11.93 GiB`)；`hwmon` 传感器扩展支持 `temp1..=20`（覆盖 `pkg`/`vram`/`vram_ch_0..11`），`niri-render-guard.sh` 自动守护主合成渲染节点 `/dev/dri/by-path/pci-0000:03:00.0-render`。
  - `card1` / `renderD128` (`0000:00:02.0`, `8086:7d67` **Intel Core Ultra 7 270K Plus iGPU**, `i915` 驱动)：`gpu-run --env igpu` 输出 `DRI_PRIME=pci-0000_00_02_0`；`niri msg -j {outputs,workspaces,windows}` 实测全部 Niri 26.04 JSON 负载无损反序列化。
- **锁屏安全自检**：`selandia-lock --self-test --locale zh_CN` 与 `--locale en_US` 实测通过 `ext_session_lock_manager_v1` v1、非特权 PAM 鉴权链路、单语文案合规校验与 `dumpable=false` 内存保护，支持 `--corner-profile` 与 `--render-preview` 4K 离线预览。
