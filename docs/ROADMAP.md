# NiriDesk · 多版本演进路线图 (`v0.2.0` → `v1.0.0`)

> **治理基准**：本文档严格遵循 [../AGENTS.md](../AGENTS.md) 六大最高工程准则（规则 1：全 `x86_64` Arch Linux 系发行版与任意硬件通用适配；规则 2：All-in-One Studio 全系统统一底层控制中枢；规则 3：高内聚模块化、分布式配置隔离与完备注释文档；规则 4：硬性 ABI 底线、零 GTK 隔离圈与 Idle 0 FPS 渲染纪律；规则 5：确定性验证门禁与安全原语；规则 6：AI 代理认知分层与工作区卫生）以及 [../HANDOVER.md](../HANDOVER.md) 活跃基线。

---

## 1. 演进全景

工作区使用 Rust 2024，包含 18 个 Crate，进程控制库同时构建一个按需授权的调度助手。独立的文件安全库、协议库与传输层让工具可以共享能力，光学舞台保持零 GTK、零 Tokio。版本验收分别记录代码、隔离会话与实机验证结果，详见 [VALIDATION.md](../VALIDATION.md)。

### 当前工程重点

版本号对应计划范围。历史测试数量和已实现的单个功能均不能替代发布验收。

| 用户操作 | 已有入口 | 下一步核验 |
| --- | --- | --- |
| 管理单应用的摄像头与麦克风偏好 | 应用控制与隐私页共享审阅和撤销 | 分别验证各门户后端在请求设备时是否采用偏好，核对已有采集不会被误报为已停止 |
| 找到并控制一个应用 | 软件和性能页共享窗口、启动策略、软件包和按归属核实的服务、定时任务与登录项 | 验证跨软件包升级、分离安装和本地覆盖 |
| 调整硬件和运行状态 | 显示器独立预览看护、逐屏背光和快捷键选择、单个 USB 连接与充电限制、登录电源策略、进程身份复核、安卓容器和应用的运行期核心设置 | 在可丢弃系统验证标准容器、授权撤销和跨内核限制，另测真实多屏热插拔和扩展坞 |
| 管理服务与配置 | 已接入授权后复核、短任务结果核实、维护状态和自启撤销 | 持续检查授权期间的状态变化、配置冲突与恢复失败路径 |

```mermaid
flowchart LR
    M1["v0.2.0 首个正式版 (Niri 26.04+ 深度特性与首批减债)"] --> M2["v0.3.0 All-in-One OS 完整体 (Btrfs回滚 / 用户指纹 / CUPS)"]
    M2 --> M3["v0.4.0 光学引擎进阶 (微浮层下沉 Stage 与可编排 Rail)"]
    M3 --> M4["v1.0.0 Arch 社区稳定版 (OOBE / 跨显卡矩阵 / AUR发布)"]
```

---

## 2. 里程碑矩阵与量化退出门禁

| 版本 | 核心定位 | 关键交付项 | 退出门禁与量化目标 |
| :--- | :--- | :--- | :--- |
| **`v0.2.0`** *(计划范围)* | **Niri 26.04+ 独门能力产品化 + Rule 3 首批减债 + 首个正式版本** | 1. **纯结构重构先行**：新建零 GTK 共享库 `crates/niridesk-backdrop` 消除 `lock`/`greeter` 重复渲染代码；拆分 3 个超 2,500 行上帝文件（`omniray/`、`config_manager/`、`wayland_host/`）<br/>2. **动态投屏目标切换 (`Dynamic Cast Target`)** 全链路（严格按 `niri-ipc 26.4.0` 三事件契约与 `stream_id`/`session_id` 主键分离）<br/>3. **固定命名工作区 (`Named Workspaces`)** 独立配置模块与双轨交互（持久化 `conf/workspaces.kdl` vs 会话临时 IPC 重命名）<br/>4. **Niri 手势 / 热角 (`hot-corners` / `dnd-edge-*`) 与 `Overview` 外观**可视化配置（根治 `InputSettingsKdl` 硬覆盖手势与默认光标漂移）<br/>5. **EDID 持久显示器标识**（三态防串屏策略处理占位序列号与同型号双屏）<br/>6. 无头离屏像素基线回归自检、Chaos Monkey 探针扩展、活文档同步与 `0.2.0` 发布准备 | `./check.sh` 全绿、`clippy -D warnings` 0 警告、单测 `>= 1060` 项、Chaos Monkey 3 轮全绿、`niridesk-stage` 0 GTK/Pixbuf/Cairo/Pango 链接、`lock`/`greeter` 净减 `>= 1,200` 行重复代码、`niridesk-studio` 99 跳转卡且 `max_domain_min_w <= 728` |
| **`v0.3.0`** *(计划范围)* | **All-in-One Studio OS 底层大闭环** | 1. **Btrfs / Snapper 时空回滚中心 & `systemd-coredump`**（Domain 7 `storage-snapper-coredump`）：已支持按卷快照、文件差异、受管配置恢复和逐条核实转储。已支持分卷管理保留策略及设置共享创建时间。更广的恢复范围仍待评估<br/>2. **多用户、权限组与生物识别 (`fprintd`)**（Domain 1 `appearance-users-bio-locale`）：账户/组治理（`wheel` 防锁死）、指纹 PAM 与 `/etc/{locale,vconsole}.conf`<br/>3. **CUPS 打印机、固件信任、隐私护盾与唤醒源**（Domain 4/6/5/8：`net-cups-printers` 已覆盖本机队列、系统默认和本人作业取消，暂不添加打印机或提交文档、纯 `zbus` `fwupd`/TB `pkg-firmware-trust`、可见采集活动与 `uvcvideo` 加载规则 `audio-privacy-shield`、ACPI 唤醒检查与 USB 当前连接策略 `perf-wakeup-sources`）<br/>4. **全局无障碍与纯 Rust `sysfs` 功耗续航中心**（Domain 1 `appearance-accessibility` & Domain 6 `perf-power-endurance`：高对比度/大光标/文字缩放/减动效联动与基线回退、电池健康/续航估算、D3cold 安全功耗轨、ACPI `platform_profile` 与 `98-niridesk-power-tune.conf`） | Wave E + T2 全部落地；0 新增必装包；全部 Polkit 写入走验证+备份+回滚闭环；`1,038` passed / `0` failed / `0` ignored、`8/8` `--self-test` 全绿、`jump_cards_audited=110`、`max_domain_min_w=706 <= 728` |
| **`v0.4.0`** *(代码里程碑已达成 · 待物理异构双屏实机核验)* | **Phase 2.5/3 零 GTK 光学舞台深化 & 可编排模块化 Spatial Rail** | 1. **高频轻量浮层下沉 `niridesk-stage`** *(已达成 · Track 2 / T4)*：`Micro-OSD` (`niridesk-stage-osd`) 与 `Rail Tooltip` (`niridesk-stage-tooltip`) 下沉单 `EGL/GLES 3.2` 上下文，懒创建/隐去即销毁零 VRAM/FD 与严格 Idle 0 FPS，保留 `NIRIDESK_DISABLE_STAGE_{OSD,TOOLTIP}` 一键 GTK4 回退<br/>2. **可编排 Spatial Rail & 安全声明式自定义胶囊** *(已达成 · Track 2 / T3)*：5 岛内模块自由开关、控制区 6 键排序、4 种时钟与农历格式、`rail-layout.json` 原子备份回退，以及受限间隔 (`5–300s`)/超时 (`<= 1200ms`)/字节上限 (`128 B`)/防符号链接的零脚本声明式状态胶囊 (`LocalTcpPort`/`SystemdUnit`/`SysfsThermal`/`FileText`)，GTK4 与 `niridesk-stage` 双端 100% 对等<br/>3. **Per-Output 多屏 `OutputManager` 解耦** *(架构已达成 · T4；物理异构双屏待硬件实测)*：`wl_output` v4 元数据 + `Primary/Focused/All` 策略 + 次级表面动态对账（单屏 0 额外表面）<br/>4. **Rule 3 二期减债与永久门禁** *(已达成)*：全仓 `>1,000` 行 `.rs` 文件已 **100% 清零（`0` 个）**，并在 `tools/lib/{check-rust-guards,check-rust-guards-extra,check-rust-guards-security,check-rust-guards-security2}.sh` 固化 **43 项永久防回潮门禁**（含零 0 字节空文件、`<= 650` 全量 / `<= 500` 生产、零生产 `.unwrap()`/`.expect()`、零 `todo!()`/`unimplemented!()`、Rule 1 零硬编码、零无界 `fs::read*`、零非原子 `fs::write()` (`FS_WRITE`)、零无界 `fs::copy()` (`FS_COPY`)、零跟软链 `File::create()` (`FILE_CREATE`)、零裸 `thread::spawn()`、零无界 `.output()`/`.wait_with_output()` (`CMD_OUTPUT`)、零裸 `Command::new("literal")` (`BARE_CMD`)、Bidi/BOM/ZWSP 对等 (`BIDI_PARITY`)、零危险 API (`UNSAFE_API`)、零非 `main.rs` 环境变量突变 (`ENV_MUT`)、零未审计 `env::temp_dir()` (`TEMP_DIR`)、`SAFETY:` 证明、零未审计非 `main.rs` `process::exit()` (`PROCESS_EXIT`)、零 `Box/Vec/String::leak`/`*_unchecked` (`UNCHECKED_MEM`)、零 `.partial_cmp()` (`FLOAT_PARTIAL_CMP`)、零 `dbg!`/`process::abort()` (`DBG_ABORT`)、零 `unreachable!()` (`UNREACHABLE_MACRO`)、零 `static mut` (`STATIC_MUT`)、零 `env::home_dir()` (`DEPRECATED_HOME_DIR`)、零非 `const` 生产 `panic!()` (`PROD_PANIC_MACRO`)、零 `env::set_current_dir()` (`SET_CURRENT_DIR`)、零宽泛 `allow(warnings)` (`ALLOW_WARNINGS`)、零 `libc::system/popen/exec*` (`LIBC_SYSTEM_EXEC`)、零不安全 `libc` C API (`LIBC_UNSAFE_C_API`)、零 `bind("0.0.0.0"/"[::]")` (`BIND_ALL_INTERFACES`)、零内联汇编/`arch::` (`INLINE_ASM`)、零全局 `#![allow(...)]` (`BLANKET_INNER_ALLOW`)、零 `libc::fork/ptrace/syscall` (`LIBC_PROC_INTERCEPT`)、零 `unsafe trait` (`UNSAFE_TRAIT`)、零裸露指针来源 API (`EXPOSED_PROVENANCE`)、零 `panic::set_hook` (`PANIC_SET_HOOK`)、零符号导出属性 (`SYMBOL_EXPORT_ATTR`)、零 `extern "system"` (`EXTERN_SYSTEM_ABI`)、零 `ManuallyDrop::new` (`MANUALLY_DROP`)、零全可写八进制权限 (`WORLD_WRITABLE_PERM`)、零 `bind(...::UNSPECIFIED)` (`UNSPECIFIED_BIND`)、零 `hint::black_box` (`HINT_BLACK_BOX`) 与零 `/dev/{mem,kmem,port}`/`/proc/self/mem` (`DEV_MEM_ACCESS`)；当前最大全量 `650` 行，最大生产 **`500`** 行，`0` 超标）与 `tools/lib/check-config-guards.sh` 零 Python 活跃文档完整性门禁 | `niridesk-stage --self-test` **10/10**（`0` 禁用库）、`--smoke-nested` `stray_frame_cbs=0` / `idle_cpu_pct=0.23%`、实机 `ShowOsd`/`ShowTooltip`/`SetOutputPolicy` 往返通过（全量单测基线见 [../VALIDATION.md](../VALIDATION.md)）；物理双屏待实机硬件到位后验收 |
| **`v1.0.0`** *(OOBE 与 `doctor --bundle` 代码已达成)* | **通用 `x86_64` Arch Linux 公开正式版与社区生态闭环** | 1. **首次进桌面 OOBE 欢迎向导** *(代码已达成 · Track 2 / T5)*：4 步可跳过轻浮层（语言 → 6 精选预设/几何原型实时预览 → 驱动/Fcitx5/AUR/镜像就绪汇总 → 核心空间快捷键速览），8 项老用户标记与符号链接/损坏 JSON 失败封闭免打扰，支持 `--welcome`/`--oobe`、`home-onboarding` 触发与 Omni-Ray `action-welcome-guide`<br/>2. **`niridesk-ctl doctor --bundle`** *(已达成 · Track 2 / T1)* 固定字段的[诊断摘要包](ARCHITECTURE.md#诊断摘要包)与跨显卡实测矩阵（Intel/AMD/NVIDIA 单双显 + 台式/笔记本 + 4 档 `bootstrap.sh` 洁净实测）<br/>3. **自动化视觉回归门禁 CI 化**与 **正式公开发布**：签名 GitHub Release、GitHub Pages Pacman 源、AUR `niridesk`/`niridesk-bin`、`CHANGELOG.md` 与稳定升级契约 | 最新基线详见 [../HANDOVER.md](../HANDOVER.md)（8/8 `--self-test` 含 Studio 4 步双语 OOBE 审计、`doctor --bundle` 仅导出摘要）；待物理多卡 `bootstrap.sh` 全新 Arch 实测、公开文档截图与 `v1.0.0` Tag 稳定发布 |

---

## 3. 明确非目标（Anti-Goals）

- **不自研合成器**：聚焦将 Niri `>= 26.04` 打磨为极致空间桌面，不偏离重心重写 Wayland 合成器。
- **不嵌入重型解释器/脚本插件宿主**：拒绝在 Shell 常驻进程内嵌入 Python / Node / QML / Lua 运行时；所有扩展保持纯 Rust 原生或严格沙箱化的声明式协议。
- **不破坏 Rule 1 硬件通用性**：任何针对特定显示器、显卡驱动或个人工作流的增强均须动态探测、优雅降级并以独立文件隔离。

---

## 4. `v0.2.0` 工程约束与施工顺序

### 五条核心工程约束
1. **锁定 `niri-ipc 26.4.0` 精确投屏协议契约**：
   - 事件流三件套：`CastsChanged { casts }`（全量替换）、`CastStartedOrChanged { cast }`（单流新增/更新）、`CastStopped { stream_id: u64 }`（单流停止）；
   - **主键不对称**：`NiriLiveState.casts` 必须以 `stream_id` 为主键维护增删，同时保留 `session_id` 供 `StopCast { session_id }` 使用；
   - **动态与固定区分**：仅 `is_dynamic_target == true` 的会话开放目标切换；仅 `PipeWire` 类型提供停止动作（`WlrScreencopy` 只读展示）；
   - **向前兼容**：未知事件变体一律静默映射为 `NiriEvent::Unknown(Value)`，绝不断流。
2. **焦点竞态防护与 `niridesk-stage` 纯净性**：
   - 投屏快捷菜单保持 `KeyboardMode::None`。选择目标移交 Studio，列明受影响的动态流和会话，确认后复查对象。
   - `niridesk-stage` 仅负责轻量绘制活跃投屏胶囊（0 投屏时 0 占位、静置 0 CPU ticks）并发出 `StageRailAction::OpenCastMenu`，快捷菜单由 `niridesk-shell` 承载。
3. **命名工作区双轨交互清晰分离**：
   - UI 文案与操作明确区分「持久化固定命名工作区（写入 `conf/workspaces.kdl` 热重载生效）」与「当前会话临时重命名（仅发 IPC `SetWorkspaceName`，不修改 KDL）」。
4. **纯重构先行顺序**：
   - Step 0（本路线图）→ Step 1（纯结构重构减债）→ Step 2（Niri 26.04+ IPC / 配置 / EDID / CLI）→ Step 3（Shell & Stage 胶囊与 Omni-Ray）→ Step 4（Studio 可视化卡片）→ Step 5（视觉回归测试、文档同步、`0.2.0` 准备与全量门禁，停在 `git tag` 之前等待确认）。
5. **分段门禁（Stage Gate）纪律**：
   - 每完成一个 Step 立即执行该步骤编译、链接边界 `ldd` 检查与测试门禁，全绿后独立提交（严禁暂存 live 重写的 `niri/theme/{theme.kdl,alacritty.toml}`），再进入下一个 Step。

### 关键架构决策记录
- **独立 `crates/niridesk-backdrop`**：严禁将 `cairo-rs` / `pango` / `gdk-pixbuf` 作为 optional feature 添加到 `niridesk-design`，以防 Cargo workspace feature unification 污染 `niridesk-stage`。
- **显示配置事务**。独立进程计时，完整输出标识和物理接口按实际拓扑选择。保存与撤销都复核配置加载和实时几何。异构多屏、VRR 和显卡热插拔仍需物理设备验收。
