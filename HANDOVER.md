# NiriDesk · 跨会话活跃工程交接看板 (Active Handover)

> **定位说明**：本文档仅维护**当前活跃版本基线、关键架构不变量、宿主开发机防踩坑约定、未验证搁置边界与下一里程碑入口**，供新会话快速对齐状态。
> 完整模块字典、协议细节与历史波次记录已按单一事实来源（Single Source of Truth）归口，**请勿在本文件中重复堆砌长篇模块清单或历史流水账**。

---

## 1. 权威文档路由（按需查阅）

- **最高工程铁律（规则 1–6）**：[AGENTS.md](AGENTS.md)
- **全仓 工作区、子模块职责与故障隔离矩阵**：[docs/FILE_MAP.md](docs/FILE_MAP.md)
- **空间交互架构、11 页 Studio、Wayland/IPC 协议与展平 CSS**：[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)
- **自动化验证门禁（`./check.sh`）、Chaos Monkey 压测与校准机实测记录**：[VALIDATION.md](VALIDATION.md)
- **`v0.2.0 → v1.0.0` 多版本路线图与退出门禁**：[docs/ROADMAP.md](docs/ROADMAP.md)
- **历史版本变更归档**：[CHANGELOG.md](CHANGELOG.md)
- **部署引导与日常运维手册**：[docs/INSTALL.md](docs/INSTALL.md) · [docs/MAINTENANCE.md](docs/MAINTENANCE.md) · [docs/GPU_MONITORING.md](docs/GPU_MONITORING.md)

---

## 2. 当前活跃基线快照（`v0.2.0` · `main`）

| 维度 | 当前确定性基线 |
| :--- | :--- |
| 配置恢复与外观 | [本机快照](docs/ARCHITECTURE.md#39-niri-配置与本机快照)按有效引用逐项审阅。[工作区与外观](docs/ARCHITECTURE.md#40-工作区名称与外观设置)独立撤销。隔离 Niri 已验证会话改名与陈旧撤销，独立 dconf 已验证九项设置，未写入日常会话。 |
| 桌面编辑 | 逐项修改快捷键、窗口规则、布局与输入。原文涉及命令或引用时单独确认。隔离环境已验证[显示器试用与撤销](docs/ARCHITECTURE.md#8-显示预览与撤销)，包括试用时外部改缩放。原本缺失的可选文件还原后有缺失警告。实体多屏与按需刷新待实测。 |
| 工作区规模 | Rust 2024，18 个 Crate，9 个桌面程序和 3 个系统助手。完整职责见[模块地图](docs/FILE_MAP.md)。 |
| ABI 与链接边界 | `Niri >= 26.04`、`gtk4 >= 4.12`、`gtk4-layer-shell >= 1.0`、`libadwaita >= 1.5`（仅 `niridesk-studio`）；全部 12 个二进制 `0` `libddcutil`；`niridesk-stage` `0` GTK/GDK/Pixbuf/Cairo/Pango/MPV/tokio 链接；`niridesk-{lock,greeter,scheduler,admin,accounts}` `0` `libgtk-4`/`libgdk-4`/`libadwaita` 链接 |
| 进程控制 | 界面持有采样身份。`niridesk-scheduler` 须由系统安装。未安装时提高优先级会明确提示。尚未在正式桌面执行真实授权或系统写入。 |
| 处理器 | 按[调频策略](docs/ARCHITECTURE.md#32-处理器与显卡采样)逐项确认，整机开关单列。隔离来宾已验证模拟驱动和真实授权工具的交接，尚未改动实体机器的调频或加速状态。
| 配置编辑 | 编辑器、主机名映射、压缩内存和内核模块按同一份文件版本核对。`niridesk-admin` 只接受[指定目标](docs/ARCHITECTURE.md#16-配置编辑和撤销)。旧备份只能预览。隔离测试覆盖模拟根目录，未实机鉴权或重启。 |
| 内存策略 | Studio 单独审阅本次启动与开机文件。未在真实内核上执行提权写入、并发补偿或重启验收。 |
| 软件包选项和镜像 | 只修改已核实的字段与地址，并检查关联文件版本。测速需要单独点击。现有软件仓库、蓝牙、设备授权、内存和系统服务沿用本机选择。 |
| 本地账户 | 组权限和本人登录 Shell 由 `niridesk-accounts` 单独校验。撤销只保留在当前会话中。隔离测试使用合成身份和模拟的账户工具，实际授权与重新登录尚需在可丢弃系统验收。[账户操作边界](docs/ARCHITECTURE.md#17-本地账户与附加组) |
| 语言与时间 | 栏上时区和语言共用单字段修改与历史。整机时区由系统服务授权，撤销保留在当前窗口。尚未在真实服务上执行变更。 |
| 输入法 | [分开安装与配置](docs/ARCHITECTURE.md#20-输入法安装与隐私)，缺省关闭联网候选。运行中保留输入法列表。设置默认输入法时保留顺序和手写内容。隔离测试不会发出真实输入内容。 |
| 快照与转储 | [按卷创建和单文件恢复](docs/ARCHITECTURE.md#21-快照与崩溃转储)。普通用户在三个内核的隔离内存盘上验证双向预览和拒绝条件。单条转储清理用用户命名空间和合成文件验证。未在真实系统执行恢复、清理或管理快照保留策略。 |
| 音频缓冲 | [时钟与三个独立配置](docs/ARCHITECTURE.md#22-缓冲与音频配置)。隔离来宾用真实 PipeWire 验证自动、强制、撤销和过期确认。USB 声卡使用合成清单，未切换宿主音频或验证实体声卡延迟。 |
| 外设与系统身份 | [外设读取、主机名和校时](docs/ARCHITECTURE.md#23-外设电池和系统身份)。使用合成报告、私有总线和临时文件，未写实体鼠标、灯控器、主机名或更改本机校时服务。系统服务在等待授权期间仍可能变化，读回不一致时不报告成功。 |
| 音频路由 | [绑定目标与逐声道回读](docs/ARCHITECTURE.md#24-音频目标与回读)已在隔离的 PipeWire 环境验证。尚未验证传统 PulseAudio 服务与真实热插拔设备。 |
| 引导与蓝牙 | [授权与撤销边界](docs/ARCHITECTURE.md#25-默认启动项与蓝牙实验接口)。QEMU 中已从 Arch 7.3.11 切换到 LTS 6.18.71，验证重复请求拒绝、撤销和重启。蓝牙使用合成配置及私有总线。未测试实体固件、真实蓝牙服务重启或实机授权。 |
| 亮度 | [按连接识别目标和读回](docs/ARCHITECTURE.md#26-逐屏亮度)。多屏快捷键目标限桌面会话，撤销限当前卡片。已用虚拟设备验证，实体屏幕热插拔与驱动差异仍需实测。 |
| 电源与唤醒 | [按需硬件核对和配置边界](docs/ARCHITECTURE.md#27-电源与唤醒)。Arch 与 Zen 7.3.11、LTS 6.18.71 虚拟机验证同型号 USB 替换、合盖同文件保留及撤销。模拟充电限值只在前两者验证。实体设备的驱动响应、固件持久性和真实合盖尚未验证。 |
| 内核调度 | [内核状态和文件分开审阅](docs/ARCHITECTURE.md#28-内核调度与文件预设)。三种目标在私有用户命名空间中验证。未启停实际调度器。 |
| 媒体隐私 | [音频模式、摄像头与共享](docs/ARCHITECTURE.md#29-音频模式与媒体隐私)。隔离虚拟机中已验证固定、动态和暂停共享。预防加载驱动不会切断在用摄像头。 |
| 网络与远程访问 | [按网卡审阅 DNS，按服务核对会话](docs/ARCHITECTURE.md#30-网络与远程服务)。[连接与临时接入](docs/ARCHITECTURE.md#41-网络连接与临时接入) 在三种内核的隔离虚拟机核验，含同名接入点、一次性密码和隧道。未覆盖实际外网、所有隧道插件或其他桌面同时接管密码的情形。未在实机切换网络或开关远程服务。 |
| 蓝牙 | [按适配器管理](docs/ARCHITECTURE.md#25-默认启动项与蓝牙实验接口)，配对与授信分开。三种内核来宾使用真实服务与虚拟设备，未验证实际无线环境或桌面配对代理。 |
| 桌面偏好 | [夜灯、外观和性能](docs/ARCHITECTURE.md#31-偏好与电源档位) 共享受控字段写入，各自保存历史。开机和主题切换停止批量发布应用配置。三种内核已验证真实电源服务的两档回退和三档模拟驱动。 |
| 桌面场景与迁移 | [桌面场景](docs/ARCHITECTURE.md#35-桌面场景) 由 Studio 审阅并分项恢复。第 2 版[迁移包](docs/ARCHITECTURE.md#36-跨机迁移)按组确认，旧包请按含敏感信息处理。代理预览不回显值。跨应用配色只保留一个写入入口，状态按实际跟随与冲突统计。 |
| 区域与平台 | [语言、控制台](docs/ARCHITECTURE.md#37-系统语言和文本控制台) 共用配置编辑器的逐文件撤销。[平台档位](docs/ARCHITECTURE.md#38-电池与固件平台档位) 单设备授权，旧节电规则仅提示。模拟平台未覆盖真实固件、启动解锁界面和实体键盘。 |
| 外观与恢复 | [应用配色、登录背景与默认值](docs/ARCHITECTURE.md#33-外观发布与恢复) 分开确认与撤销。旧版 Niri 和 Alacritty 默认文件已用隔离安装链接验证。昼夜计划、空闲计时分别保留历史。未在宿主机切换锁屏、休眠或登录背景。 |
| 通知和历史 | 通知页按版本提交、撤销。旧规则文件只作为导入来源。多进程写锁与在线备份使用合成数据库验证。[历史与偏好](docs/ARCHITECTURE.md#18-桌面历史和偏好) |
| 应用控制 | 软件和性能页共用应用记录与控制面板。设置保存、当前窗口动作和软件包事务分别核验。运行窗口仅开放已确认归属的操作。[架构第 10 节](docs/ARCHITECTURE.md#10-单应用控制) |
| 服务、定时任务与登录项 | 运行和开机分别确认。应用关联核对启动器和包归属，登录项保留独立手写命令。`service-v1` 配套助手与系统、用户两套管理器已在隔离虚拟机验证。图形授权代理、跨发行版的联动和真实维护效果仍需独立验收。[架构第 13 节](docs/ARCHITECTURE.md#13-服务和定时任务) |
| 安装与卸载 | `control.sh` 按目标和内容核验归属。系统引导保留原登录器和防火墙，显式选择后才修改。尚未在新装机执行特权安装、重启或远端发布。见[部署说明](docs/INSTALL.md)。 |
| 应用来源与权限 | 容器需按需连接，安卓启动需确认。Flatpak 按安装位置区分，个人权限按应用标识共享。[容器服务与防火墙](docs/ARCHITECTURE.md#34-防火墙与容器服务) 单独控制开机链接。防火墙已在三种内核的隔离环境验证。精确范围和限制见[架构第 14 节](docs/ARCHITECTURE.md#14-应用网络和容器的操作范围)。 |
| 硬件检查 | 固件、指纹和通行密钥卡改为显式查询，固件目录联网更新独立鉴权。真实设备、服务激活及授权尚未实机验收。 |
| 登录与软件包配置 | 本地认证规则只读检查，安装器保留现有认证文件。冲突页只允许经核验的增补，保留候选。登录背景另需受限解码及同版助手。未在真实系统切换登录器或执行授权合并。[检查范围](docs/ARCHITECTURE.md#19-软件包配置与登录检查) |
| 桌面历史 | SQLite 已移到独立工作线程。桌面剪贴板与自动粘贴分别核对发布和焦点。旧对话缺少接收地址记录时只允许本地查看。[架构第 11 节](docs/ARCHITECTURE.md#11-桌面历史剪贴板与对话) |
| 常驻双进程分工 | `niridesk-shell`（默认 `VulkanFirst` + `StageUiResidencePolicy::BalancedResident`）+ `niridesk-stage --role full`（`1.7 MiB` 单 `EGL 1.5 / GLES 3.2` 光学舞台，统一接管 4K 静态壁纸与单边 `niridesk-stage-rail` 5 岛/`UnifiedSpine`、活跃投屏胶囊、`dlopen` 文字图集、48 槽 Hash 增量 HiDPI 图标缓存与严格 **Idle 0 FPS**；接管后 `niridesk-shell` 自动 `unrealize` GTK4 5 岛，`dmabuf_fds = 0`） |
| 实机内存与 CPU | 参考主机的历史测量见 [验证记录](VALIDATION.md)。正式桌面与嵌套会话的指标分开记录。 |
| 设备遥测 | 处理器按在线逻辑编号和调频策略统计，显卡采样需确认运行状态，缺失数据不当作零功耗。节电策略及实机验证边界见[显卡指南](docs/GPU_MONITORING.md)。 |
| Studio 与 Omni-Ray | 11 页使用相同视觉体系，19 套主题支持深浅两种模式。卡片用稳定标识注册，须同时检查 Studio 搜索与 Omni-Ray 的 `>` 跳转。 |
| 自动化测试与压测 | [验证矩阵](VALIDATION.md) 记录命令与阈值。`--tests` 从当前工作树离线构建并审核依赖与二进制。图形界面必须在嵌套会话复验，跳过的自检未计入通过。 |

---

## 3. 关键架构契约与开发机防踩坑备忘

1. **宿主 `~/.config/niri` 实时软链接与本地配置保护**：
   - 开发机上 `~/.config/niri` 软链接直指仓库 `niri/`。已安装的旧版守护进程仍可能刷新 `niri/theme/theme.kdl` 与 `niri/theme/alacritty.toml`——**切勿将运行时动态改写暂存进功能提交，也切勿粗暴执行 `git restore` 覆盖宿主当前活跃主题**。
   - `niri/monitor.kdl`、`niri/conf/display-settings.kdl`、`niri/conf/render-guard.kdl`、`niri/conf/xe-vrr-matches.conf` 均为 git-ignored 本地硬件配置（仓库仅追踪 `*.example` 模板），分支切换、脚本部署或恢复出厂默认时必须完整保留。
2. **`niridesk-backdrop` 物理隔离契约**：
   - `niridesk-lock` 与 `niridesk-greeter` 共用的零 GTK Cairo/Pango/GdkPixbuf 磨砂渲染逻辑存放在独立 `crates/niridesk-backdrop/` 中；**严禁作为 optional feature 并入 `niridesk-design`**，否则 Cargo workspace feature unification 会把 Cairo/Pango/Pixbuf 传染给依赖 `niridesk-design` 的 `niridesk-stage`。
3. **Niri 26.04+ 投屏、显示器 EDID 与双轨命名工作区契约**：
   - **动态投屏**。按 `stream_id` 更新事件，按 `session_id` 停止。浮层打开 Studio 选择共享对象，不从焦点推导授权。详见[音频模式与媒体隐私](docs/ARCHITECTURE.md#29-音频模式与媒体隐私)。
   - **显示设置**。输出身份匹配、看护与回退见[架构 §8](docs/ARCHITECTURE.md#8-显示预览与撤销)。真实文件和会话只能在隔离环境做写入测试。
   - **双轨命名工作区**：严格区分持久化配置（受管写入 `niri/conf/workspaces.kdl`）与当前会话临时重命名（仅发运行时 IPC，不改写 KDL）。

---

## 4. 已知边界、未验证搁置项与技术债观察清单

- **⚠️ 多显示器 Per-Output `OutputManager`（架构已于 T4 落地；物理异构双屏待硬件实测）**：
  - `niridesk-stage` 现已内置 `output_manager.rs`（`wl_output` v4 元数据 + `Primary|Focused|All` 策略 + 次级表面对账，单屏 0 额外表面）与 `wayland_host/multi_output.rs`，并通过全量单测、`--self-test` 10/10 与无头嵌套 Niri `SetOutputPolicy` 往返。因参考校准机仅接单台物理显示器，**物理异构双屏/不同刷新率与热插拔实机验收仍处于待硬件核验（Unverified on physical multi-monitor）状态**。
- **软件管理**。原生软件的安装、卸载、孤儿清理与缓存清理先核对候选再鉴权。系统升级单独审阅。在线检查外部软件来源需用户选择名称并同意。社区软件配方由当前用户在交互式终端执行，仍须信任第三方代码。
- **回退与故障范围**。自启撤销只还原一份桌面条目，目标被外部修改时拒绝覆盖。软件包预览不等于事务回滚。真实系统升级、快照还原和第三方构建留给可丢弃的安装环境验证。
- **安卓应用**。普通启动器偏好独立于运行态。单应用和整组调度已接入 [专用授权路径](docs/ARCHITECTURE.md#12-安卓容器和应用核心)。模拟测试和普通子进程测试不能替代真实 Waydroid、不同内核及授权取消演练。
- **交互延迟**。用[隔离压测](VALIDATION.md#隔离执行方式)分别记录外层合成器默认帧同步与关闭等待的结果。外层默认帧同步下曾出现单次延迟超限。检查报告中的 `peak_operation`、`peak_index` 与 `max_us`，保留失败样本。
- 历史重构与压测按版本归档在 [CHANGELOG.md](CHANGELOG.md)，只在这里维护尚需行动的事项。

---

## 5. 下一阶段演进入口

沿 [路线图](docs/ROADMAP.md) 优先打通可验证的配置与运行态控制。每项操作应能在 Studio 内预览、确认、看到真实结果并处理失败。优先覆盖容器调度、服务管理与配置恢复，再做多屏、多显卡和可丢弃系统的发布验收。
