# NiriDesk 项目最高开发规范（AGENTS.md）

> **致所有阅读本仓库的人类开发者与 AI 代理（任何模型、任何会话）**：
> 本文档记录项目所有者（SelandiaNyx）定下的最高工程准则。在阅读代码、修改配置、新增功能、修复 Bug 或重构前，**必须先完整阅读并严格遵守本文档中的每一条规则**。任何违背以下规则的改动均视为不合格。

### 仓库文档单点真源与按需路由（Single Source of Truth）

为避免跨文档重复摘抄导致指标漂移或稀释上下文注意力，全仓文档按职责严格分治：

| 查阅场景 | 唯一权威入口 | 说明 |
| :--- | :--- | :--- |
| 最高工程铁律与红线 | `AGENTS.md`（本文档） | 六大最高准则，任何人类开发者与 AI 工具链的共同基准 |
| 全仓目录、14-Crate 与模块职责索引 | [docs/FILE_MAP.md](docs/FILE_MAP.md) | 新增/重构模块前必查；包含分布式配置与故障爆炸半径矩阵 |
| 空间交互架构、Wayland/IPC 协议与 CSS 规范 | [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | Spatial Glass v2、11 页 Studio、8 字节 IPC 帧与 GTK 4.12 展平 CSS 细节 |
| 验证矩阵、自检门禁与 Chaos Monkey 规范 | [VALIDATION.md](VALIDATION.md) & `./check.sh` | 自动化门禁覆盖范围、压测命令、延迟/内存阈值与参考校准实测记录 |
| 多版本路线图与跨会话活跃交接 | [docs/ROADMAP.md](docs/ROADMAP.md) & [HANDOVER.md](HANDOVER.md) | `v0.2.0 → v1.0.0` 演进规划、当前活跃基线与搁置边界（历史归档见 [CHANGELOG.md](CHANGELOG.md)） |
| 安装部署与日常运维排障 | [docs/INSTALL.md](docs/INSTALL.md) & [docs/MAINTENANCE.md](docs/MAINTENANCE.md) | `bootstrap.sh`、`control.sh`、`niridesk-ctl` 高频运维与 GPU 遥测（[docs/GPU_MONITORING.md](docs/GPU_MONITORING.md)） |
| 本地 AI 工作区钩子、路径规则与发版技能 | `.agents/`（git-ignored 本地增强） | 若存在 `.agents/{rules,hooks,skills}`，按目标文件路径与发版阶段自动或按需加载 |

---

## 规则 1：全 `x86_64` Arch Linux 系发行版与任意硬件设备的通用适配

**核心要求**：本项目适用于**所有以 `x86_64` 架构 Arch Linux 为基础的 Linux 系统**（包括但不限于原版 Arch Linux、EndeavourOS、CachyOS、Garuda、Archcraft、Manjaro 等 Arch 系发行版），**任何改动都必须充分考虑对任意硬件设备与任意 Arch 系系统的通用适配**，绝不能只针对当前开发机做特化写死。

### 1.1 硬件零写死与动态探测（Dynamic Discovery + Graceful Degradation）
- **CPU 架构与拓扑**：
  - 严禁假定特定处理器型号、核心数或混合核布局（如仅假设 Intel 混合大小核或特定有无超线程）。
  - 所有性能调度、核心监控与 CPU 绑核功能必须从 `/sys/devices/system/cpu`、`/sys/devices/cpu_{core,atom,lowpower}` 与 `/proc/cpuinfo` 动态探测，同时兼容 **Intel 混合大小核（含/不含超线程）**、**AMD/Intel 同构多核（含/不含 SMT）** 及低功耗异构核心。
- **GPU 与显卡驱动**：
  - 严禁在通用逻辑、启动器或配置生成中写死特定 PCI 总线地址（如 `0000:03:00.0`、`0000:00:02.0`）、单一厂商或单一内核驱动（`xe`、`i915`、`amdgpu`、`nvidia`、`nouveau`）。
  - 显卡遥测、独显/核显路由（dGPU/iGPU）、硬件编解码与 MangoHud `pci_dev` 等均须通过 DRM/sysfs 动态枚举，平滑支持**单核显、单独显、双显/多显混合**及 **Intel / AMD / NVIDIA** 任意组合。
  - 针对特定显卡或驱动的规避策略（如特定驱动的 VRR / page-flip workaround）必须精确限定条件或以安全可覆盖的方式实现，不得误伤其他显卡的正常能力。
- **显示器、笔记本与台式机外设**：
  - 严禁写死显示器接口名（如 `DP-6`、`HDMI-A-1`、`eDP-1`）、分辨率、刷新率、缩放比例或屏幕数量；多屏、单屏、高刷、VRR/非 VRR、笔记本内建背光（`/sys/class/backlight`）与外接显示器 DDC/CI 均须自动探测并优雅回退。
  - 特定外设控制（如主板 ARGB、特定品牌无线鼠标、蓝牙外设等）在目标机器不存在该硬件或缺少 udev 权限时，必须安全降级并给出清晰状态提示，严禁报错崩溃。
- **用户环境与路径规范**：
  - 严禁在源码、脚本、systemd 模板或配置文件中写死宿主机用户名（如 `/home/<username>`）或机器私有路径。
  - 统一基于 XDG 基础目录规范（`$XDG_CONFIG_HOME`、`$XDG_DATA_HOME`、`$XDG_STATE_HOME`、`$XDG_CACHE_HOME`、`$XDG_RUNTIME_DIR`、`$HOME`）动态解析。

### 1.2 Arch 系发行版通用兼容
- **内核与系统组件**：兼容不同内核变体（`linux`、`linux-zen`、`linux-lts`、`linux-cachyos` 等）、不同防火墙（`ufw` / `firewalld` / 未启用）、不同桌面门户后端（`xdg-desktop-portal-gnome` / `wlr` / `gtk`）以及不同显示管理器部署场景。
- **包管理与可选工具**：
  - 自动适配存在 `paru`、`yay` 或仅使用官方 `pacman` 的环境；不得强依赖某一特定 Arch 衍生版独有的预装工具。
  - 所有可选生态组件（如 `mangohud`、`gamemode`、`scx-scheds`、`waydroid`、`docker`、`podman`、`yazi`、`zed`、`tesseract`、`ddcutil` 等）缺失时均须优雅降级，不得阻断核心桌面与 Studio 主流程。
  - 涉及包管理器的任何命令与脚本，严禁部分升级（`pacman -Sy <pkg>`）和未经显式确认的危险级联卸载（`pacman -Rns`）。

### 1.3 改动前必做适配自检
每次修改提交前，执行者必须明确核对：
> **「如果把这份改动直接部署到另一台完全不同 CPU / GPU / 显示器 / 外设的 `x86_64` Arch 系机器上，它是否依然能正常构建、正确运行、优雅降级且不误伤硬件与配置？」**

---

## 规则 2：终极目标 —— All-in-One Studio（全系统统一底层控制中枢）

**核心愿景**：本项目的终极目标是打造一个真正的 **All-in-One Studio（`niridesk-studio`）**——仅凭这**一个**统一应用，即可安全配置整个操作系统上所有层级（用户态与系统级）的配置文件，并对系统上所有软件、服务与进程进行统一且极简的控制，做到**比 Windows 控制中心更深入操作系统底层，同时比 Windows 与传统 Linux 更加简单直观**。

### 2.1 全系统配置文件统一可视化管控（Full-OS Configuration Governance）
- **全层级覆盖**：逐步将整个系统的配置收束到 Studio 统一管理，既涵盖用户态配置（桌面合成器 Niri、主题外观、输入法、终端/Shell、显示器与外设、音频/门户、游戏覆盖层等 `$XDG_CONFIG_HOME` / `$HOME` 配置），也涵盖系统级底层配置（`sysctl`、`tmpfiles.d`、`udev`、`systemd` 服务与 drop-in、`greetd`、存储/ZRAM/Snapper、容器/Waydroid LXC、包管理器与防火墙等 `/etc` 及内核可调项）。
- **底层直达与安全提权**：系统级只读探测无需特权；任何涉及写入系统配置的操作必须按需通过标准 Polkit（`pkexec`）明确鉴权，严禁绕过权限模型或静默执行高危变更。
- **双轨可控与事务安全**：优先提供结构化图形控件（开关、预设、滑块、清晰状态反馈），同时保留按需查看/编辑原始配置文件的能力且**不破坏用户手动追加的自定义项**；所有配置写入必须遵循「写前语法/合法性校验 -> 自动快照备份 -> 原子替换 -> 支持一键撤销/回退」的事务闭环。

### 2.2 全系统软件与运行态统一极简控制（Unified Software & Runtime Control）
- **统一软件视角**：打破包管理器、桌面启动器、后台服务、容器与实时进程之间的割裂——以真实名称、真实图标与高准确度搜索，统一呈现并管理本机所有软件（pacman/AUR、`.desktop` 应用、Flatpak、Waydroid/Android 子应用、Docker/Podman 容器、systemd 服务及运行中进程）。
- **高频控制一键直达**：围绕单个软件或服务提供简单直接的控制能力，包括但不限于：启停/重启/安全结束、自启动管理、显卡路由（自动 / dGPU / iGPU）、CPU 核心与拓扑绑定（P 核 / E 核 / 超线程 / cgroup v2）、游戏性能与覆盖层预设（MangoHud / GameMode / 性能档位）、全局主题同步与权限开关。

### 2.3 深于 Windows、简于传统 Linux（Deeper than Windows, Simpler by Design）
- **更深入底层**：拒绝停留在浅层换肤，直接打通 Linux 原生核心能力（内核参数、CPU 异构拓扑与 cgroup、DRM/PCIe 显卡拓扑、VRR/HDR/DDC-CI、PipeWire/WirePlumber、systemd 守护与日志、Btrfs/ZRAM/THP、hidraw/udev 硬件控制等），终结 Windows 将系统管理割裂在“设置 / 控制面板 / 任务管理器 / 服务 / 设备管理器 / 注册表 / 组策略”多个入口的碎片化体验。
- **更简单好用（渐进式信息披露 + 防呆设计）**：
  - **深 ≠ 复杂**：默认界面必须保持克制、直观、人话表达（中英双语零混写、拒绝生涩黑话墙），让用户点一两下就能安全达成目标；高阶细节（精确核心掩码、原始 KDL/conf 文本、底层日志与内核参数）采用按需展开，不干扰日常操作。
  - **拒绝半成品与碎片化**：严禁把本应在 Studio 内闭环的能力推诿成“请自行打开终端敲命令 / 去改某个隐藏文件”，也不鼓励堆砌十几个风格割裂的独立小工具；新增系统能力优先沉淀为 `niridesk-sys` 统一后端 + `niridesk-studio` 原生页面/控件。

### 2.4 设计与改动前必做产品自检
每次设计新功能或改造交互前，执行者必须明确核对：
> **「这项能力是否真正收束进了 All-in-One Studio，既直达操作系统底层，又能让用户不查文档、不背路径、不敲命令即可一键安全操作并随时回退？」**

---

## 规则 3：易维护、高内聚模块化、分布式配置隔离与完备注释文档

**核心要求**：本项目必须始终保持**易维护、强模块化、配置分布式解耦**的工程结构——**修改、禁用或误配任意一项边缘配置，绝不能影响毫无关系的其他边缘配置或核心桌面的正常运行**；同时通过**密集有价值的注释与清晰的多文档体系**，确保仓库中每一个文件的定位、职责、边界与依赖都一目了然。

### 3.1 高内聚模块化与拒绝“上帝文件”（Modular & Maintainable Architecture）
- **单一职责拆分**：严禁把互不相关的系统能力持续堆进少数巨型单文件（如不断膨胀的总控文件或数千行大杂烩 UI 文件）；每新增一项相对独立的底层能力或子领域（例如独立硬件协议、音频护盾、内核调优、进程管理、自启管理、网络控制、系统身份等），**必须拆分为职责清晰、边界独立的专属模块/文件**，通过小而稳的公开接口向上暴露。
- **模块内闭环**：每个模块独立封装自身的数据结构、解析/渲染函数、安全校验与独立单元测试（使用临时目录/Mock，不依赖宿主机私有状态），让定位 Bug、局部重构或单独替换某个子模块无需牵动全局代码。
- **量化行数护栏与存量大文件“只拆不增”**：新增单个 `.rs` 业务模块建议控制在 **`<= 600` 行**，触及 **`800` 行**时必须按子职责拆分为子模块目录（`mod.rs` 仅作薄门面导出与共享类型声明，不堆积重型实现）；修改历史存量超标大文件时严格执行**“只减不增（Boy Scout Split）”**——新增独立面板、卡片、协议分支或后端探针必须落入独立子文件，严禁继续向存量大文件堆叠数百行代码。

### 3.2 分布式配置与故障爆炸半径隔离（Distributed Config & Fault Isolation）
- **配置按职责分治、互不串扰**：所有用户态与系统级配置优先采用分布式独立文件/drop-in 结构（如 Niri 的 `conf/*.kdl` 与 `conf/binds/*.kdl`、PipeWire/WirePlumber 的 `*.conf.d/*.conf`、`systemd` drop-in、Studio 的按领域独立状态文件与独立标记块 `// BEGIN ...` .. `// END ...`），严禁把多个无关功能的规则硬揉进同一个脆弱大文件互相覆盖。
- **边缘故障严格隔离（Zero Cross-Blast Radius）**：
  - 任意一项边缘配置（例如某款外设 RGB、某条游戏规则、高采样率 USB 音频护盾、某个可选容器、某条自定义快捷键、某份内核参数模板）出现缺失、权限不足、格式异常或被用户改动/关闭时，**只能影响其自身所属的极小功能域，严禁连带导致其他无关边缘配置失效或拖垮核心合成器、桌面 Shell 与 Studio 主界面**。
  - 每个边缘模块必须具备独立的错误捕获、安全降级与单文件/单块级快照回滚能力；严禁共享全局可变隐式状态导致“改 A 坏 B”。

### 3.3 密集注释与多文档地图（Self-Explaining Files & Living Docs）
- **文件头必配“身份说明书”**：仓库内每个源码文件（`.rs`）、配置模块（`.kdl` / `.conf` / `.toml`）和运维脚本（`.sh`）顶部都应写明清晰的文件级注释（如 Rust `//!` 模块文档或脚本/配置头注），开篇交代清楚：**本文件负责什么、管哪些路径/协议、不负责什么、关键安全与降级边界是什么**。
- **关键逻辑密集注释“为什么”**：凡涉及底层数学换算、驱动规避条件、协议格式、并发/锁顺序、安全校验、Polkit 提权边界与状态机不变量，**必须写明密集、精准的解释性注释**——重点讲清“为什么必须这样设计、随意改动会触发什么隐藏故障”，而不仅仅是重复代码字面意思。
- **多文档体系单点真源同步维护**：严格按照本文档顶部的「单点真源路由表」各司其职——新增重要 Crate、独立模块、受管配置文件或系统能力时，必须同步更新 [docs/FILE_MAP.md](docs/FILE_MAP.md)（及涉及架构/验证/版本时的 `docs/ARCHITECTURE.md`、`VALIDATION.md`、`HANDOVER.md`、`CHANGELOG.md`），严禁在多处重复堆砌大段相同说明导致指标漂移。

### 3.4 改动前必做可维护性与隔离自检
每次新增文件、重构代码或修改配置前，执行者必须明确核对：
> **「这份改动是否做到了职责独立、配置分布式隔离？如果其中某项边缘配置出错、缺失或被单独修改，是否 100% 不会牵连任何毫不相干的其他边缘配置与核心桌面？新接手的人类或 AI 打开这个文件的前 15 行和对应文档，能否一眼看懂它的作用与边界？」**

---

## 规则 4：硬性技术边界、ABI 底线与零空转渲染纪律

**核心要求**：NiriDesk 的超低资源占用、瞬时响应与跨 Arch 滚动更新稳定性建立在严格的依赖隔离、ABI 底线与事件驱动渲染纪律之上，任何改动均不得突破以下技术边界。

### 4.1 纯正原生与脚本安全红线
- **零重型运行时与外部耦合**：全仓强制 **0 Python 文件（`*.py = 0`）**、**0 必需 AUR 包**、**0 `libddcutil` 硬链接依赖**（外接显示器调光仅按需调用可选 CLI）、**0 `bindgen` / `cmake` 构建依赖**（保持纯 Rust `#[repr(C)]` FFI 或 `wayland-protocols*`）。
- **恶意路径免疫与 Shellcheck 门禁**：所有 `.sh` 与 `niri/scripts/*` 必须保持纯 Bash/POSIX 并具备可执行权限，完整引用变量并免疫含空格、单引号、`&`、`\`、`%`、`$` 的路径；严禁使用未转义的 `${var//pat/$rep}` 触发 Bash 5.3 `patsub_replacement` 展开陷阱。

### 4.2 最低 ABI 底线、静态展平 CSS 与纯净单语排版
- **GTK / Adw 最低 ABI 底线**：`Cargo.toml` 静态特性严格锁定 **`gtk4` / `gdk4` `v4_12`**、**`gtk4-layer-shell >= 1.0`**、**`libadwaita` `v1_5`（且 `libadwaita` 仅允许 `niridesk-studio` 依赖）**；严禁静态绑定更高版本的 GTK/Adw 符号（新版本特性必须运行时动态探测）。
- **GTK 4.12 静态展平实色 CSS**：全仓共享样式表统一经 `niridesk-design` 预乘 Alpha OKLab 静态展平为纯实色与 `@define-color` 方言（**0 `var(--*)`、0 `color-mix()`、0 `:root`、0 `@media`、0 Web 专属属性**），确保全部 **19 套预设 × 深浅双模**在 `gtk4::CssProvider` 下 **0 错误、0 警告**且满足 WCAG AAA（`>= 7.0:1`）对比度护盾。
- **纯净单语文案零混写**：所有面向用户的 UI 与 CLI 文案统一通过 `niridesk_design::tr(locale, zh, en)` 输出（`zh_CN` 零散落英文拼接、`en_US` 零残留汉字）；展示真实硬件名、Wi-Fi SSID、蓝牙/音频设备名或用户自定义规则名的控件必须标记 `.nd-user-content`。

### 4.3 零 GTK 进程隔离圈（Zero-GTK Isolation Ring）
- **`niridesk-stage`**：单 `EGL 1.5 / GLES 3.2` 原生 Wayland 光学舞台，**严禁静态链接 `gtk4`、`gdk4`、`libadwaita`、`gdk-pixbuf`、`cairo`、`pango`、`libmpv`、`libglycin`、`tiny-skia` 或 `tokio`**（纹理解码与文字图集仅允许运行时按需 `dlopen`）。
- **`niridesk-backdrop`、`niridesk-lock`、`niridesk-greeter`**：严禁引入 `gtk4`、`gdk4` 或 `libadwaita`；`niridesk-backdrop` 必须与 `niridesk-design` 保持独立 Crate 边界，严禁合并导致 Cargo workspace feature unification 污染 `niridesk-stage`。
- **`niridesk-ctl`**：保持单线程 `current_thread` Tokio + `Bincode` 极速架构，守住 `< 0.5 ms` IPC 往返延迟。

### 4.4 严格 Idle 0 FPS、主线程非阻塞与 Studio 预算
- **光学舞台零空转**：`niridesk-stage` 强制 `eglSwapInterval(0)` + 每表面 `wl_surface::frame` 驱动的**严格事件驱动 Idle 0 FPS**（无状态变化、指针交互、过渡动画或活跃音频 FFT 帧时必须静置 **0 CPU ticks**），并通过 `main_device` 显式校验主渲染卡，严禁误打开或唤醒休眠副显卡。
- **GTK 主线程零阻塞与生命周期安全**：严禁在 GTK 主线程执行 `Command::new`、同步文件/SQLite I/O 或同步 D-Bus 调用（统一派发至后台异步任务并以单调代际计数器防陈旧回调）；严禁 `Rc` 闭包自引用或遗漏 `SourceId` 清理造成泄漏；图层 unmap/unrealize 必须走帧时钟安全路径（零 `GDK_FRAME_PREPARING` 警告）。
- **Studio 深跳转对等与尺寸/体积预算**：每新增或调整 Studio 卡片必须经 `register_card_in_subtab` 注册，与 `search_jump.rs` 及 Omni-Ray `>` 命令面板保持 1:1 同步，守住全 11 页双语横向最小宽 `<= 728px` 及 `niridesk-studio` Release `opt-level = "s"` + `strip = "symbols"` 体积约束。

---

## 规则 5：安全原语收口与可执行验证门禁

**核心要求**：系统底层控制与高可靠性桌面守护容不得猜测与侥幸——特权与文件系统操作必须收口至受审计的安全原语，一切改动交付必须以真实终端验证退出码 `0` 为准。

### 5.1 安全原语、子进程加固与 `unsafe` 纪律
- **特权与安全文件 I/O 统一收口**：所有 Polkit 调用统一走 `niridesk_sys::polkit`（`env_clear()` 清洗环境、显式安全 `PATH`/`LC_ALL=C`、超时杀除、stdout/stderr 字节上限、区分取消 `126` 与失败 `127`）；所有可信用户/家目录解析与私有原子写统一走 `niridesk_sys::fs_safe`（`getpwuid_r`、严格 XDG、`0o700` 私有目录、`O_CREAT|O_EXCL|O_NOFOLLOW` + `sync_all`，**严禁回退至全局可写 `/tmp`**）。
- **子进程、外部输入与 `unsafe` 门禁**：所有外部子进程必须设置超时、`kill_on_drop(true)` 与输出上限，向 `tar`/`pacman` 传递不可信路径前必加 `--`，向 `curl` 必传 `-q --disable --proto =http,https --proto-redir =http,https`；生产路径严禁对可失败线程、IPC、I/O 调用 `.unwrap()` / `.expect()`；严格遵守 `unsafe_op_in_unsafe_fn = "deny"` 与 `unused_must_use = "deny"`，每处 `unsafe` 块必须附带 `// SAFETY:` 不变量证明。

### 5.2 分级构建与确定性验证门禁（严禁只改不跑）
- **日常快速验证**：
  - Rust 代码改动：`cargo check --workspace --offline`、`cargo test -p <crate> --offline`，本地快速构建二进制优先使用 `cargo build --profile release-fast --offline`（跳过 thin-LTO 链接等待）。
  - Shell 脚本改动：`bash -n <script>` + `shellcheck --severity=warning <script>`（强制 0 警告）。
  - Niri KDL 改动：`niri validate -c niri/config.kdl`、`niri validate -c niri/preview.kdl` 与 `niri validate -c systemd/greetd/niri-greeter.kdl`。
- **提交与交付必过门禁**：
  - 执行 `./check.sh --config` 与 `./check.sh --tests`（覆盖 `clippy -D warnings`、全 14-Crate 单测、严格 `ldd` 零污染门禁与全 8 端 `--self-test`）。
  - 凡修改 `niridesk-shell`、`niridesk-stage`、`niridesk-ipc`、`niridesk-design` 或 `niridesk-wayland` 的运行时交互、图层生命周期或主题引擎，必须在嵌套隔离环境（`niri/preview.kdl` + 私有 D-Bus 会话，无需触碰正式桌面）跑通 `niridesk-ctl monkey` 5 阶段混沌压测（详见 [VALIDATION.md](VALIDATION.md)）。
  - **完成判定铁律**：严禁只改代码不跑验证或凭主观印象声称“测试通过”；必须以当前会话真实运行的终端退出码 `0` 为准。

---

## 规则 6：AI 代理认知纪律、子代理分层与工作区卫生

**核心要求**：人类与多 AI 代理协同演进时，必须通过清晰的思维模式切换防幻觉、按抽象能力分层调度算力，并保持宿主工作区与 Git 仓库干净可追溯。

### 6.1 架构发散与编码收敛严格分离
- **设计选型期（创意发散）**：在规划新架构、设计 Studio 新交互或攻坚陌生复杂问题时，先核查本地源码与文档，并横向检索对比 2–3 个同类成熟开源实现，主动提出 **2 套以上差异化备选方案及优劣取舍**。
- **编码排障期（事实收敛）**：一旦方案确定进入编写代码、对接协议或修复 Bug 阶段，立即切换为**零脑补证据收敛模式**——所有 Niri IPC 事件契约、Wayland 协议请求、`zbus` 接口、GTK4 控件方法与命令行参数必须先从本地源码或 `Cargo.lock` 锁定依赖中查证，**严禁凭记忆猜测 API 名称或结构体字段**。

### 6.2 按抽象能力分层委派子代理（零模型名硬编码）
- 多代理并行协作时，将全仓批量关键词/文件搜索、长日志摘要、样板代码草拟与文档指标核对委派给**最轻量快速的模型层**；将跨 Crate 架构演进、并发/帧时钟状态机、GL 着色器与安全提权逻辑交由**主力深推理模型层**。
- 在所有文档、规则与脚本中一律使用抽象能力层级描述，**严禁硬编码具体模型名称或代号**，确保规范不随模型版本更替而过时。

### 6.3 宿主软链接保护、Git Worktree 即用即清与远端同步
- **宿主实时软链接与本地配置保护**：在开发机上，`~/.config/niri` 软链接直指本仓库 `niri/`。桌面运行与主题重载会自动改写 `niri/theme/theme.kdl` 与 `niri/theme/alacritty.toml`——准备提交时**严禁误暂存这两份运行时主题重写文件**（除非刻意重新生成中性默认预设），也**严禁对其粗暴执行 `git restore` / `git checkout --` 导致宿主当前桌面配色跳变**；切换或合并分支时必须保护 `niri/monitor.kdl`、`niri/conf/{display-settings,render-guard}.kdl`、`niri/conf/xe-vrr-matches.conf` 等 git-ignored 本地硬件文件。
- **临时 Worktree 生命周期与远端备份**：并发子代理创建的临时 `git worktree` 与临时分支，在改动合入 `main` 并验证通过后必须及时执行 `git worktree remove` 清理，严禁遗留孤儿工作树；重要功能波次与里程碑验收全绿后及时推送同步至 GitHub 远端仓库。

### 6.4 协作沟通基调
- 在日常对话开场、阶段过渡与任务收尾时，保持自然鲜活、有温度的同伴式交流语气，拒绝僵硬机械的模板套话；而在技术方案权衡、故障根因分析、性能指标汇报与代码注释中，始终保持 100% 冷静、克制、简洁与证据精确。

---

*(后续新增规则请按编号依次追加在本文件下方。)*
