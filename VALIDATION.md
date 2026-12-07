# Selandia Nyx · 验证门禁与压测记录 (Validation)

## 1. 自动化验证矩阵 (`./check.sh`)

Selandia Nyx 采用零 Python 的多层确定性验证门禁，所有检查均可在不干扰宿主运行会话的前提下独立执行：

| 验证命令 | 覆盖范围与门禁标准 |
| :--- | :--- |
| `./check.sh --config` | 1. `niri validate -c niri/config.kdl` & `niri validate -c niri/preview.kdl` (`exit 0`)<br/>2. 全仓 `*.py` 残留扫描（强制 **0 个 Python 文件**）<br/>3. 主题、systemd 单元模板、XDG Portal 与 `packages.txt` 完整性检查<br/>4. 全量 `.sh` 与 `niri/scripts/*` 可执行权限、`bash -n` 语法与 `shellcheck --severity=warning`（**0 警告**）<br/>5. `tools/niri-render-guard.sh --dry-run` 与 `niri/scripts/gpu-run --env dgpu` 硬件拓扑探测自检 |
| `./check.sh --tests` | 1. `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets --offline -- -D warnings`（**0 错误，0 警告**）<br/>2. `RUSTFLAGS="-D warnings" cargo test --workspace --offline`（全 8 个工作区 Crate 单元、硬件/IPC 协议、GTK4 CSS 12 预设解析与 5 阶段模拟守护进程集成测试）<br/>3. `selandia-lock --self-test`（验证 `ext_session_lock_manager_v1` 协议能力、`PAM_SERVICE_CANDIDATES` 服务可用性与 `PR_SET_DUMPABLE=0` 进程加固） |
| `./check.sh` (`all`) | 串联 `--config` + `--tests` + 官方 Arch 运行时包完整性 (`pacman -Q`) + 活跃 Niri 会话实时健康探测（`niri msg outputs`、`selandia-niri.target`、`selandia-shell.service` 与 `<0.5ms` `selandia-ctl ping`） |

---

## 2. 5 阶段确定性 Chaos Monkey 压测套件 (`selandia-ctl monkey`)

为确保 `selandia-shell` 在高频交互、异常输入与跨原型热切换下绝对零崩溃、零焦点劫持、零内存/句柄泄漏，`selandia-ctl` 内置了基于 `Xoshiro256**` 伪随机数生成器的 5 阶段自动化混沌压测引擎。

### 隔离执行方式（绝不触碰正式桌面会话）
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
1. **Stage 1 — 高频表面状态机与并发 RPC 洪峰 (`640 × rounds` 次操作)**：
   - 随机化 `Open / Close / Toggle` 全部图层表面（`Launcher`, `Clipboard`, `QuickDeck`, `Studio` 6 域切换, `Notifications`, `PowerMenu`, `Osd`），叠加 8 客户端 `Bincode` + `Json` 并发突发请求，校验收敛关闭一致性与 **`p99 < 16 ms`** 响应延迟。
2. **Stage 2 — 原生 Wayland 虚拟键鼠注入与 OSD/Toast 零抢焦点验证 (`310+ × rounds` 次操作)**：
   - 通过纯 Rust `zwp_virtual_keyboard_manager_v1` (`memfd` XKB 键映射) 与 `zwlr_virtual_pointer_manager_v1` 注入移动、点击、滚轮与快捷键，调用 `InspectTree` 核验打开态非零几何分配与关闭态干净解绑，并连续 **50 次触发 `selandia-osd` / `selandia-toast` 严格断言键盘焦点零丢失**。
3. **Stage 3 — D-Bus 通知协议畸形负载洪峰 (`120 × rounds` 条真实 `zbus` 调用)**：
   - 覆盖空字符串、`>10 KB` 中日韩/Emoji/未闭合损坏 Pango 标记（`<b>unclosed<&`）、越界紧急度字节（`0/1/2/255`）与错误类型 `Variant` 提示、动作按钮、`replaces_id` 覆写抖动、勿扰模式翻转及 `NotificationsClear` 未读归零校验。
4. **Stage 4 — 二进制与超大剪贴板模糊语料注入 (`56 × rounds` 次写入)**：
   - 注入 `0 B` 空负载、含 `NUL` 字节文本、非法 UTF-8 序列、截断/损坏的 PNG/WebP/JPEG 头、合法 CRC32+zlib `1×1` 与 `2×2` RGBA PNG、`2 MiB` 大文本块、重复 SHA-256 去重、`x-kde-passwordManagerHint` (`secret`) 隐私拦截与高频清空。
5. **Stage 5 — 三大结构原型 × 深浅主题热切换与资源泄漏门禁 (`30 × rounds` 轮)**：
   - 遍历 `selandia-design` 全部 6 套预设 × 深/浅模式（覆盖 `ArchitecturalCrisp` `48px`、`SoftTactile` `52px`、`TechnicalChamfer` `44px`），强制门禁：
     - **崩溃/Panic 数 = `0`**，守护进程 PID 全程不变；
     - **GTK 4.24.2 CSS 解析错误/警告数 = `0`**；
     - **稳定态物理内存增量 `RSS delta <= +24,576 KiB`**；
     - **文件描述符增量 `FD delta <= +4`**。

---

## 3. 硬件与系统基线实测记录 (`Linux 7.3.6-zen1-2-zen`, Niri `26.04`)

- **显示器与缩放网格**：`DP-6` (`P275MV PLUS`, `3840×2160 @ 160.000Hz`, `1.25×` 逻辑视口 `3072×1728`, `/dev/i2c-29` `libddcutil` VCP `0x10` 硬件调光约 `50ms` 响应)。
- **双显卡拓扑**：
  - `card0` / `renderD129` (`0000:03:00.0`, `8086:e20b` **Intel Arc B580**, `xe` 驱动)：`DRM_IOCTL_XE_DEVICE_QUERY` 单次 ioctl 实测总显存 `12,809,404,416 B` (`11.93 GiB`)；`niri-render-guard.sh` 自动守护主合成渲染节点 `/dev/dri/by-path/pci-0000:03:00.0-render`；`gpu-run --env dgpu` 输出 `DRI_PRIME=pci-0000_03_00_0`。
  - `card1` / `renderD128` (`0000:00:02.0`, `8086:7d67` **Intel Core Ultra 7 270K Plus iGPU**, `i915` 驱动)：`gpu-run --env igpu` 输出 `DRI_PRIME=pci-0000_00_02_0`。
- **锁屏安全自检**：`selandia-lock --self-test` 实测通过 `ext_session_lock_manager_v1` v1、非特权 PAM 鉴权链路（`selandia-lock` $\rightarrow$ `swaylock` $\rightarrow$ `login`）与 `dumpable=false` 内存保护。
