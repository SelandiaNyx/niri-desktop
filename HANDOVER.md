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
| Studio 与 Omni-Ray | Studio 11 页（`Home` 含 5 项新手引导条、欢迎向导入口与桌面场景模式 + 10 大分段子标签控制域，及 4 步可跳过 OOBE 浮层 `--welcome`/`--oobe`），**`109` 张唯一卡片 / `111` 个深跳转锚点**，`max_domain_min_w = 706 <= 728`，`23,216` 控件 / `11,764` 条 `zh_CN`/`en_US` 纯净单语文案；Omni-Ray `>` 命令面板覆盖 **`27` 项即时 OS 动作 + `109` 项 Studio 设置项**（`MAX_COMMAND_PALETTE_RESULTS = 192`）；**19 套**深/浅双模 WCAG AAA 预设（`38` 组合，含 `dusk_material`） |
| 自动化测试与压测 | Wave A→E (`b7bac50`..`e30ad65`) + **M1..M9 + T1..T5 + I1..I5**：`clippy -D warnings` 0 警告，全 8 端 release 构建，`./check.sh --config` & `--tests` 全绿（**`SUITES=39` / `1,077` passed / `0` failed / `0` ignored**），**8 端 `--self-test` 全绿**（`niridesk-stage` **10/10**，`niridesk-capture` **8/8**，`niridesk-studio` `max_domain_min_w=706 <= 728`、`jump_cards_audited=111`、`css_validated=152`），`0` P0+P1+P2 禁用 CLI，`0` `.py`，`0 libddcutil`、`Zero-GTK` 隔离圈全绿；240 Hz 规范无头隔离 Chaos Monkey（`--ephemeral` + 无服务私有 D-Bus + `--wayland-input`）：CPU 隔离 **`GSK_RENDERER=cairo` `CAIRO_SOLO=0`**（`"passed": true`、`"failures": []`、`1,421 ops`、`p50=0.206ms`/`p95=5.486ms`/`p99=12.183ms`/`max=18.399ms < 50ms`、**Stage 5 `max=13.397ms`**、`RSS=+12,588 KiB`、`FD=+0`、`wayland_kb=true`、`gtk_warnings=[]`、**`ZERO_SHELL_LOG_ISSUES` & `ZERO_NIRI_LOG_ISSUES`**）；默认 `VulkanFirst`（5/5 阶段全绿、`p50=0.190ms`/`p95=4.502ms`/`p99=8.294ms`、`RSS=+17,984 KiB`、`FD=+0`、`gtk_warnings=[]`、**`ZERO_SHELL_LOG_ISSUES` & `ZERO_NIRI_LOG_ISSUES`**；单次 GPU 争用队列峰值 `101.832ms`，阈值保持未改） |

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

- **⚠️ 多显示器 Per-Output `OutputManager`（架构已于 T4 落地；物理异构双屏待硬件实测）**：
  - `niridesk-stage` 现已内置 `output_manager.rs`（`wl_output` v4 元数据 + `Primary|Focused|All` 策略 + 次级表面对账，单屏 0 额外表面）与 `wayland_host/multi_output.rs`，并通过全量单测、`--self-test` 10/10 与无头嵌套 Niri `SetOutputPolicy` 往返。因参考校准机仅接单台物理显示器，**物理异构双屏/不同刷新率与热插拔实机验收仍处于待硬件核验（Unverified on physical multi-monitor）状态**。
- **单次 Vulkan Swapchain 重建延迟注记**：
  - Chaos Monkey 逐 RPC 画像中常规切换延迟均在 `0.9–4.1 ms`；唯一超过 `50 ms` 的偶发单次峰值发生在 `DesktopMode(eco)` 重建刚被 `unrealize` 的 `niridesk-osd` Vulkan swapchain 时（高 GPU 背景负载下可达 `~80 ms`），属首次重映射驱动分配耗时而非主循环泄漏。
- **Rule 3 模块化进度与存量大文件“只拆不增”纪律**：
  - Wave A（A-1..A-3）、Wave B（`f2b2814`）、Wave C-1..3（`f2a0060` / `3e38bf1` / `81b6dbc`）、Wave D（`b480aee`）与 **Wave E（`e30ad65`：`os_convergence/` 6 大底层后端 + 6 张 Studio 收敛卡片 + Omni-Ray/深跳转/压测全对齐）** 均已全量闭环完成。
  - **Track 1 二期深度模块化（M1 + M2 + M3）**：M1 (`c2570da`) 拆分 4 个 `>1,900` 行巨文件（25 个子模块）；M2 (`db3b437`) 拆分 `niridesk-sys` 5 个 `>1,660` 行单体（31 个子模块）；**M3** 无损拆分 `niridesk-shell` 顶部 5 个 `>1,990` 行单体（`daemon/tests/`、`surfaces/omniray/commands_catalog/`、`surfaces/notifications/`、`daemon/ui_events/`、`daemon/stage_rail_bridge/` → **25 个高内聚文件**，`24–790` LoC，并将 `ui_events::handle_ui_event` 加固为 **100% 穷尽零通配符匹配**），全仓 `>1,000` 行 `.rs` 文件已降至 **89 个**。
  - **Track 2 / T1（`v1.0.0` 排障诊断包 + `niridesk-ctl/src/lib.rs` 减债）**：为 `niridesk-ctl` 新增纯 Rust 零 PII `doctor [--bundle <path.tar.gz>] [--no-journal] [--journal-lines <1..=500>]`（`flate2` + `tar`，不引入 `niridesk-sys` 保持 `ldd` 极简无 GTK；D3cold 安全 DRM 探测、`Authorization`/`Bearer`/token/SSID/serial/MAC/IPv4/IPv6 脱敏与失败封闭审计、tar 头 `uid=0/gid=0/mtime=0` 与 `0o600` 原子写入），同时将 `lib.rs` 内联测试拆至 `tests/`（`lib.rs` 降至 `39` 行）。

  - **Track 2 / T2（`v0.3.0` 正式收口）**：新增 `os_convergence/{accessibility,power_endurance}.rs` 及 Studio `appearance-accessibility` 与 `perf-power-endurance`（`jump_cards_audited=110`，Omni-Ray `108` 唯一卡片，`max_domain_min_w=706 <= 728`）。
  - **Track 3 / I1 (`b1f5404`)**：加固 `niridesk-ctl doctor/redact.rs` 多 Cookie/敏感头整行脱敏与泄露审计；修复 `niridesk-shell` 退场 `set_can_target(true)` 与 Popover 同步 `unparent()`；为 `accessibility_ui.rs`/`power_endurance_ui.rs` 补齐 `WeakRef` 防环、预设同步与 Polkit 状态反馈；新增纯 Rust `apps_and_store/omniray_dev.rs`。
  - **Track 2 / T3（`v0.4.0` 可编排 `Spatial Rail`）**：全栈打通 `niridesk-ipc`（`ReloadRailLayout` + `StageRailState` 扩展字段与 `StageRailCapsule`）、`niridesk-sys::os_convergence::rail_layout/{mod,config,clock_format,probes}.rs`（`rail-layout.json` 原子备份回退、4 种时钟+农历格式、零脚本声明式状态胶囊）、`niridesk-stage`（模块隐藏/控制区排序/胶囊渲染与右键跳卡片、Idle 0 FPS 保持）、`niridesk-shell`（无胶囊零后台定时器 worker、GTK4 与 Stage 双端对等）、`niridesk-studio`（`appearance-rail-modules` 卡片与 1:1 深跳转/Omni-Ray/Chaos 探针对齐）与 `niridesk-ctl rail-reload`。`SUITES=39 / 1,046 passed / 0 failed`、160 Hz 无头 Chaos Monkey `MONKEY_RC=0`（`p95=2.067ms`、`p99=5.630ms`、`RSS delta=+6,572 KiB`、`FD delta=+0`、`0` `GDK_IS_SURFACE` criticals）。

  - **Track 2 / T4 (`8a8e373`)（`v0.4.0` 光学引擎收口 + 顺手拆分）**：拆分 `niridesk-ipc/src/stage/`（6 文件）与 `wayland_host/ipc_dispatch.rs`（`wayland_host/mod.rs` `1,223 → 966` LoC）；新增 `output_manager.rs`、`overlay_layout.rs`、`wayland_host/{overlays,multi_output}.rs`，将 `Micro-OSD` 与 `Rail Tooltip` 下沉单 `EGL/GLES 3.2` 上下文（懒创建/隐去即销毁，零 `frame` 回调，保留 `NIRIDESK_DISABLE_STAGE_{OSD,TOOLTIP}` 一键 GTK4 回退），全仓 `>1,000` 行 `.rs` 文件降至 **88 个**。
  - **Track 1 二期模块化（M4 `961a034`）**：无损拆分 `niridesk-wallpaperd/src/daemon/`（6 文件）与 `niridesk-studio/src/{style/, domains/appearance/identity_account/, domains/home_dashboard/{auto_fixes/,quick_tiles/}}`（22 文件，合计 **28 个高内聚文件**，每份叶模块 `<= 661` 行，`mod.rs <= 125` 行），全仓 `>1,000` 行 `.rs` 文件降至 **83 个**。
  - **Track 2 / T5 (`91aef4f`)（`v1.0.0` 轻量可跳过 OOBE 欢迎向导）**：新增零 GTK `niridesk-sys::os_convergence::oobe`（323 LoC，8 项 `EXISTING_USER_MARKERS`、符号链接/损坏 JSON 失败封闭、`NIRIDESK_SKIP_OOBE`/`NIRIDESK_PRIVATE_PROBE`、`0o600` 原子 `oobe.json`）、Studio 4 步弹窗 `window/oobe_wizard/{mod,overlay,steps_identity_look,steps_readiness_keys,tests}.rs`（`mod.rs` 36 LoC 薄门面 + `overlay.rs` 495 LoC，`WeakRef` 防环、`Esc`/跳过/关窗安全落盘、`--welcome`/`--oobe`）、`home-onboarding` 重开按钮、Omni-Ray `action-welcome-guide`（`26 -> 27` 项 OS 动作）与 `niridesk-shell` 1.5s 非 ephemeral 首登触发；顺带修复 `osd.rs` 两处离主线程调用 `gtk4::IconTheme::for_display` 的单测竞态。
  - **Track 1 二期模块化（M5 `777ab01`）**：无损拆分剩余最大的 5 个 `>1,700` 行单体（`status_pills/` 5 文件、`tooltip_pill/` 5 文件、`screencopy/` 6 文件 [全 `// SAFETY:` 原样保留]、`devices_profiles/` 5 文件、`list_rendering/` 5 文件，合计 **26 个高内聚文件**，`mod.rs <= 28` 行，叶模块 `<= 678` 行），全仓 `>1,000` 行 `.rs` 文件降至 **78 个**。
  - **Track 3 / I2 (`347d5d0`)（安全读取原语、弹层安全退隐与 Omni-Ray 工具集 v2）**：`niridesk-sys::fs_safe` 新增对称零 TOCTOU 有界读取 `read_bytes_bounded_strict` / `read_string_bounded_strict` 并迁移 10 处状态/配置读取点（`oobe`、`accessibility`、`rail_layout/config`、`desktop_modes`、`state_store`、`prefs_and_tz`、`wallpaper_engine/state`、`ai/config`、`passkey/vault`、`omniray_snippets`）；`niridesk-shell` 泛型化帧时钟辅助并新增 `retire_and_destroy_transient_window` 接入 `cast_menu.rs`/`sni_tray_ui.rs`，并在 `islands.rs` `defer_hide_island` 补齐 `can_target(false)`；将 `omniray_dev.rs` 拆为 `omniray_dev/{mod,core_tools,sysadmin_tools,tests}.rs`，新增 `cron`（Vixie 宏/DOM+DOW OR/闰年下次触发）、`http`、`errno`、`sig`/`signal`、`char`/`unicode` 与 `utf8` 离线检查器（严格 `<cmd> <arg>` 防劫持）。
  - **Track 1 二期模块化（M6 `0fa674d`）**：无损拆分剩余最大的 5 个 `>1,640` 行单体（`niridesk-ctl/src/actions/` 5 文件 [保留 `// SAFETY:` on `isatty`]、`monitors_canvas/` 7 文件、`silicon_scx/` 6 文件、`omniray/{mod,ui_chrome,callbacks,controllers}.rs` 4 文件、`performance_gaming/{mod,perf_modes_card,cockpit_card,power_timers_card,tests}.rs` 5 文件，合计 **27 个高内聚文件**），全仓 `>1,000` 行 `.rs` 文件降至 **73 个**。
  - **Track 3 / I3 (`c0038e7`)（零 `GDK_IS_SURFACE` critical 根治、运行时 critical 门禁与 `fs_safe` TOCTOU 收口）**：通过 `gdb` + `objdump` 定位上游 GTK4 `tooltip_popup_timeout` (`0x2955d0`) 在 `gdk_wayland_surface_hide` 未合成 `GDK_LEAVE_NOTIFY` 后对已 `unrealize` 窗口调用 `gdk_surface_get_device_position(NULL)`；在 `surfaces/mod.rs` 新增 `disarm_window_tooltip_query` 接入全部退场/隐藏路径（并同步在 `toast`/`polkit`/`defer_remap_island` 恢复 `can_target(true)`）；新增 `daemon/gtk_log_guard.rs` 捕获 `Gdk`/`Gtk`/`Gsk`/`GLib-GObject`/`GtkLayerShell` `LEVEL_CRITICAL` 汇入 `MonkeyProbeReport.warnings`；扩展 `fs_safe::read_*_bounded_strict` 至 `bundle_export`/`bundle_import`/`user_env_dropin`/`capture`/`cpu_gpu_affinity`/PID 文件及 `proxy`/`mangohud`/`audio_profiles`。连续 3 轮 240 Hz 压测（含 2 次 `G_DEBUG=fatal-criticals --rounds 2`）**全部 `ZERO_SHELL_LOG_ISSUES` / `SHELL_ALIVE=yes`**，彻底清零历史遗留 `GDK_IS_SURFACE` 报错。
  - **Track 1 二期模块化（M7 `55ae320`）**：无损拆分剩余最大的 5 个 `>1,550` 行单体（`crates/niridesk-shell/src/state/` 6 文件 [保留 `SecretBytes::drop` `// SAFETY:`]、`crates/niridesk-studio/src/domains/packages_security/flatpak_sandbox/` 5 文件、`containers/` 6 文件、`crates/niridesk-sys/src/system_ops/storage_and_packages/` 6 文件、`crates/niridesk-wayland/src/clipboard/` 7 文件 [全 `// SAFETY:` 原样保留]，合计 **30 个高内聚文件**，`mod.rs` `24–41` 行，叶模块 `<= 775` 行），全仓 `>1,000` 行 `.rs` 文件降至 **68 个**。
  - **Track 3 / I4 (`5791106`)（Stage 5 主循环卡顿根治 & DesktopMode Stage OSD 委托统一）**：新增 `crates/niridesk-shell/src/daemon/reclaim_budget.rs`（`90ms` `Priority::LOW` 合并 `malloc_trim(0)`、`cancel_and_flush_allocator_trim` 与错峰卫星岛回收延时 `180..=320ms`）；将 `theme_engine.rs` 改为两阶段 `Priority::LOW` housekeeping（`24ms` CSS 阶段 + 可见程序化壁纸独立 `+32ms` 阶段，严禁单帧堆叠重绘）；将 `surfaces/rail/islands.rs`、`surfaces/osd.rs`、`surfaces/toast.rs` 与 `daemon/surfaces_lifecycle.rs` 后台 `unrealize` 降为 `Priority::LOW` + 合并堆回收；修复 `daemon/ipc_dispatch.rs:845` 漏走 `present_desktop_mode_osd` 的委托不一致并补齐单测。`SUITES=39 / 1,074 passed / 0 failed`；240 Hz `GSK_RENDERER=cairo` **`CAIRO_SOLO_RC=0`**（`overall max=18.813ms < 50ms`，**Stage 5 `58.972ms → 11.443ms`**，`ZERO_SHELL_LOG_ISSUES`）。
  - **Track 1 二期模块化（M8 `43be444`）**：无损拆分剩余最大的 5 个 `>1,500` 行单体（`crates/niridesk-sys/src/desktop_modes/` 6 文件 [保留 `kill(-pid, SIGKILL)` `// SAFETY:`]、`crates/niridesk-studio/src/domains/wallpapers/output_policies/` 6 文件、`crates/niridesk-shell/src/daemon/domain_pipelines/` 6 文件 [保留 `pb.pixels()` `// SAFETY:`]、`crates/niridesk-sys/src/resource_io/` 6 文件 [补齐 `geteuid()` `// SAFETY:`]、`crates/niridesk-sys/src/system_identity/` 5 文件，合计 **29 个高内聚文件**，`mod.rs` `23–37` 行，叶模块 `<= 651` 行），全仓 `>1,000` 行 `.rs` 文件降至 **63 个**。`SUITES=39 / 1,074 passed / 0 failed`、8 端 `--self-test` 全绿；240 Hz `CAIRO_RETRY MONKEY_RC=0`（`overall max=24.059ms`，Stage 5 `max=11.036ms`，`RSS=+11,980 KiB`，`FD=+0`，`ZERO_SHELL_LOG_ISSUES`、`ZERO_NIRI_LOG_ISSUES`）；默认 `VulkanFirst` 5/5 阶段全绿（`p50=0.191ms`/`p95=5.352ms`/`p99=9.203ms`，单次 GPU 争用队列峰值 `103.376ms`，阈值未改）。
  - **Track 3 / I5 (`d09b6c5`)（私有 `0o700` 暂存边界全面收口 & 原子/有界 I/O 加固）**：消除 `niridesk-sys`/`niridesk-shell`/`niridesk-studio`/`niridesk-capture` 中最后一批裸 `env::temp_dir()`/`/tmp` 暂存回退与无上限读取：`niri/kdl_snapshot.rs` 与 `system_identity/keybinds_save.rs` 统一复用 `system_ops::create_unique_stage_dir`；`config_manager/backups.rs::write_staged_polkit_file` 迁至 `fs_safe::private_runtime_or_temp_dir("polkit-stage")` 并加 `O_NOFOLLOW`（清理死代码 `is_trusted_private_dir`）；`keybinds_codec.rs`/`keybinds_save.rs`/`workspaces_config.rs`/`window_rules.rs` 迁至 `512 KiB` `fs_safe::read_string_bounded_strict(..., false)`（保留 Stow/chezmoi 符号链接兼容）；`ui_events/mod.rs::persist_night_light_json` 迁至 `fs_safe::atomic_write_bytes_strict(..., 0o600, true)`；`vault_card.rs`（`4 MiB`, `reject_symlink=false`）与 `smart_policies_card.rs`（`256 KiB`, `reject_symlink=true`）补齐有界读取；`niridesk-capture` 新增零额外依赖 `output::private_runtime_or_temp_dir` + `O_NOFOLLOW` 并收口 `qr_scan.rs`/`recorder/encoder.rs`（RAII 清理守卫）/`self_test.rs`。新增 3 组安全单测，生产扫描 **0 残留**裸 `/tmp`/`env::temp_dir()` 暂存回退。`SUITES=39 / 1,077 passed / 0 failed`、8 端 `--self-test` 全绿；240 Hz `CAIRO_SOLO=0`（`overall max=20.465ms`，**Stage 5 `max=5.099ms`**，`RSS=+14,952 KiB`，`FD=+0`，`ZERO_SHELL_LOG_ISSUES`、`ZERO_NIRI_LOG_ISSUES`）；默认 `VulkanFirst` 5/5 阶段全绿（`p50=0.194ms`/`p95=4.836ms`/`p99=9.267ms`，单次 GPU 争用队列峰值 `89.773ms`，阈值未改）。
  - **Track 1 二期模块化（M9）**：无损拆分剩余最大的 5 个 `>1,480` 行单体（`crates/niridesk-sys/src/hardware_control/` 6 文件、`crates/niridesk-studio/src/search_jump/` 5 文件 [111 张静态卡片逐字节核验一致]、`crates/niridesk-shell/src/daemon/theme_engine/` 6 文件、`crates/niridesk-sys/src/terminal_config/` 6 文件 [保留 `geteuid()`/`setsid()` `// SAFETY:`]、`crates/niridesk-sys/src/system_ops/health_audit/` 5 文件，合计 **28 个高内聚文件**，`mod.rs` `22–46` 行，27/28 叶模块 `<= 606` 行、`apply_live.rs` `651` 行），全仓 `>1,000` 行 `.rs` 文件降至 **58 个**。`SUITES=39 / 1,077 passed / 0 failed`、8 端 `--self-test` 全绿；240 Hz `CAIRO_SOLO=0`（`overall max=18.399ms`，Stage 5 `max=13.397ms`，`RSS=+12,588 KiB`，`FD=+0`，`ZERO_SHELL_LOG_ISSUES`、`ZERO_NIRI_LOG_ISSUES`）；默认 `VulkanFirst` 5/5 阶段全绿（`p50=0.190ms`/`p95=4.502ms`/`p99=8.294ms`，单次 GPU 争用队列峰值 `101.832ms`，阈值未改）。

---

## 5. 下一阶段演进入口（Track 1 M10 & Track 3 I6）

`v0.3.0`、`v0.4.0` 代码里程碑、`v1.0.0` 核心功能（`doctor --bundle` + OOBE 欢迎向导）、M1–M9 与 I1–I5 均已闭环完成。下一阶段按 [docs/ROADMAP.md](docs/ROADMAP.md) 与无值守演进队列交替推进：
1. **Track 1 二期模块化（M10）**：继续拆解剩余 `>1,430` 行存量 `.rs` 文件（当前全仓剩余 `>1,000` 行 `.rs` 文件 **58** 个，优先：`crates/niridesk-rgb/src/cli.rs` [1,484]、`crates/niridesk-sys/src/input_devices.rs` [1,478]、`crates/niridesk-studio/src/domains/storage_services/systemd_units.rs` [1,474]、`crates/niridesk-studio/src/domains/appearance/terminal_studio.rs` [1,468]、`crates/niridesk-studio/src/domains/performance_gaming/hwmon_usb_power.rs` [1,465]）。
2. **Track 3 后续（I6）**：继续审计边缘模块可维护性、交互打磨与安全不变量。
