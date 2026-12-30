# NiriDesk · 日常维护、隔离测试与故障排查 (Maintenance)

> 关联治理与仓库地图：[../AGENTS.md](../AGENTS.md) · [FILE_MAP.md](FILE_MAP.md) · [ARCHITECTURE.md](ARCHITECTURE.md)

---

## 1. 日常配置修改与自检流程

`~/.config/niri` 以符号链接指向本仓库的 `niri/` 目录。Niri 26.04 会在 KDL 文件保存后自动热加载合成器配置，但为防止语法错误影响运行会话，任何手动编辑后均应运行：

```bash
./check.sh --config         # 校验 Niri、配置隔离、脚本和发布安装流程，详见 VALIDATION.md
./check.sh --tests          # 依赖边界、Clippy、工作区测试、Release 链接审计与自检，详见 VALIDATION.md
./control.sh clean-cache    # 清理过期 Cargo 调试构建缓存（优先 cargo-sweep --time 14，否则安全清理 target/debug 并保留 target/release）
./control.sh repair         # 重建缺失的链接和用户单元，保留用户后来修改的文件
./control.sh status         # 检查全部 9 个 ~/.local/bin 软链接与源码过期状态、systemd 单元模板漂移、可选工具及系统级 cutover 状态
./control.sh print-cutover  # 只读核查三个系统助手、登录器、设备规则和系统模板
```

### 安装和卸载排障

先执行 `./control.sh uninstall --dry-run` 查看准备恢复的原件和保留的手动修改。部署记录位于 `${XDG_STATE_HOME:-~/.local/state}/niridesk/deployment-originals.tsv`。若提示备份缺失或目标目录不一致，先核对安装时使用的 XDG 目录与 `backups/` 中的快照。别删除清单或直接覆盖当前配置。若回退期间文件又被修改，脚本会保留对应的暂存目录并打印恢复位置。

系统引导安装的原件单独保存在 `/var/backups/niridesk/`。登录器、防火墙的选择与用户态卸载范围见 [安装指南](INSTALL.md)。要单独复查这些路径的行为，可运行以下离线测试。它们使用私有目录和模拟命令，不需要网络、提权或真实图形会话。

```bash
./packaging/tests/control.sh    # 安装、重复更新、用户手改、失败回退与旧版清单
./packaging/tests/bootstrap.sh  # 登录器切换、激活失败回退与 SSH 防护
./packaging/tests/release.sh    # 版本输入、标签、文件清单、归档摘要与两份 Arch 配方
```

> **机器本地 Niri KDL 工作流**：`niri/monitor.kdl`、`niri/conf/display-settings.kdl`、`niri/conf/render-guard.kdl` 与 `niri/conf/xe-vrr-matches.conf` 均已 git-ignore，仓库仅追踪硬件无关的 `*.example` 模板。换机或排障时按需从对应 `.example` 复制启用；运行 `tools/system_optimize.sh --dry-run` 时，脚本已不再将 `bluez-utils` 与 `brightnessctl` 标为可清理旧包（`grim`/`slurp`/`satty` 注明为 `niridesk-capture` 缺失时的可选旧版回退）。

### 热重载、侧栏形态、停靠边、语言与守护进程管理
- **重载桌面主题、侧栏形态与停靠边**。在 Niri 中按 **`Super+Ctrl+R`**，也可使用下列命令。要更新外部软件，在 Studio 的外观页选择具体文件，查看差异后决定单次应用或跟随。若文件被手改、导入关系失效或安装链接改变，先回到该文件查看原因。
  ```bash
  niridesk-ctl reload
  niridesk-ctl theme-reload --preset miku_blueprint --dark --edge left --eye-care comfort --opacity 0.95 --font-scale 1.0
  niridesk-ctl rail-style floating_islands --telemetry   # 热切换 floating_islands | unified_spine 及可选 --telemetry / --no-telemetry
  niridesk-ctl dock-edge top          # 即时切换侧栏至 left | right | top | bottom
  niridesk-ctl locale toggle          # 即时在 zh_CN（纯中文）与 en_US（纯英文）间切换
  niridesk-ctl theme-toggle           # 直切深浅配色
  niridesk-ctl night-light-toggle     # 直切夜览色温
  niridesk-ctl mode focus             # 打开桌面场景预览，确认后才应用或恢复（focus | gaming | presentation | eco | undo）
  niridesk-ctl windows                # 直开 Omni-Ray 模糊窗口切换（Ctrl+W 关闭）
  niridesk-ctl commands               # 直开 Omni-Ray 命令面板（27 OS 动作 + 109 Studio 设置项）
  niridesk-ctl cast status            # 查看活跃 Niri 26.04 投屏流状态（动态/固定）
  niridesk-ctl cast window <id>       # 把所有动态共享切到指定窗口，含暂停的流
  niridesk-ctl cast monitor <output>  # 把所有动态共享切到指定显示器，必须提供准确名称
  niridesk-ctl cast clear             # 清空所有动态目标，保留会话
  niridesk-ctl cast stop <session-id> # 停止整个 PipeWire 会话，可能含多路流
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
  niridesk-ctl studio configs-audit --card configs-portable-bundle # 直达跨机迁移设置
  niridesk-studio --tab packages-security --card pkg-flatpak-sandbox # 也可直接携带 --tab / --card 启动或激活单实例
  ```
- **AI 侧栏、原生截图/识字、渲染守护、硬件外设与录屏**：
  ```bash
  niridesk-ctl ai                                       # 切换 AI 助手侧栏 (Super+A)
  niridesk-ctl ocr                                      # 原生选区识字并写入剪贴板 (Super+Shift+O)
  niridesk-capture region --annotate --copy --save      # 原生磁吸选区截图 + 10 工具矢量标注与脱敏
  niridesk-capture edit /path/to/image.png --copy       # 独立打开原生截图编辑器
  ./tools/niri-render-guard.sh --dry-run --config niri/conf/render-guard.kdl  # 只读预演多卡渲染节点守护
  niridesk-rgb probe --json                             # 枚举接口元数据，不发送控制报告
  niridesk-rgb rgb sync-theme --dry-run                 # 预览将当前 NiriDesk 主题色用于灯效
  niridesk-rgb rgb mode focus --dry-run                 # 按桌面场景模式预览灯效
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

- **固件与安全设备**。进入页面时只查看本机公开信息和服务登记状态。需要查看具体设备时，使用相应卡片内的检查按钮。固件检查只查本机目录，联网更新目录需另行确认和鉴权。未查询、权限不足、服务更换和无法核验都可能让数量显示为未知。指纹检查仅返回当前用户的登记摘要，保险箱不会为检查而解锁密钥环。
- **登录与认证**。账户页和安全页显示本地文件中的指纹及密钥环规则。服务未启动、文件缺失、规则从其他服务引入或无法解析时，会显示相应状态。登录密钥环和默认密钥环可能不同。检查不会修改登录配置，也不会验证密码。
- **本地账户权限**。在外观与主题页选择账户，先核对账户名、编号和附加组的用途。更改管理员、容器、虚拟化或输入设备权限需要勾选风险确认。当前会话可以撤销最近一次已核实的改动。移除管理员权限请使用另一位本地管理员的账户。原有进程可能继续保留原权限，重新登录后再检查。遇到部分写入提示时先刷新，避免盲目重试。
- **登录 Shell**。在账户卡片上核对当前程序和拟用程序。这里只能改自己的账户。未注册、不可验证或身份有冲突时保留原值。更改不会切换已打开的终端，撤销需要再次授权。
- **时间与语言**。栏上时钟可以跟随系统，也可单独选择时区。想改变整机时区时使用系统一栏。网络时间未知时可主动读取。若旧版桌面未更新界面语言，已保存的设置将在重新登录时读取。
- **输入法**。先核对缺少的组件和依赖，再审阅设置。启用云拼音可能把输入内容交给所选服务。仅调整候选框或热键不会自动启用。手工修改配置后先刷新。若上次写入中断，请根据卡片上的变更记录选择恢复或保留。

`niridesk-studio` 已将常见日常排障与系统级调优统一收束在 11 页（`Home` 总览 + 10 大模块化分段子标签控制域）内（后端模块化拆分与完整隔离矩阵见 [FILE_MAP.md](FILE_MAP.md)）：

- **全系统配置文件、`/etc` 事务编辑、`.pacnew`、会话环境变量与便携迁移包（Domain 10 `ConfigsAudit`）**：
  - 在配置编辑器选择文件。保存或撤销前核对变更预览。只读标记表示缺少安全写入条件，或文件超出[受管范围](ARCHITECTURE.md#16-配置编辑和撤销)。需要安装的系统助手见[安装说明](INSTALL.md)。压缩内存只写独立片段，主文件单独查看。
  - 文件被其他程序修改时，先保留草稿，重新加载后核对差异。若提示读回失败，先重新查看当前文件再决定是否继续。编辑器与对应设置卡共享最近一次可用撤销。旧 `.bak` 文件可浏览和清理，不能直接覆盖当前配置。
  - 内核与模块页可查看当前模块、编辑下次开机的加载和屏蔽规则，以及独立的用户会话变量。操作不会主动加载或卸载模块。
  - 「软件包配置变更」只统计候选文件。部分扫描显示下界或未知。点击普通文件后可切换差异和两份全文。可增补时，在候选全文下确认并授权。原文件中的手写行须全部保留，候选不会删除。提交后可以预览和撤销。其他人已编辑时，重新对比后再决定。
  - **健康检查与恢复**。在配置页分别检查软件包更新留下的候选、Niri 自定义片段和会话环境。恢复默认值可选择一类或全部支持的项目，先看差异，完成后可撤销。若上次恢复中断，请先审阅可恢复项。保留自己编辑的文件，避免覆盖冲突。具体范围见[外观发布与恢复](ARCHITECTURE.md#33-外观发布与恢复)。[跨机迁移设置](ARCHITECTURE.md#36-跨机迁移)会先列出可用组与排除项。导出请选择新文件名，导入按组确认。旧包可能包含命令、私人路径或凭据，请留在私有目录。只从可信来源导入。
  - **系统语言和控制台**。在外观页打开“用户权限、指纹与系统语言”，展开“系统语言与文本控制台”。分别检查、搜索可用项，预览后授权。只改以后使用的默认值。换键盘布局前确保可以输入密码。控制台字体不会改动桌面，早期启动的磁盘解锁可能保留旧键盘。可在原卡或配置编辑器撤销该文件最近一次更改。
  - **电池续航与平台档位**。在性能页选择检查，留意每块电池的单位和状态。若已有电源服务接管，请使用服务提供的档位。平台档位的撤销需要同一会话和设备。旧节电规则仍可能在开机时生效，这里不覆盖或移除它。
- **声音从哪里播放**。在音频页选择默认输出后，已打开的应用可能沿用原设备。需要单独切换时，在混音器里选择对应播放流的输出。麦克风按钮只控制已核实的默认输入。默认来源为回放监听时，先选择所需输入。若音频服务不可用，恢复连接后点击刷新。
- **音频卡顿与回声**。在 Studio 的音频页打开混音与缓冲设置，分别查看当前会话和下次启动时的设置。
  - 点击“读取缓冲”查看本次会话的配置。选择“自动”会清除现有的强制帧数。更大的值可能增加延迟，界面给出的是单个缓冲周期的估算。需要恢复时，在当前窗口内点撤销。若服务或设置已经变化，请先重新读取。
  - 刷新高采样率 USB 输出时，仅显示能够核实的设备。断流次数未知表示没有取得可归属的计数。拔插设备、升级固件或更换同名设备后，请重新核对已保存的目标。PulseAudio 的缓冲下限会影响所有使用这个接口的应用。
  - USB、PulseAudio 和回声消除分别保存、分别撤销。服务下次启动时才会读取这些设置，正在进行的通话不会被 Studio 主动中断。若文件包含手写内容，Studio 会保留原文并停用模板覆盖。
- **蓝牙实验接口**。在“网络、蓝牙与远程”中打开蓝牙设备，按需检查实验接口。核对按钮旁的文件原值和拟写入值。当前会话可能仍在使用原值，待服务再次启动后才读取新值。已有连接不会被主动断开。无法核实时保留原设置。
- **网络代理、`/etc/hosts` 隔离区块与个性化窗口规则（Domain 5 & Domain 9）**：
  - 代理预览仅显示变量名和风险，保存前请核对改动的变量及大小写。停用只移除 `60-niridesk-proxy.conf` 中的代理变量。用户环境变量卡片管理 `61-niridesk-user-env.conf`。两处均保留注释与其他设置，撤销会核对当前文件和原目录。若曾另行编辑，请先刷新。重新登录后再检查新启动的用户服务，其他配置文件可能覆盖相同变量。
  - `window_rules/` 将 Studio 定制的单应用窗口规则隔离写回 `niri/conf/custom-window-rules.kdl`（全树 `niri validate -c` 门禁，不影响 `windows.kdl` 与 `window-rules-games.kdl`）。
- **Systemd 服务、定时器、SMART/fstab、硬件拓扑与资源监控 Pro（Domain 6 & Domain 7）**：
  - 在“内核引导与快照”中区分本次运行的条目和下次启动的默认项。GRUB 只展示菜单。支持更改时先确认卷、条目标识和内核路径，再授权。撤销需在退出会话或重启前完成。若系统报告结果未知，请先刷新并核对默认项。
  - 在“存储、服务与日志”中分别选择用户服务或系统服务，先看定义、触发目标和日志。开机启动与现在运行可单独核对。系统操作需要管理员授权。若运行结果不明确，先刷新并检查日志，以免再次执行。若系统提示条件未满足，检查任务的运行条件。
  - 内存回收服务停止后仍可能被套接字唤醒。定期整理开关只控制定时器，开启时可能补跑遗漏的任务，关闭不能撤销已执行的整理。请在确认框里核对受影响的设置。
  - 应用详情只操作能证明归属的服务与登录项。若提示同名登录规则单独管理，从登录列表核实命令后再调整。软件更新或提供方发生变化时，先刷新当前应用，旧的确认和撤销会失效。
  - 在性能页按需检查 USB、充电和电源键。休眠策略与唤醒分别调整。拔插或更换设备后重新检查，旧确认不能继续使用。充电值若被固件取整，以重新读取的数值为准。更改合盖行为前请区分文件和服务当前状态。
  - 在“存储、服务与日志”中选择快照配置并加载。创建后可按编号检查文件变化。只有可核实的受管文件会显示恢复预览，确认前可检查完整差异。创建结果不明确时，先刷新列表，避免重复创建。若无法读取快照目录、卷来源不符或文件已变化，保留现状。
  - 检查崩溃转储时只列出能核实属于本人的记录。删除一条后无法恢复，系统日志仍可能有对应历史。受权限、存储方式和列表上限影响，这里的数量不代表系统全部崩溃次数。
  - Domain 6 内置 **零子进程网络 RX/TX 与物理盘 Read/Write + IOPS 双波形 (`resource_io/`，仅本子标签可见时激活)**、**可检索 PCIe/IOMMU/USB 硬件设备树与一键复制零 PII 脱敏 Markdown 诊断报告 (`device_tree/`)**、2 秒实时刷新任务管理器（`/proc/<pid>` 详情、线程/cgroup、非特权/`pkexec` `nice` 调优、`SIGSTOP`/`SIGCONT` 挂起恢复，以及 **零特权单进程 Disk I/O、有界 `/proc/<pid>/fd` 与 TCP/UDP 套接字检视**），以及通用多厂商 GPU/APU 分流、Waydroid LXC cgroup v2 `cpuset.cpus` 绑核与 **统一单应用启动配方 (`app_launch_profiles.json`)**。
- **Flatpak 沙箱、实时容器与 Arch 镜像源测速（Domain 8 `PackagesSecurity`）**：
  - 查看 Flatpak 应用时，先核对安装位置、分支和版本。当前用户的权限改动会作用于同标识的所有安装，重开应用后生效。可以撤销本次覆盖，动态门户授权需另行核对。更新或移除软件本身没有权限撤销功能。
  - 进入容器页不会连接引擎。选择“查询容器”可能启动本机 Docker 服务或初始化 Podman 存储。容器重建或重启后请重新选择。日志只显示最近 80 行，自动脱敏无法识别所有秘密，分享前请检查。
  - 安卓区只列出已导出到当前桌面的应用。点击“刷新”不会启动安卓会话。启动前会说明是否一同唤醒其他应用。会话属于其他用户或状态无法核实时无法提交。
  - 防火墙页分开显示开机设置和保护状态。firewalld 默认展示可读的永久端口，临时放行需单独确认，只有仍能核对的本人最后一次临时变更才可撤销。UFW 的保护会改变保存的启用状态。遇到多区域、远程会话或授权后状态改变时，先刷新查看原因。详见[防火墙与容器服务](ARCHITECTURE.md#34-防火墙与容器服务)。
  - 镜像页打开时只读本机配置。点击测速才对本页最多 12 个已启用的 HTTPS 镜像直连发送仓库数据库的 `HEAD` 请求。每次最多 4 个并发，单项 3 秒。仅连接经校验的公网解析结果，不使用代理或跟随跳转。受限网络可跳过。结果只反映响应时间，地区选择也只调整列表中已有的地址。保存前可以审阅变动，若主文件或镜像已被改写，请刷新后重新选择。
  - 在「配置」中分别查看虚拟内存和透明大页。想先试用时只改本次启动，确认效果后再单独保存启动设置。两个范围各有撤销记录。若内核缺少相关功能、缓存回收参数使用不同的基准值或有其他服务正在改写，部分预设可能不可用。结果不确定时先刷新，不要连点提交。
  - 无线外设页优先使用已运行服务提供的电量。粗略等级不会换算成精确百分比。需要补充数据时先选设备，再确认查询，设备可能短暂唤醒。若没有控制权限，Studio 不会自动放宽设备权限或重启蓝牙。
  - 外观页中的主机名与网络校时均可先审阅。临时名称、手写主机名文件或不明确的授时服务只提供状态。调整开机启动不等于立即启动服务。要撤销已核实的上一次改动，请在关闭窗口前操作。

---

### 无线连接和隧道

打开「网络与连接」后，可主动刷新附近网络。相同名称不代表同一个接入点。新连接以当前账号临时接入，断开后需要重新输入密码。已有设置若允许漫游，确认页会提示由系统选择接入点。只想停止自动连接时，关闭该配置的自动连接即可，当前连接和已保存密码会保留。

「已连接」说明系统报告了活动连接。隧道页面的收发计数来自接口，无法据此判定对端身份或连通性。切换主连接可能断开远程会话，控制项仅在能确认本机操作时开放。看到结果待核实时先刷新并检查当前状态，避免重复操作。临时更改过 DNS 时，先在原卡审阅并恢复所需配置。

### 本机快照、工作区和辅助功能

在 Studio 的配置与审计页进入备份区域。创建前先核对文件数量与总大小。**快照保留原文，可能含凭据，请勿分享。** 跨机器使用[便携配置](ARCHITECTURE.md#36-跨机迁移)。

1. 打开快照后只勾选需要的差异，核对将新建、替换或移除的文件。旧备份、其他安装、未启用文件和受保护内容会说明无法选择的原因。屏幕布局请在显示页单独预览。
2. 恢复中断时先刷新，查看恢复前自动保存的记录。已确认写入且仍匹配的文件可以逐项撤销。若有手动编辑，请先保留现状并重新比较。
3. 误删快照可在已删除列表中还原。永久删除后不能在此恢复。

临时改名只影响当前会话。固定工作区名称保存在配置中。清除名称后，Niri 可能收回空工作区。此时请重新读取列表。

调整字体和辅助功能时，先选择应用范围，再确认一项变更。恢复继承会删除该项显式覆盖。若会话服务不可用或设置被锁定，其余文件仍可单独审阅。

### 逐屏亮度与快捷键

打开 **显示与输入 → 亮度与护眼**。外接屏先点“读取亮度”，再拖动滑块。数字是设备最后确认的值。点“撤销”可恢复上一次调节前的原始数值。如果原值是零，或其他工具已改动亮度，撤销会停用或要求重读。

多屏时在目标行点“用于快捷键”，同时设置亮度键、侧栏滚轮和快捷面板的目标。重新连接、切换扩展坞或更换屏幕后，点“重新检测”再选择。快捷面板的太阳图标可重新读取。命令行绝对值范围为 1% 到 100%，状态未知时没有可用读数。

外接屏须支持并启用 DDC/CI。若已确认接口但缺少 `ddcutil`，可在此页审阅安装。设备休眠、权限不足、共用总线或无法核对连接时，卡片显示原因。不要通过放宽所有总线权限来排障。

### 通知规则与历史

- 修改或清空通知规则后，工作台会报告保存和桌面同步两项结果。另一窗口已保存更改时，先重新读取并核对规则。撤销针对界面显示的最近一次变更。首次保存后旧的 `notification_rules.json` 不再参与加载。
- 剪贴板历史可能包含敏感内容。迁移时保留的 `shell.db.pre-phase0.bak` 同样包含历史数据。请勿把数据库或外置文件目录放入公开诊断包。既有备份、空间不足或校验失败都会推迟迁移，原始内联内容仍可读取。
- 遇到桌面设置仅在本次会话生效的提示，先重新载入并核对当前值。不要手动用临时记录覆盖配置。历史目录中的准备记录可能对应中断的操作。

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

工作区的十二个可执行程序中，除 `niridesk-ctl` 外均支持 `--self-test`。Studio 需要图形会话。三个系统助手的自检无需提权，不修改实际进程、账户或系统文件。

```bash
env -u WAYLAND_DISPLAY -u DISPLAY niridesk-lock --self-test
env -u WAYLAND_DISPLAY -u DISPLAY niridesk-wallpaperd --self-test
env -u WAYLAND_DISPLAY -u DISPLAY niridesk-stage --self-test
env -u WAYLAND_DISPLAY -u DISPLAY niridesk-greeter --self-test
env -u WAYLAND_DISPLAY -u DISPLAY niridesk-capture --self-test
env -u WAYLAND_DISPLAY -u DISPLAY niridesk-rgb --self-test
./target/release/niridesk-scheduler --self-test
./target/release/niridesk-admin --self-test
./target/release/niridesk-accounts --self-test
niridesk-shell --self-test
niridesk-studio --self-test
```
