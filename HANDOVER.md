# NiriDesk · 跨会话活跃工程交接看板 (Active Handover)

> **定位说明**：本文档仅维护**当前活跃版本基线、关键架构不变量、宿主开发机防踩坑约定、未验证搁置边界与下一里程碑入口**，供新会话快速对齐状态。
> 完整模块字典、协议细节与历史波次记录已按单一事实来源（Single Source of Truth）归口，**请勿在本文件中重复堆砌长篇模块清单或历史流水账**。

---

## 1. 权威文档路由（按需查阅）

- **最高工程铁律（规则 1–6）**：[AGENTS.md](AGENTS.md)
- **全仓 14-Crate、子模块职责与故障隔离矩阵**：[docs/FILE_MAP.md](docs/FILE_MAP.md)
- **空间交互架构、11 页 Studio、Wayland/IPC 协议与展平 CSS**：[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)
- **自动化验证门禁（`./check.sh`）、Chaos Monkey 压测与校准机实测记录**：[VALIDATION.md](VALIDATION.md)
- **`v0.2.0 → v1.0.0` 多版本路线图与退出门禁**：[docs/ROADMAP.md](docs/ROADMAP.md)
- **历史版本变更归档**：[CHANGELOG.md](CHANGELOG.md)
- **部署引导与日常运维手册**：[docs/INSTALL.md](docs/INSTALL.md) · [docs/MAINTENANCE.md](docs/MAINTENANCE.md) · [docs/GPU_MONITORING.md](docs/GPU_MONITORING.md)

---

## 2. 当前活跃基线快照（`v0.2.0` · `main`）

| 维度 | 当前确定性基线 |
| :--- | :--- |
| 工作区规模 | **14 个纯 Rust 2024 Crate**（5 核心库：`niridesk-ipc`、`niridesk-design`、`niridesk-backdrop`、`niridesk-sys`、`niridesk-wayland`；9 可执行组件：`niridesk-shell`、`niridesk-stage`、`niridesk-studio`、`niridesk-ctl`、`niridesk-lock`、`niridesk-wallpaperd`、`niridesk-greeter`、`niridesk-capture`、`niridesk-rgb`）+ **19 个纯 Bash/POSIX 脚本**（含 `tools/lib/` 9 个共享库，`*.py = 0`，全部 `<= 563` 行） |
| ABI 与链接边界 | `Niri >= 26.04`、`gtk4 >= 4.12`、`gtk4-layer-shell >= 1.0`、`libadwaita >= 1.5`（仅 `niridesk-studio`）；全部 9 个二进制 `0` `libddcutil`；`niridesk-stage` `0` GTK/GDK/Pixbuf/Cairo/Pango/MPV/tokio 链接；`niridesk-{lock,greeter}` `0` `libgtk-4`/`libgdk-4`/`libadwaita` 链接 |
| 常驻双进程分工 | `niridesk-shell`（默认 `VulkanFirst` + `StageUiResidencePolicy::BalancedResident`）+ `niridesk-stage --role full`（`1.7 MiB` 单 `EGL 1.5 / GLES 3.2` 光学舞台，统一接管 4K 静态壁纸与单边 `niridesk-stage-rail` 5 岛/`UnifiedSpine`、活跃投屏胶囊、`dlopen` 文字图集、48 槽 Hash 增量 HiDPI 图标缓存与严格 **Idle 0 FPS**；接管后 `niridesk-shell` 自动 `unrealize` GTK4 5 岛，`dmabuf_fds = 0`） |
| 实机内存与 CPU | 4K@160Hz `1.25×` 正式会话联跑（`niridesk-shell + niridesk-stage --role full`）：合并 **`PSS = 98.31–104.45 MiB`**，`niridesk-stage` 仅绑定主渲染卡（`0` 副卡 FD），静置 **0 CPU ticks**，`niridesk-ctl ping` **`< 0.5 ms`** |
| Studio 与 Omni-Ray | Studio 11 页（`Home` 含 5 项新手引导条与桌面场景模式 + 10 大分段子标签控制域），**`99` 张唯一卡片 / `101` 个深跳转锚点**，`max_domain_min_w = 706 <= 728`，`11,435` 条 `zh_CN`/`en_US` 纯净单语文案；Omni-Ray `>` 命令面板覆盖 **`26` 项即时 OS 动作 + `99` 项 Studio 设置项**；**19 套**深/浅双模 WCAG AAA 预设（`38` 组合，含 `dusk_material`） |
| 自动化测试与压测 | Wave B (`f2b2814`) + Wave C-1 (`f2a0060`) + Wave C-2 (`3e38bf1`) + **Wave C-3 (P2 原生 `libpulse` FFI、`tar`+`flate2`、`reqwest`+`rustls`、`toml`)**：`clippy -D warnings` 0 警告，`./check.sh --config` & `--tests` 全绿（**`1,020` passed / `0` failed / `0` ignored**），**8 端 `--self-test` 全绿**，全仓 **`0`** 个 P0+P1+P2 禁用 CLI 子进程调用（新增清退 `pactl`/`curl`/`tar`/`python3`）；`0 libddcutil`、`Zero-GTK` 隔离圈全绿；3 轮无头隔离 Chaos Monkey（`3,863 ops`、`9.141 s`）：`Stage 1..5` 全 `passed=true`、`0` 崩溃、`p50=0.160ms`/`p95=4.736ms`/`p99=8.261ms`、`RSS delta=+4,744 KiB`、`FD delta=+0`、`0` GTK/Niri 警告（单次 Stage 5 swapchain 重建峰值 `59.005 ms`，未降 `50 ms` 门禁） |

---

## 3. 关键架构契约与开发机防踩坑备忘

1. **宿主 `~/.config/niri` 实时软链接与本地配置保护**：
   - 开发机上 `~/.config/niri` 软链接直指仓库 `niri/`。守护进程启动或切换主题时会实时刷新 `niri/theme/theme.kdl` 与 `niri/theme/alacritty.toml`——**切勿将运行时动态改写暂存进功能提交，也切勿粗暴执行 `git restore` 覆盖宿主当前活跃主题**。
   - `niri/monitor.kdl`、`niri/conf/display-settings.kdl`、`niri/conf/render-guard.kdl`、`niri/conf/xe-vrr-matches.conf` 均为 git-ignored 本地硬件配置（仓库仅追踪 `*.example` 模板），分支切换、脚本部署或恢复出厂默认时必须完整保留。
2. **`niridesk-backdrop` 物理隔离契约**：
   - `niridesk-lock` 与 `niridesk-greeter` 共用的零 GTK Cairo/Pango/GdkPixbuf 磨砂渲染逻辑存放在独立 `crates/niridesk-backdrop/` 中；**严禁作为 optional feature 并入 `niridesk-design`**，否则 Cargo workspace feature unification 会把 Cairo/Pango/Pixbuf 传染给依赖 `niridesk-design` 的 `niridesk-stage`。
3. **Niri 26.04+ 投屏、显示器 EDID 与双轨命名工作区契约**：
   - **动态投屏（`niri-ipc 26.4.0`）**：`NiriLiveState.casts` 以 `stream_id` 为主键维护 `CastsChanged` / `CastStartedOrChanged` / `CastStopped`，而停止投屏必须传 `StopCast { session_id }`；仅 `is_dynamic_target == true` 开放目标切换，仅 `PipeWire` 开放停止（`WlrScreencopy` 只读）；未知事件统一静默映射为 `NiriEvent::Unknown(Value)`；投屏快捷浮层 `niridesk-cast-menu` 保持 `KeyboardMode::None` + `last_focused_window_id` 零抢焦点。
   - **EDID 三态防串屏选择器**：有效唯一序列号 → `"<make> <model> <serial>"`；占位序列号但同机型号唯一 → `"<make> <model>"`；多台同型号无唯一序列号或缺 EDID → 回退接口名（Connector）。
   - **双轨命名工作区**：严格区分持久化配置（受管写入 `niri/conf/workspaces.kdl`）与当前会话临时重命名（仅发运行时 IPC，不改写 KDL）。

---

## 4. 已知边界、未验证搁置项与技术债观察清单

- **⚠️ 多显示器 Per-Output `OutputManager`（Deferred / 待物理副屏硬件）**：
  - 当前参考校准机仅有单台物理显示器，因此 `niridesk-stage` 仍采用单静态壁纸表面 + 单 Rail 表面（`wl_output = None`）。逐输出独立 `Layer::Background`、`wp_fractional_scale_v1`、独立帧回调、Rail `Primary|Focused|All` 策略及异构刷新率物理双屏热插拔验收**明确处于搁置（Deferred / Unverified）状态**（虚拟多输出解耦规划于 `v0.4.0`，物理双屏待实机硬件到位后验收）。
- **单次 Vulkan Swapchain 重建延迟注记**：
  - Chaos Monkey 逐 RPC 画像中常规切换延迟均在 `0.9–4.1 ms`；唯一超过 `50 ms` 的偶发单次峰值发生在 `DesktopMode(eco)` 重建刚被 `unrealize` 的 `niridesk-osd` Vulkan swapchain 时（高 GPU 背景负载下可达 `~80 ms`），属首次重映射驱动分配耗时而非主循环泄漏。
- **Rule 3 模块化进度与存量大文件“只拆不增”纪律**：
  - Wave A（A-1..A-3）、Wave B（`f2b2814`）、Wave C-1（`f2a0060`）、Wave C-2（`3e38bf1`）与 **Wave C-3（P2：`libpulse` FFI、纯 Rust `tar`+`flate2`、`reqwest`+`rustls`、`toml` 单测 + 3 轮隔离 Chaos Monkey）** 均已完成；下一步按 `plan.md` 规划并推进 **Wave D（Passkeys / FIDO2 / SSH-SK）** 与 **Wave E（All-in-One Studio OS 大闭环）**。
  - 其余 `1,001–1,881` 行存量 `.rs` 模块（如 `shell/daemon/ui_events.rs`、`studio/style.rs`、`wallpaperd/daemon.rs`、`sys/system_ops/{gaming_and_affinity,kdl_and_prefs}.rs` 等）在后续 Wave B–E 触及时严格遵循“只拆不增”。

---

## 5. 下一阶段演进入口（`v0.3.0`）

按 [docs/ROADMAP.md](docs/ROADMAP.md) 规划，下一里程碑聚焦 **All-in-One Studio OS 底层大闭环**：
1. **Btrfs / Snapper 时空回滚中心**（Domain 7：快照文件级 Diff、单文件安全恢复、配额清理策略与引导状态）。
2. **多用户、权限组与生物识别 (`fprintd`)**（Domain 1：账户/组治理、指纹录入验证与独立幂等备份 PAM 接入 `lock`/`greetd`/`polkit`）。
3. **CUPS 打印机治理**（自动发现网络/USB 打印机、默认设置与作业队列管理，无 CUPS 时优雅降级）。
4. **无障碍与笔记本续航增强**（高对比度/大光标/减动效联动与精细电源策略）。
