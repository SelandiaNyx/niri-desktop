# NiriDesk · 空间架构、All-in-One 控制面与模块化规范 (Architecture)

> 关联治理与仓库地图：[../AGENTS.md](../AGENTS.md) · [FILE_MAP.md](FILE_MAP.md) · [../README.md](../README.md)

---

## 1. 空间人机交互设计 (NiriDesk Spatial HCI)

面向任意 `x86_64` Arch Linux 桌面与多分辨率缩放工作流（全面兼容 `1.0×` / `1.25×` / `1.5×` / `2.0×` DPI 网格，其中 `3840×2160 @ 1.25×` 逻辑视口 `3072×1728` 为高刷 4K 校准参考基线），NiriDesk 采用四向自适应边缘侧栏与渐进式分层抽屉体系：

1. **Spatial Glass v2 光学多段悬浮岛四向自适应侧栏 `Spatial Rail` (`niridesk-stage-rail` / GTK4 兜底 `niridesk-rail*`)**：
   - **Phase 2 Milestone 3 双进程融合架构**：正式会话默认由零 GTK 的 **`niridesk-stage --role full`** 在每个选定输出的独立 Layer-Shell 表面（命名空间 `niridesk-stage-rail`，避开 Niri 对 `^niridesk-rail(-[a-z]+)?$` 施加整条矩形模糊/阴影）上统一渲染 **5 岛悬浮 (`RailStyle::FloatingIslands`)** 与经典连续通栏 (`RailStyle::UnifiedSpine`)，内置 `dlopen` Pango/Cairo `512×512` LRU 文字图集、强制 `adaptive_fade` Squircle (`p=4`) Snell 折射（窗口贴边归 `0.0`）、Hash 增量 HiDPI SNI 托盘图标槽位缓存与严格事件驱动 **Idle 0 FPS**；接管后 `niridesk-shell` 自动挂起并 `unrealize` 其 5 座 GTK4 悬浮岛，若 Stage 异常退出、`--ephemeral` 或启用 `NIRIDESK_DISABLE_STAGE_RAIL=1` 则无缝回退至 GTK4 5 岛（`niridesk-rail{,-apps,-center,-telemetry,-end}`）。
   - **单一排他区与 100% 原始壁纸透出**：无论是 Stage 光学侧栏（仅对可见岛屿矩形注册 `wl_region` 输入区域 + 单一 `exclusive_zone = rail_w + margin`）还是 GTK4 兜底 5 岛（仅 `niridesk-rail-center` 持有 `auto_exclusive_zone_enable()`、其余 4 岛 `exclusive_zone = -1`），岛间均 100% 透出原始壁纸并穿透点击；托盘右键通过 `surfaces/rail/sni_tray_ui/mod.rs::present_standalone_menu` 唤起独立瞬态 `Layer::Overlay` 原生 `DBusMenu` 浮层。
   - 首次启动时，Shell 先显示 GTK 默认背景。全局与各屏均未选择媒体时，后台向已连接的完整 Stage 查询一次。仅当连接用户、进程和回复身份相符，且明确回报背景可见、无已载入图片时，GTK 才能让出仍在使用的默认背景。侧栏可见性不参与判定。Stage 退出只恢复这一类交接，已选静态图和独立视频仍按各自的载入与退出通知切换。
   - 首个视频被壁纸守护进程接受，或 GTK 准备接管后，壁纸控制器在同一条校验过进程与用户的连接上查询并让出 Stage 默认背景。不会为此启动 Stage、显示已隐藏的图层或清空未纳入本次管理的图片。`RetireDefaultWallpaper` 和 `RetireWallpaperImage` 让服务端在同一次分发里复核角色、可见性和当前来源。图片按加载时的路径匹配，同路径文件的内容版本不参与身份判定。遇到旧服务端或来源改变时保留现有图层，禁止重试无条件清屏。
   - **选择与回执**。正式会话的选择、轮换与重载等候后台返回。排队时已过期的选择不开始播放。开始交接后不重放，超时显示未确认。画廊、导入、播放列表共享同一窗口的在途状态，旧服务的入队回执不能点亮当前壁纸标记。显示重载只确认设置已接收。
   - **渲染进程**。绑定套接字对端用户、进程号与存活的进程描述符。旧进程号文件不参与清理。新 Shell 只能在原所有者退出后重新认领已有生效视频的受管服务。主动退出只请求已核实版本退场。独立服务保持原状。
   - **受管视频**。全局选择覆盖所有输出，主屏尺寸只参与几何计算。切换时保留原播放器和旧帧。各目标均有同一次解码的非零尺寸和帧更新，且收到非零混合比例提交后的合成器帧回调，才允许按版本提交。解码失败、目标变化或超时会撤销尚未提交的切换。最终回复丢失时只核对同一版本。上述回调无法证明显示器已经扫描输出。
   - **静态图与 GTK 兜底**。Stage 成功解码、上传后才接收图片。明确拒绝后可尝试 GTK，回复超时不再接管。需要 GTK 显示的图片在后台打开一次，输入最多 64 MiB，解码前检查像素上限。准备成功后，各屏通过独立背景图层共享同一份纹理。解绑和监视器重排等待安全帧阶段。
   - **多屏与输入**。Stage 显式绑定每块屏幕的图层，默认按可用输出的最小注册号选主屏。指针焦点只影响跟随策略。主屏变化时先建立新表面，收到各自的尺寸确认后才提交画面。旧角色先释放 EGL 窗口，再释放 Wayland 对象。全断开时保留上下文与通信连接。隐藏壁纸或侧栏时仅撤销对应角色。可用时通过 XDG Output 跟踪隐藏屏幕的逻辑尺寸，比例估值仅用于诊断。
   - **输入与绘帧**。每个侧栏按表面身份保存已成功提交的布局、待绘标记和帧回调。回调只唤醒登记它的表面。隐藏、拔屏或提交失败时，客户端销毁尚未收到 `done` 的回调代理，避免合成器丢弃旧表面后一直占用事件队列。没有变化的尺寸确认只回复协议。副屏和浮层按缩放复用文字图集，在同一帧填满图集时先提交旧批次，防止纹理坐标失效。
   - **音频与空闲**。PipeWire 回调只向有界队列写入样本，出现有效声音时通过非阻塞 `eventfd` 唤醒主循环。接收端先清计数器、设为待唤醒，再复查队列，避免错过并发到达的声音。绘帧期间依赖各自的 `wl_surface.frame`，其余时间按事件和实际到期时间等待。音频不可用时保留普通侧栏，减少动态效果或隐藏时停止可视化。
   - **全屏宽自适应与细节微交互**：支持 `Left` / `Right` / `Top` / `Bottom` 四向即时重排与显示器热插拔自动重绑；通过 `GdkSurface::connect_layout` 动态跟踪岛屿主轴尺寸、按屏幕跨度预算限制运行应用岛最大图标数防止碰撞中央岛；工作区条带支持空工作区自动折叠为微点 (`.nd-ws-dot`)、`110ms` 节流离散滚轮步进 (`UiEvent::StepWorkspace`)，音量按钮支持 `[0..=100]` / `[0..=150]` 滚轮调节，4 格遥测升级为 **Instrument Strip 仪表条**（`CPU`/`GPU`/`MEM` 采用 `16×16` symbolic 矢量字形 + 右对齐等宽双行数值栈 + `3×22` 竖向/`28×2` 横向液位计，水平栏空间紧张时自动收敛为无液位计 compact 态；`NET` 采用 `↓`/`↑` 活动点亮与离线折叠，Stage 与 GTK4 兜底共用 `niridesk_design::telemetry_policy` 单一策略源）并支持点击/右键深跳 Studio。
2. **渐进式披露表面层级 (Progressive Disclosure)**：
   - **Tier 0 (`Spatial Rail`)**：常驻核心状态、运行应用、系统托盘与边缘快速触发器。
   - **Tier 1 (`AI Assistant Drawer` `niridesk-ai`、`Quick Control Deck` `niridesk-deck` & `Dynamic Island` `niridesk-island`)**：
     - `niridesk-ai`（`Mod+A`）跟随侧栏位置显示本地对话记录与当前接收地址。剪贴板内容先插入输入框，用户可以检查和删改。硬件诊断在后台生成。历史归属和发送边界见第 11 节。
     - `niridesk-deck` (`Mod+Shift+A`, `384px`)：Quick Deck 2.0 提供 `100%/150%` 音量、麦克风静音胶囊、**可折叠 Per-App PipeWire 单应用混音器 (`per_app_mixer.rs`)**、DDC/CI 或内建背光亮度与夜览、无线状态与 Studio 直达、蓝牙内联展开、无线外设电量卡片、四档性能模式、原型/主题深浅切换、**MPRIS 2.0 进度条/多播放器/共享 `mpris_shared.rs` 有界 CPU `MemoryTexture` (`LRU(4)`) 专辑封面**、**基于 `Instant` 的零空转番茄钟与 20-20-20 护眼计时胶囊 (`focus_timer/`，同步至 Rail 环境实时胶囊)**，以及一键 `OpenStudioCard` 深跳入口。
     - `niridesk-island` (`Mod+M`, `368px`)：四向居中锚定的可扩展**灵动岛媒体胶囊 (`surfaces/dynamic_island/`)**，与 Stage 光学侧栏及 GTK4 兜底侧栏中央媒体胶囊无缝联动：在 `Playing` / `Paused` / `Stopped`（播完）全态保持收起胶囊与 `2px` 进度微条常驻，支持点击展开/收起（`PinnedClick` + `KeyboardMode::Exclusive`，带 `550ms` 悬停转固定防误关窗）、`180ms` 悬停/聚焦展开（`Hover` + `KeyboardMode::OnDemand`，移出自动收起）、中键快捷播放/暂停、交互式进度拖拽条与 `Seeked` D-Bus 实时同步、多播放器切换，以及**状态自适应左右翼键**（播放中自动显示 `⏪ -15s` / `+15s ⏩` 快退快进，暂停或播完后自动切换为 `⏮ 上一首` / `下一首 ⏭`，支持 `Space` / `←` / `→` / `Esc` 键盘操作）。
     - **Tier 2 (`All-in-One NiriDesk Studio` · `niridesk-studio`)**：显示器自适应独立浮动窗口（`org.niridesk.Studio`，按主屏 `70%W×80%H` 钳制于 `960×640..1280×840`，默认 `1280×840`，配合 `niri/conf/windows.kdl` 动态尺寸放行），左侧采用固定 `240px` **柔和粉彩圆底图标分组导航栏**（`.nd-nav-badge.tone-*`）与单行守护状态条，全 10 个子标签域统一采用 **`build_domain_frame` 32px 单行 Context Bar** 与 **三层表面层级（`.nd-domain-card` -> 发丝线 `.nd-list`/`.nd-row`、`.nd-tile`、`.nd-inset`）**，辅以 `build_segmented` 1-of-N 分段单选与 `GtkRevealer` 渐进折叠 `build_disclosure`（折叠时完整保留父子链供 `Ctrl+K` 自动展开与全量单语审计），并通过 `--self-test` 强制守卫双语横向最小宽 `<= 728px` 与全部全 OS 用户态 + `/etc` 底层控制（`jump_cards_audited = 114` / `112` 唯一卡片，含 4 步可跳过 OOBE 欢迎向导 `--welcome`/`--oobe`）：
       - **Home (`Home` · 系统总览，默认落地页)**：**新手 5 项就绪引导条 (`onboarding_strip/`: `home-onboarding`，检查 AUR 助手/镜像源/输入法/默认终端/本地外部软件包清单，联网检查由用户按需发起)**、整机状态总览、基于 7 层体检的**一键修复条**、**有界 `.pacnew`/`.pacsave` 注意力横幅**、[桌面场景](#35-桌面场景)、无线外设电量入口、2×4 常用快捷控制磁贴 + **4 磁贴实时子系统遥测条**与 2×2 快速直达工作台。
     - **Domain 1 (`Appearance`，5 分段子标签：主题与配色 / 侧栏、语言与动效 / 字体、图标与生态同步 / 系统身份、账户与登录 / 终端与外壳)**：**顶部「桌面 + 锁屏」双联实时预览卡 (`preview_stage/`: `appearance-preview`)**、3 原型与 **19 套 WCAG AAA 预设（含低噪哑光 `dusk_material`「暮岚星蓝」）**、4 向侧栏与纯净中英切换、**Phase 2 舞台驻留与 GTK4 渲染器策略 (`stage_policy.rs`: `appearance-stage-policy`)**、**逐项辅助功能设置 (`accessibility_ui.rs`: `appearance-accessibility`)**、**可编排侧栏模块与声明式胶囊 (`rail_modules_ui/`: `appearance-rail-modules`)**、**Fontconfig UI/等宽/Nerd Font 字体 + XDG 图标 + 光标主题大小**、外部应用主题状态、系统身份 / 主机名变更预览与撤销 / 按需核实校时服务、分别管理运行和开机状态、分别设置系统与栏上时区、审阅本人登录 Shell + 预览并发布登录界面公共背景，以及 **新增第 5 子标签「终端与外壳」(`terminal_studio/`: `appearance-terminal`，跨 Alacritty/Foot/Kitty/Ghostty/WezTerm 默认终端切换、实时微缩终端预览框、隔离覆写参数与登录 Shell/Starship 状态)**。
     - **Domain 2 (`Wallpapers`，4 分段子标签：壁纸画廊 / 画面与交互参数 / 播放列表与定时 / 多屏分配与智能策略)**：本地 SHA-256 去重 + Steam Workshop `431960` 画廊（96 缩略图 LRU）、动态场景 `project.json` 参数、播完 EOF/定时/防重复洗牌播放列表、**动态多屏逐显示器壁纸与填充覆盖 (`outputs.<connector>`)** 及全屏智能暂停静音。
     - **Domain 3 (`DisplayInput`，5 分段子标签：显示与画布 / 亮度与护眼 / 布局与动效 / 输入法与外设 / 默认应用与灯效)**：Cairo 多显示器空间画布（10s 自动回退）、DDC/CI 与内建背光/硬件夜览、Niri 平铺与动效、**置顶展开的 `Fcitx5` 输入法组件审阅与设置 (`fcitx5_studio/`: `input-fcitx5`，官方 Arch 拼音/Rime 套装 + 输入法排序/热键/候选框/主题/云拼音/Wayland Electron IME) + `/proc/bus/input/devices` 输入硬件检测器**、4 核心 + 5 扩展 XDG MIME 默认应用、灯效预览和已核实的 Razer 鼠标控制。
     - **Domain 4 (`AudioCapture`，4 分段子标签：设备与配置文件 / 混音与防爆音护盾 / 截图与硬件录屏 / 识字与取色历史)**：PipeWire 路由与 `150%` 增益、**声卡模式与已公布的蓝牙配置审阅、切换和撤销**，核实可见的采集活动、摄像头加载规则及动态共享范围、**隔离 PipeWire WebRTC 回声消除/降噪 (`52-niridesk-echo-cancel.conf`) 与 `EasyEffects` 检测**、单独审阅时钟覆盖值、USB 余量和 Pulse 缓冲下限、混音器、原生截图/录屏、离线 OCR 与 24 色取色板。
     - **Domain 5 (`NetworkRemote`，4 分段子标签：网络与连接 / VPN、代理与 Hosts / 蓝牙与设备 / 远程与门户)**：[无线接入和隧道](#41-网络连接与临时接入)、按活跃接口审阅 DNS、**NetworkManager 已保存配置管理**、**WireGuard 隧道与 NM VPN**、**隔离代理 `~/.config/environment.d/60-niridesk-proxy.conf`**、**可视化 `/etc/hosts` 隔离区块 (`# BEGIN NIRIDESK HOSTS`)**、BlueZ 蓝牙与电量、[远程服务与门户状态](#30-网络与远程服务)。
     - **Domain 6 (`PerformanceGaming`，5 分段子标签：性能与调度 / 监控与传感器 / 游戏与绑核 / 任务管理器 / 外设与电源)**：[性能偏好与系统电源档位](#31-偏好与电源档位) + 查看当前内核调度器并审阅 `sched_ext` 配置 + [按组审阅调频、能效与加速](#32-处理器与显卡采样)；CPU+GPU 实时波形 + GPU PCIe/ReBAR/Vulkan/VA-API 硬件深度 + **零子进程网络 RX/TX 与物理盘 Read/Write + IOPS 双波形 (`io_monitor/`)** + 全系统 `hwmon` 温度与风扇 RPM 矩阵 + **可检索 PCIe/IOMMU/USB 设备树与一键复制零 PII 脱敏诊断报告 (`device_tree_ui/`)**；MangoHud 4 预设 + 多厂商核显/独显单应用路由、按拓扑选择启动核心与 **统一单应用启动配方 (`GameMode`/`MangoHud`/`Force Wayland`/`custom_env` 写入 `app_launch_profiles.json`)**；2s 实时 `/proc` 与 GPU 任务管理器（**Windows 风格混合智能应用分组树 `task_manager_tree/` + `niridesk-sys/process_tree/`：跨 cgroup scope/容器/`.desktop`/`PPid` 5 阶段并查集归并、内核 `smaps_rollup` 真实按比例内存 PSS 聚合、懒展开子进程树与角色识别、整组/单进程绑核/暂停/终止与平铺视图一键切换**，含零特权单进程 Disk I/O、有界 `/proc/<pid>/fd` 与 TCP/UDP 套接字检视）；无线外设电量中心 + [USB、充电与电源键设置](#27-电源与唤醒)。
     - **Domain 7 (`StorageServices`，4 分段子标签：磁盘与内存优化 / 内核引导与快照 / 系统服务与定时任务 / 实时系统日志)**：磁盘/NVMe/UDisks2 + **物理盘 SMART/NVMe 健康与只读 `/etc/fstab` 检验** + 可视化 ZRAM 隔离 drop-in (`/etc/systemd/zram-generator.conf.d/50-niridesk.conf`) 与 内存回收与定期整理的运行和开机状态 + 缓存清理；GRUB 生成菜单与可撤销的 `systemd-boot` 默认项 + Snapper 快照创建、差异预览、受管文件恢复与个人转储检查；User+System Polkit Systemd 管理 + **User+System `.timer` 定时任务管理与立即触发** + `systemd-analyze` 启动分析；`journalctl` 实时日志。
     - **Domain 8 (`PackagesSecurity`)**。五个子页分别管理商店、软件仓库与更新、已装软件与登录自启、防火墙与端口、容器与虚拟化。桌面应用的启动、硬件偏好、自启开关和所属包操作共用一个入口，Flatpak 沙箱权限和容器生命周期由各自的后端处理。软件变更的安全边界见第 7 节，应用、网络和容器的操作范围见第 14 节。
     - **Domain 9 (`NotificationsKeybinds`，3 分段子标签：通知规则与历史 / 快捷键管理与矩阵 / 应用窗口规则)**：单应用通知正则/紧急度规则 CRUD、**SQLite 通知历史与实时测试通知发送**、可视化自定义 Niri 快捷键管理器（识别键名别名、审阅单条修改并支持原位撤销）、可搜索全局快捷键矩阵、**可视化 Niri 应用窗口规则构建器（校验后隔离写入 `conf/custom-window-rules.kdl`）**。
     - **Domain 10 (`ConfigsAudit`，4 分段子标签：内核与模块调优 / 全系统配置编辑 / 健康体检与 Pacnew / 备份与出厂重置)**：虚拟内存和透明大页分开管理当前值与启动策略，软件包选项和镜像分开审阅 + 零子进程 `/proc/modules` 浏览器与隔离 `modules-load.d`/`modprobe.d` 黑名单治理 + **隔离用户会话环境变量编辑器 (`~/.config/environment.d/61-niridesk-user-env.conf`)**；全 OS 三分类配置编辑器（全面纳管 Wave 1–6 隔离 drop-in，含 Polkit 编辑 `/etc`、统一 Diff、校验、备份与撤销）；深化 Layer 6/7 的 7 层健康体检 + Arch `.pacnew`/`.pacsave` 元数据统计、按需比较和受管增补；[KDL 本机快照](#39-niri-配置与本机快照)、两步出厂恢复、本地 `.bak` 归档浏览清理与 [跨机迁移](#36-跨机迁移)。
     - 后台异步探测统一经由 `DomainCoordinator::spawn_scoped` 执行代际防陈旧与弱引用自动取消；`Ctrl+K` 全局搜索、Omni-Ray `>` 与 `niridesk-ctl studio <tab> --card <id>` 统一通过 `register_card_in_subtab` 与单实例激活自动切换目标子标签后再滚动并高亮目标卡片。
     - `Ctrl+K` 优先匹配完整的中英文操作短语和精确卡片标识。录入时立即停用旧列表，方向键和回车在延迟检索前同步当前文本，鼠标只认仍在列表中的原行。已安装应用、登录项和软件包复用 `pkg-browser` 的现有分栏按钮。`Ctrl+F` 只聚焦当前页面已显示且可用的筛选框，找不到时打开全局搜索。搜索过程不发起系统探测。
     - 桌面应用清单的后台工作线程同时建立中英文名称和桌面标识索引。全局搜索最多追加五个应用，功能关键词仍优先。选择应用只打开已有软件列表，按清单来源、代次、位置和区分大小写的完整标识核对单行。编辑本地检索框即恢复普通筛选。更新清单后，旧选择失效。搜索结果不含启动参数、注释和文件路径，也不写入跳转历史或进程控制接口。
     - 已装软件、精选商店和安卓启动器共用检索状态。编辑时先停用旧行，每次只等待控件原有的检索延迟。回车按当前文字刷新。离开时取消挂起的空闲回调，返回时补齐未显示的查询。商店管理查询与安卓启动审阅各自失效，已确认的操作继续遵循原有事务。
   - **瞬时交互与状态浮层 (`Omni-Ray` / `Notifications` / `Toast` / `Micro-OSD` / `Power` / `Polkit`)**：
     - 所有快捷键唤起的交互浮层统一使用 `KeyboardMode::Exclusive` 请求键盘并设置初始焦点。关闭时释放为 `KeyboardMode::None`。同一批切换先释放后获取，已映射面板在合并后的模式变动时请求一帧完成双缓冲提交。只有非 Layer-Shell 回退路径调用 `present()`；`QuickDeck`、`AiDrawer` 与 `Notifications` 抽屉外层 `GtkRevealer` 统一采用 `Crossfade` 过渡以避免动画期 Wayland dmabuf 重分配抖动。
     - 可复用的 `GtkRevealer` 浮层在重映射时用一个不参与布局和输入的透明绘制节点保留非空快照。避免快速关闭吞掉首帧后，GSK 比对旧场景跳过新缓冲区，导致合成器未映射图层。该节点只随映射请求重画，没有定时器。
     - `niridesk-osd`：`Layer::Overlay` + `KeyboardMode::None` + **`0×0` 空 `cairo::Region` 输入区域**（配合启动期 `MicroOsdSurface` 样本预热及 `20×20` 取色对比环），鼠标点击 100% 穿透、键盘焦点永不丢失。
     - `niridesk-osd|toast|notifications|omniray|polkit|ai|deck|island`：在 Niri `layer-rules.kdl`（静态结构与隐私规则）中统一声明 `block-out-from "screencast"`，动态圆角/阴影/模糊令牌由 `theme.kdl` 独占管理，录屏与屏幕共享时自动隐蔽敏感浮层。
     - **启动器与通知**。应用、窗口和设置按本地索引搜索。使用 `:` 选择表情、`;` 处理片段、`.` 查找文件、`!` 查看进程、`>` 查找操作与 Studio 卡片。剪贴板支持分类、固定、图片识字和文本转换。通知抽屉按应用分组，支持免打扰、搜索和验证码复制。投屏快捷浮层保持 `KeyboardMode::None`。
   - **守护进程、Wayland 帧安全与 Systemd 应用隔离**：`niridesk-shell.service` 运行于 `Slice=session.slice` 并配置 `Environment=MALLOC_ARENA_MAX=2`（已移除未用的 `libadwaita` 依赖），启用 `ConditionEnvironment=WAYLAND_DISPLAY` + `ConditionEnvironment=NIRI_SOCKET`、`KillMode=process` + `OOMPolicy=continue` 与 `Restart=on-failure` (`StartLimitBurst=5`/`30s`)；`surfaces_lifecycle/` 在隐藏浮层前通过 `surface_is_frame_preparing`/`surface_has_incomplete_frame`/`pending_unmaps` 等待帧时钟完成提交，延后至下一 idle 回合清空 `wl_region` 输入掩码，并在 unmap `350ms` 后对空闲浮层、OSD 与 Toast 执行 `WidgetExt::unrealize` + `malloc_trim(0)` 回收 EGL 交换链与 DMA-BUF；`audio/` 关闭订阅时通知本地 Pulse 协议工作线程退出；通过 Omni-Ray / Dock / Quick Deck / Studio 启动的桌面应用以及 `niridesk-shell` 拉起的 `niridesk-studio` 均经 `systemd-run --user --scope --slice=app.slice --quiet --collect` 隔离运行，重启或重载 `niridesk-shell` 绝不误杀用户应用与控制中心。
   - **门户路由与通用多卡/APU 合成规则**：`portals/niri-portals.conf` 优先路由 `xdg-desktop-portal-gnome` 并显式固定 **`org.freedesktop.impl.portal.FileChooser=gtk;`**（保留 `wlr`/`gtk` 回退，保障无 Nautilus 的 `minimal` 安装可用）；`appearance.kdl` 与 `theme.kdl` 同步 19 预设配色 `insert-hint` 渐变与毛玻璃参数（默认值 `appearance.kdl`：`noise 0.018; saturation 1.16`；预设生成 `theme.kdl`：`saturation 1.18; noise 0.016`），`windows.kdl` 与 `window-rules-games.kdl` 声明通用跨显卡游戏与桌面窗口规则；`hardware/`（含 `amdgpu` `drm-engine-*`/`gpu_busy_percent`/`pp_dpm_sclk` 与有界 `nvidia-smi` `800ms`/`8KiB` 回退）、`apps_and_store/launch_spec.rs`、`niri/scripts/gpu-run`（专有 NVIDIA offload 省略 `DRI_PRIME`）与 `tools/niri-render-guard.sh`（后二者共同 `source` **`tools/lib-gpu-topology.sh`**）统一采用通用多厂商 GPU 与 AMD Ryzen APU 拓扑探测；特定驱动规避（如 Intel `xe` EBUSY VRR workaround）**无硬编码个人游戏名单**，仅在检测到主卡为 `xe`、未设 `NIRIDESK_DISABLE_XE_VRR_QUIRK=1` 且存在可选 `conf/xe-vrr-matches.conf`（模板见 `xe-vrr-matches.conf.example`）时经 `niri validate` 后注入 git-ignore 的 `conf/render-guard.kdl`。

---

## 2. 18-Crate 原生工作区拓扑

| 类别 | Crate | 职责 |
| :--- | :--- | :--- |
| 核心库 | `niridesk-fs` | 用户身份、可信路径、有限读取、私有原子写入和 Unix 套接字发布。依赖 libc 和 rustix，供工具与桌面进程共用 |
| 核心库与系统助手 | `niridesk-process` | 统一验证 Linux 进程身份。构建 `niridesk-scheduler`，仅在需要管理员权限时由 Polkit 启动 |
| 核心库与系统助手 | `niridesk-config` | 配置范围、校验、版本和撤销。`niridesk-admin` 仅接收固定目标与受限管道输入。`niridesk-accounts` 单独处理本地账户权限 |
| 核心库 | `niridesk-protocol` | Shell、Stage 与壁纸消息，依赖 Serde。无文件访问、传输、GTK 或异步运行时 |
| 核心库 | `niridesk-ipc` | Shell 双编码帧、Tokio 客户端与服务器、壁纸服务 NDJSON 传输。保持协议类型重导出 |
| 核心库 | `niridesk-backdrop` | 零 GTK 共享 Cairo / Pango / GdkPixbuf 磨砂背景、3-pass 模糊、三角抖动、光晕与电池徽章渲染库（供 `niridesk-lock` / `niridesk-greeter` 复用，防止工作区 feature 统一污染 `niridesk-stage`） |
| 核心库 | `niridesk-design` | **19 预设** × 深浅（**`114` 态 × 2 矩阵** + 极端毛玻璃校验）、`css_flatten` GTK 4.12 静态展平 CSS、3 级 WCAG AAA + `apca` 护盾、`color_field/` 壁纸动态色场、`stage_uniforms/`、`.ndtheme`、`day_night_schedule/` 与 `writers/`（外部应用配色渲染） |
| 核心库 | `niridesk-sys` | Niri 26.04 IPC（含 3 件套投屏事件与 EDID 三态防串屏选择器）、`workspaces_config.rs`、安全与提权原语（`fs_safe` 重导出与 `polkit.rs`）、拆分 `system_ops/config_manager/` 及全系统后端模块 |
| 核心库 | `niridesk-wayland` | 纯 Rust Wayland 协议层（剪贴板、虚拟键鼠、空闲抑制、Gamma 色温、背景模糊、`zwlr_screencopy_manager_v1`、`zwp_linux_dmabuf_v1`、`wp_presentation` 与无唤醒 `dmabuf_device.rs`） |
| 原生组件 (9) | `niridesk-shell` | 常驻空间桌面守护进程（默认 `VulkanFirst` 渲染器 + `StageUiResidencePolicy`、零 `libadwaita` 依赖、惰性 `LRU(2)` CSS、`350ms` 空闲浮层 `unrealize` + 零 `unsafe` `GdkGLContext` DMA-BUF 三步回收；7 子模块 `backend/` + 模块化 `daemon/` 含 `stage_rail_bridge/` + 模块化 `surfaces/{rail[9 含 islands.rs & 独立 DBusMenu 浮层],quick_deck,dynamic_island,mpris_shared.rs,omniray,ai_drawer}/` 等） |
| 原生组件 (9) | `niridesk-studio` | All-in-One 11 页（`Home` 系统总览 + 10 大全模块化控制域分段子标签工作区，含 Domain 1 `stage_policy.rs`）GTK4/Libadwaita 全系统控制中枢（`org.niridesk.Studio`） |
| 原生组件 (9) | `niridesk-ctl` | `<0.5ms` Unix Socket CLI 控制器（含 `windows`/`commands`/`theme-toggle`/`night-light-toggle`/`mode`、`rail-style` 与 `studio <tab> --card <id>`）、原生 `bash`/`fish`/`zsh` 补全 (`completions/`) 与模块化压测目录 **`src/monkey/`**（含 Stage 1B、Stage 5A 与 Wave 2–5 探针） |
| 原生组件 (9) | `niridesk-lock` | 原生 `ext-session-lock-v1` + `libpam` 会话锁屏（已移除未用 `gtk4`/`gdk4` 改用 `gdk-pixbuf`，内置 MPRIS 正在播放/多电池/Caps-Lock-XKB `media_status/`） |
| 原生组件 (9) | `niridesk-wallpaperd` | 原生 `zwlr_layer_shell_v1` + `libmpv` FFI + `EGL/GLES 3.2` 动态壁纸守护进程（含防重复洗牌 `ShuffleDeck` 与多屏同步协同） |
| 原生组件 (9) | `niridesk-stage` | **Phase 2 零 GTK / 零 `libmpv` / 零 `tiny-skia` 单 `EGL/GLES 3.2` 光学舞台**（`1.7 MiB`，支持 `--role wallpaper|full` 与 `$XDG_RUNTIME_DIR/niridesk-stage.sock` 非阻塞 IPC：实机统一接管 4K 静态壁纸 + 单边光学 `Spatial Rail` [`niridesk-stage-rail`] + `Micro-OSD` [`niridesk-stage-osd`] & `Rail Tooltip` [`niridesk-stage-tooltip`] 微浮层 + Pango/Cairo `dlopen` 文字图集 + 48 槽 Hash 增量 HiDPI 图标缓存 + 1/4 Dual-Kawase + `64×36` 异步 PBO `ColorFieldUpdated` + 解析弹簧 + 强制 `adaptive_fade` Squircle Snell + 严格 Idle 0 FPS + `main_device` 显式验卡 + 被动 PipeWire FFT；已解耦多显示器 Per-Output `OutputManager` 架构，物理异构双屏仍待硬件实测） |
| 原生组件 (9) | `niridesk-greeter` | 原生 Wayland `greetd` 登录界面（已移除未用 `gtk4`/`gdk4` 改用 `gdk-pixbuf`，内置动态多电池徽章 `power_badge/`） |
| 原生组件 (9) | `niridesk-capture` | 原生 `zwlr_screencopy_manager_v1` 截图、磁吸选区、矢量标注、Pin-to-Screen 悬浮贴图 (`pin_window/`) 与异步离线二维码/OCR (`qr_scan/`) |
| 原生组件 (9) | `niridesk-rgb` | 按需预览灯效，验证设备后提供受支持的鼠标控制 |

每个文件与子模块的详细职责边界及依赖关系见 [FILE_MAP.md](FILE_MAP.md)。

Stage 直接使用协议与文件库。Wayland 的剪贴板和空闲工作线程接收非阻塞事件回调，接收端关闭后退出。Shell 负责选择队列和执行器。运行时依赖检查同时覆盖 Cargo 的传递依赖和最终 ELF 链接，防止通过共享库把 Tokio 或 GTK 带回 Stage。

---

## 3. Wayland 协议与系统接口矩阵

| 协议 / 系统接口 | 版本 | 承载 Crate | 用途 |
| :--- | :--- | :--- | :--- |
| `zwlr_layer_shell_v1` | v5 | `niridesk-shell` / `niridesk-wallpaperd` / `niridesk-capture` / `niridesk-greeter` | 承载桌面空间图层、原生 GPU 壁纸层、冻结截图浮层与 `greetd` 登录层 |
| `ext_session_lock_manager_v1` | v1 | `niridesk-lock` | 合成器级安全锁屏（三缓冲 SHM、三角 PDF 抖动磨砂玻璃、磨砂错误胶囊、`--corner-profile`），热插拔自动补锁 |
| `wp_fractional_scale_manager_v1` + `wp_viewporter` | v1 | `niridesk-lock` / `niridesk-greeter` / `niridesk-wallpaperd` / `gtk4` | 任意小数缩放（如 `1.25×` / `1.5×`）下物理像素点对点锐利渲染 |
| `zwlr_screencopy_manager_v1` + `zxdg_output_manager_v1` | v1–v3 | `niridesk-wayland` / `niridesk-capture` | 纯 Rust 合成器帧缓冲零子进程截图、变换校正与逻辑/物理裁剪 |
| `ext_data_control_manager_v1` / `zwlr_data_control_manager_v1` | v1 / v2 | `niridesk-wayland` | 事件驱动剪贴板捕获（16 MiB 上限，`O_NONBLOCK` 管道，自动过滤密码管理器隐私条目） |
| `zwp_virtual_keyboard_manager_v1` | v1 | `niridesk-wayland` / `niridesk-ctl` | 选区与焦点均确认后才尝试自动粘贴（终端 `Ctrl+Shift+V` / GUI `Ctrl+V`）及 Monkey 真实键盘控制门禁 |
| `zwlr_virtual_pointer_manager_v1` | v2 | `niridesk-wayland` / `niridesk-ctl` | Monkey 自动化移动、点击与滚轮压测 |
| `ext_idle_notifier_v1` + `zwp_idle_inhibit_manager_v1` | v2 / v1 | `niridesk-wayland` | 锁屏 / 息屏 (`PowerOffMonitors`) / 挂起三级空闲定时器与常亮唤醒抑制 |
| `zwlr_gamma_control_manager_v1` | v1 | `niridesk-wayland` | `2500K–6500K` sRGB 感知色温硬件 Gamma LUT |
| `ext_background_effect_manager_v1` | v1 | `niridesk-wayland` & Niri KDL | Niri 26.04 原生合成器毛玻璃模糊 (`blur` + `xray`) |
| `org.kde.StatusNotifierWatcher` + `com.canonical.dbusmenu` | SNI / v3 | `niridesk-sys` / `niridesk-shell` | 原生系统托盘宿主、ARGB32 图标解码、递归右键菜单与 `NameOwnerChanged` 生命周期管理 |
| `$NIRI_SOCKET` JSON IPC | 26.04 | `niridesk-sys` / `niridesk-capture` | 解析 `{"Ok": ...}` 信封、`EventStream` 实时工作区/窗口列状态、取色、动态输出配置与磁吸窗口矩形 |
| `$GREETD_SOCK` & Linux `hidraw` `ioctl` | v1 / `HIDIOC*` | `niridesk-greeter` / `niridesk-rgb` | `greetd` PAM 登录会话握手，非特权访问已验证的鼠标接口 |

---

## 4. 进程间协议与端点生命周期

三个服务在用户私有目录下选择端点。绑定时先在权限为 `0700` 的同级目录中创建套接字，设置为 `0600` 后用 `RENAME_NOREPLACE` 发布。临时地址借助目录描述符保持短路径。旧地址只有在属于当前用户且非阻塞连接明确返回 `ECONNREFUSED` 时才能回收。服务持有发布时的目录和套接字句柄。清理时先隔离候选文件并复核身份，拒绝删除被其他实例替换的文件。

- **主桌面端点 (`niridesk-ipc`)**：`$XDG_RUNTIME_DIR/niridesk-shell.sock`（Unix Domain Stream Socket，文件权限 `0600`）；支持 `SetRailStyle { style, show_telemetry }` 与 `OpenStudioCard { tab, card_id }`（经 `is_valid_studio_card_id` `^[a-z0-9_-]{1,64}$` 校验）串联 `Omni-Ray`、`Quick Deck`、`Spatial Rail`、`niridesk-ctl` 与 `niridesk-studio`。
- **8 字节帧头 (`crates/niridesk-ipc/src/framing.rs`)**：
  - `bytes[0..2]`：2 字节魔数 **`b"ND"`** (`FRAME_MAGIC`)
  - `bytes[2]`：协议版本 `PROTOCOL_VERSION` (`1`)
  - `bytes[3]`：编码标志 `WireCodec`（`1 = Bincode`，`2 = Json`）
  - `bytes[4..8]`：**小端序 `u32`** 负载字节长度（`MAX_FRAME_BYTES = 8 MiB`；`Bincode` 启用 `.reject_trailing_bytes()` 拒收尾随垃圾字节；异步读取从 `64 KiB` 渐进扩容防恶意帧头 OOM）
- **性能特征**：`niridesk-ctl` 使用单线程 `current_thread` Tokio 运行时与默认 `Bincode` 编码，单次 CLI 启动 + Unix Socket 往返中位耗时 **`< 0.5 ms`**。
- **壁纸守护进程端点 (`niridesk-wallpaperd`)**：`$XDG_RUNTIME_DIR/niridesk-wallpaperd.sock`（模式 `0600`），采用轻量 NDJSON 请求/事件协议（`load`、`set_paused`、`set_audio`、`set_speed`、`set_fit_mode`、`set_layer`、`subscribe`、`video_eof`）。
- 壁纸服务按同一用户检查连接凭据。最多同时处理 32 个客户端，渲染命令队列最多容纳 32 个等待项。队列已满会显式拒绝新命令，控制信号独立唤醒渲染循环。关闭时先通知订阅方，再取消未退出的连接任务。

---

### 4.1 侧栏位置与模块编辑

- 在外观页的布局分区选择默认屏幕、跟随焦点、全部屏幕或指定接口。默认屏幕取当前渲染进程登记顺序中的第一块。固定目标离线时借用默认屏幕，重新接入后恢复。不会根据显示器型号或序列号猜测接口。
- `RailPlacement` 只传版本和是否应用。桌面进程核实文件后串行发送策略，`InspectRailPlacement` 在原渲染进程上复核策略、目标和图层提交状态。窗口隐藏、等待提交、临时移屏和备用渲染路径各自反馈。提交表示各目标已完成缓冲交换，无法据此判断显示器是否实际扫描输出。普通焦点变更不启用计时轮询。
- `ReloadRailLayoutReviewed` 只载入与预览相同的模块配置。后台校验并读取，主线程接收匹配版本后才返回 `RailLayoutLoaded`。旧版 `rail-reload` 使用同一校验路径。只调整时间或顺序时继续使用现有探测任务。每个启用的状态项有独立截止时间，共用一次唤醒和同批温度采样。停用所有状态项后没有探测计时器。
- 两份偏好分别做字节级快照。恢复内置模块布局保留自定义状态项。出现手工修改时停止保存和撤销，重新读取后才能继续。屏幕变化不会自动改写文件，重新应用只校验版本和发送请求。

## 5. GTK 4.12 静态展平样式表、动态色场与单语排版规范 (`niridesk-design`)

- **GTK 4.12 展平 CSS 零警告与单一真源规范**：Shell、Studio 与 Capture 的全部共享 CSS（含 `.nd-swatch-fg-light` / `.nd-swatch-fg-dark`）统一由 `niridesk-design::{gtk_css,css_flatten}` 在生成期经预乘 Alpha OKLab 静态展平为纯 `#RRGGBB`/`rgba(...)` 与 GTK 4.12 `@define-color` 实色方言（0 `var(--*)`、0 `color-mix()`、0 `:root`、0 `@media`）；严禁输出 Web 属性，确保 **`114` 态 × 2 矩阵** 与 **19 预设极端毛玻璃矩阵** 在 `gtk4::CssProvider` 下 **0 错误、0 警告**，同时兼容 GTK `4.12+` 与 `libadwaita 1.5+`。
- **壁纸动态取色、光学中性霜环与应用配色**：`color_field/` 提供纯 Rust `Wu + OKLab WSMeans` 五候选种子提取、OKLCH 测地阻尼与共享 SHA-256 磁盘缓存（供 `niridesk-shell` 后台代际/路径防竞态抽色与 `niridesk-wallpaperd` 视频首帧一次性 `64×36` FBO 采样复用）。渲染器可生成深浅配色和中性焦点环。启动、切换桌面主题和重新加载偏好都不构成修改其他应用配置的授权。
- **纯净单语排版规范 (`UiLocale`)**：`zh_CN` 模式下仅允许纯中文与技术专有名词缩写（如 `Wi-Fi`、`PipeWire`、`VRR`、`NVMe`、`Fcitx5`），严禁中英双语拼接；`en_US` 模式下严禁残留任何中日韩字符。
- **等宽数字防抖动**：所有时钟、百分比、温度、频率与功耗标签强制启用 `font-feature-settings: "tnum" 1, "zero" 1;`。

---

## 6. 高内聚模块化与分布式故障隔离（Rule 3 架构原则）

1. **四大工作区核心模块全面高内聚拆分**：
   - **`niridesk-design`** 生成各应用所需的文本。`niridesk-sys` 按文件复核用户选择、版本和路径，Studio 负责显示差异、确认与撤销。见[外观发布与恢复](#33-外观发布与恢复)。
   - **`niridesk-sys`（全面高内聚模块化）**：通过 **`fs_safe`** 重导出文件安全库（可信 `getpwuid_r` / 严格 XDG / `O_NOFOLLOW` 原子写 / `0o700` 私有目录 / 图像魔数）、**`polkit.rs`**（`env_clear()` 净化 `pkexec` 与有界同步/异步子进程捕获）、**`cmd_env.rs`**（共享非特权子进程绝对路径解析、`SessionEnvScope` 与 `env_clear()` 净化）与 **`text_sanitize.rs`**（共享 17 字符 Bidi/BOM/ZWSP 与控制符净化原语）；`system_ops/` 下辖 7 个高内聚子模块（`keyring_audit/` 负责密钥环诊断，`pam_audit/` 只读检查认证规则）；`wallpaper_engine/` 拆分为 9 核心模块 + 4 测试模块；`apps_and_store/`（含 `desktop_scanner/`、`omniray_dev/` v43 [`ppi`/`mask`/`freq`/`base`/`mime`/`ascii`/`semver`/`mac`/`jwt`/`html`/`ip`/`bits`/`hex`/`sha512`/`crc32`/`case`/`slug`/`glob`/`ieee`/`wc`/`rot13`/`dur`/`b32`/`json`/`roman`/`gcd`/`prime`/`entropy`/`lev`/`morse`/`url`/`contrast`/`subnet`/`puny`/`uuid5`/`b58`/`comb`/`ip6`/`b85`/`ham`/`cidr6`/`ulid`/`fnv`/`uuid7`/`crc16`/`endian`/`b64u`/`varint`/`ipint`/`adler`/`ieee64`/`mask6`/`fletcher`/`ieee16`/`q16`/`crc8`/`gray`/`xxh32`/`siphash`/`bcd`/`luhn`/`damm`/`isbn`/`ean`/`verhoeff`/`iban`/`vin`/`crc32c`/`b62`/`z85`/`crc64`/`vlq`/`b36`/`cobs`/`geohash`/`b91`/`crc24`/`b45`/`b32c`/`bech32`/`b58c`/`nato`/`braille`/`soundex`/`polybius`/`atbash`/`vigenere`/`bacon`/`playfair`/`railfence`/`tapcode`/`rot47`/`affine`/`beaufort`/`scytale`/`bifid`/`autokey`/`gronsfeld`/`porta`/`trifid`/`adfgvx`/`nihilist`/`columnar`/`caesar`/`four_square`/`straddling`/`qp`/`netstr`/`a1z26`/`rle`/`bencode`/`lrc`/`ihex`/`nmea`/`mod97`] 等 70 非测试 / 121 总 `.rs` 文件）；`app_store_and_netsec/` 拆分为 6 模块（含 **38** 核心包保护与 `firewalld` 删除）；并与 `flatpak_containers`、`device_tree`、`arch_mirrors_bundle`、`resource_io`、`net_advanced`、`audio_profiles`、`input_devices`、`arch_maintenance`、`timers_smart`、`desktop_appearance`、`window_rules`、`audio_guard`、`autostart`、`kernel_tunables`、`net_control`、`process_ctrl`、`system_identity`、`systemd_ctrl`、`deep_kernel`、`hardware_control`、`wireless_battery` 等专职后端模块并行，确保每个系统能力独立校验、独立测试与优雅降级。
   - **`niridesk-ctl`** 在任何预热前用 `MonkeyAction::ProbeSession` 询问 Shell，检查套接字对端进程、临时会话标志、嵌套虚拟输出和两项私有总线服务。每条并发连接都须来自原进程。畸形帧测试先核对内核提供的对端身份。输入驱动沿用已经核验的连接，通知与托盘请求仅发往已固定的唯一名称。普通桌面拒绝模拟输入、批量通知、快速切换和主题压测。详见[隔离执行方式](../VALIDATION.md#隔离执行方式)。
   - **`niridesk-shell`（`src/backend/` + `src/daemon/` + `src/surfaces/` 全模块化）**：将后端桥拆分为 7 子模块，将常驻调度核拆分为 9 子模块（含 `stage_rail_bridge/` 桥接 `niridesk-stage --role full` 与策略回收），并将复杂表面拆分为 `surfaces/rail/`（9 子模块，含 `islands/` 多段悬浮岛主机/挂起降级 与独立 `DBusMenu` 浮层）、`surfaces/quick_deck/`（8 子模块）、`surfaces/omniray/`（6 子模块）与 `surfaces/ai_drawer/`（6 子模块），严守 GTK4 主线程 `RefCell` 借用安全、`mpsc`/`oneshot` 异步隔离与帧时钟安全退隐契约。
   - **`niridesk-studio` (`src/domains/`)**：全部 11 页（`home_dashboard/` + 10 个控制域目录）均按分段子标签与卡片职责拆分为独立子模块，通过 `DomainCoordinator::spawn_scoped` 与 `register_card_in_subtab` 实现无跨卡串扰的异步刷新与精确 `Ctrl+K` / `--card` 跳转。
2. **Niri 机器本地配置隔离、边缘四向物理隔离与运行时 drop-in / 迁移包安全边界（Zero Cross-Blast Radius）**：
   - **机器本地配置与模板隔离**：`niri/monitor.kdl`、`niri/conf/display-settings.kdl`、`niri/conf/render-guard.kdl` 与 `niri/conf/xe-vrr-matches.conf` 均已被 `.gitignore` 取消追踪，仅随仓库提交硬件无关模板（`monitor.kdl.example`、`conf/{display-settings,render-guard}.kdl.example`、`conf/xe-vrr-matches.conf.example`），新克隆无需本地硬件文件即可通过 `niri validate -c niri/config.kdl`。
   - `niri/config.kdl` 第 6 段将边缘覆盖彻底解耦为四份互不干扰的 `optional=true` 文件：
     - `conf/render-guard.kdl`：仅由 `tools/niri-render-guard.sh` 在会话前自动校验维护；
     - `conf/custom-binds.kdl` 由 Studio 的 `niri/shortcuts/` 通过单文件事务维护。快捷键索引在首帧后异步读取，搜索与速查矩阵共享去除命令参数的记录。保存和撤销均需先通过整树校验。扩大锁屏执行权限另行确认，默认取消。
     - `conf/custom-window-rules.kdl`：仅由 Studio Domain 9 (`window_rules/`) 经全树 `niri validate -c` 后维护；
     - `conf/local.kdl` 保留个人手写覆盖。若旧版快捷键受管段仅在此处存在，继续在原位审阅与撤销，不迁移或同时写入两个文件。
   - 用户与系统级扩展均采用独立 drop-in、独立状态文件或受管区块隔离（`60-niridesk-proxy.conf`、`61-niridesk-user-env.conf`、`app_launch_profiles.json`、`~/.local/share/flatpak/overrides/`、`51-niridesk-usb-audio-guard.conf`、`51-niridesk-wine-audio.conf`、`52-niridesk-echo-cancel.conf`、`99-niridesk-thp-madvise.conf`、`/etc/systemd/zram-generator.conf.d/50-niridesk.conf`、`/etc/systemd/logind.conf.d/50-niridesk-power.conf`、`/etc/sysctl.d/99-niridesk-studio.conf`、`/etc/modules-load.d/99-niridesk-studio.conf`、`/etc/modprobe.d/99-niridesk-blacklist.conf` 与 `/etc/hosts` `# BEGIN NIRIDESK HOSTS` 区间），配合 `arch_maintenance/` 的 `.pacnew`/`.pacsave` 审阅、增补以及  `arch_mirrors_bundle/` 的便携 `.tar.gz` 迁移包白名单/防 Tar-Slip 校验，任意边缘配置缺失或损坏均 **100% 仅影响自身极小功能域**。完整故障隔离矩阵见 [FILE_MAP.md](FILE_MAP.md#5-分布式故障隔离与爆炸半径矩阵rule-32-证明表)。

## 7. Studio 会话与软件变更

- 应用会话持有执行器与各领域的写锁。启动先在后台准备服务，再在 GTK 线程挂接窗口。重复激活合并待跳转目标，刷新回调检查窗口与代际。语言切换、关闭和重开窗口不能绕过同一会话中的软件写锁。
- 商店、仓库、应用菜单和清理工具共用操作控制器。非特权探测生成版本、来源、空间与依赖清单。用户确认后，后端复核当前状态，再通过统一 Polkit 入口执行。取消、授权失败、结果不完整和清单过期各自处理。软件数据库锁由包管理器持有，预览期间不持锁，授权期间的外部变更仍可能导致事务失败。
- [检查更新](https://man.archlinux.org/man/checkupdates.8.en)时，子进程通过独立目录描述符访问临时数据库。这样即使工具改变工作目录，含空格和通配符的路径仍可用。目录被替换、结果不完整或超时均按检查失败处理，不同步本机软件源数据库。
- 本地安装与全系统更新分开。普通安装要求数据库可用、目标尚未安装且无已知待更新项。系统更新单独审阅，检查结果仅作参考。若用户选择快照，先验证[根卷与创建回执](#21-快照与崩溃转储)，失败即停止。该快照与包管理事务各自授权，更新失败时保留快照编号。
- 移除前验证软件包和依赖，检查受保护组件及已安装的内核。由桌面文件发起时还要确认文件归属和同一包提供的其他入口。孤立依赖仅移除选定且仍为孤立的包。缓存清理依赖可选的 `paccache`，显示试算结果并在提交前复查，最终由工具按保留策略计算。
- 外部包的本地清单与远端结果分离。用户勾选并确认的包名才交给 AUR 查询。社区搜索默认关闭。安装构建助手前可审阅源文件，批准后才在独立目录重建已审阅的内容。第三方构建脚本仍以当前用户权限执行，构建与授权保留交互。审阅不能证明第三方代码可信。
- 登录自启按 [XDG 查找顺序](https://specifications.freedesktop.org/autostart/latest/) 找到第一个有效来源，区分大小写。应用操作还要核对启动器优先级、文件版次、原始命令、工作目录和终端设置。仅同名或依赖文件位置、图标、翻译名称的命令不自动归给应用。独立规则由登录列表单独处理，启用或撤销停用都需确认，默认取消。界面和搜索不展示原命令参数。
- 创建前在后台核对当前启动器，按主节保留桌面范围、所需程序和支持的[登录服务条件](https://www.freedesktop.org/software/systemd/man/latest/systemd-xdg-autostart-generator.html)。遇到相冲突的桌面条件、未知自启扩展、需要终端或总线激活的启动器，停止创建。应用自身文件与系统登录项均保持原样。开关表示登录配置的启停意向，条件由登录环境判定，保存和撤销均不运行程序。
- 只修改当前用户的覆盖项，保留手写部分。临时文件同步后再比较输入与来源，发布后检查合并结果。撤销若会重新显露系统规则，还要核实那一份规则。旧记录缺少来源依据时只容许不依赖系统条目的恢复。

## 8. 显示预览与撤销

1. 显示页在后台读取全部输出和配置版本，只有具备有效模式、变换和逻辑坐标的活动输出可编辑。完整标识按厂商、型号、序列号匹配，序列号缺失时使用 `Unknown`。同型号无法区分或标识不可用时退回接口名。用户可主动固定接口。[Niri 输出匹配规则](https://github.com/niri-wm/niri/blob/v26.04/niri-config/src/output.rs#L177-L218)。
2. 同一份 Studio 可执行文件在独立进程组启动短时看护。父子通过同用户的匿名 Unix 套接字交互，预览请求只含设备观察值、结构化目标和配置版本。配置目录由看护自行解析，限定要修改的文件。整树校验通过、拓扑仍匹配，才按差异发送操作。
3. 每个动作先登记逆操作。只有收到明确的应用回执并连续两次读到预期状态才显示确认框。保存须在看护的 10 秒期限内明确同意。超时、关闭、退出或通道中断均尝试逆序还原。设备或模式清单被替换后跳过该接口并报告未完成的恢复。
4. 确认后重新验证文件与当前布局，先写私有撤销记录，再原子发布配置。若文件内容发生变化，须先消费事件流中的历史状态，再等新加载成功，最后复查真实输出和文件。加载事件不带来源路径，无法单独作为成功凭据。[Niri 事件定义](https://github.com/niri-wm/niri/blob/v26.04/niri-ipc/src/lib.rs#L1619-L1626)。
5. 文件改写保留手动字段、其他屏幕与注释。首个匹配规则会覆盖整段兜底配置，因此首次接管会复制入口或其直接引用的 `monitor.kdl` 中对应的输出声明，再修改目标字段。手工兜底文件始终只读，修改它会使旧预览和撤销失效。保存失败时仅在版本一致的条件下还原文件以及上一份撤销记录。撤销也要走同一预览，第一次创建的文件撤销后恢复为不存在。主动拔线、合成器退出或看护本身被终止时无法承诺恢复，重新检测后以实际状态为准。
6. 显示撤销记录按安装目录的设备与 inode 分开保存。重建入口链接、替换父目录或文件后拒绝沿用旧版次。回放必须先从旧内容和受限字段重建本次结果，再逐字节核对，校验和只用于发现损坏。保留缺少这些证据的旧记录。
7. 试用状态核实后，取消或超时时先读取完整布局，每项逆操作前再读一次。只恢复仍属于本次试用的属性，保留可以识别的外部调整。缩放引发的自动排布交由 Niri 处理，不向相邻屏幕补发位置指令。恢复后的组合布局须连续两次匹配。稳定试用前的部分写入、发布中断或读回不符须单独处理。Niri 只报告当下的可变刷新状态，无法据此识别按需刷新策略的每一次外部改变。

## 9. 进程控制与授权

- 任务管理器只在页面可见时采样。后台先识别所属应用与进程角色，再丢弃原始参数。列表和检索只使用名称、角色和编号。查看自己进程的启动参数时再次核对身份，收起、刷新或离开页面就清除详情并忽略迟到的响应。参数预览最多取前 4096 字节，额外读取一字节判断是否截断。只有正在查看的进程持有退出订阅，收到退出事件或监听失败立即清除。
- 只读详情和控制权限分开。详情固定进程目录并复核线程组、用户和启动时刻，同一目标有多个刷新请求时合并处理。套接字只查目标自己的网络命名空间，按文件描述符引用的索引节点号去重，来源有歧义时不推断协议。启动参数采用独立的主动查看权限，空读取最多再试一次，前后均重新核对身份。
- 任务管理器按当前快照分页，平铺最多 80 行，树形最多 24 个组，展开后总计最多 120 个子项。精确编号优先。切页或改动关键词时旧行立即停用。命令面板的 `!` 查询只读取当前用户可见的必要进程信息，保留启动时刻用于核对，不读取启动参数。
- 列表在后台采样。可操作行携带线程组首进程的编号、用户、启动时刻、可执行文件设备号与索引节点号，支持 pidfs 的内核还要核对进程句柄的索引节点号。序列化不会保留操作凭据。用户切换、凭据不全、受保护进程、不可读目标仅供查看。
- 先打开 pidfd，再复查身份。暂停、恢复、结束与强制结束只通过已核对的句柄发送信号。命令面板对同一进程的同一动作限时二次确认。
- 显示名称不授予整组控制权。选中时保留完整成员、父子关系与统一层级路径。只允许当前用户管理器下的独立应用作用域，或同一个用户服务内的单棵进程树。系统服务、容器、混合归属和不完整路径禁用整组操作。先预检全部成员，再从子项开始逐项复核。读取归属与执行内核动作之间仍有间隔，途中发生变化时可能只完成部分操作。
- 进程与进程组菜单内的确认区始终在顶部。默认焦点放在取消按钮，每次操作都创建新的确认控件。点击时消费一次性请求并再核对可见性，关闭菜单时释放请求。重新打开同一应用也不能复用旧确认。
- 调度系统调用仍使用数字线程号。每次写入前复查所属进程、线程起始时刻与全部用户凭据，写后读回，掩码被裁剪或中途失败时尝试恢复。多线程变更无法原子提交，仍可能遇到并发退出、线程重建或恢复权限不足。内核接口见 [sched_setaffinity](https://man7.org/linux/man-pages/man2/sched_setaffinity.2.html) 与 [setpriority](https://man7.org/linux/man-pages/man2/setpriority.2.html)。
- 提高优先级须在非特权预检后经 `niridesk_sys::polkit` 申请授权。只允许固定系统路径下由 root 持有、上级目录可信且无提权位的 `niridesk-scheduler`。助手以 [pkexec 提供的调用人](https://polkit.pages.freedesktop.org/polkit/pkexec.1.html) 重新验证目标及参数，按包含系统休眠时间的时钟拒绝过期请求。没有用户可写的助手路径、隐式放行策略或常驻特权进程。
- 优先级确认绑定当时的进程、线程集合、每个线程的原值和目标值。系统助手只接受 `nice-v2`，在授权后重新取样并核对版本。界面检测到旧助手会停止请求。确认期间关闭菜单或重建页面会使未提交的操作失效。

## 10. 单应用控制

- 精选商店、已安装应用和性能页使用同一个应用记录和同一个窗口内的 [AdwDialog](https://gnome.pages.gitlab.gnome.org/libadwaita/doc/1.5/class.Dialog.html)。后台构建索引，界面只创建当前页的行。更新时先核对代次，已关闭的行通过弱引用释放。面板内展示操作结果和悬停说明，不遮盖撤销按钮。
- 仅在点击已安装软件的“管理”后，后台才用 [pacman 本地查询](https://man.archlinux.org/man/pacman.8.en#QUERY_OPTIONS) 读取该包清单。按[桌面入口标识和目录优先级](https://specifications.freedesktop.org/desktop-entry-spec/latest/file-naming.html#desktop-file-id) 核对受保护的常规文件。多个入口需明确选择，隐藏、被覆盖或来源不明的入口不参与选择。选定后重新读取清单，反查文件归属并复核目标版本。同一标识与已加载目录冲突时要求刷新。没有可用入口时只显示包详情，原有卸载流程独立保留。管理操作不会启动程序。
- 读写按应用标识和设置类别隔离。写入先锁定对应目录，比较用户看到的值和当前记录，按字节范围替换已知字段，重解析并验证，再保存撤销记录和发布配置。撤销核验目标内容，其他应用后来写入的记录仍保留。重做使用同一条路径。文件原本不存在且其间没有新增内容时可以恢复为不存在。保存偏好只决定下次启动的策略。
- 切换或请求关闭窗口需要桌面入口仍存在、标识唯一、实际可执行文件和进程身份匹配。调度作用于同进程的全部线程。共享解释器、无法核验的包装器及歧义匹配不开放这些操作。Niri 的关闭请求可能触发保存对话框。回执丢失后只读回状态，不自动重复请求。
- 交互式应用由工作线程启动。可用时采用 [systemd 用户作用域](https://www.freedesktop.org/software/systemd/man/latest/systemd-run.html) 并关闭参数变量展开。子进程执行前核验亲和性，被内核裁剪时先恢复继承的掩码。请求发出仅说明外层程序已启动。已有单实例、终端或容器可以自行选择后续进程的运行策略。
- 进程退出由单个线程通过 [pidfd](https://man7.org/linux/man-pages/man2/pidfd_open.2.html) 和 eventfd 等待，内核或权限不支持时仅对尚存的无句柄子进程低频检查。回收器只等待本模块启动的交互式应用。命令探测、安装和授权仍有独立的超时、取消与输出上限。

### 10.1 单应用门户偏好

应用控制的「隐私」页与「麦克风与摄像头隐私护盾」共用入口。选中应用并点击读取后，才向当前用户已运行的[权限服务](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.impl.portal.PermissionStore.html)查询。摄像头和麦克风是两个独立的记忆选项。是否采用它们由具体门户与应用决定。允许可能使后续访问免于再次询问。拒绝无法阻断直接访问，也不会中断当前采集。沙盒的静态权限和当前活动分别显示。

- **目标**。由优先级正确的桌面入口核对导出链接、主节应用标识、启动分支和架构。再将所有安装范围的本机清单与该安装的完整引用、来源、提交和实际部署路径对齐。仅支持默认个人或系统安装的标准导出。覆盖入口、同标识多分支、不同架构或重复安装、未知来源均不查询权限。新安装若沿用同一标识也可能继承此偏好。
- **读取**。只连接当前账户私有运行目录中的已有总线，核对套接字、账户、总线标识、唯一所有者及系统提供的权限服务进程。只对版本 2 使用单应用 `GetPermission`，范围限于 `devices/camera` 和 `devices/microphone`。不订阅整表变化，不读取文件授权、令牌或权限库。仅单个 `yes` 或 `no` 可更改，缺失、询问、多值、无法识别或无权读取均保持只读。
- **更改与撤销**。从读取开始，审阅在一分钟内有效。每次勾选后单独确认，默认取消。提交前重新核对安装与服务，重读目标值并确认所有者仍在。每次只调用一次 `SetPermission`。同一服务、对象、安装与目标值均通过回读，才为该应用在本窗口保留最近一次更改的撤销。恢复为允许也需同样审阅。发出请求后失联或结果不符时标明结果未确认，不重试或盲目恢复。
- **并发边界**。该接口没有原子比较写入或应用记录版本。[上游实现](https://github.com/flatpak/xdg-desktop-portal/blob/1.22.2/document-portal/xdg-permission-store.c)的 `create=false` 只保护设备记录。从最后核验到实际写入，另一工具对同一应用的并发更改仍可能被覆盖，刚删除的应用选项也可能被重新建立。无法排除期间改动后又恢复同值的情况。确认时明确提示这项风险。

## 11. 桌面历史、剪贴板与对话

- **存储**。启动时只读取界面需要的摘要。进入事件循环后，SQLite 连接由一个工作线程顺序使用。上限为 512 个请求和 64 MiB 估算负载，未领取的回复也占额度。主线程只提交、接收和比对代次。退出时先处理已接收的写入，等待有时限。写入高峰后合并刷新。被覆盖或关闭的视图不会把旧结果装回界面。
- **通知**。界面键、总线编号和数据库行号分开保存。替换操作在一次事务内完成。一个通知实例只能结束一次。超时撤销按钮并保留历史，进程重启后旧编号不再拥有可调用的动作。复制验证码时必须同时提供隐私标记。
- **选区**。两种 Wayland 协议都等本次发布的标记返回，换主或取消会使回执失效。自动粘贴还要求本次打开时的窗口编号、应用和进程与当前焦点一致。选区确认、查询焦点和发送按键分属独立请求，最后一次查询与实际按键之间仍可能切换窗口。不能确认时跳过按键。片段中的剪贴板占位符只读取当前非敏感文本。图片只在选中时按需读取。
- **对话**。新会话绑定配置标识、连接协议和实际接收地址。旧记录缺失绑定或接口已切换时仅本地查看。连接配置独立校验、快照和撤销，更换接收方会清除旧凭据与隐藏提示。发起请求前再次对照磁盘配置，拒绝重定向。对话按页读取，回复超过单条记录限制或保存失败时，已接收的文字可在当前视图复制，不作为下一轮上下文。
- **启动器**。复杂桌面图标由后台单路解码，64 个纹理按先入先出策略替换。活动控件只接收自己请求的纹理，不重建选中行。片段编辑保留未知字段，手动改写与撤销冲突时保留磁盘内容。

## 12. 安卓容器和应用核心

- Studio 先以普通用户读取运行态候选。每次应用和撤销均须另行确认并经 Polkit 启动系统安装的调度助手。助手核对调用用户、[Waydroid 根文件系统和会话挂载](https://github.com/waydroid/waydroid/blob/main/tools/helpers/lxc.py)、命名空间及运行实例。应用还要求 Android 主用户的独立应用身份、包登记与进程名一致。线程变化、共享身份、旧内核缺少线程句柄，均拒绝执行。
- 容器操作仅修改已固定的 [cgroup v2 负载组](https://docs.kernel.org/admin-guide/cgroup-v2.html#cpuset-cpus) 的 `cpuset.cpus`，同时核对实际可用范围。撤销恢复该组原值，无法保证恢复各应用先前的单独选择。无需重启服务，不更改 LXC 文件。
- 容器与[本机容器](#14-应用网络和容器的操作范围)共用核心继承检查。若无法确认能清空在用组的核心列表，已跟随上级的容器保持只读，已指定核心的容器仍可切换列表并撤销。调度助手也独立检查旧客户端请求和撤销记录。单应用的“全部可用核心”只修改线程范围，不会清空容器的列表。
- 应用操作仅限已识别线程。助手将后续子进程放入目标 [PID 命名空间](https://man7.org/linux/man-pages/man7/pid_namespaces.7.html)，保留宿主挂载视图。子进程降至应用身份、清空组和能力、禁止获得新权限后执行同一程序。父进程确认 [pidfd](https://man7.org/linux/man-pages/man2/pidfd_open.2.html) 后才交付计划，子进程校验 [套接字对端](https://man7.org/linux/man-pages/man7/unix.7.html) 和期限。无外部命令或来宾程序参与。内核按数字线程号设置掩码，复核与写入之间仍存在短暂竞态。失败时仅尝试恢复身份和状态仍吻合的线程，并报告未能确认的结果。
- 以目标分开的私有记录只对预期状态仍存在的同一次运行有效。容器重建、线程更替、外部修改或可用核心变化均需重新检查。

## 13. 服务和定时任务

- 服务、定时任务和单应用控制共用预览。按管理范围和完整单元名合并已安装文件与运行状态。按需加载，搜索覆盖分页之外的条目。点击日志后按同一范围和单元发起新查询，切换筛选立即清除旧结果。
- 应用页从真实启动器路径查询 [pacman 归属与文件清单](https://man.archlinux.org/man/pacman.8.en)。应用范围绑定当前启动器版次、包名和单元清单。授权后和撤销前再次核对归属。能启动定时任务的操作还要证明实际服务同属该包和管理范围。用户覆盖、替换原文件和无法核验的补充项不能继承软件包权限。对系统服务，允许由管理员持有、不可由普通用户改写且与[管理器报告](https://www.freedesktop.org/software/systemd/man/latest/systemd.unit.html)及合并定义一致的同名单元补充文件。确认框显示数量，“定义”可核对内容。
- 运行与自启独立。定时任务的“立即执行”核对管理器的目标和实际触发关系。操作前阻止受保护单元、待执行任务和作用不明的自启联动。通过 [systemctl 的自启查询](https://www.freedesktop.org/software/systemd/man/latest/systemctl.html) 比较预期链接和实际移除集合，保留自定义别名与手工链接。
- 用户服务由原会话管理。系统服务通过 Polkit 启动 `niridesk-admin`。`service-v1` 将调用者、动作、范围、文件及运行版本绑定到限时请求。助手就绪后，客户端再核对应用或维护条件，确认后助手在锁内重查来源、记录短期请求摘要并再次比较，最多派发一次。管理器执行和外部修改之间仍有竞争窗口，丢失回执或读回不符时禁止自动重发。
- 一次性任务可能在读回前被回收，重新加载时默认的成功字段也不能证明命令执行过。仅在提交期间向已有管理器订阅对应单元的[属性变化](https://www.freedesktop.org/software/systemd/man/latest/org.freedesktop.systemd1.html)，检查本次条件、主进程、单调时间及最终状态。条件未满足单独提示。其他记录缺失、多次激活或连接变化均不报成功。无需额外申请[引用单元的管理权限](https://github.com/systemd/systemd/blob/v263/src/core/dbus-unit.c#L664-L686)。
- 每个范围只保存最近一次自启变更的撤销信息。持锁复核，取消后恢复原记录。运行态撤销只在原界面有效，不能恢复进程内存、已丢弃的数据或重放已结束的任务。
- 维护页独立显示内存回收和定期整理的运行与开机状态。内存回收服务和套接字联动，开机状态只读。停止服务后套接字仍可能唤起它。启动定时器可能补跑错过的整理，停止不会取消正在执行的任务。检查供应商文件、配套单元和竞争服务，无法证明来源时保持只读。

## 14. 应用、网络和容器的操作范围

- **显示与执行分开核对**。任务树用后台读取的唯一可执行映像、Flatpak 作用域或安卓容器中的原始包名定位图标。参数中的名称不能代替进程身份。显示结果不能授权终止、调度或启动。
- **应用目录**。安卓卡片从共享目录筛选桌面启动器，保留包名大小写。启动器和 Studio 先核对双总线所有者与当前会话，再显示启动、解冻或已运行的影响。用户确认后，再次核对会话和启动文件，有变化就取消。跳过自定义环境和游戏包装。普通自定义脚本不做内容推断。上游[安卓应用管理器](https://github.com/waydroid/waydroid/blob/main/tools/actions/app_manager.py)列举应用时可能唤醒容器，因此目录刷新不调用它。
- **本机容器**。普通同步只清除过期控件和刷新安卓的只读视图。用户明确查询才连接本机引擎。Docker 仅接受已核实的本机套接字，Podman 禁止远程模式。控制和日志绑定引擎、完整标识、创建与启动时间。回读失败不自动重发。启动容器引擎可能随[套接字访问](https://github.com/moby/moby/blob/master/contrib/init/systemd/docker.socket)发生。
- **单个容器的处理器限制**。在运行行点“调度”查看本次运行。只允许缩小有效核心集合或降低普通任务的累计时间配额。直接写入 [cgroup v2](https://docs.kernel.org/admin-guide/cgroup-v2.html) 的单个叶节点，保留原周期。撤销可还原空的继承设置和原来的不限额。检查、验证与撤销均不连接引擎，不修改 [Docker 保存的配置](https://github.com/moby/moby/blob/master/daemon/update.go) 或 [Podman 的更新设置](https://docs.podman.io/en/latest/markdown/podman-update.1.html)。容器管理器可以重设限制，Studio 不在重启和重建时重放。
- **身份和授权**。清单采集前记录时间界限，逐行绑定完整标识、引擎来源、启动时钟和内核进程标识。系统 Docker 走一次性 Polkit，助手独立验证调用者的本机套接字组权限、监护程序映像、私有进程命名空间和任务归属。个人 Docker、Podman 仅以当前用户操作已委托的标准范围。自定义路径、混住任务、冻结或无法核对的上级限制均保持只读。已有线程单独绑核时保留绑定，配额能独立验证才开放。
- **个人 Podman** 允许当前用户管理器下的 `user.slice/libpod-<完整标识>.scope` 直接作为叶节点，也识别 [crun 在第二版控制组下的默认子组](https://github.com/containers/crun/blob/c5854df6fcc308c181a2381db570f953935132c3/src/libcrun/cgroup-systemd.c#L2040-L2053) `container`。使用子组时，父作用域须无进程、无线程、仅含该叶且没有正在销毁的后代。再次核对 `conmon` 和容器进程后只写该叶，其他嵌套布局保持只读。若[用户管理器](https://systemd.io/CGROUP_DELEGATION/)只委托处理器配额，仍可单独调整和撤销配额。
- **运行期撤销**。写前保存原值。提交前和读回时比对完整进程、线程、控制文件、同一启动和逐层限制。旧确认遇到任务变动即过期。重新审阅撤销允许同一容器内的正常任务进出，仍需原启动、原叶节点、未变的上级和对应写后值。每个容器保留上一次记录。内核控制文件没有条件写入接口，最后一次校验与写入之间仍可能发生外部改动。遇到不一致不重试，也不盲目覆盖第三方设置。
- **继承式核心设置**。上游 [6.18](https://github.com/torvalds/linux/blob/v6.18/kernel/cgroup/cpuset.c#L620-L632) 和 [6.19](https://github.com/torvalds/linux/blob/v6.19/kernel/cgroup/cpuset.c#L641-L652) 拒绝清空有任务的核心列表。[7.0](https://github.com/torvalds/linux/blob/v7.0/kernel/cgroup/cpuset.c#L662-L696) 的第二版控制器取消了这项限制。内核没有公布相应能力位。只读核实实际挂载、普通分区和独占状态后，仍以上游正式版 7.0 为保守下界。定制内核可能回移或撤回改动，必须复核实际写后值。不能确认时保留继承，不试写、不挪动任务。显式列表间调整与时间配额独立判断。
- **Flatpak**。按安装位置、完整引用和提交核对操作。展示静态权限和个人覆盖。权限编辑只修改选定字段，保留未知字段和[文件系统重置规则](https://github.com/flatpak/flatpak/blob/main/common/flatpak-context.c)。读回不符时仅回退仍与本次写入相符的内容。覆盖按应用标识共享，更新和移除独立确认，移除不请求删除应用数据。
- **防火墙**。分开管理开机启动、当前保护和端口规则。[firewalld](https://firewalld.org/documentation/man-pages/firewall-cmd.html) 只处理可确认的默认区域。[UFW](https://man.archlinux.org/man/ufw.8.en) 按规则内容删除。授权期间仍存在外部并发窗口，结果未知时先刷新。具体限制见[防火墙与容器服务](#34-防火墙与容器服务)。
- **会话变量**。代理与用户环境变量各有独立目录身份、文件前后内容和最近一次变更记录。保留注释与非本域变量，拒绝在两份文件之间替换目标。设置由[用户服务管理器](https://www.freedesktop.org/software/systemd/man/latest/environment.d.html)读取，当前运行的应用不随文件即时更新。 代理预览只列出受管键的增、改、删和凭据风险。保留未编辑变量的大小写和原文，避免无意增加 [curl 区分大小写的代理变量](https://everything.curl.dev/usingcurl/proxies/env.html)。
- **主窗口帮助**。Wayland 上 GTK 4.24.0 至 4.24.2 的主窗口用不接收输入的同窗标签显示文本提示。指针离开、换页、焦点变更和窗口关闭会取消相关回调。保留原控件的辅助功能说明。其他版本、独立窗口和非文本提示走原有路径。
## 15. 固件和安全设备

- 页面默认只查询总线登记信息与本地公开状态。确认后才允许启动固件或指纹服务。请求绑定到已验证身份的唯一总线名，完成后再核对所有者。服务重启、超时、截断或部分设备不可读时不推断总数。
- [fwupd](https://github.com/fwupd/fwupd/blob/main/src/org.freedesktop.fwupd.xml) 按完整设备标识查询本地升级。联网刷新元数据单独鉴权，完成后只读回仍在运行的服务。刷新不安装固件。
- [指纹设备接口](https://fprint.freedesktop.org/fprintd-dev/Device.html) 使用调用者身份获取登记摘要。两个入口共用同一后端。检查[密钥环](https://specifications.freedesktop.org/secret-service/latest/org.freedesktop.Secret.Collection.html)时使用已运行服务的唯一名称。保险箱查询默认集合，登录诊断只查询服务明确列出的登录集合，两者不能互相推断。此路径不会打开传输会话、读取凭据或解锁。硬件可见性不代表目前保存密钥的方式。

## 16. 配置编辑和撤销

- 文件编辑器和设置卡持有不可变的 `ConfigDocument`。显示差异后，保存和撤销都要核对目标、目录、文件身份、时间、权限和原始内容。重新加载前不会用磁盘的新值替换审阅时的基线。首次创建的文件与空文件分别记录。代理和会话变量沿用各自的专用记录。
- `niridesk-admin` 的文件请求只接受下表中的标识。普通用户进程在授权前验证两个版本，授权后助手从根目录逐级打开固定路径并重复验证。用户传入的路径和备份均不能决定系统写入内容。其他可读系统文件仅供预览。缺少安全的语法检查器会阻止对应文件的写入。
- [Polkit](https://polkit.pages.freedesktop.org/polkit/pkexec.1.html) 提供调用人身份。请求参数固定动作、目标、原版本、新内容摘要及随机编号。助手就绪后才经管道接收正文。撤销只提交请求，不提交旧正文。只有助手的独立记录、调用人和当前文件都匹配，才允许恢复。摘要用于识别变更，授权由 Polkit 完成。
- 每次发布前同步原文到私有日志。临时文件在同目录独占创建，使用 [Linux 原子交换或无覆盖重命名](https://man7.org/linux/man-pages/man2/rename.2.html)，回读通过才确认可撤销版本。打开的目录会被再次核对。并发变更、符号链接、额外硬链接及不能安全保留的扩展属性会阻止操作。每个目标只保留最近一次有效撤销，普通 `.bak` 归档仅供查看。授权完成后通信中断时应先读回当前文件，不能自动重试。

| 标识 | 固定文件 | 允许的内容 |
| --- | --- | --- |
| `etc.hosts` | `/etc/hosts` | 只改受管区块，保留其他行、别名和注释 |
| `etc.zram_niridesk` | `/etc/systemd/zram-generator.conf.d/50-niridesk.conf` | [压缩内存片段](https://github.com/systemd/zram-generator/blob/v1.2.1/man/zram-generator.conf.md)的受限语法。主文件和旧 `etc.zram` 记录均不能写回 |
| `etc.modules_load_niridesk` | `/etc/modules-load.d/99-niridesk-studio.conf` | 每行一个开机加载模块 |
| `etc.modprobe_blacklist_niridesk` | `/etc/modprobe.d/99-niridesk-blacklist.conf` | 仅允许 [blacklist](https://github.com/kmod-project/kmod/blob/master/man/modprobe.d.5.scd)。与加载策略共用互斥检查，新增项核对保护名单和 [内核运行信息](https://github.com/torvalds/linux/blob/master/kernel/module/procfs.c) |
| `etc.sysctl_studio` | `/etc/sysctl.d/99-niridesk-studio.conf` | 限定 `vm.swappiness`、`vm.max_map_count`、`vm.vfs_cache_pressure` 的数字范围 |
| `etc.thp_madvise` | `/etc/tmpfiles.d/99-niridesk-thp-madvise.conf` | 限定透明大页的 `enabled` 和 `defrag` 两个节点及合法模式 |
| `etc.pacman` | `/etc/pacman.conf` | 仅在 `[options]` 内设置 `Color` 和 1 到 32 个并行下载，保持其余字节 |
| `etc.bluez_experimental` | `/etc/bluetooth/main.conf` | 只调整主配置中唯一的实验接口选项，见第 25 节 |
| `etc.login_power` | `/etc/systemd/logind.conf.d/50-niridesk-power.conf` | 每次一个电源按键或合盖策略，见第 27 节 |
| `etc.scx_service_choice` | `/etc/default/scx` | 服务调度器选择，见第 28 节 |
| `etc.scx_loader_choice`、`etc.scx_loader_legacy_choice` | `/etc/scx_loader/config.toml`、`/etc/scx_loader.toml` | 只改生效的加载器配置中的受管选择 |
| `etc.camera_uvc_block` | `/etc/modprobe.d/98-niridesk-camera-block.conf` | 只允许指定的摄像头加载规则，见第 29 节 |
| `etc.locale_conf` | `/etc/locale.conf` | 只改 `LANG`，保留独立的区域格式和语言优先级 |
| `etc.vconsole` | `/etc/vconsole.conf` | 一次选择 `KEYMAP` 或 `FONT`，桌面键盘布局和其余选项保持原样 |
| `etc.live_mirrorlist` | `/etc/pacman.d/mirrorlist` | 只允许在同一连续区块启停或排序已有 HTTPS 行。保留 HTTP 行、注释、地址和分隔 |

软件包选项和镜像共用[仓库配置](https://archlinux.org/pacman/pacman.conf.5.html)解析器。主文件实际引用镜像列表时，预览、保存和撤销都绑定两份文件的版本。一次只替换选定文件。使用非标准包含关系、存在凭据或无法确认引用时禁止写入。

`live-v1` 是独立的本次启动请求，只处理表中的三个[虚拟内存参数](https://docs.kernel.org/admin-guide/sysctl/vm.html)和两个[透明大页开关](https://docs.kernel.org/admin-guide/mm/transhuge.html)。助手按组核对节点身份、支持的模式和当前值，写前保存本次启动的快照。逐项写入后回读。内核没有跨节点原子事务，遇错时只反向恢复仍符合预期的已改值。并发写入或回读异常时，刷新后以实际值为准。用户回执和助手备份都匹配才能撤销。保存启动文件不会改动当前值，其他服务的启动顺序也可能影响最终状态。

助手不执行脚本、重启交换空间、重载内核模块或触发全局参数刷新。其他独立工具的适用范围见[模块地图](FILE_MAP.md)。

## 17. 本地账户与附加组

- Studio 从后台读取本机公开的 `passwd`、`group`、`login.defs`、`shells` 和 `nsswitch.conf`。仅展示符合本地普通用户范围、可用交互式 Shell 且主组可解析的账户。远程优先、重复身份、未知策略和未安装的组均不会触发修改。[系统账户编号约定](https://github.com/systemd/systemd/blob/main/docs/UIDS-GIDS.md)
- 每次确认绑定用户名、用户编号、主组、目标组、目标编号、方向与文件版本。辅助程序从 Polkit 提供的调用者编号独立核对。禁止变更主组、移除最后一位可核实的本地管理员或由本人移除管理员资格。另一位管理员必须是发起者。锁定、到期、私有组记录不一致或无法确认的记录都会阻止操作。此检查无法证明自定义授权策略或登录栈一定允许登录。[Polkit 调用者身份](https://polkit.pages.freedesktop.org/polkit/pkexec.1.html) 和 [组管理员语义](https://man7.org/linux/man-pages/man5/gshadow.5.html)
- 组管理助手分支不接受路径，按固定参数调用系统 `gpasswd`，与文件写入助手隔离。分别核实公共组和私有组记录。该系统工具分别更新两份文件，外部管理工具不受 Studio 内部锁约束。遇到超时、部分写入或额外变化，界面要求重新读取，禁止自动重试或盲目反写。[上游实现](https://github.com/shadow-maint/shadow/blob/master/src/gpasswd.c)
- 正常完成后只保留本次会话的一条逆操作。撤销需要重新审阅、授权和读回。身份、权限或版本变化会使撤销失效。既有进程的附加组不会在此被替换。
- 登录 Shell 仅允许当前登录账户发起。助手核对本地身份、认证状态和 `/etc/shells`，要求当前与目标程序都能从系统受保护目录验证，拒绝任意命令、脚本和不可验证的包装器。通过 Polkit 驱动固定的 [`chsh`](https://github.com/util-linux/util-linux/blob/master/login-utils/chsh.c) 调用。操作后核对账户和文件版本，撤销再次复验并授权，下一次登录生效。

## 18. 桌面历史和偏好

- 对数据库、日志和共享内存文件的权限检查使用不读取内容的路径描述符。普通文件描述符的关闭可能解除同一进程其他连接的记录锁。数据库在打开和关键提交前核对路径身份与 SQLite 的移动标志。[SQLite 对 POSIX 锁的说明](https://www.sqlite.org/howtocorrupt.html#_posix_advisory_locks_canceled_by_a_separate_thread_doing_close_)
- 旧剪贴板迁移先取得写事务，由单独的只读连接执行 [SQLite 在线备份](https://www.sqlite.org/backup.html)。备份通过完整性检查后按原始文件身份无覆盖发布。上限为数据库 64 MiB、候选记录 4096 条。外置文件先发布再提交行，回收前重新取得写事务并核对引用。摘要查询在数据库内验证长度，单条数据最多 32 MiB，完整列表最多 64 MiB。
- 通知规则在一次事务中校验来源、保存上一版、写入新版本并读回。撤销与当前版本绑定，一次成功撤销会消费记录。旧 JSON 最多 512 KiB。数据库最多 512 条，每条最多 64 KiB。工作台每页 24 条。显式重载等待读取完成，连续通知共用正在进行的读取。
- Shell 将相邻且内容连续的同文件更改合并后提交给后台线程。先锁历史目录，再锁目标目录，按实际修改的字段检查原值。完整重载划分前后两组写入，并丢弃过期回调。损坏的时钟、夜灯或壁纸偏好保留当前投影。日夜计划关闭时不设定时器。
- `language.json` 只对界面语言或栏上时区做单项补丁，保留未知字段和排版。保存后通过协议 1 末尾追加的 `ReloadLanguage` 通知 Shell 读回。老版本若不支持，保留已保存状态，不发第二次写请求。主题切换不涉及语言文件。
- 系统时区按 [`localtime` 的约定](https://www.freedesktop.org/software/systemd/man/latest/localtime.html) 读取，遇到无法说明来源的自定义文件保留原状。明确操作才可激活 [timedated](https://www.freedesktop.org/software/systemd/man/latest/org.freedesktop.timedate1.html)，调用前检查唯一连接的归属。改动由系统服务授权并回读，其他管理员仍可在授权期间更改设置。当前窗口可以按原时区名撤销，文件链接形式可能不同。

## 19. 软件包配置与登录检查

- 首页和健康检查只遍历目录，默认最多四层、16,384 个目录项。未能访问或达到上限时标为部分结果。只有明确点击后才尝试读取内容。比较限定在同一挂载点内公开的、属于系统的普通文件，要求单一链接、权限 `0644`、不超过 128 KiB、2,000 行、单行 4,096 字节。受保护的认证路径在读取前拦截。遇到疑似凭据时隐藏两侧预览。这种内容筛查无法识别任意格式的秘密。
- 按 [pacman 的配置文件处理规则](https://archlinux.org/pacman/pacman.8.html) 区分候选与保留的旧版本。`.pacsave` 仅比较。`.pacnew` 只有现行文件存在、属于已审阅范围、完整保留原有每一行及顺序，且双向通过目标策略时才可增补。用户在全文视图确认后，后台重新比对两个文件，不把候选路径交给授权程序。写入内容以审阅版本为准，保留候选。撤销见[配置编辑和撤销](#16-配置编辑和撤销)。
- [PAM 规则](https://man.archlinux.org/man/pam.d.5.en)可引用其他服务，也可按条件改变执行顺序。界面区分本地明确规则、间接引用、缺失与不可判断。只读检查不解释完整认证链，不修改指纹登录策略，不代表用户登录或解锁。登录器切换限制见[安装说明](INSTALL.md)。

### 诊断摘要包

- `niridesk-ctl doctor --bundle` 和 Studio 的系统健康检查共用 `niridesk.doctor.v2`。归档和本地回执中的报告都由固定字段重新生成。保留内核主次版本、按 GiB 向上取整的内存、显卡和输出数量、合成器校验结果、受管服务状态、会话标记、桌面响应与健康检查。校验器的输出直接丢弃，桌面只取一次响应。归档排除原文、路径、登录名、窗口及软件清单、主题、连接器名称、进程号和硬件标识。系统特征组合仍可能辨认设备。
- 导出默认跳过日志。勾选统计或显式使用 `--journal-lines` 时，仅统计桌面和合成器用户服务中最近指定数量的警告及更严重事件。按 [journalctl 的字段选择约定](https://www.freedesktop.org/software/systemd/man/251/journalctl.html) 使用 `--output=cat --output-fields=PRIORITY`。只有已识别的 251 或更高版本才尝试。严格接受 0 到 4 之间单个数字加换行，失败时不改用其他输出格式。空结果表示未见可读事件，不能证明系统没有警告。
- 只在现有、属于本人的目录内创建文件。拒绝符号链接、上级跳转、可由他人写入的目标目录与已占用的名称。固定目录句柄后用同目录临时文件、同步、原子拒绝覆盖和逐字节回读发布。文件和归档内的普通文件均为 `0600`，归档统一去除用户、组名和时间。Studio 通过版本参数绑定选择的父目录，旧控制器会在写入前拒绝。仅本地交接核对路径、大小和已发布文件的身份。超时或核实失败时不自动重试或移除文件。
- 普通 `doctor` 保留本机诊断行为。独立诊断输出可能包含外部工具详情。导出回执也会显示所选路径。分享前请检查归档内容，文件未经加密。参见[排障与导出](MAINTENANCE.md#诊断摘要包)。

## 20. 输入法安装与隐私

- 输入法套装共用软件包页的预演、清单和写入锁。安装前后分开核对，不在安装成功后自动保存偏好。缺少云拼音字段时按[上游默认值](https://github.com/fcitx/fcitx5-chinese-addons/blob/master/im/pinyin/pinyin.h#L179)关闭。开启联网或切换服务时先列出接收方，撤销也要复核。
- 每份配置最多 256 KiB。确认绑定到当前文件与差异，先生成备份，再按文件写入并记录进度。中断后仅回退仍可核对的已写部分。检测到外部编辑、来源不明或权限异常时保留当前内容。 撤销前从受管字段重新生成每份文件，逐字节比对。修改默认输入法只更新所选组的 `DefaultIM`。既有顺序、未用索引、手写选项、未选中的字体和主题原样保留。
- 运行中的输入法会保存[内存中的输入法列表](https://github.com/fcitx/fcitx5/blob/master/src/lib/fcitx/inputmethodmanager.cpp)。程序运行或无法核实状态时不改列表。其它设置按变更范围向审阅时核实的同一运行实例请求重载。主题同步只更新资源，保留用户选择。

## 21. 快照与崩溃转储

- 进入存储页只查看本地工具和配置名。手动加载快照或请求升级保护时才调用 Snapper，可能激活系统服务。解析 [Snapper 的列表与状态输出](https://man.archlinux.org/man/snapper.8.en) 时同时核对配置名、卷路径、编号和原始字段。编号零表示当前系统。状态列表保留文件名中的空格，不用显示文本构造路径。
- “自动快照与保留策略”以子卷为单位。通过 Snapper 的 `ListConfigs` 读取现有选项，分别设置每小时、日、周、月、季度、年的时间线保留份数，普通与重要快照的数量范围，以及各类清理的最短保护时间。保存只把改变的白名单字段传给 `pkexec snapper -c … set-config`，随即重新核对。服务可能根据参与卷启停共用定时器。其他管理员可在授权期间改动同一字段，回执不明时先重新读取。每卷保存一份已核实的撤销记录。撤销恢复规则，无法找回已被服务清理的快照。
- “系统快照时间”控制参与时间线的所有子卷。默认、每小时、每日和每周计划只映射到 `/etc/systemd/system/snapper-timeline.timer.d/70-niridesk-time.conf`。`niridesk-admin` 在授权后复核发行版单元、覆盖片段与原件，再写入或撤销。拒绝接管未知时刻、其他定时规则和被替换的服务。保存不会启动定时器，也不会改变清理任务。已保存的时间须待系统管理器重载或重启后生效，卡片另列当前运行计划。
- 创建只对所选卷授权一次。软件更新要求配置清单中恰有一个根卷，禁止退回首项。预览时以当前账户读取该卷的快照列表。配置可见但列表无法读取时停止，不自动申请读取权限或跳过保护。授权后重新加载，要求输出的编号是新增的，卷、描述及本次随机标记均一致。Snapper 不提供横跨鉴权的配置锁，超时或回执不明时保留可能已创建的快照，先重新读取再决定。
- [快照过滤规则](https://man.archlinux.org/man/snapper.8.en)会影响差异清单。即使清单为空，也可主动选择“核对受管文件”。此时才按当前权限逐字节比较清单未列出的受管文件，包括过滤的文件。直接核对的结果独立展示，保留原生清单、计数和过滤规则。已列出的新增、删除和属性变化不能从该入口恢复。若两次核对之间原始清单出现同一路径、文件被替换或来源改变，停止恢复。
- 恢复只处理内容有变化的现存文件，限主机映射、压缩内存独立片段、虚拟内存、透明大页、模块加载和屏蔽列表。对照 [Btrfs 子卷信息](https://github.com/gregkh/linux/blob/linux-6.18.y/fs/btrfs/ioctl.c#L1922-L2023) 核对只读位和来源 UUID，两边路径都须可直接验证且文件由系统拥有、权限为 `0644`。只读字段未出现在列表里时仍检验内核状态。拒绝链接、非本卷内容、缺失文件、敏感字段和无法完整预览的差异。双向校验后，确认时重新比对来源和当前版本，复用配置编辑器的备份、发布、回读和撤销流程。不会挂载快照或调用整卷回滚。
- 崩溃转储按 [systemd 写入的文件属性](https://github.com/systemd/systemd/blob/main/src/coredump/coredump-submit.c#L222-L236) 核对调用人、进程、时间、信号和名称。助手只接受版本标识，独立重新核对目录、文件和属性，确认后移到同目录唯一临时名称，再核对文件身份并删除。竞争时尽力原位退回，原名称被占用时不覆盖，可能保留隔离文件。只删一条外部转储，无法撤销，系统日志不变。

## 22. 缓冲与音频配置

混音更新不运行外部时钟命令。用户主动读取时，先核实同一用户的本地监听器、进程和可执行文件。用只指向原套接字的文件描述符限定子进程的连接目标，避免名称替换或回退到另一台服务器。只接受一份完整的 [PipeWire 设置元数据](https://pipewire.pages.freedesktop.org/pipewire/page_man_pw-metadata_1.html)。显示配置帧数、强制值和按采样率折算的每周期时长。后者无法代表真实总延迟。

同一控制器按序执行读取、确认、回读和撤销。确认前重新核对服务实例、元数据对象、采样率、帧数和范围。只写一次 `clock.force-quantum`，再独立读取。校验不一致时提示重新读取，避免重试或盲目补写。协议不提供原子条件写入，仍可能与其他客户端同时更改。撤销仅恢复同一实例中上次已核实的覆盖值，关闭窗口后记录失效。性能模式不再联动音频。控制端的 `pipewire_quantum` 和 `ppd_profile` 未采集时返回 `null`，`requested_ppd_profile` 表示模式目标。

USB 余量、PulseAudio 缓冲下限与回声消除各自持有版本化文件、历史和确认界面。保存后等对应服务下次启动。USB 预览和确认均检查父设备总线、声卡和节点序列、固定采样率以及当前余量。规则只按字面节点名生效，硬件换代后仍需核对同名目标。诊断仅用同一服务的两次清单中间取得的 [pw-top 计数](https://github.com/PipeWire/pipewire/blob/master/src/tools/pw-top.c#L541-L554)，缺失或无法关联的读数保留为空，不参与写入判定。

## 23. 外设、电池和系统身份

后台显示只使用已经运行的 UPower 与 BlueZ。服务在读取间隙更换所有者时丢弃结果，避免激活休眠服务或混用两次枚举。按地址或稳定系统路径核对同一设备，保留无可靠关联的同名设备。内核中的 [HID 电池查询](https://github.com/torvalds/linux/blob/master/drivers/hid/hid-input.c#L410-L484) 可能在读取时与硬件通信。只有用户选择并确认后才查询该外设。系统电池路径参考 [systemd](https://github.com/systemd/systemd/blob/main/src/shared/battery-util.c#L66-L84) 与 [Waybar](https://github.com/Alexays/Waybar/blob/master/src/modules/battery.cpp#L128-L150) 对设备范围的筛选，固定由系统类链接指向的目录，再按电池类型、设备范围、总线和在位状态过滤。锁屏、登录页共用同一聚合结果。同单位按容量加权，混合单位分别折算后取平均。

Studio 启动、切换设置和自检都不枚举 `hidraw`。选择检查鼠标时才从内核读取报告描述、标识与权限，候选中可能包括键盘。只向卡片返回可关联的鼠标与访问状态。切走页面后丢弃未完成的结果，读取电量和更改设置各需单独确认。

灯光控制器的厂商和产品编号不足以证明协议。[同一编号还用于集线器](https://github.com/CalcProgrammer1/OpenRGB/blob/master/Controllers/LianLiController/LianLiControllerDetect.cpp)，因此 ENE 路径只预览。鼠标控制还要求 USB 接口、HID 应用、报告长度与打开前后的设备身份匹配。Studio 对照[设备协议](https://github.com/openrazer/openrazer/blob/master/driver/razermouse_driver.c)读取设置，再逐项确认实际值。失败时只尝试恢复仍能核实的本次修改。有歧义时要求重新读取。命令行的显式板载档位写入与 Studio 的灵敏度设置分开。

静态主机名使用 [hostname1](https://www.freedesktop.org/software/systemd/man/latest/org.freedesktop.hostname1.html) 和原连接的 Polkit 授权。确认后再次核对内核名称、静态文件、来源、名称映射与总线所有者，原生服务复核授权并写入，随后分别回读。自定义文件、临时名称、冲突映射或不支持的策略保留原状。授权和文件检查不构成跨服务的原子锁。

网络时间按 `ntp-units.d` 与本机软件包核对实际服务。启动、停止和开机设置分别确认，时间是否同步取自独立的服务读数。多个相互冲突的服务或自定义定义只读。主机名与校时各自持有窗口内的逆操作，页面重建保留已核实的结果。

## 24. 音频目标与回读

- Studio 与快捷面板共用 `AudioSnapshot`。只有通过本地套接字获取的现场快照能生成操作。刷新失败会清空目标，较早的订阅消息无法覆盖较新的命令结果。空列表和服务失联分别显示。
- 滑动、静音和路由在手势发生时记录服务及目标。后台重新读取并核实默认设备或流身份，核对失败时放弃。默认输入必须唯一且排除回放监听源。变更默认输出只提交默认设备，已有流是否跟随由会话策略决定。单独移送仅面向一条流。
- 尽量保持各声道原有音量比例，逐声道限制上限，全部为零时平衡起调。写后逐声道核对整数值，未能确认时显示最新实测值或未知状态。Pulse 协议没有原子比较并交换，最后一次读取与请求之间仍可能发生热插拔或第三方操作。默认输入静音无法阻止其他设备或独立采集路径录音。

## 25. 默认启动项与蓝牙实验接口

**默认启动项**。通过 [Boot Loader Interface](https://systemd.io/BOOT_LOADER_INTERFACE/) 把本次启动记录、固件第一启动项和实际执行路径与唯一挂载的 GPT/FAT 引导分区对应。核对 Linux Type #1 菜单、条目文件、内核和初始内存盘。GRUB 菜单、内核包名和显示标题均不提供写入依据。启动次数、一次性选择、其他策略覆盖或不明确的文件默认项会限制操作。

`boot-v1` 请求只提交操作、版本、期望值摘要、随机凭据和带时限的文件摘要。助手在授权后基于当前启动重新确定目标，备份原始选择，调用受信 `bootctl set-default`，再读固件与镜像。撤销需双方记录一致，可以恢复原有的文件默认策略。没有原子条件写入或可引导性保证。失去回读时不自动重试，不改变固件启动顺序，也不触发重启。

**蓝牙实验接口**。仅接收权限可核实且公开可读的现有文件，使用 [BlueZ 官方示例](https://github.com/bluez/bluez/blob/master/src/main.conf) 或已明确设定的布尔字段。保留其他文本、内核实验功能与配对数据。仅向已存在的系统管理器核对单元和进程。授权完成并收到助手就绪信号后再次核对，再提交内容。助手独立检查文件、单元、可执行文件和运行环境。有自定义覆盖、实际启动参数不明或身份变更时保留原状。写入与撤销均不主动启动或重启蓝牙服务。

**蓝牙连接**

- 状态栏和快捷面板只显示状态并打开 Studio。只读查询不启动 BlueZ。Studio 按[适配器](https://github.com/bluez/bluez/blob/master/doc/org.bluez.Adapter.rst)分组，核对本机总线、服务的唯一所有者、设备路径和所属适配器。同名设备和不同控制器下的同一地址都独立显示。
- 用户主动查找时独占一条临时总线连接。停止、离开或超时只结束这条连接上的扫描。候选设备须在扫描期间出现新信号，停止后仍能按身份复核，且发现记录仍在 60 秒有效期内。
- [设备配对](https://github.com/bluez/bluez/blob/master/doc/org.bluez.Device.rst)由系统处理，Studio 不记录口令。配对不会自动授予信任。调整信任和清除配对都要求先断开，清除配对单独确认且无法撤销。存在连接时禁止关闭适配器。无法排除输入设备的连接不提供主动断开。可逆操作只在重新读回、当前状态和逆向条件均满足时提供撤销。

## 26. 逐屏亮度

- Studio 按页面映射枚举设备，预览不访问硬件。只在唯一可选内屏上自动读取设置值。外接屏必须能从当前 DRM 连接器核对启用状态、完整 EDID、DDC 链接、适配器与字符设备。无法确认的连接和共用适配器不提供写入。关闭中的显卡跳过探测。设备标识只随会话传递，不记录 EDID 或序列号。
- 每次操作分别锁定对应用户的设备目录，重新匹配端点与当前设置。背光写入先核对属性描述符，权限不足时仅尝试现有登录服务的会话接口。外接屏仅调用可选的系统 `ddcutil` 访问指定总线。写后按原始量程读回。未确认时不自动重放。内核和外部工具不提供跨设备的原子比较交换，最后一次核验和实际操作之间仍有热插拔或第三方更改的窗口。
- Studio 直接提交一次设备事务，离线也可调整。页面仅保留同一连接最后一次可安全撤销的前后值。还原时当前值须等于回执，且不会主动熄屏。切换快捷键目标使用追加的协议 1 请求 `BrightnessTarget`（编号 62）。`select=true` 必须由 Shell 重新读到指定设备，`false` 只刷新同一目标，旧守护进程拒绝扩展时不回退到无目标写入。
- 亮度快捷键按原始值步进。同屏同方向输入在固定窗口合并，超时或切换设备后的待处理旧手势不再执行。入队与设备确认分开，快照的 `brightness_percent` 值大于 100 表示未知，0 仍是有效读数。快捷面板与 Studio 展示设备确认值。空闲时不轮询显示器。

## 27. 电源与唤醒

- 在性能页按需检查各项。USB 自动休眠与唤醒分别针对当前连接的 `power/control` 和 `power/wakeup`。[自动策略](https://docs.kernel.org/driver-api/usb/power-management.html)并不表示设备正在睡眠。集线器不可写，驱动没有提供属性时保留状态说明。`usb-v1` 同时核对设备地址、内核对象、属性、原值与可用的休眠计数。同一接口换上同型号设备也必须重新确认。
- [ACPI 唤醒入口](https://github.com/torvalds/linux/blob/master/drivers/acpi/proc.c) 每写一次都会翻转状态，因而只提供检查。旧版按型号或名称保存的规则保留原样。发现规则只说明文件存在，不能证明已经加载。
- `charge-v1` 仅处理可唯一识别的系统电池。检查起充点、当前模式和上下限字段。设备支持时可选 60%、80%、100%，始终高于已知起充点。撤销能还原原有非预设数值。固件可能保留设置，Studio 不创建开机重放规则。
- 这两类内核属性没有原子交换。先保存原值，授权后核对同一设备，写后重新读取。短写、拔出、固件取整或其他管理器改动使结果不确定时不自动重试。只在已确认写入、回执失败且仍为本次值时尝试补偿。恢复同样需要回读。
- 电源键和常规合盖按[配置优先级](https://www.freedesktop.org/software/systemd/man/latest/logind.conf.html)审阅，一次只改一项。保留长按、插电和接坞规则。配置与[登录服务已加载的属性](https://www.freedesktop.org/software/systemd/man/latest/org.freedesktop.login1.html)分开展示。休眠抑制、外接屏幕及供电状态都可能影响实际动作。写入不代表正在运行的服务已重新读取文件。

## 28 内核调度与文件预设

- [内核的调度扩展状态](https://docs.kernel.org/scheduler/sched-ext.html)和当前操作名来自 `/sys/kernel/sched_ext`。操作名只供展示，无法证明是哪个进程、服务或配置启动了调度器。状态不明时保留未知。选择 `scx_eevdf` 仍会使用扩展程序。
- [独立服务](https://github.com/sched-ext/scx/blob/v1.1.5/services/scx.service)与[加载器](https://github.com/sched-ext/scx-loader/tree/v1.2.0/crates/scx_loader/src)使用不同语法。安装的程序、服务定义和本地预设需一起核实。仅有厂商示例、加载器同时存在两份本地文件、额外参数或自定义程序时，保留用户配置。探测不调用调度器、不唤起服务。
- 选定一个配置文件后，只改其中一个调度器名称。授权和撤销均核对文件及其读取方，保留注释和行尾。文件修改不改变服务启用状态，不触发运行中的调度器切换。没有可信归属及逆操作时禁止热切换。

## 29 音频模式与媒体隐私

- 声卡模式的候选项、当前值、变更和回读都经过同一条音频连接。核对[声卡与可用配置](https://freedesktop.org/software/pulseaudio/doxygen/structpa__card__info.html)和设备身份，不按名称重新查找。蓝牙模式名来自音频服务，无法单凭名称证明无线链路实际协商的编码。仅在原模式仍可用、同一连接和当前值均可核实时提供撤销。切换可能中断录音和播放，恢复模式无法复原中断的流。
- 摄像头页分别显示可见视频节点、可见的进程引用、录音通道、驱动状态及规则文件。缺少权限或扫描不完整时保留未知。没有看到活动也不能证明没有采集。静音只作用于确认过的默认麦克风。摄像头规则只约束后续常规 [modprobe](https://man7.org/linux/man-pages/man5/modprobe.d.5.html) 加载，不强行卸载设备，也不保证停止拍摄。
- [Niri 共享](https://github.com/niri-wm/niri/blob/v26.04/docs/wiki/Screencasting.md)按流跟踪，按会话停止。切换或清空目标会影响**所有动态流**，包括暂停的流，固定流保持不变。按会话停止将影响其中的全部流。辅助菜单交给 Studio 显式选择，命令行也必须给出窗口编号或完整显示器名称。紧急停止逐个处理支持的会话，部分失败或仍有流时不给出全部成功的结论。
- 核对合成器连接、对应流和共享对象后再发送一次请求，并查询结果。合成器没有原子比较并执行接口，检查后仍可能发生变化。状态不明确时不重试，不自动重新公开原画面。停止共享不能证明已撤销[远程输入或其他权限](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.ScreenCast.html)。

## 30 网络与远程服务

- `net-wifi` 保留设备列表。用户明确选择一个已经连接的有线或无线接口后，分别显示本次连接、已保存配置和设备报告的服务器。即使只有一个网关也不代选。凭据、分流域和自定义传输不属于预设。版本低于 1.44、企业认证、复杂配置或身份不明确时拒绝写入。只读取公开设置，不取密钥，不发送测试域名。
- 每次提交重新核对本机系统总线、服务唯一所有者及其 UID、设备、活动连接、配置 UUID、两个版本和权限。当前连接用 [Device.Reapply](https://networkmanager.dev/docs/api/latest/gdbus-org.freedesktop.NetworkManager.Device.html) 携带应用版本并保留外部地址。保存用 [Settings.Connection.Update2](https://networkmanager.dev/docs/api/latest/gdbus-org.freedesktop.NetworkManager.Settings.Connection.html) 携带配置版本，要求落盘且禁止同步应用。两者都不主动重连。成功要回读本次写入和另一范围，撤销只保留此窗口最近一次可核验的原策略。外部改动后须重新审阅。
- [IPv4 服务器](https://networkmanager.dev/docs/api/latest/gdbus-org.freedesktop.NetworkManager.IP4Config.html) 读 `NameserverData`，按 [IPv6 接口](https://networkmanager.dev/docs/api/latest/gdbus-org.freedesktop.NetworkManager.IP6Config.html) 读 `Nameservers` 的 16 字节地址数组。空列表与无法核对分开。设备报告不能证明全机的实际解析路线或连通性。
- `net-remote` 独立显示 OpenSSH 和 Tailscale 的当前状态与开机策略。包归属、服务定义、别名和触发关系都须符合限制。普通服务、软件、定时任务与撤销均不得绕过专用审阅。开机设置保留最近一次可核验记录，运行状态撤销不能恢复已断开的会话。桌面门户只显示状态，检查共享需转到投屏管理。门户活动与否不能证明远程输入权限。
- DNS 修改和远程服务动作都要求能核实当前用户的本地图形会话，拒绝已知远程会话。停服与 DNS 修改还需核对 SSH 监听、套接字和任务数。特权服务助手就绪后再次核对会话和服务。即使 [登录会话](https://www.freedesktop.org/software/systemd/man/latest/loginctl.html) 正常，仍无法证明隧道或 [Tailscale SSH](https://tailscale.com/docs/features/tailscale-ssh) 空闲，确认界面保留中断风险。

### 本机打印队列

- `net-cups-printers` 只在用户请求后访问本机调度器。固定打开 `/run/cups/cups.sock`，核对目录、套接字与对端身份，使用当前账户的 [PeerCred](https://github.com/OpenPrinting/cups/blob/v2.4.21/scheduler/auth.c)。不读取客户端配置、凭据、设备地址或文档，不跟随重定向。仅列出归属明确的本机常设队列。实际打印机可以连接在网络上。
- 带超时的本地套接字遇到[信号中断](https://man7.org/linux/man-pages/man7/signal.7.html)仍可能返回 `EINTR`。只在同一连接续做本次未传输数据的读写，沿用原截止时间，保留已收到的字节。短写、断开或回读失败均不重发变更。
- 依据 [IPP 操作](https://www.rfc-editor.org/rfc/rfc8011.html) 和 [CUPS 扩展](https://openprinting.github.io/cups/doc/spec-ipp.html)核对队列名称、调度器编号、唯一标识、配置和状态。系统默认影响采用默认设置的账户。暂停与恢复要求队列接受作业、无待处理任务，故障停止不能视为人工暂停。助手就绪后按普通账户重新核对，管理助手独立重建请求并回读。仅保留本次窗口最近一项可核验的逆操作。原先没有默认或原目标不可用时，确认框会提示无法撤销。
- 只请求本人的未完成作业，逐条核对所属账户、队列、编号、唯一标识、提交时间和状态。取消前再次查询该作业，取消后须读到同一作业的已取消状态。作业消失无法证明已取消。调度器不提供有条件的原子提交，最终检查后仍可能有新作业或页面输出。回读异常不自动重试，取消作业无法撤销。

## 31 偏好与电源档位

- 夜灯、桌面外观和性能分别保存。每个文档保留原始字节和版本，仅替换明确变动的字段。独立历史目录先于目标目录加锁，提交时再次核对版本，写入后读回。撤销不得跨越字段归属，例如音量放大与视觉样式共用一个文件，不能相互撤销。并发编辑、非法字段、替换过的文件或目录使旧操作失效。
- Studio 和首页共用夜灯状态。调整色温或开关不重写时间表。Shell 接到 `ReloadNightLight`（请求 63）只读这一项，回执表示会话已载入，不能证明显示器生效。桌面外观使用 `ReloadAppearance`（65）传递保存版本，接收端按版本读取。跨应用发布独立于桌面偏好，指针设置沿用单独确认。
- `Performance`（64）和 `PerformanceReview`（响应 11）分别传递操作和审阅结果。Shell 在单独队列处理请求，重新核对保存版本、[电源服务](https://freedesktop-team.pages.debian.net/power-profiles-daemon/gdbus-org.freedesktop.UPower.PowerProfiles.html) 所有者、可用档位、当前值和其他应用请求。手动切换后读取系统结果和配置，核对失败时不盲目恢复。只有同一会话的证据仍有效时才能同时撤销系统档位，否则明确区分仅撤销偏好。服务未运行时不主动唤起。
- 自动游戏识别默认关闭。启用后使用当前聚焦窗口的精确应用标识、明确的游戏编号或用户规则。标识只能用于请求临时性能档，不能证明进程身份。专用连接持有 `HoldProfile`，失焦、手动覆盖、服务更换或连接断开时释放。勿扰只撤回本次自动开启且未被手动接管的部分。游戏档不会顺带修改 VRR、调度器或音频缓冲。
- 服务本身没有带版本比较的档位写入。最终核对与实际设置之间仍有竞争窗口。并发状态无法核实就报告不确定，避免第二次无条件覆盖。

## 32 处理器与显卡采样

- `/proc/stat` 按逻辑处理器编号匹配前后两帧。新上线、计数回退或上一帧缺失时先建立基线。客机时间已计入用户时间，不能重复相加。
- 栏上温度项按一轮查询共享传感器样本。先匹配名称，只读取已识别的处理器、主板和允许轮询的显卡。磁盘和未知来源只供手动检查，值缺失时不显示猜测读数。
- 桌面栏和快捷面板的常规采样只额外查询已识别的内存温度。Studio 概览只需要处理器温度。传感器目录、类型或供电状态变化时丢弃样本，真实的零度仍可显示。磁盘温度由用户在存储页选中设备后读取。
- Linux [CPUFreq](https://docs.kernel.org/admin-guide/pm/cpufreq.html) 的一次调频可能覆盖多个逻辑处理器。优先枚举 `policyN`，按实际在线成员数加权频率。没有策略目录时才读取旧式每核路径。汇总读数不能作为写入依据。在线集合变化时重建缓存。
- **调频与加速**。用户主动检查时，Studio 逐组列出 `affected_cpus` 和含离线成员的 `related_cpus`，与整机在线及在场列表交叉核对。同名驱动可以有多组。每次只审阅、授权一个字段。整机加速单独列出，有分组开关、范围不明或成员离线时禁止整机更改。
- [Intel](https://docs.kernel.org/admin-guide/pm/intel_pstate.html) 与 [AMD](https://docs.kernel.org/admin-guide/pm/amd-pstate.html) 主动调频可能随调速器切换而重写能效偏好。无法保证恢复时禁止切换。能效仅接受可原样读回的具名选项，禁止代换调速器、猜测锁定读数或覆盖动态管理。`no_turbo` 的开关极性相反，可能改变最低性能限制时也不写入。
- `cpu-v1` 不接收路径、内核命令或批量值。授权前后复核设备身份、休眠、拓扑、当前值和管理服务。系统侧串行处理，按范围独立保存 `/run/niridesk-config/cpu/` 和 `$XDG_RUNTIME_DIR/niridesk/cpu/` 回执。只有同一用户、范围、版本和操作凭据仍匹配才可撤销。内核属性不支持条件交换，外部更改与写入仍可能交错。读回不符时报告结果不确定，不盲目覆盖。
- 显卡库存、驱动读数和应用路由相互独立。只有获得读数的设备才参与主卡仪表，未采样的设备仍可供启动选择。详细规则见[显卡监控与路由](GPU_MONITORING.md)。

## 33 外观发布与恢复

- **应用配色**。Studio 按文件生成差异，分别选择单次应用或持续跟随。每项保留独立撤销记录。整份替换只用于空白或能按完整内容确认的生成文件。选择器须先核对对应色板，手动修改或移除时暂停该项跟随。安装器创建的 Niri 顶层链接需与部署清单的目标、指纹及当前身份一致。通过独立打开的真实目录复核两份已有文件，拒绝下层链接。Niri 片段还要验证实际包含它的整棵配置树。写入不向编辑器发信号，也不保证运行中的程序立即采用颜色。
- **昼夜计划**。本地时刻或日出日落计划保存在 `day-night-schedule.json`。保存时保留扩展字段和手动覆盖。请求 66 `ReloadDayNightSchedule` 分开传递版本和恢复自动切换的意图，关闭后停用计时器。旧会话无法确认新请求时提示已保存、未确认载入。
- **空闲计时**。锁屏、息屏和待机归 `power.json` 管理，三行统一提供 15、30、60 分钟、“永不休眠”和自定义。自定义接受 1 至 71582 的整数分钟，按保存后生效。只有显式选择“永不休眠”才把该项写成零。既有其他分钟数按原值显示，单行修改和撤销保留其他字段。会话按需重新注册 Wayland 空闲通知。排队成功不代表显示器或机器已执行操作。启动时配置损坏只保留十分钟锁屏的保守策略。
- **恢复默认值**。可选外观、性能、空闲计时、夜灯和桌面布局。只改已有的受管字段，保留扩展、音量放大、游戏名单、夜灯日程和设备配置等内容。布局必须能完整往返并通过片段及全树验证。按文件备份和原子替换，失败时逆序尝试恢复，跨文件仍可能中断。重新打开后只回退能核对已写版本的项目。保存不主动切换系统性能、通知或电源状态，合成器可能立即加载布局。
- **登录背景**。预览说明登录前可见。普通用户在受限的 `bubblewrap` 环境解码 PNG、JPEG 或 WebP，源文件上限 32 MiB。助手仅接收定长头和检验过的像素数据，创建公共的 `/etc/niridesk-greeter/wallpaper.bmp`。不传源路径，不覆盖第三方文件。登录器显式配置优先。指定目录没有选定图片时，继续查找该目录和系统的登录背景。仅会话锁屏会查找个人目录中的默认锁屏图片。撤销要求同一用户和版本匹配，锁屏配置独立。

## 34 防火墙与容器服务

- **防火墙**。对 firewalld 先无交互检查读取资格，再核对总线持有者、活动区域和默认区域。普通用户只看到可解析的永久端口，运行时细节由助手在授权后核对。仅在范围明确时操作。临时放行不能与已有规则重叠，撤销只适用于本次启动、同一用户、相同服务和规则集合下的最近一次放行。持久操作按端口验证，不整体重载，撤销规则后管理器可能仍保留本地区域文件。停止服务前拒绝会丢失的临时规则和无法完整比较的配置。UFW 的保护操作关联保存的启用状态，按协议、端口范围、动作和地址族复核简单规则。服务开机链接单独管理。
- **容器服务**。仅管理系统层 `docker.service`、`podman.socket`、`waydroid-container.service` 与 `libvirtd.service`。个人服务只读。启动可能唤起已有实例，启动前显示影响。开机设置独立确认并支持撤销。停止 Docker 需要确认运行中的本机服务、进程身份、套接字激活和空容器清单，连已停止的容器也计入。关闭 Podman API 套接字要求服务空闲。无法证明负载为空的安卓和虚拟机服务不提供立即停止。普通服务、定时器和启动入口也要检查关联单元，授权后再次核实。
- **并发限制**。系统服务回执绑定操作人、目标和变更后的状态。防火墙管理器、容器引擎和 systemd 无法联合锁定其他控制器。最终复核可以发现漂移，不能排除检查与执行之间的并发修改。状态不明时只刷新，不自动重复或反向执行。

## 35 桌面场景

- 首页 `home-modes` 可以预览专注、游戏、演示和节电对勿扰、侧栏、遥测、夜灯、保持唤醒和性能的影响。已有场景时先恢复或保留。未改动、状态未知与手动接管的项目分别处理。
- `DesktopMode`、命令面板和 `Scene(Open)` 只请求打开 Studio，导航意图保留 15 秒。`Scene(Inspect)` 返回 `SceneReview`。可执行的预览在 90 秒内允许一次 `Confirm`，同时复核当前状态、会话和各文件版本。新请求与回复追加在协议末尾，旧版拒绝请求、超时或中断时不能重试写入或改走离线模式。
- 只有确认私有运行目录身份且默认套接字不存在时才允许离线预览和保存本地偏好。在线确认分步登记意图和已完成项目，独立租约串行化场景，文件锁仅覆盖单次提交。部分成功保留进度，恢复时再次核对归属，避免用户手动改回相同值后丢失接管权。上一代记录仅提示，不能覆盖当前状态。
- 保持唤醒使用独立的 [logind 抑制锁](https://systemd.io/INHIBITOR_LOCKS/)。释放时只关闭场景持有的描述符，保留手动请求与锁屏策略。不能核实电源服务或存在临时游戏请求时跳过相应操作。临时资源的生存期可对照 [GameMode 客户端](https://github.com/FeralInteractive/gamemode/blob/master/lib/gamemode_client.h) 与 [Caffeine](https://github.com/eonpatapon/gnome-shell-extension-caffeine) 的实现。

## 36 跨机迁移

- Studio 的 `configs-portable-bundle` 提供导出预览、逐组导入与逐组撤销。第 2 版只生成 `niridesk-bundle.json` 与 `profiles/*.json`。六类独立偏好为外观、夜灯、性能、空闲、语言和昼夜计划。另七类是桌面、输入、布局、动画、显示配色、主题终端配色和终端设置，只修改目标机已有且结构兼容的字段。不会复制原始文件。
- 新包排除命令与快捷键、环境变量、设备标识、私人路径、经纬度、应用清单、关闭锁屏及自动性能授权。第 1 版只接受已知条目，仍通过当前字段规则，未支持的内容仅供辨认。导出使用新文件和 `0600` 权限。清单校验名称、类别、长度和 SHA-256，不能证明来源，也不加密。
- 在内存中限制压缩体积与成员大小，结合 [单流 gzip 解码](https://docs.rs/flate2/latest/flate2/bufread/struct.GzDecoder.html) 和 [tar 原始条目](https://docs.rs/tar/latest/tar/struct.Entries.html) 拒绝拼接、截断、重复名称与链接。数据永不按包内路径直接解压。预览绑定输入文件、目标目录和内容。目标变更须重新预览，单次确认只发布一项，保留本地未受管字段。
- KDL 先检查 [Niri 配置包含关系](https://github.com/YaLTeR/niri/blob/main/niri-config/src/lib.rs) 并在隔离副本验证。只允许六类偏好在缺失时新建。撤销需要目标仍符合该组提交记录，新建项可恢复到缺失。导入不自动启用跨应用配色跟随，不向会话广播刷新请求。

## 37 系统语言和文本控制台

“系统语言”和“文本控制台”分别按需检查。系统默认语言来自 [glibc 已安装语言清单](https://github.com/bminor/glibc/blob/master/locale/programs/locale.c)，显示时兼容 [systemd 的 UTF-8 拼写](https://github.com/systemd/systemd/blob/main/src/basic/locale-util.c)。控制台选项取自系统拥有的公开键盘布局和字体文件，同名、不可读、越界和不可信资源不会成为选项。不执行加载命令，也不尝试在授权前打开终端设备。

[系统语言文件](https://www.freedesktop.org/software/systemd/man/latest/locale.conf.html)和[控制台文件](https://www.freedesktop.org/software/systemd/man/latest/vconsole.conf.html)按原文字节定位。新值、旧值均须能核对，保留引号、注释和其他键。重复键、跨行、替换表达式和无法判定的语法禁止写入。原文模式使用同一条单项规则。撤销必须匹配最近一次写入的完整文件。授权前后及发布时都复查可用选项。该功能不更改当前桌面、不重建早期启动镜像，也不承诺覆盖个人会话或内核命令行的设置。

## 38 电池与固件平台档位

用户主动检查后才读取电池和安全可读的硬件传感器。电池按供电范围和单位分别呈现，估算依赖当时负载，功率轨可能重叠，不能求和当成整机功率。旧节电规则只检查文件是否存在。

[内核平台档位接口](https://docs.kernel.org/userspace-api/sysfs-platform_profile.html)允许多控制器并存。Studio 只对独立、身份明确的控制器提供可逆预设。旧汇总节点、未知或自定义档位、隐藏选项、混淆的设备归属均只读。档位会影响散热和功耗，实际性能和跨重启保留与否由设备决定。

`profile-v1` 将单个控制器、启动与休眠状态、当前档位、选项和电源管理者绑定到同一次审阅。通过不激活服务的本机总线查询已知管理器及排队任务，遇到 [TLP](https://github.com/linrunner/TLP/blob/main/func.d/10-tlp-func-cpu)、[TuneD](https://github.com/redhat-performance/tuned/blob/master/tuned/plugins/plugin_acpi.py) 等接管或查询失败时不直接改写。前后端独立复核，回读通过才产生有效回执。内核节点无法与外部写入者互斥。其他操作可能立即改值，撤销前还要重新检查。

## 39 Niri 配置与本机快照

- 以 `config.kdl` 为入口，安装目录可以是当前用户的一层链接。核对入口与实际目录的身份，拒绝子链接、跨挂载引用和越界路径。受管编辑要求当前引用图中有对应叶文件或预留的可选文件。原文编辑器仍可用于修复未启用的文件。写入与读回都会检查安装入口和相关文件的版本。显示看护、受管编辑、主题文件和快照恢复共用对应的目录锁，避免在显示确认期间触发另一笔配置写入。
- 结构化修改和原文编辑共用审阅、暂存校验、备份和单文件撤销。布局、概览、手势、动效及输入只修改当前卡片的字段。快捷键与窗口规则一次只变更一条。恢复默认布局仅修改可明确定位的已有字段，历史记录中的逆向片段必须能重新生成整份当前文件。
- 原文编辑同时锁定修改前后的引用文件。脱离入口的文件也要单独通过校验。涉及引用、启动命令、可执行动作和锁屏执行权限时，保存与撤销均提示额外影响。有效输出规则的更改须走[显示器试用](#8-显示预览与撤销)。
- 手动备份按需收集本机配置目录下的 KDL 原文，包括未引用的文件。忽略内部链接并报告数量。单文件上限 512 KiB，总量上限 8 MiB，最多 128 份。序列化后单份记录上限 20 MiB。私有目录与文件权限分别为 `0700` 和 `0600`。手动备份可能含凭据、启动参数和硬件信息，不适合分享。旧目录式备份只展示文件清单。
- 恢复时从当前有效引用中识别可选项。仅展示和放行可逐字定位的视觉、布局、动效及输入参数。其他内容须原样保留。启动命令、环境、引用变化和无法证明安全的片段均不展示原文。生成主题和屏幕输出由各自的专用控件处理。确认只携带当前审阅中的选择，不能指定其他路径。
- 恢复多份文件之前依次构造每一步完成后的完整配置，逐步运行 Niri 校验。持锁前后复核记录、目录和当前全部引用。写入前保存旧值或原本不存在的状态，逐文件原子发布并记录读回结果。中断时保留已核实的进度，不自动重试。撤销须再次审阅，目标已被替换或尚未核实的步骤不可自动覆盖。不会主动请求重新加载，Niri 的文件监听仍可能立即应用变更。
- 将单份快照移入已删除区只改变记录状态，可以还原。手动永久删除要求该版本已经标记为已删除且再次确认，只移除这一份私有记录。
- 配置快照计划保存在 `$XDG_STATE_HOME/niridesk/snapshot-schedule.json`。默认关闭，启用后按本地时间每小时、每天或每周检查一次。每次更改从下个时段生效。正式桌面会话用目录事件和单次实时时钟等待，关闭 Studio 不影响计划。休眠期间不唤醒，登录或恢复后最多补最近一个时段。临时预览会话不执行。
- 计划与手动备份共用捕获和校验。仅比较同一安装目录的有效计划快照。启用“仅在配置有变化时创建”后，相同内容只记检查时间。按 1 至 90 份及 0 至 3650 天两道限制清理，0 天表示不限时。下次检查时超额或过期的计划快照会永久移除，至少保留最新一份。计划撤销只还原设置。手动快照、恢复前备份、已删除项和其他安装目录全部排除，点“保留”或从已删除区取回后也不再自动淘汰。早期日期目录仅显示重置清单内的文件数，忽略清单中的绝对路径。

## 40 工作区名称与外观设置

- 会话改名绑定当前套接字和工作区 ID，提交时重读原名、位置与输出，拒绝重复名称。核对回执和实际结果，单凭动作已处理无法证明名称生效。移除名称后空工作区可能消失，此时不提供对其他编号的撤销。固定名称仅编辑受管工作区文件中的目标定义，与原文编辑器共用文件历史。
- 字体与辅助功能卡先生成草稿，按目标展示当前值、拟写值和影响范围。NiriDesk 偏好、GTK 3、GTK 4、Niri 和当前用户桌面设置分别审阅。无障碍预设只填充草稿，旧的整组历史缺少来源证据，保留在原处。
- 桌面设置子进程在 GTK 启动前只处理一个固定的模式和键。父子两侧在初始化 GIO 前排除自定义配置档和不支持的后端。核验用户会话总线、当前值、继承值、显式用户值、可写状态和类型范围。桌面设置接口无法与其他应用进行原子比较写入，因此只在最后复核后提交一次。写入后同步并由新进程独立读回。状态不明时保留现场，下一步由用户重新审阅。撤销会区分显式设置和恢复继承。

## 41 网络连接与临时接入

快捷面板只展示无线状态并打开 Studio 的对应卡片。打开卡片读取 NetworkManager 的现有缓存。主动扫描、切换无线电、建立连接和改动自动连接分别发起。无线电作用于所有适配器，操作前核对受影响的网卡和活动连接。服务缺失、权限不足、远程会话或对象歧义均不能推断为已断开。

- **已有配置**。读取公开设置并绑定系统总线、服务所有者、配置对象、账号权限、版本与实际设备。自动连接使用带 `version-id` 的 [Update2](https://networkmanager.dev/docs/api/latest/gdbus-org.freedesktop.NetworkManager.Settings.Connection.html)，只改变审核过的布尔值，保留自定义字段，禁止即时重应用。已保存连接没有索取凭据和删除入口。运行态变化需要审阅后再次核对本机会话，断开前检查实时应用版本和设置，避免丢失临时网络调整。
- **接入范围**。已固定的无线配置核对原始网络名、接入点地址、无线设备和加密方式。未固定的配置允许系统选择接入点，即使只看到一个候选也须单独同意漫游。建立连接后，实际接入点必须属于审阅时的候选集合。再次连接和撤销需要重新同意，之前的选择不延续。驱动可能限制[接入点锁定](https://networkmanager.dev/docs/api/latest/settings-802-11-wireless.html)，成功回读只证明当次观察到的关联。
- **临时接入**。仅在可排除已有同名配置时使用 [AddAndActivateConnection2](https://networkmanager.dev/docs/api/latest/gdbus-org.freedesktop.NetworkManager.html)，限定当前账号、接口和接入点，禁用自动连接。只接受 `volatile`，失败不会退回持久配置。服务可能在运行目录生成临时记录，必须同时验证位置、标志、所有权和活动对象。只有本次连接的精确凭证才能审阅撤销，断开后由服务回收。
- **临时密码**。密码只在审阅窗口和短生命周期的请求内使用。公开设置仅标记不保存密码。需要认证时在同一私有连接注册短期 [SecretAgent](https://networkmanager.dev/docs/api/latest/gdbus-org.freedesktop.NetworkManager.SecretAgent.html)，匹配唯一发件人、目的地址、新返回的配置路径与实时公开设置，限一次应答。拒绝重新索取、未选连接和不匹配的设备。切页、取消或失效清空输入，提交后不写入日志、参数、历史或状态文件。其他服务和驱动持有的内存不在本程序的擦除范围内。
- **隧道与状态**。插件隧道要求唯一已连接的基础网卡及已就绪的插件状态。WireGuard 独立核对软件设备、活动对象与应用版本。接口统计只读内核公开网络属性，不请求私钥、预共享密钥或节点表。接口已启用不代表握手成功或外网可达。
- **回读与撤销**。服务在认证期间可能更新配置版本。提交前一律精确比较。收到明确的激活应答后，针对可核对实时设置的认证连接，仅允许版本递增一次。须复核原对象、公开设置、返回的活动路径、其他链路和设备，连续两次取证一致才显示版本变化。撤销使用当前版本和本次活动对象，重新审阅断开，不重放旧设置。只在状态切换中重读，绝不重发写请求。

## 系统盘清理

- “存储、服务与日志”中先检查容量，再单独预览旧包或日志。每项独立确认与授权。预览两分钟内有效，改变保留选项、切换页面或发现文件已变都会使旧确认失效。根挂载与候选目录按挂载编号和文件系统核对。[挂载表的设备号](https://github.com/torvalds/linux/blob/master/fs/proc_namespace.c)来自超级块，[Btrfs 的文件属性](https://github.com/torvalds/linux/blob/master/fs/btrfs/inode.c)可以使用子卷设备号，故另核实描述符的文件系统类型。拒绝其他分区、只读位置、目录链接和不可信的路径。
- [paccache](https://man.archlinux.org/man/paccache.8.en) 试算每包保留最近 2、3 或 5 版，执行时限定缓存目录和已确认的软件包名。只对本机持久日志目录使用 [journalctl](https://www.freedesktop.org/software/systemd/man/latest/journalctl.html) 的 7、30 或 90 天归档清理，不主动轮转活动日志。日志预览展示归档总量，无法预报实际可释放空间。
- 两种工具均在授权后再次计算规则，因此等待期间新符合条件的文件也可能被永久清理。回执只核实预览内已消失的文件，快照和打开的文件可能继续占用空间。该卡不卸载软件、不检查个人回收站、不删除系统快照。

## 磁盘健康和开机挂载

- 挂载检查只读本地配置、内核表和本地设备别名的链接文本。优先核对原始挂载点、来源、文件系统、子卷和明确指定的运行标志。另行比较交换设备与优先级。无法唯一对应时显示不确定。禁止通过打开目标或解析网络路径补全结果。
- 显示和序列化只使用筛选后的字段。远程来源、凭据路径、任意参数值和未知选项均不进入卡片。挂载点、本地设备标签和交换文件名仍可能含有个人信息。
- 刷新磁盘清单只读内核缓存的基本属性。读取温度和健康记录可能唤醒设备，需要确认所选磁盘。前后核对设备号、节点和内核磁盘序号，设备变化时舍弃结果。工具缺失或权限不足时保留可用项目，不提升权限。

- 挂载清单只读当前命名空间的内核表。查看容量时以文件描述符固定目标，核对挂载标识和设备号后查询。系统盘按实际占用统计，预留块不能算成已用空间。Studio 启动和性能页不主动采集磁盘温度。未知芯片由用户指定后单次读取。
- 用户点选移动分区后才联系本机磁盘服务。设备号、分区标识、服务所有者和挂载点均需一致。拒绝多重挂载、系统托管或归属不明的目标。只读和读写分开确认，要求禁用执行、设备文件和提权位。核对内核实际标志后再报告结果。卸载既不强制关闭占用进程，也不代表整盘可以拔出。

## 个人缓存和回收站

- 打开 Studio 或切换页面不会扫描这两处目录。点击检查后，后台仅核对 [XDG 缩略图](https://specifications.freedesktop.org/thumbnail/latest/directory.html) 的标准目录、文件名和文件头，或[个人回收站](https://specifications.freedesktop.org/trash/latest/)中带有效恢复记录的项目。原始路径只用于检查元数据格式，不访问、显示或保存。回收站默认不勾选，目录内有一项无法安全处理就跳过整个目录。
- 文件描述符固定根目录，逐层拒绝软链接、跨挂载、归属异常、共享可写目录、特殊文件和多重硬链接。清单限制为十万条、三十二层，名称和恢复记录各限 8 MiB。超限时停止检查。翻页只创建当前页的控件，界面名称不参与后端寻址。
- 提交时先锁定同类操作，复核完整清单后仅处理本次选择。每次移除前以随机同级名称暂存，并再次核对文件身份。先删除内容，最后移除对应恢复信息，遇到冲突立即停止。目录只允许空目录删除。统计为已处理项目数，文件大小不能代表磁盘实际释放量。
- 永久删除无法撤销。目录锁无法约束其他文件管理器，最终核对和删除也无法合成一个系统调用。并发写入、掉电或强制退出可能留下部分目录、孤立记录或 `.niridesk-clean-*` 暂存项。恢复原名时不覆盖后来写入的文件，任何残留都不自动重试。

## Studio 演示截图

- 导出进程使用默认状态，保持只读，跳过会话数据加载和常规后台探针。界面标题标明演示。整机总览改为展示入口，实际使用时的系统读取在后台完成，并核对当前页面代次。
- 按语言依次访问 11 页及另外三个音频子页。每步等待新的绘制内容并检查页面、语言和子页映射，超时不复用旧帧。主线程只负责窗口与渲染，后台编码并收集有上限的整组文件。单张限 16 MiB，整组限 64 MiB。
- 目标必须归本人所有，拒绝组或其他用户可写的目录、上级路径和软链接。缺少的子目录按 `0700` 创建，图片使用 `0600`。写前只检查名称占用，单张原子发布且禁止覆盖。遇到冲突只尝试撤回本批仍未变化的文件。断电或并发改动可能留下部分文件，未核对完成时返回非零。

## 单窗口截图

- `Alt+Print` 或“当前窗口”截取焦点窗口。`Ctrl+Alt+Print` 或“选择窗口”让 Niri 返回点击目标的编号，等待上限 75 秒。Studio 会拒绝选回自己。按 `Esc` 取消时保留现有文件与剪贴板。
- 截图程序核对 Niri IPC 与 Wayland 连接的进程身份，再以外部顶层窗口标识请求单帧捕获。窗口同名、被盖住或切换焦点都不改变目标。身份不符、目标消失或用户取消时直接停止。缺少独立窗口捕获协议时，仅在允许复制且合成器支持指定编号与输出路径时使用兼容命令。仅保存时不能借道剪贴板。合成器对敏感内容的遮蔽仍然有效。
- Studio 依据结构化回执验证新建图片的身份、文件版本和真实尺寸。窗口截图没有桌面坐标矩形。录屏的系统选择器与此过程独立。

## 录制来源和保存凭据

Studio 通过 Shell 查询录制状态，启动时同时带上刚才读到的会话标识和设置文件修订值。停止只核对会话，录制途中修改首选项不会让停止失效。旧命令仍保留自己的入口。新版请求被拒绝、超时或连接断开时先重新查询，绝不补发一次切换。二进制请求沿用协议 1，录屏和壁纸请求分别追加在原有边栏消息之后。协议顺序由 [固定编号测试](../crates/niridesk-ipc/src/tests/protocol/reviewed_media.rs) 约束。

| 用户选择 | 启动条件 | 失去来源时的处理 |
| --- | --- | --- |
| 屏幕或指定显示器 | 选定唯一输出并固定 Wayland 全局对象。多屏且无法确定焦点时必须明确选屏 | 已拔出、同名重接或尺寸变化时不提交新画面 |
| 单个窗口 | 通过系统共享选择器请求一个窗口，只接受单条明确标为窗口的流 | 取消、类型不符或无法读取时中止，禁止改用屏幕区域 |
| 系统选择器 | 核实门户进程、请求对象、会话及获准的单条流 | 授权结束或服务更换时停止，之后的帧不再接收 |

只使用授权返回的 PipeWire 连接。能获取流序列号时同时限定序列号，禁止自动重连和换源。录制端支持可映射的原始像素缓冲，逐帧核对格式、步长、长度和裁切范围。只有设备缓冲而无法安全映射时停止。已开始的录制可以封装有效片段，未取得授权帧时不会发布空文件。

检查命令只报告候选编码器。实际录制才用同尺寸空白帧试硬件编码，不带入麦克风、桌面声音或用户像素。休眠渲染节点不参与探测。无法确认唯一的 NVIDIA 设备时避免按默认设备号试录。候选失败后按同一设备的编码顺序尝试，最后检查软件编码器。窗口、会话或屏幕在试编码期间发生变化时重新核验。

受管启动参数携带已核对的目标目录设备号和索引节点号，旧程序应在解析时拒绝该参数。子进程在授权、首帧传输和最终封装时分别处理取消、断开和失败。编码器只接收已固定的文件描述符。首次发送完整帧后回应就绪，退出成功且视频轨尺寸、帧数、采样范围通过核验后才独占发布。控制器再次核对文件身份、目录和长度才显示保存成功。并发同名文件和软链接均保留。异常退出时文件可能已发布而回执未送达，此时显示未确认，禁止再次覆盖。

Studio 默认只在当前页面显示结果，用户可分别复制文字和条码，或者在本次面板中开启自动复制。组合识别只需框选一次，同时识别到两种结果时按文字、换行、条码的顺序一次交接。关闭自动复制时始终要求助手接受 `--no-copy-text`，不支持时停止。独立命令行保留默认复制行为，显式指定 `--copy` 时优先复制图片。

识字和二维码扫描使用有上限的匿名文件。复制时等接收工具读完输入，再保留剪贴板所有者。终端隐藏已识别的无线网络凭据，显式请求的 JSON 仍可包含原文。二维码内容仅作为文本展示和复制。

## 托盘条目和菜单归属

- 托盘注册允许同一程序用两条连接完成注册和图标导出。后台核实进程身份、总线名称的实际所有者和对象路径，注册期间再次核实。所有者更换时清理旧预约。只接收匹配发送者与路径的通知。
- 同一连接和路径的多个别名只在 Shell 显示时去重，公开注册表保持原样。Stage 拿到短的独立标识，Shell 保存每次登记的对象映射。排序、长公共前缀和同名重注册不会把旧点击解释为另一个对象。GTK 菜单读回时还要核对触发本次操作的窗口和请求。关闭、重新请求、热拔插和对象失效都使迟到回调作废。
- 独立菜单、图标菜单和投屏菜单共享退场规则。取消旧请求不会替新请求清理窗口，旧请求失败也不会补发点击。

## 壁纸编辑与多屏交接

1. Studio 保存一份带修订值的原文和独立草稿。收藏、筛选和播放偏好合并短时连续修改，分屏配置要经用户确认。后台按字段校验并写入，保留其他字段、未知扩展和未改动的原文。撤销检查上次写入的字段是否仍然匹配。仅恢复壁纸库时不切换播放。
2. Shell 串行处理重放、偏好、选图、下一张和分屏布局。提交时重读状态和合成器的完整屏幕列表。核实的是准确媒体路径或唯一目录项，不用名称、预览图或另一块屏幕代替。只在收到有效呈现回执后确认选图和播放列表进度。已保存但未收到显示确认时可重新应用。
3. 多屏候选逐个准备图像或视频帧，保留之前的渲染状态。等待目标屏幕回执，失败或取消时撤回候选。重新接入只恢复已确认的选择范围，不能借热插拔切换媒体或推进播放列表。离线规则保留。显示器回执只能证明合成器处理了提交。
4. 受管播放器通过内核进程描述符识别持有者。持有进程退出后撤回未完成的候选，保留最后画面，释放解码器和音轨。冻结时改变屏幕比例，原纹理等比居中，剩余区域填充背景色。需要补边时，下一次切换跳过一次交叉淡化。新控制者需重新提交媒体才能恢复播放。无法核验所有者时不接管独立播放器。
