# NiriDesk · 验证门禁与压测规范 (Validation)

## 1. 自动化验证矩阵 (`./check.sh`)

NiriDesk 采用多层确定性验证门禁，所有检查均可在不干扰宿主正式桌面会话的前提下独立执行：

| 验证命令 | 覆盖范围与门禁标准 |
| :--- | :--- |
| `./check.sh --config` | 检查 Niri 主配置、预览、登录界面和无私有硬件文件的暂存环境。检查快捷键冲突、配置隔离、图层规则、引导与软件包清单、路径和显卡路由。执行 Bash 语法与 ShellCheck 检查，审计 Rust 源码边界和活跃文档引用。 |
| `./check.sh --tests` | 用 `tools/check-dependencies.sh` 检查运行时与构建依赖，并用合法、越界和畸形输入验证解析器，运行工作区 Clippy（`-D warnings`）和全部离线测试。工作区测试与自检中 GLib 严重错误会使进程失败。随后根据锁文件重新构建 Release，用反例夹具和 `tools/check-linkage.sh` 检查 12 个二进制，再运行 11 个 `--self-test`。Studio 自检要求图形会话。出现 `[SKIP]` 时需要在嵌套会话补跑，不能计为完整通过。 |
| `./check.sh` (`all`) | 执行上面两组检查，再核对宿主运行工具、Arch 软件包和录屏门户。若检测到活跃 Niri 会话，额外检查服务与 Shell 通信。仅用于已部署的环境。 |

### 隔离环境与复验范围

#### 配置迁移和桌面维护

- `cargo test --offline --locked -p niridesk-sys --lib -- kdl_snapshot preference_document::snapshots snapper_policy snapper_time system_cleanup storage_drives` 覆盖本地计划、旧重置清单与挂载边界。配置快照另在隔离根验证真实分钟触发，监听启动后保存计划，关闭编辑器，等待下个时段并核实仅增加一份，撤销后不再创建。
- `cargo test --offline --locked -p niridesk-config -- snapper_time` 对照管理员助手的日历语法、受管文件和来源检查。单卷策略只在模拟 Snapper 总线上提交。测试全局时刻时使用隔离根和模拟授权，核实取消、外部变更与首次创建撤销，不启动系统服务。
- 在独立挂载和 PID 命名空间生成合成软件包与已归档日志，模拟授权后调用发行版清理工具。核对预览过期、取消、其他磁盘、保留数量、活动日志和另一机器的目录。授权期间再增加旧归档，回执只能计算预览内的文件。真实用户环境只做只读预览。
- 在私有 Wayland 会话重叠两个同名纯色窗口，另设遮挡层和受保护窗口。分别检查 `Alt+Print`、`Ctrl+Alt+Print`、选择窗口按钮、取消和超时。核对整窗颜色与尺寸、剪贴板、文件身份及受保护内容的遮蔽。电源面板展开三组自定义选项，仅在临时状态文件中核实保存和撤销。
- `./packaging/tests/control.sh` 模拟连续升级和安装，核对两列旧清单转换、历史备份、原有链接和未登记文件。实际切换前单独备份正在使用的程序与用户状态，数据库使用一致性副本。

- 默认壁纸在私有显示环境运行 `cargo test --offline --locked -p niridesk-sys -p niridesk-shell --lib -- default_stage:: default_handoff:: backend::wallpaper:: default_backdrop:: --test-threads=1 --nocapture`。确认出现 `DEFAULT_BACKDROP_VERIFIED` 和 `WALLPAPER_REPLY_VERIFIED`。另在双屏隔离桌面检查空白账户首启的背景层数量、切换图片、播放视频和 Stage 退场。显式选择的媒体以各自的回退策略为准。 对照视频被拒且无预览、缓存文件移除、连续选择后旧回复迟到、渲染端断开的反馈。提前拒绝时核实原画面和已保存的选择。
- 受管视频运行 `cargo test --offline --locked -p niridesk-wallpaperd -p niridesk-sys -p niridesk-ipc -p niridesk-protocol --lib -- managed:: wallpaperd_e2e:: wallpaper::tests::peer:: wallpaper_result:: --test-threads=1`。模拟断线、过期、少一块屏幕及旧版本。私有双输出桌面另查每屏媒体路径、实际解码尺寸、已提交版本及选择文件，包含首次损坏、替换失败、同文件重选、全局视频转静图和损坏偏好。仅计图层无法发现空屏。 额外验证手工进程不被接管、Shell 异常退出后原播放器能按新版本交接。
- GTK 背景在支持图层协议的私有双输出会话运行 `cargo test --offline --locked -p niridesk-shell --lib -- surfaces::wallpaper::surface::outputs:: default_backdrop:: backend::wallpaper::prepare:: --test-threads=1 --nocapture`。检查 `WALLPAPER_OUTPUTS_VERIFIED 2`、`WALLPAPER_PREVIEW_VERIFIED` 和每屏图层的实际缓冲。核对损坏首选、同路径文件变更、重新接入和零输出恢复。无图形环境的成功退出无法替代这些检查。
- 同一私有会话中对 Shell **整个测试进程**分别设置 `RUST_TEST_THREADS=1`、`2`、`5`，运行 `G_DEBUG=fatal-criticals cargo test --locked --offline -p niridesk-shell --lib -- --nocapture`。三轮都应得到 `WALLPAPER_OUTPUTS_VERIFIED 2`，并在结束后恢复原有图层。只测背景模块发现不了前面用例遗留的窗口。
- 在私有 D-Bus、离线 Arch 双输出虚拟机里用 Niri 的输出和图层列表对照 Stage 的 `Ping`。先检查默认、跟随、全屏复制三种放置策略，再隐藏、旋转、改变分数缩放、依次断开两屏并接回。每次核对进程、连接器、逻辑尺寸、缩放、壁纸和侧栏数量。用虚拟鼠标核对不同屏幕上的时钟、启动器、滚轮和右键动作。让出背景时另测重复请求、过期图片路径及旧版显式清屏。
- 同一环境下用 PipeWire 空输出接收校准噪声和静音样本。有效声音触发绘帧，持续静音、减少动态效果、隐藏侧栏均无额外绘帧。主屏、副屏、播放结束、隐藏、全断开及恢复后，分别等待稳定再取样。七段各 3 秒的样本中，`/proc/<pid>/stat` 用户态和内核态计时均无增加，Wayland 未新增帧回调。240 轮切换及边界检查共核对 993 个状态。以上为虚拟 KMS 和软件渲染实测，未覆盖物理多显卡、混合刷新率及显示器休眠。
- 回调生命周期另用 `cargo test --locked --offline -p niridesk-stage retiring_and_replacing_a_view` 复验。用同一双屏负载在预热后和反复换屏后采集存活对象，核对客户端回调是否随轮数增加。驻留内存还包含分配器的空闲页与文件映射，单凭这个指标无法判断回调是否泄漏。

- 全局搜索运行 `cargo test --offline --locked -p niridesk-studio --lib -- search_jump:: window::ctrl_k_jump:: search_rows:: --test-threads=1 --nocapture`。双语控件测试仅在隔离的 Broadway 显示中执行，分别核对 `JUMP_GTK_VERIFIED ZhCn`、`JUMP_GTK_VERIFIED EnUs` 和 `BROWSER_INPUT_VERIFIED`。用两万条合成启动器核对前缀、结果上限与未知名称，另查同名、同标识替换和大小写差异。另在无网 Wayland 测试窗口重放快速输入后回车、方向键、鼠标选择和退出，核对旧行失效、焦点、软件分栏和主题预设未误触。精选商店和安卓列表另用只读样本检查输入后立即回车、刷新前切页、回到页面和清空时关窗。

Shell 守护进程的独立集成测试用 `gtk4-broadwayd` 建立本地 Unix 图形连接和单独的无激活总线，检查两种编码、服务注册、托盘、通知和退出清理。即使没有继承显示也运行这些测试。Wayland 图层和虚拟输入另按第 2 节验证。

- 任务管理器运行 `cargo test --offline --locked -p niridesk-studio -p niridesk-sys --lib -- task_manager:: task_manager_tree:: process_tree:: process_ctrl::`。在隔离桌面用带有合成参数的测试进程观察文件打开次数。核对启动、离开页面和重新进入时的采样差异，按编号可检索，按参数不应命中。查看、收起、刷新和切页后复核参数是否已清空。另用新建的网络命名空间、重复文件描述符和未归属套接字复验端点。检查空命令行、权限拒绝和重读前后身份替换。
- 调度与确认运行 `cargo test --offline --locked -p niridesk-process`。在隔离图形会话里检查临时进程退出、同号更换程序、重新建页、取消和重复点击，确认旧按钮不再生效。只在一次性系统中使用测试账户和临时进程核对授权、拒绝、进程变化与旧助手，确认回读的线程集合和优先级。 使用真实指针点击滚动后的菜单，确认提示与取消按钮均可见。核对默认回车、退出键、点外部及重开后触发旧按钮均无副作用，明确确认只发送一次。
- 对两种语言实测平铺列表、组内分页、所有可见组同时展开、编号直达与旧按钮。分别构造同名用户服务、跨目录容器、无法读取的归属和混合进程树。仅在一次性系统上用临时账户测试进程号复用、确认期间迁移、组内成员退出与分批失败。检查已完成、已退出和未完成数量。
- 用 `cargo test --offline --locked -p niridesk-sys -p niridesk-shell -p niridesk-stage --lib -- fdinfo:: gpu_sampler:: process_results:: process_records:: telemetry_cells::` 核对预算、坏计数、休眠、缺值和真零。检查命令面板只展示本次检索的结果。用 `cargo test --offline --locked -p niridesk-ctl actions::dispatch::tests` 核对同一失败的中英文与结构化输出。
- 快捷键解析测试 `parses_packaged_keybindings_recursively_without_a_live_session` 用私有文件复现分布式配置。分别在普通检出及组可写归档中运行，确认归档模式不会传递给测试目录。再把一份实际引用的文件设为组可写，解析必须拒绝。
- 存储检查用 `cargo test --offline --locked -p niridesk-sys -p niridesk-studio --lib -- timers_smart:: disks_mounts::`。合成挂载表覆盖叠加挂载、子卷、交换优先级、凭据隐藏和不可读文件。隔离的设备树用文件打开事件核对刷新清单不读取序列号、温度和固件。确认框默认取消。没有用真实磁盘验证唤醒行为。
- 分区容量与移动介质运行 `cargo test --offline --locked -p niridesk-sys -p niridesk-studio --lib -- storage_drives:: disks_mounts:: hwmon_usb_power::`。私有总线另查单个卷的请求和拒绝条件。模拟传感器树核对启动、切页和自检时没有读取磁盘、未知芯片或休眠显卡动态数据。在一次性虚拟机中以普通用户通过真实 UDisks2 挂载虚拟 USB 卷，对照内核挂载标识、容量、读写模式和 `nosuid,nodev,noexec`。先卸载再用相同卷标与 UUID 重插，旧请求必须失效。Arch 默认内核、Zen 和长期支持内核分别覆盖整盘或分区，默认内核另测策略拒绝和 `fstab` 已接管的卷。
- 运行 `cargo test --locked --offline -p niridesk-sys --lib -- hardware::sensor_source:: hardware::temperatures::`。使用临时目录中的类链接，确认采样可以识别两条内存温度，未打开磁盘读数和设备标识。模拟目录解析短暂冲突，核对最多四次尝试，越界、拒绝访问、失效路径与链接环均只尝试一次。
- 栏上温度使用 `cargo test --offline --locked -p niridesk-sys -p niridesk-studio --lib -- rail_layout:: rail_modules_ui::`。在无宿主磁盘的虚拟机中同时加载模拟主板温度和空白 NVMe 控制器。用 inotify 核对三个重叠查询只读取一次主板传感器且不访问磁盘温度，再主动读取一次磁盘温度证明监听有效。
- 常规遥测用 `cargo test --offline --locked -p niridesk-sys --lib -- hardware::temperatures::` 检查温度和传感器换号。在默认、Zen 和 LTS 内核的隔离来宾中并列放置虚拟内存传感器和空白磁盘，分别在内存传感器插入及移除后采样。核对实际打开的属性，常规采样应跳过磁盘温度与型号。再用存储页的查询路径读取所选设备，验证仍能获得温度。
- 在构建发行版后运行 `./tools/check-studio-gallery.sh`。需要普通用户、可用的用户命名空间、`bubblewrap`、`dbus-run-session`、`gtk4-broadwayd` 和 `pngfix`。虚拟显示刻意不接入浏览器，验证慢绘制下 28 张不同的中英文页面、解码、权限、特殊路径、同名冲突和父目录软链接。可选的 `inotifywait` 监听 11 个模拟输入，缺少时只核对写前写后的内容。另在私有 Wayland 会话复验。该测试只检查指定样例，无法保证任意桌面环境都没有额外标识。
- 侧栏运行 `./tools/check-studio-rail.sh`。普通用户在独立的 Broadway 会话验证中英文位置和模块选择、保留离线屏幕、排序、状态项间隔、撤销、外部冲突与未提交草稿。桌面未连接时，重新应用不能再写文件。
- 用两个虚拟输出启动独立 Niri 会话。对照合成器图层与 `InspectRailPlacement`，依次核验默认、双屏、撤销、两次切换焦点、固定副屏、断开和接回。停用光学舞台后确认备用侧栏接管，重启桌面后再查已保存位置。对两份配置分别提交过期版本并确认拒绝，损坏布局不得获得成功回执。
- 缓存检查运行 `cargo test --offline --locked -p niridesk-sys -p niridesk-studio --lib -- user_caches:: cleaner_card::`。用 `./tools/check-studio-cleanup.sh` 在独立主目录和两层用户命名空间中启动真实界面。与截图检查共用图形环境，自动构建时还需要 `jq`。中英文分别核对空选择、跨页勾选、取消、文件增补、切页失效和删除结果。绑定挂载与父目录设备号相同，哨兵文件及其恢复记录须保留。仅在这些一次性目录中验证删除。
- 打印测试用 `cargo test --offline --locked -p niridesk-config -p niridesk-sys -p niridesk-studio --lib -- cups:: cups_printers:: cups_printers_ui:: cups_administration_`。界面测试需隔离图形服务。传输测试覆盖连续信号中断、超时、短写与断开，确认不重发变更。合成套接字覆盖错误身份、重定向、截断、重复目标、权限拒绝、取消后消失和撤销失效。真实调度器另在无网卡、无磁盘、无共享目录的内存来宾复验。仅使用两个指向 `/dev/null` 的虚拟队列和两个临时普通账户，通过 `Create-Job` 创建挂起空记录，不发送文档。核对默认切换、暂停恢复、授权等待中新增作业、本人取消与他人作业保留。来宾由管理员模拟授权后的助手调用，未覆盖真实授权弹窗。
- 本机快照、显示与字段编辑运行 `cargo test --offline --locked -p niridesk-sys --lib -- niri:: system_ops::config_manager:: theme_publication:: workspaces_config:: desktop_appearance::`。复核同目标链接重建、父目录替换、活动引用漂移、部分完成、旧记录只读以及屏幕撤销重放。用隔离的实际 Niri 套接字验证会话改名、大小写冲突、预览后改名和撤销。
- Studio 运行 `cargo test --offline --locked -p niridesk-studio --lib -- backup_reset:: monitors_canvas:: appearance:: named_workspaces_ui:: desktop_settings::`。另在空白主目录、隔离网络与独立用户总线内仅允许启动测试用 dconf 服务。真实设置逐项检查写入、独立进程读回、外部改写、显式默认值与撤销继承，错误总线、非持久后端与自定义配置档须安全拒绝。禁止使用日常会话做写入测试。
- 受管表单与原文编辑运行 `cargo test --offline --locked -p niridesk-sys --lib -- niri:: window_rules:: kdl_and_prefs:: factory_reset::`，界面运行 `cargo test --offline --locked -p niridesk-studio --lib -- niri_settings:: notifications_keybinds:: config_editor:: monitors_canvas::`。检查单项回放、引用更换、危险动作确认、命令参数隐藏和撤销失效。
- 在隔离的 Niri 与空白主目录中，用单个虚拟输出试用缩放。检查取消、10 秒无应答、第二个控制器改值、确认与撤销。已有配置须保留原始字节并通过无警告检查。原本缺失的可选文件须在撤销后保持缺失，此时 Niri 可能记录可选文件未找到的警告。这一轮单列，不能计入无警告结果。物理热插拔和多屏位移仍需独立验证。

- `--config` 在私有目录运行 `packaging/tests/{control,bootstrap,release}.sh`，用替身模拟提权、登录器和防火墙。覆盖同名文件和链接、旧清单、竞态编辑、部分回退、无依赖时的拒绝路径、现有仓库与服务保持不变、未激活的设备及内存示例、发布标签和归档摘要。部署夹具还复现渲染预览输入突变、校验失败，以及保存相同内容和时间戳的新文件。真实授权、激活与重启须在可丢弃系统单独验收。
- `--config` 还运行 `tools/lib/check-render-guard.sh`。合成显卡路径和用户配置配合真实 Niri 校验，覆盖旧块迁移、手写保护、逐字节换行、摘要、同时间戳编辑、两次交换前后的并发保存和信号中断。该夹具只在临时树内写入。
- 系统配置助手的独立集成测试需普通用户可创建用户命名空间、安装 `unshare` 与 `chroot`，并允许在 Cargo 目标目录执行程序并在临时目录写入用户扩展属性。运行 `cargo test --offline --locked -p niridesk-config --test admin_namespace -- --ignored --nocapture`。该项需单独确认 `4 passed`，不计入默认门禁。它通过匿名管道调用真实助手，在空白模拟根目录校验各受管文件的读回、撤销、旧请求、调用人变化、管道中断、镜像与主文件的交叉变更、内核模块占用及伪造的内核节点。转储用例模拟同名替换、取消、重放及其他用户的记录，只允许删除一条匹配的合成文件。调度器另测三种现有路径，覆盖读取程序或配置变化后的拒绝与原文还原。测试不使用真实 Polkit 或主机 `/etc`。
- 快照回归用 `cargo test --offline --locked -p niridesk-sys -- snapper_coredump repo_upgrade::upgrade` 检查配置、回执、只读标志、路径和逆向预览。额外验收在无网络、无宿主盘映射的临时虚拟机完成，未加入必备依赖。使用 Snapper 0.13.2 与模拟服务的真实输出，搭配内存盘 Btrfs 的可写源卷、只读子快照和另一来源的对照卷。普通用户应能看到合法主机映射的双向差异，拒绝可写副本、无关来源、链接、缺失文件、可执行文件和不安全目录。Arch 7.3.11、Zen 7.3.11、LTS 6.18.71 分别验证。该项不验证真实授权、启动菜单、系统更新或宿主写入。
- 另在断网的内存盘来宾中运行正式快照服务与本地签名软件源。使用隔离的授权规则检查快照列表无权限、预览后撤权、拒绝创建和创建后拒绝升级。允许时核对根快照编号、全量升级、单文件恢复与撤销，软件包保留升级后的版本。规则模拟不覆盖交互式密码输入。
- 单独验证等长且修改时间一致、或被自定义规则过滤的配置。直接核对应保留原始清单，并支持复查、恢复和撤销。拒绝无权读取、隐藏链接、原生清单已列出的权限变化或删除，以及预览前后被同内容新文件替换的目标。独立图形会话验证原生清单为空时双语入口仍可见。
- 电源回归用 `cargo test --locked --offline -p niridesk-config -- usb:: charge:: login_power::` 以及 `cargo test --locked --offline -p niridesk-sys -p niridesk-studio --lib -- hardware_control::charge:: hardware_control::usb_autosuspend:: wakeup_sources:: login_power:: hwmon_usb_power::`。运行属性另用 `NIRIDESK_PRIVATE_LOGIN_TEST=1 dbus-run-session -- cargo test -p niridesk-sys --offline --locked --lib private_login_power_properties -- --ignored` 在私有总线检查服务被替换。
- 电源集成只在无宿主盘和网络的临时虚拟机中进行。两台相同的虚拟 USB 设备验证按连接读写、撤销、授权时原口替换和无关设备不变。模拟内核电池验证起充点、恢复非预设值、外设电池除外及固件返回第三值时不重试。登录服务片段核对逐字节恢复，不实际休眠。该虚拟机和驱动不随程序分发。
- 音频测试用 `cargo test --offline --locked -p niridesk-sys -p niridesk-studio -- audio:: audio_guard audio_capture`。图形测试使用私有总线与隔离图形服务。另在无网络、无宿主音频设备的内存来宾启动 PipeWire，以 44.1 kHz、64 至 1024 帧范围、256 帧配置核对自动、强制、撤销。第二个客户端改变覆盖值时，旧确认必须被拒绝。用合成清单覆盖设备编号复用、错误总线、计数缺失和配置文件替换。
- 默认启动项与蓝牙测试使用 `cargo test --offline --locked -p niridesk-config -p niridesk-sys -p niridesk-studio -- boot:: bootloader_snapper:: boot_kernels:: bluez_experimental:: bluez:: polkit::config::`。仅在私有会话中用 `NIRIDESK_PRIVATE_PERIPHERAL_TEST=1 dbus-run-session -- cargo test --offline --locked -p niridesk-sys --lib -- private_bluez_manager_getunit_and_exact_execstart_wire --ignored` 验证总线契约。
- 引导实测使用无网络 QEMU、一次性 OVMF 变量副本、空白虚拟磁盘与两个独立内核。访客在 GPT/FAT 上创建两个 Linux Type #1 条目，以普通身份读取，模拟授权后的助手执行。核实选择、重放拒绝、撤销回文件默认值、再次设置及下一次开机实际内核。只在访客中操作固件，不接入物理块设备。此项独立于默认门禁。
- 音频路由可用 `cargo test --offline --locked -p niridesk-sys --lib -- audio::routing::` 检查。覆盖默认目标失效、冒用流编号、监听源、回读不符及平均值相同的声道错配。另在无网络、无实体声卡的独立虚拟机中用 PipeWire 的 Pulse 服务验证跟随默认输出、保留单独路由及仅监听源。
- 媒体审阅使用 `cargo test --offline --locked -p niridesk-sys --lib -- niri::cast_review:: media_privacy:: audio_profiles::cards::` 和 `cargo test --offline --locked -p niridesk-config --bin niridesk-admin -- camera::`。模拟共享流首次取得节点、暂停、多路会话、共享对象改变、部分失败、声卡重用和手写摄像头规则。快捷面板需在无共享时切换语言，连隐藏控件及提示一起检查。
- `./tools/check-private-bus.sh` 对每组创建独立、无服务激活的 Unix 总线，核对每个指定的忽略用例都实际执行。覆盖服务所有者更替、蓝牙、登录电源、性能档位和 NetworkManager 的两个版本计数器。以普通用户运行，需要私有运行目录与 `dbus-run-session`。`./check.sh --tests` 在环境可用时自动执行。常规网络回归使用 `cargo test --offline --locked -p niridesk-sys --lib -- dbus_services::nm_settings:: net_control:: systemd_ctrl::transaction::remote::`。
- 蓝牙控制运行 `cargo test --offline --locked -p niridesk-sys -p niridesk-studio -p niridesk-shell --lib -- bluez:: bluetooth_devices:: bluetooth_tests::`。隔离来宾另用 `hci_vhci` 和 [BlueZ 的 btvirt](https://github.com/bluez/bluez/blob/master/doc/btvirt.rst) 建立两台同名适配器。普通账户对真实蓝牙服务验证逐台开关和撤销、扫描租约释放、配对后未授信、单独授信和撤销、过期的移除请求以及只清除选定一端。会话与配对确认由来宾模拟，无无线设备直通。
- 输入法运行 `cargo test --offline --locked -p niridesk-sys -p niridesk-studio --lib -- fcitx5`。检查缺省选择与组顺序分离、非连续索引、手写样式、跨进程重载、恢复记录被替换和中断后的按文件回退。
- 连接审阅运行 `cargo test --offline --locked -p niridesk-sys --lib -- nm_settings::profiles::` 和 `cargo test --offline --locked -p niridesk-studio --lib -- wifi_interfaces::`。前者的四个隔离用例由上面的脚本另跑。模拟总线核对身份、权限、版本、同名设备、一次性应答、隧道和临时配置回收。GTK 测试另在私有 Broadway 会话启用 `G_DEBUG=fatal-warnings`，验证双语审阅、取消、换页失效和密码清空。
- 桌面偏好、空闲计时、配色文件与恢复运行 `cargo test --offline --locked -p niridesk-sys --lib -- preference_document:: power_logind:: theme_publication:: factory_reset::`。专用电源总线另由 `tools/check-private-bus.sh` 覆盖旧接口、竞争请求和同会话撤销。隔离显示环境中运行 `cargo test --offline --locked -p niridesk-studio --lib -- night_rows_are_bounded performance_policy_ sync_persist::night_light:: sync_persist::appearance:: --test-threads=1 --nocapture`，确认双语宽度结果实际打印。
- 桌面场景、迁移与代理运行 `cargo test --offline --locked -p niridesk-sys --lib -- desktop_modes:: arch_mirrors_bundle:: net_advanced::`，并用 `cargo test --offline --locked -p niridesk-studio --lib -- portable_v2_carries` 检查全部公开主题在第 2 版格式下的往返。用一次性目录、合成凭据和受控安装链接验证版本替换、私有字段排除、独立撤销和中断恢复。不得拿真实备份包当测试输入。
- 语言和平台档位运行 `cargo test --offline --locked -p niridesk-config -- regional profile:: power_policy::`、`cargo test --offline --locked -p niridesk-sys --lib -- config_manager::regional power_endurance::`。在隔离显示会话执行 `cargo test --offline --locked -p niridesk-studio --lib -- locale_section::tests power_endurance_ui::tests --nocapture`，确认两次 `CONSOLE_REVIEW_MAPPED_OK`。无显示时跳过控件执行，不能据此认定已经实测。
- 虚拟机追加验收使用无网络、无宿主磁盘的一次性系统，语言包、键盘、字体和授权策略均为测试数据。核对保留区域格式和桌面键盘、卡片与原文互相撤销、授权中替换资源后拒写。缺少控制器时只读，模拟控制器记录每次写入，保存和撤销共两次。取消和授权时出现管理服务都不能新增写入。模拟验收不能证明真实固件效果。
- 代理界面额外用私有 Broadway 与空白测试目录运行 `mapped_proxy_review_cancel_save_undo_and_external_change`。验证详情不回显代理值、取消不写入、保存后可撤销、并发改动阻止旧确认。场景会话还需确认旧命令只请求导航、过期确认不能重放、手动接管后不会被恢复覆盖。
- 发布测试应覆盖首次生成、已有文件、手工改动和撤销。另用隔离的 XDG 目录、从 Git 导出的完整 Niri 目录和安装清单验证旧版默认文件。Niri、Alacritty 都须能发布、撤销并恢复原字节，单独追加一个换行后拒绝直接替换。禁止对当前桌面链接做此试验。
- 登录背景另跑 `cargo test -p niridesk-config --offline --locked --test admin_namespace isolated_admin_protocol_greeter -- --ignored`，将 `NIRIDESK_PRIVATE_GREETER_TEST_BINARY` 指向本轮隔离构建的 Studio，再运行 `cargo test -p niridesk-sys --offline --locked --lib private_greeter_decoder_ -- --ignored`。需要无特权用户命名空间和可执行的临时目录。检查像素、越界尺寸、截断文件、归属变更、撤销和第三方文件保护。
- 使用包含深浅两种个人锁屏图片的临时家目录复验 `studio_background_is_a_real_fallback_but_explicit_images_win` 和 `explicit_state_directory_does_not_inherit_personal_lock_images`。指定配置目录内的图片应按显式文件、普通背景、受管位图的顺序选择，空目录不能带入个人锁屏图片。
- 负载与电源状态运行 `cargo test --offline --locked -p niridesk-fs -p niridesk-sys -p niridesk-ctl -- runtime_power:: cpufreq:: hardware::cpu:: hardware::frequency:: hardware::gpu_ probe_topology_in`。合成在线编号空洞、共享调频域、同地址设备替换、权限不足与状态不明。`./check.sh --config` 用无写端的管道检查显卡启动分类不会读取链路与显存。Studio 的 `cockpit_card::tests::` 在私有图形会话覆盖休眠、暂停和拔除。
- 处理器调频运行 `cargo test --offline --locked -p niridesk-config -- cpu::` 和 `cargo test --offline --locked -p niridesk-sys --lib -- deep_kernel::cpu_power::`。使用模拟策略和私有日志覆盖共享成员、热插拔、能效联动、相反开关极性、撤销与回读不一致。在隔离图形会话执行 `cargo test --offline --locked -p niridesk-studio --lib -- silicon_scx::cpu:: --nocapture`，确认两种语言各出现一次 `CPU_MAPPED_GTK_COMPLETED`。无显示时跳过的控件测试不能代替实窗验证。
- Arch、Zen 与 LTS 的独立虚拟机各启动两次，使用实际 `power-profiles-daemon 0.30`、Polkit 和守护程序提供的两档回退或三档模拟驱动。验证不支持的档位不会改文件、节能切换和撤销、三个偏好交替写入后逐字节撤销，以及临时请求失焦释放和外部覆盖优先。焦点通过合成窗口记录输入，未测实体功耗或显示器色温。
- 另在 Arch、Zen 7.3.11 及 LTS 6.18.71 的一次性虚拟机中运行 NetworkManager 1.58.1、systemd 263、Polkit。两块虚拟网卡各接一个不通宿主的网段，配置同名且 UUID 不同。验证纯 IPv4、双栈、纯 IPv6 的当前应用和仅保存、过期请求、撤销与保留另一张网卡和自定义字段。登录会话由测试程序模拟。SSH 与 Tailscale 使用合成包、无监听端口的替身单元，验证启停、开机、撤销、额外任务以及授权期间出现远程会话。未测试实体网络、远端中断恢复或实际 VPN 流量。
- 同一组内核上另用 `mac80211_hwsim`、两个同名接入点、真实 NetworkManager 和仅来宾可用的 DHCP 验证开放、增强型开放、WPA2、WPA3 的临时接入。用 `iw` 核对关联的接入点，检查密码不在临时记录中、断开后记录消失。已保存的漫游连接每种内核各跑十轮，未同意时连接和撤销都被拦截。另以无外部链路的 WireGuard 虚拟接口验证创建、状态读取、断开、重新激活及撤销，默认路由配置与普通配置分开覆盖。没有测试实体射频干扰、真实对端握手、互联网连通性或其他桌面凭据代理并存。
- 亮度回归运行 `cargo test --offline --locked -p niridesk-sys -p niridesk-ipc -p niridesk-ctl -p niridesk-shell -p niridesk-studio -- brightness lighting_color:: protocol_one_legacy`。单测使用合成背光目录、显示器标识与总线，禁止访问宿主设备。下方非 Wayland 会话也应覆盖 `deck_reads_only` 和 `rail_micro_status_pills`。
- 额外在断网 QEMU 中用 Arch 与 Zen 7.3.11 的虚拟背光、模拟 I²C 适配器和实际 `ddcutil 3.0.2` 验证。普通用户恢复到 307/997 和 103/239，外部改值后拒绝旧请求，快捷键只操作指定屏幕。把目标放到第二条总线后，第一条可访问总线的传输数仍为零。未验证实体显示器、扩展坞或休眠唤醒。
- 非 Wayland 回归可在隔离的 GTK Broadway 会话中设置 `G_DEBUG=fatal-warnings` 并运行 `cargo test --offline --locked -p niridesk-shell --lib -- quick_deck::tests::media_mixer --test-threads=1`。先确认显示可用，防止无显示时跳过控件测试。实际图层生命周期仍在嵌套 Niri 中验证。
- 外设和身份检查使用 `cargo test --offline --locked -p niridesk-sys -p niridesk-rgb -p niridesk-studio -p niridesk-lock -p niridesk-greeter -- supply:: wireless_battery peripheral rgb razer power_badge media_status system_identity:: timezone_card`。合成硬件覆盖报告身份、拔插、错包、回读失败、部分撤销和混合单位。在隔离桌面用 inotify 监听模拟输入设备。首页、深跳、灯效预览和自检均不得打开报告描述符，点击检查鼠标时才读取。另测重复点击和检查中离开页面。在不连接宿主的私有会话总线上另跑 `private_peripheral_owner_is_pinned_across_replacement`，显式设置 `NIRIDESK_PRIVATE_PERIPHERAL_TEST=1` 并使用 `--ignored`。主机名与校时测试替换授权、服务及文件读数。
- 内核参数的逐项回读、条件补偿和撤销使用替身测试。隔离的 GTK 测试核对虚拟内存、透明大页、软件包与镜像控件的双语宽度、取消和销毁路径。镜像测试使用合成列表与网络结果，避免联系真实仓库。
- 相同隔离条件下运行 `cargo test --offline --locked -p niridesk-config --test accounts_namespace -- --ignored --nocapture`。此项还需要 Rust 编译器，用来在测试目录内生成受限模拟程序。单独核实 `2 passed`，覆盖越权、过期请求、重复操作、管理员保护、锁冲突、部分写入和正反向变更、仅本人可改登录 Shell 和可执行文件变化。不复制宿主账户文件，也不调用真实账户管理命令。
- 输入法测试使用合成的进程、配置和服务。重点覆盖部分安装、变更后重新计算、未同意的联网候选、进程冒充、配置换主、中断恢复和并发编辑。语言与时间测试区分栏上时钟、系统时区和网络时间服务，并验证新增请求保持现有 Bincode 编号。
- `packaging/verify-payloads.sh` 依次接受本地源码构建包与预编译包，直接读取两个 Arch 安装归档。检查路径、权限、所有者、可执行清单和非程序文件内容。编译产物还需分别经链接门禁验证。
- 在隔离总线与模拟引擎上检查安卓双总线身份、取消与失效确认、远程引擎拒绝、容器替换、Flatpak 权限读回与反向恢复、防火墙作用范围、环境文件冲突。实际点击代理停用、撤销和变量预设时，另核对原文与模式。图形测试分别覆盖嵌套 Wayland 和独立 Broadway 上的帮助提示、过期响应与窗口释放。
- 固件、指纹与密钥环用模拟总线和设备数据区分未检查、无服务、权限不足、查询中更换所有者及无更新。隔离桌面测试屏蔽宿主系统总线，禁止使用真实密钥、指纹或执行固件升级。
- 在隔离目录运行 `cargo test -p niridesk-sys --offline --lib -- pac_files pam_audit keyring_audit`，检查受保护路径和被动扫描没有文件内容打开事件。验证文本限制、内联凭据、过期候选、撤销、嵌套认证规则以及登录集合与默认集合不同的情况。
- 在隔离显示环境中运行 `cargo test -p niridesk-studio --offline --lib pacnew_audit -- --nocapture --test-threads=1`，要求两种语言均输出 `Package review` 实测宽度和 20 行。安装与打包检查还覆盖不碰认证文件、拒绝未知账户与服务、候选模板被调换、屏蔽旧策略和恢复显示管理器别名。
- 用空白的 HOME、私有 XDG 目录、独立会话总线与嵌套 Niri 运行图形检查。以较长的临时目录和 `umask 077` 再做一次无显示器的工作区测试，覆盖 Unix 地址字节预算、权限保留和无显示器时的降级。
- 运行 `cargo test --locked --offline -p niridesk-wallpaperd --bin niridesk-wallpaperd -- selftest_workspace::`，再在无桌面的私有环境运行 `niridesk-wallpaperd --self-test`。用 0700 的短运行目录和 67 字节运行目录复验，核对有无后缀的 PNG 解码、占位文件和新监听器保留、正常退出时目录清空。没有安全的运行目录或缓存时应明确失败，不写共享临时区。
- `cargo test --offline --locked -p niridesk-fs --lib sockets::workspace::` 检查多字节路径、最长可绑定地址、目录换名和替换保护。另在隔离的私有运行目录执行 `cargo test --offline --locked -p niridesk-ctl --lib monkey_and_rpc`，确认测试总线能从固定工作目录加载配置，普通客户端仍按同级地址连接。
- `cargo test --offline --locked -p niridesk-sys packages_and_virt::updates` 检查特殊路径、目录权限、符号链接、替换冲突、输出完整性与超时进程组回收。在无网、无宿主盘的临时来宾中，使用本地签名仓库和真实 `checkupdates` 验证更新前后的版本与数据库隔离。
- 本地回环网络足以运行单元测试。社区查询、安装、卸载、清理、升级、快照和鉴权失败分支使用临时目录或模拟输出。正式主机只做只读清单和试算，测试不能替代隔离系统上的真实升级与还原演练。
- 门禁以当前源码构建出的文件为准。用 `cargo tree` 检查静态 Rust 依赖，用 `readelf` 和 `ldd` 检查直接与间接动态库，用 `nm -D` 检查高版本符号。链接审计与 GTK 单语、尺寸和样式自检互补。
- 显示预览的单元测试用私有套接字模拟丢回执、热插拔、旧加载事件、失败重载和配置冲突。复验真实行为时，在空白 XDG 配置中复制受版本管理的预览树，将可选的 `conf/display-settings.kdl` 加在预览入口首行，作为嵌套 Niri 的 `config.kdl`。先核对会话总线、合成器套接字、窗口进程与目标目录均属于本次测试，再通过画布变更缩放。验证取消、关闭、暂停主进程至超时、主进程退出和并发手改均未覆盖原文件。最后确认一次保存和一次撤销，并复核文件权限、原始内容或缺失状态、实际缩放及变换。

---

### 私有工作目录

- 用独立 0700 的运行目录复验 `cargo test --locked --offline -p niridesk-fs -p niridesk-capture --lib`。预置同名旧文件、目录及软链接，核对原件身份、内容和权限，正常退出后不留下本次测试目录。
- 在无显示、无账号记录的隔离环境运行 `niridesk-capture --self-test --json`。普通用户和用户命名空间内的 root 均应在有安全运行目录或缓存时通过。两种路径都不可用时应明确拒绝写入，公共临时区保持空白。用 `cargo test --locked --offline -p niridesk-capture --lib recorder::encoder::synthetic::` 检查短片截断、伪造输出、无输入读取者及延迟退出的辅助进程。已安装 FFmpeg 时另核对真实两帧编码结果，缺失时明确跳过编码。
- 运行 `cargo test --locked --offline -p niridesk-fs -p niridesk-capture -p niridesk-sys` 检查录制目录替换、独占发布、残缺视频轨、阻塞管道和过期回执。另在私有总线与嵌套的空白 Niri 会话录制合成内容。核对开始后目标尚不可见，正常中断后生成权限为 `0600` 的可读视频，后到的同名文件保持原状。模拟编码失败、控制端关闭和启动取消，检查回执、输出与子进程清理。
- 对工作区测试使用同样的目录隔离。核验 `cargo test --offline --locked -p niridesk-ctl -- doctor::collect::system_probes::tests::` 实际执行三项。先在一次性目录模拟旧的同号进程遗留文件，退出后核对文件内容、索引节点号和修改时间。
- `cargo test --locked --offline -p niridesk-sys --lib niri::tests::query_contract::` 默认只连测试自建套接字。要复验真实协议，仅在隔离总线与独立运行目录中的嵌套 Niri 子进程里，核实目标属于该会话，再运行 `NIRIDESK_TEST_NIRI_SOCKET="$NIRI_SOCKET" cargo test --locked --offline -p niridesk-sys --lib -- --ignored --exact niri::tests::query_contract::queries_nested_niri_readonly`。应有一项通过，目标缺失或失效时必须失败。

- `cargo test --offline --locked -p niridesk-fs --lib transaction::stage::` 核对原目录挪走、父目录改成链接、同名同内容替换、输入夹入未知项、清理时新增文件和恢复时原名已被占用。正常结束应清空工作目录。冲突时停止，恢复仅使用无覆盖改名。
- `cargo test --offline --locked -p niridesk-sys --lib -- system_ops::stage:: aur_onboarding:: packages_and_virt::updates` 使用合成内容和替身命令。直接启动的普通子进程使用专属工作目录描述符。终端可能把命令转交已运行的进程，因此构建前先进入目录，核对实际工作目录的设备号、索引节点、所有者和权限。校验命令另需在返回时复核输入清单。
- 挂载用例只在隔离进程、网络、挂载与文件的一次性用户命名空间中运行。用空白的私有 `/run/k/stage-mount/{same,other,regular}/stage`，每个目录放合成文件 `owned`。在各自的 `mount` 子项依次绑定同一文件系统的另一目录、挂载独立内存文件系统、绑定另一普通文件。运行 `ND_STAGE_MOUNT_TEST=1 cargo test --offline --locked -p niridesk-fs --lib refuse_child_mounts_including_same_device_bind_mounts -- --ignored --test-threads=1`，确认均拒绝跨挂载且原件仍在。禁止在日常会话中创建这些挂载。
- 权限边界为当前用户。动态工具生成的内容只能在收尾时列清单，此前同一用户写入的额外文件无法区分来源。内核也没有按文件身份有条件删除的接口。随机私名、原件复核和空目录限制可减少竞争，不能隔离能持续改写该用户目录的进程。

### 诊断摘要包

- `cargo test --offline --locked -p niridesk-ctl --lib -- doctor::` 用虚构报告和临时目录核验字段白名单、无原文、目录被替换、重名、并发创建、权限、条目清单与非标准日志输出。
- `cargo test --offline --locked -p niridesk-studio --lib -- pacnew_audit::doctor_export:: doctor_bundle` 检查回执与目标不符、旧选择失效和双语提示。图形项需要隔离显示。实跑时加 `--nocapture`，确认两种语言均输出 `SUPPORT_GTK_COMPLETED`。
- 新旧版本交叉复验使用独立目录和无网命名空间，隔离进程、设备、总线、用户文件及日志。用合成单元和虚构校验器输出，导入 6 条虚构日志，其中 4 条命中筛选。已核实 systemd 263 仅输出 4 个优先级。检查缺省跳过、缩短样本、旧控制器拒绝新版选项、旧版解析器接受新版回执及已存在文件内容保持不变。不要用日常会话或真实日志执行交叉复验。

### 进程身份与调度

`cargo test -p niridesk-process --offline` 用临时子进程验证暂停、恢复、退出、同编号换程序、身份过期、掩码裁剪及提权预检。调度助手自检只覆盖拒绝路径。真实授权需独立的可丢弃系统环境。

交互回归须在私有 PID、挂载和网络命名空间内启动嵌套 Niri，并检查私有总线和显示套接字。仅选择该测试启动的子进程。命令面板中首次回车、切换终止方式、确认过期后首次按键都不得终止目标。再次确认普通结束后，验证子进程收到终止信号且 Shell 无严重错误。

安卓调度的隔离回归可用 `cargo test --offline -p niridesk-process -p niridesk-sys -p niridesk-studio waydroid`。验证同名宿主进程、共享应用身份、成员重用、热插拔、授权过期、计划截断、普通子进程超时回收和部分失败恢复。真实授权验收需在可丢弃的标准 Waydroid 会话分别核对应用线程、容器继承范围、取消、撤销及重启失效。不可把后者计入模拟测试。

在可丢弃来宾中，以独立测试组核对内核能否清空仍有任务的核心列表。无法清空时，旧客户端绕过界面也不得改变容器继承状态。分别核对指定列表之间的切换与撤销、单应用选择全部允许核心及撤销，确认监控组和上级范围未变。合成安卓负载只验证内核和授权路径，需与真实安卓会话分开报告。

### 单应用控制

- 单应用门户测试分别筛选 `flatpak_containers::flatpak::portal::` 与 `app_controls::portal::`。隔离图形会话核对中英文、初始未选择、切换清空、双入口忙态、只读项、取消与撤销到允许时再次确认。搜索分别覆盖 `audio-privacy-shield` 与 `pkg-browser`。
- `private_portal_session` 只在无网络、无服务目录的临时总线上显式运行，使用独立的 `nd-portal-test.` 前缀运行目录及合成服务。检查未激活、版本降级、同一应用、唯一所有者、权限拒绝、审阅过期、最后一次读取时退出、写入后失联和无重试。
- Arch、Zen 7.3.11 与 LTS 6.18.71 的隔离虚拟机不挂载宿主目录，不接网卡或实体设备。在内存盘中使用已核验发行版签名的 Flatpak 1.18.6 和 OSTree 2026.6 建立本地仓库。以普通用户访问 1.22.2 版桌面门户提供的 PermissionStore v2。每种内核分别验证个人与系统单独安装、未启动不唤醒、缺失记录只读、两个设备的双向更改和撤销、拒绝旧审阅与后加的同名桌面覆盖。再分别安装第二分支和同一提交的另一范围副本，均须拒绝。旁侧合成记录不变。样本不含可运行的应用，未测试实际门户授权或采集。

- `cargo test -p niridesk-sys --offline --lib -- app_preferences apps_and_store::instances desktop_launch apps_and_store::tests::launch_spec flatpak_containers` 覆盖文件冲突、原始字节保留、假窗口与消息丢失、字面参数、核心裁剪和子进程回收。只对测试启动的进程执行调度操作。
- `cargo test -p niridesk-studio --offline --lib -- app_controls applications gaming_affinity packages_security::installed_autostart` 检查异步读写时序、索引和分页、编辑器与自启状态。
- `cargo test -p niridesk-sys -p niridesk-studio --offline --locked --lib -- removal::desktop::store:: app_store::manage:: packages_security::catalog_sync::` 检查包内入口、重名、遮蔽和旧请求。额外图形验证在无网络的用户与挂载命名空间中使用临时软件包数据库，只允许 `pacman -Qql --` 和 `pacman -Qqo --`。核对双语界面、建卡零查询、多入口明确选择、无入口仍保留卸载、切页与重新选择、文件及归属变化时拒绝打开。禁止启动应用或提权。
- `cargo test -p niridesk-sys --offline --lib -- autostart::desktop_entries:: desktop_scanner::current:: managed_file::tests::` 覆盖同名不同命令、子目录与链接优先级、字段码、同步后来源变化、撤销重新显露系统规则和旧记录限制。另测启动器条件变化、终端与总线激活拒绝、独立登录项确认及参数隐私。用隔离的 `HOME`、XDG 目录和可执行样例检查 `systemd-xdg-autostart-generator` 输出。验证 `OnlyShowIn` 和 `NotShowIn` 对应的条件、`X-systemd-skip` 跳过、`TryExec` 依赖消失时不生成单元及撤销后文件消失。只读取生成文本，不启动服务。
- 图形回归在隔离的 XDG、网络、挂载、PID 和总线中进行。构造多页测试入口及带匹配身份的测试窗口，从两页交叉保存和撤销，比较原始文件、窗口编号与各线程允许核心。外部修改后撤销须拒绝覆盖。分别检查 Esc、切换焦点、请求关闭、保留保存提示、冷启动和可选工具缺失。设置 `G_DEBUG=fatal-warnings`。

### 服务管理

运行 `cargo test --locked --offline -p niridesk-sys -p niridesk-studio --lib -- systemd_ctrl:: hardware_control::maintenance:: zram_maint:: timers_smart::tests::timers:: systemd_journal:: removal::desktop:: systemd_units:: timers_panel:: journal_logs::`。使用模拟管理器和私有目录覆盖范围切换、别名与运行身份变化、补充配置权限、触发目标、自启链接、取消和跨窗口撤销冲突。图形回归还要实际映射服务与日志页面，验证关闭或改筛选后旧结果不会回流。
- `cargo test --locked --offline -p niridesk-config -- services::` 检查助手请求、单元和链接校验、过期、重复提交和执行后的未知结果。验证跨授权期间的软件包、启动器、服务和定时任务替换，必须拒绝旧确认，不能更改原撤销记录。
- 隔离虚拟机用独立的系统和用户管理器验证容器服务。已覆盖 Docker、Podman 套接字、Waydroid 和 libvirt 的合成单元、开机设置与恢复、关联套接字阻止停机以及授权期间出现负载。模拟接口不能证明真实容器可用，验收时不要启停宿主的工作负载。
- 容器调度分别运行 `cargo test --offline --locked -p niridesk-config container_cpu`、`cargo test --offline --locked -p niridesk-sys scheduling` 和独立显示会话下的 `cargo test --offline --locked -p niridesk-studio live_containers_card::scheduling`。隔离来宾用真实 cgroup v2、进程命名空间和 Polkit 配合合成引擎与监护程序，验证单叶写入、继承与周期恢复、授权取消、页面离开、混住、同名跨引擎、错误标识、进程与线程进出、外部变更和重建后的撤销拒绝。检查其他容器、父层和引擎调用次数。
- 真实引擎验收只在无宿主挂载、无外部网络的可丢弃来宾运行。使用签名系统包，导入只含等待程序和标记的本地镜像，启动两个禁网容器。分别在 Arch、Zen 和 LTS 内核检查清单、日志、启停、重启、旧选择拒绝、收窄和撤销。系统 Docker 覆盖两种控制组驱动及继承设置。普通用户 Podman 覆盖未委托处理器控制、仅配额、另加核心列表，以及自定义路径、额外子组和父层限额变化时的拒绝。改动前后均独立读取目标和另一容器。Podman 另核对父层和监护程序所在组。两种引擎都用中英文 Studio 按钮验证取消、核对完整标识、确认、撤销、启停及旧行失效。Docker 使用来宾内受限的 Polkit 测试规则，交互式口令验证仍待单独验收。
- 用 `cargo test --offline --locked -p niridesk-fs cpuset` 检查继承判定。在可丢弃来宾的专用测试组单独验证内核能否恢复空掩码，并与产品只读判定核对。拒绝清空时原本继承的组须维持继承，另测已配置列表和配额仍能独立调整和撤销。

隔离集成使用无网络、无宿主磁盘映射的临时虚拟机。系统和普通用户各启动独立管理器与总线，使用同名测试服务和定时器。仅授权测试用户和测试动作。验证启停、开机链接与撤销、一次性任务完成后立即回收、条件未满足、恢复运行和在授权窗口更换补充文件。核对两边进程、文件时间和链接，要求旧请求失效且无额外执行。维护测试只用临时软件包数据库和无害服务，不在宿主机触发回收或整理。交互式授权取消及真实发行版的配套单元仍需单独验收。

防火墙用隔离的 Arch、Zen 和 LTS 内核虚拟机及真实 systemd、Polkit、firewalld 和 UFW 验证。使用临时授权策略、登录会话和软件包归属样本。分别验证离线、在线永久端口和临时放行的撤销，覆盖授权时会话变化、规则漂移、重复请求、多区域、保留临时规则以及 UFW 双栈端口范围。额外限制读取权限时不得弹出认证提示或意外停服。容器单元另测套接字激活、负载不明、身份更换、开机链接和普通服务入口绕行。

### 桌面历史与选区

- 在临时状态目录检查队列满载、关闭时顺序写入、通知连续替换和写入中止。分别验证到期、主动关闭与撤销动作。对话测试只连接回环模拟服务，覆盖接收地址切换、旧历史、分页、重定向、提前取消、过长回复与保存失败。
- 在独立总线、临时运行目录和嵌套 Niri 下运行 Shell 界面测试。无图形环境时部分控件测试会跳过。以两扇隔离窗口检查原窗口粘贴、切换后不注入按键、带隐私标记的选区不进入片段、普通片段取当前选区。所有文本使用合成数据。
- 初次打开启动器时验证首个字符确实进入搜索框。检查图标解码后不改变选择，切换语言后无旧语言的隐藏提示。冷会话性能另按第 2 节记录。
- 在全新私有目录运行 `cargo test --offline -p niridesk-sys --lib db::`。用独立进程争抢写锁，在旧读者持有事务时验证在线备份包括最新已提交记录。检查错误长度、错误文件摘要、无效文本和索引计划。运行 `cargo test --offline -p niridesk-sys --lib notification_rules` 覆盖旧 JSON、删除最后一条、撤销和过期编辑。
- 在隔离图形会话运行 `cargo test --offline -p niridesk-studio notif_rules -- --nocapture` 和 `cargo test --offline -p niridesk-shell --lib solar_transition_applies_css_and_retains_geometry_contract -- --nocapture --test-threads=1`。分别核对 `RULES_GTK_COMPLETED` 与 `SHELL_SOLAR_GTK_COMPLETED`，缺少标记时不能计入界面实测。

### 截图识别与剪贴板

- 运行 `cargo test --offline --locked -p niridesk-capture`。在私有会话用临时的 `zbarimg`、`tesseract` 和 `wl-copy` 替身验证未读完输入、超时、超额输出、错误退出和子进程继续持有描述符。用真实工具扫描合成二维码，在发送程序退出后两次读取剪贴板，分别核对识别文字、图片和较长文本的完整内容。
- 在隔离桌面为剪贴板预置测试文本。分别核对识字、扫码和组合模式，自动复制关闭时保留测试文本，两个按钮仅复制各自内容。组合自动复制一次，文字在前，条码在下一行。切换模式、取消、旧助手、无回执和复制失败均不得补发采集。另用 `edit` 扫描合成二维码并检查 JSON，带 `--copy` 时粘贴得到图片。只用虚构数据，禁止将识别内容写入日志。

### 录屏控制与会话隔离

- `./tools/check-portal-recording.sh` 需普通用户、Bubblewrap、D-Bus、PipeWire、WirePlumber、含 PipeWire 插件的 GStreamer、FFmpeg 与 jq。只在一次性命名空间内启动私有门户替身和真实媒体服务，拒绝接触登录会话、摄像头、显卡与外网。未提供测试二进制时使用锁定依赖离线构建。
- 正例包括窗口、无序列号的显示器和传输期间换主。用 FFprobe 解码计数，逐帧核对缩小后的颜色、尺寸与权限。拒绝类型错配、多个来源、取消、缺少窗口类型、无效序列号和消失的目标。额外向不可用设备发送空白帧，检查软件回退。未覆盖实体显卡、实际桌面门户授权弹窗及只能导出设备缓冲的后端。

- 运行 `cargo test --offline --locked -p niridesk-shell -p niridesk-studio -p niridesk-sys --lib -- record`，覆盖断开的屏幕、旧版录制端、窗口选择能力、设置不符、过期停止请求和超时后无重试。
- 运行 `cargo test --offline --locked -p niridesk-sys -p niridesk-studio --lib -- preference_document::recording capture_record`。在私有会话中另测单独保存不开始录制、首次保存撤销后移除新文件、手写扩展和保存位置原样保留、相同正文替换后拒绝旧表单。录制期间损坏设置，核对停止仍能得到视频保存回执。
- 在无宿主桌面的嵌套 Niri 会话中，通过真实 Shell 的私有套接字执行录屏，验证启动和停止回执。录制期间手改设置，停止后核对改动仍在。插入晚到的同名文件时，拒绝确认保存。模拟选择器等待时检查其他通信仍响应，再用同一启动请求取消选择。另用命令行快捷键路径验证主动停止和退出收尾。

### 托盘与菜单

- 运行 `cargo test --offline --locked -p niridesk-sys -p niridesk-shell --lib -- sni_tray tray_requests stage_tray`。私有总线中分别让导出连接和注册连接同属一个进程、分属不同进程。核对名称转移、撤销、注册上限、错路径信号和迟到菜单。总线不可用时的跳过不能作为通过依据。
- 在隔离桌面同时展示长公共前缀图标，激活和请求菜单时核对实际接收对象。覆盖一个对象多个别名、最大合法路径、图标重排、边栏重建、键盘关闭、切换屏幕和菜单返回前更换所有者。旧请求不得补发动作。

### 分屏壁纸

- 运行 `cargo test --offline --locked -p niridesk-sys -p niridesk-shell -p niridesk-studio --lib -- wallpaper` 和 `cargo test --offline --locked -p niridesk-wallpaperd -p niridesk-ipc`。用 `./tools/check-studio-wallpaper.sh` 实测中英文控件、过期草稿、重新载入、按字段撤销和窗口销毁。
- 双输出分别使用不同颜色的视频与静图，对比播放器状态和合成器截图。提交错误拓扑、过期版本和损坏图片时保留已确认画面。拔出和接回屏幕后复核原绑定、状态文件及撤销。独立启动的播放器不能被接管。
- 在隔离的受管播放会话中延迟一块屏幕回执，结束控制进程并检查是否撤回候选、释放音轨，随后改变长宽比。测试圆环应保持近似等宽高，未变更输出无新增绘制。此项使用合成硬件和音频，不能替代实体多显卡与休眠唤醒验证。

## 2. 5 阶段确定性 Chaos Monkey 压测套件 (`niridesk-ctl monkey`)

使用 `crates/niridesk-ctl/src/monkey/` 中的确定性随机序列覆盖 Shell 的 IPC、输入、通知、剪贴板和主题切换。报告中 `peak_operation` 与 `peak_index` 指示各阶段耗时最长的操作类型和计时位置，不包含输入内容。预热独立记录，不修改测量阈值。

### 隔离执行方式

从仓库根目录以普通用户执行。需要可用的用户命名空间、私有运行目录、`bubblewrap`、`gamescope`、`niri`、`dbus-run-session`、`gdbus` 与 `jq`。这些预览工具不属于桌面运行依赖。

```bash
cargo build --offline --locked --release -p niridesk-shell -p niridesk-ctl --bins
cargo build --offline --locked --release -p niridesk-ctl --example monkey-properties
./tools/check-monkey.sh --rounds 3
```

- 脚本输出本轮 JSON，退出后清理私有目录。只接受完整五阶段、真实键盘核验、预期通知数和四个托盘项、零 GTK 与 Niri 警告及通过全部延迟、内存和描述符门槛的结果。
- [独立命名空间](https://github.com/containers/bubblewrap/blob/main/README.md)内只有只读程序与预览配置。临时家目录、无激活目录的两条总线、合盖与键盘模拟属性随会话结束。无法识别活动主显卡时不传入显卡设备。无可用渲染器时本轮未通过，不能回退到正式显示。
- 外层 Niri 使用独立的窗口后端。默认仅对这一层设置 `vblank_mode=0`，进入 Shell 前清除。用 `--outer-vsync` 对照默认帧同步，分开报告两个环境。外层等待帧提交时，内层窗口反复映射可能连续等待多个往返。任何超限仍判失败。
- 手工指定 `--dbus-address` 仅能要求已核验的同一地址。环境标志不能跳过输出和进程核验。只有显式指定 `--wayland-input` 才向合成器发送虚拟输入，完整验收脚本强制启用。

### 5 大压测阶段与验收阈值
1. **Stage 1 — 高频图层状态机、并发 RPC 洪峰与 Stage 1B 畸形帧/卡片模糊探测 (`640 × rounds + 46` 次操作)**：
   - **Stage 1A (`stage1_surfaces.rs`)**：随机化 `Open / Close / Toggle` 全部图层表面（`Launcher`, `Clipboard`, `QuickDeck`, `AiDrawer`, `Studio` 10 大控制域切换, `Notifications`, `PowerMenu`, `Osd`），叠加 8 客户端 `Bincode` + `Json` 并发突发请求，并包含 **`CastClearTarget` 与平衡的 `ToggleOverview` 往返探测**，校验收敛关闭一致性与 **`p99 < 16 ms`** 响应延迟。
   - **Stage 1B (`malformed_ipc.rs`)**：向真实 Socket 注入 **`24` 项畸形 IPC 帧头/负载探测**（截断帧头、错误魔数/版本/编码、超限长度、中途 EOF 与 Bincode/JSON 尾随垃圾字节，探后 `Ping < 16 ms`）以及 **`25` 项 `OpenStudioCard` ID 校验探测**（含 `v0.2.0` 新增 3 张卡片 `display-overview-gestures`、`display-named-workspaces`、`capture-dynamic-cast`；拒绝空串、路径穿越、Shell 元字符、NUL、大写、Unicode 与 `>64` 字符 ID）。
2. **Stage 2 — 真实 Wayland `zwp_virtual_keyboard_v1` 键盘控制门禁与 OSD/Toast 零抢焦点验证 (`320+ × rounds` 次操作)**：
   - **真实 Wayland 硬件键码门禁（嵌套 Niri 会话激活时）**：
     - 每次打开面板后在 50 ms 内通过只读 `MonkeyAction::KeyboardFocus` 核对已映射、已激活且无待切换模式的目标命名空间。未取得焦点即失败并清场，禁止对未知目标发键。模拟守护程序即使成功打开面板也不得伪造焦点。
     - 打开 `Launcher` (`Mod+Space`)，注入真实 `KEY_A`、`KEY_L`、`KEY_DOWN`、`KEY_TAB` 与渐进式双 `KEY_ESC`（首次 `Esc` 清空查询保持开启，二次 `Esc` 通过真实键盘关闭 `niridesk-omniray`）；
     - 打开 `Clipboard` (`Mod+V`)，注入真实 `KEY_DOWN`、`KEY_UP`、`KEY_ESC`，断言 `niridesk-omniray` 通过真实键盘关闭；
     - 打开 `Notifications` (`Mod+N`)，注入真实 `KEY_DOWN`、`KEY_D`（断言 `snapshot.dnd_enabled` 勿扰状态翻转）、`KEY_D`（恢复原状态）、`KEY_RIGHT`（月历日期导航）、`KEY_ESC`，断言 `niridesk-notifications` 通过真实键盘关闭；
     - 打开 `AiDrawer` (`Mod+A`)，注入真实 `KEY_ESC`，断言 `niridesk-ai` 通过帧时钟安全路径通过真实键盘关闭（零 `GDK_FRAME_PREPARING` 警告）。 再等待退场，在一次重新映射的首帧前关闭抽屉，重开相同内容并再次验证焦点与实际 Esc 关闭。
   - 叠加 `zwlr_virtual_pointer_manager_v1` 移动/点击/滚轮注入（严格按 `axis -> axis_source(Wheel) -> frame` 顺序发送，Niri 零 `AxisSource` 警告）、`InspectTree` 几何校验，以及连续 **50 次触发 `niridesk-osd` / `niridesk-toast` 断言键盘焦点零丢失**。
3. **Stage 3 — D-Bus 通知洪峰与 4 项 SNI 系统托盘注册/断连压测**：
   - 发送 **`120 × rounds` 条真实 `zbus` `org.freedesktop.Notifications.Notify` 调用**（覆盖空字符串、`>10 KB` 中日韩/Emoji/未闭合 Pango 标记、越界紧急度与异常 `Variant` 类型、`CloseNotification` 及 `NotificationsClear` 未读归零校验）。
   - **SNI 系统托盘混沌验证**：在隔离会话总线上启动 4 个独立连接，注册 4 项携带 `ARGB32` `IconPixmap` 像素数据的 `org.kde.StatusNotifierItem` + `com.canonical.dbusmenu` 对象至 `org.kde.StatusNotifierWatcher`，校验 `snapshot.tray_item_count >= 4`，随后主动断开连接并验证 `NameOwnerChanged` 将 `tray_item_count` 干净回收至基线。
4. **Stage 4 — 二进制与超大剪贴板模糊语料注入 (`56 × rounds` 次写入)**：
   - 注入 `0 B` 空负载、含 `NUL` 字节文本、非法 UTF-8 序列、截断/损坏的 PNG/WebP/JPEG 头、合法 CRC32+zlib `1×1` 与 `2×2` RGBA PNG、`2 MiB` 大文本块、重复 SHA-256 去重、`x-kde-passwordManagerHint` 隐私过滤与高频清空。
5. **Stage 5 — Spatial Glass v2 悬浮岛矩阵 (5A)、双语切换与 19 套预设 × 深浅（`38` 态）热切换门禁 (`stage5_themes_edges/`)**：
   - **Stage 5A**：交错执行 `SetRailStyle(FloatingIslands <-> UnifiedSpine)` × 四向 `SetDockEdge(Left -> Right -> Top -> Bottom -> Left)` 与 `show_telemetry` 实时切换（校验 `snapshot.rail_style`、`snapshot.rail_edge`、`mapped_surface_namespaces` 与 `0` GTK/CSS 警告）；
   - 执行 `SetLocale` (`en_US -> zh_CN`) 实时语言切换校验；
   - 遍历 `niridesk-design` 全部 **19 套 WCAG AAA 预设 × 深/浅模式（`38 × rounds` 次热切换；3 轮共 `114` 次，含新增 `dusk_material` 暮岚星蓝）**，并在基线 / Stage 5 / 终态三处经 `wait_for_reclaim_settled` 核验泄漏门禁。最新 **`I113`** 240 Hz 规范无头隔离双模压测（阈值未改）一次全绿：**`CAIRO_SOLO` `ACTUAL_MRC=0`**（**`p50=0.234ms`** / **`p95=4.957ms`** / **`p99=12.919ms`** / `max=22.289ms`，**`RSS=+588 KiB`**，`FD=+0`）；**`VulkanFirst` `ACTUAL_MRC=0`**（**`p50=0.215ms`** / **`p95=4.546ms`** / **`p99=8.211ms`** / `max=14.791ms`，**`RSS=-2,488 KiB`**，`FD=+0`）。历史 `v0.2.0` 3 轮无头隔离实测参考（`gamescope --backend headless -W 1920 -H 1080 -r 240` + `ENABLE_GAMESCOPE_WSI=0` + 嵌套 `niri/preview.kdl` + 私有 `dbus-run-session`，`seed = 0x5E1A4D1A20260100`，`3,863 ops`、`9.757 s`）：
     - **崩溃/Panic 数 = `0`**，守护进程 PID 全程不变；`Stage 1..5` 功能不变量全部 `passed = true`（含 `24/24` 畸形 IPC、`25/25` `OpenStudioCard`、`CastClearTarget`/`ToggleOverview` 与真实 Wayland 键盘门禁）；
     - **GTK CSS 解析错误/警告数 = `0`**，`Niri` 警告 = `0`，`shell_stderr_bytes = 0`；
     - **整体响应延迟**：`p50 = 0.165 ms`、`p95 = 4.487 ms`、`p99 = 7.995 ms`（**`p99 < 16 ms`**；Stage 2 `max=11.289 ms`、Stage 3 `max=8.978 ms`、Stage 4 `max=6.525 ms`）；**`prof8` 逐 RPC 画像与单次峰值说明**：全部 `SetRailStyle` / `SetDockEdge` / `SetLocale` / `ReloadTheme` / `ThemeCycleStep` / `QuickDeck` / `ThemeToggle` / `NightLightToggle` 均稳定在 **`0.9 – 4.1 ms`**；唯一超过 `50 ms` 的单次峰值（`max = 79.980 ms`）发生在 **`DesktopMode(eco)`** 重建刚 `unrealize` 的 `niridesk-osd` Vulkan swapchain 时（宿主后台 Waydroid `libili.azurlane` 仍在占用约 `65%` CPU 与 GPU 队列，未降低阈值、如实记录）；
     - **稳定态物理内存增量 `RSS delta <= +24,576 KiB`**（实测 **`+6,148 KiB`**）；
     - **文件描述符增量 `FD delta <= +4`**（实测 **`+0`**）；
     - **实机 `v0.2.0` 进程审计（`niridesk-shell` + `niridesk-stage --role full`）**：`niridesk-shell` PID `146521`（`PSS = 72.38 MiB`、`Private_Dirty = 50.83 MiB`、`dmabuf_fds = 0`、`ping = 0.119 ms`）；`niridesk-stage` PID `146547`（`PSS = 32.07 MiB`、`Private_Dirty = 21.85 MiB`、`dmabuf_fds = 5`、仅主卡 `/dev/dri/renderD129`、`0` 副卡 FD；启动期 5s `2` ticks / 稳态 `1` tick）；合并 **`PSS = 104.45 MiB`**、`Private_Dirty = 72.68 MiB`、`journalctl` 0 警告。
   - **Phase 2 Milestone 3 `niridesk-stage --role full` 隔离冒烟**：在嵌套 `niri --config niri/preview.kdl` 中验证 `role = "full"`、`swap_interval = 0`、`main_device_matches = true`、`output_scale_120 = 150`、Hash 增量 SNI 首次未命中触发 `NeedTrayIcon(target_px=26)` 与上传后二次同步 `[]` 命中、`SetWindowAdjacent(true)` 平滑收敛至 `adaptive_fade = 0.0`、`ClearWallpaper` 保持 `rail_visible = true`、`2.5s` 静置 `0` CPU ticks 及仅主卡 `/dev/dri/renderD129`（0 副卡 FD）。

---

## 3. 参考校准主机硬件实测记录 (`Linux 7.3.6-zen1-2-zen`, Niri `26.04`)

> 说明：本节仅记录项目参考校准机的实测基线，仓库默认配置与源码中均**未**写死以下任何显示器接口、PCI 槽位或型号。

- **显示器与缩放网格**：`DP-6` (`P275MV PLUS`, `3840×2160 @ 160.000Hz`, `1.25×` 逻辑视口 `3072×1728`, `/dev/i2c-29` 按需 `ddcutil` CLI VCP `0x10` 硬件调光，零 `libddcutil.so.*` 硬链接耦合)；全局模糊默认值（`niri/conf/appearance.kdl`）为 `passes 3; offset 3.5; noise 0.018; saturation 1.16`，而 Spatial Glass v2 当前预设生成的 `niri/theme/theme.kdl` 在窗口/图层规则上覆写为 **`saturation 1.18; noise 0.016`**（搭配 `xray true` 缓存与视频播放器/OBS 防闪烁 VRR 规则）。
- **双显卡拓扑**：
  - `card0` / `renderD129` (`0000:03:00.0`, `8086:e20b` **Intel Arc B580**, `xe` 驱动)：`DRM_IOCTL_XE_DEVICE_QUERY` 单次 ioctl 实测总显存 `12,809,404,416 B` (`11.93 GiB`)；`hwmon` 传感器扩展支持 `temp1..=20`（覆盖 `pkg`/`vram`/`vram_ch_0..11`），`niri-render-guard.sh` 自动守护主合成渲染节点 `/dev/dri/by-path/pci-0000:03:00.0-render`。
  - `card1` / `renderD128` (`0000:00:02.0`, `8086:7d67` **Intel Core Ultra 7 270K Plus iGPU**, `i915` 驱动)：`gpu-run --env igpu` 输出 `DRI_PRIME=pci-0000_00_02_0`；`niri msg -j {outputs,workspaces,windows}` 实测全部 Niri 26.04 JSON 负载无损反序列化。
- **锁屏安全自检**：`niridesk-lock --self-test --locale zh_CN` 与 `--locale en_US` 实测通过 `ext_session_lock_manager_v1` v1、非特权 PAM 鉴权链路、单语文案合规校验与 `dumpable=false` 内存保护，支持 `--corner-profile` 与 `--render-preview` 4K 离线预览。
- **Phase 2 Milestone 3 实机 4K@160Hz 全系统内存与 DMA-BUF 合并总账（`niridesk-shell + niridesk-stage --role full`，`niridesk-wallpaperd` 未运行）**：
  - `niridesk-shell`（`VulkanFirst` + `BalancedResident`，GTK4 5 岛与壁纸均已 `unrealize`）：`PSS = 65.47 MiB`、`Private_Dirty = 45.28 MiB`、**`DMA-BUF = 0 (0.00 MiB)`**。
  - `niridesk-stage --role full`（`niridesk-wallpaper` + `niridesk-stage-rail`，含 48 槽 HiDPI 应用/Symbolic/SNI 图标与 Niri `ext_background_effect_v1` 真实时毛玻璃）：`PSS = 32.84 MiB`、`Private_Dirty = 24.30 MiB`、`DMA-BUF = 3 (36.00 MiB)`（4K 壁纸 `32 MiB` + 单边光学 Rail `2×2 MiB`）、仅 `/dev/dri/renderD129`（0 副卡 FD）、**5 秒静置 `0` CPU ticks (`0.00%`)**。
  - **全系统合并总账**：**`PSS = 98.31 MiB`**（较 M2 `119.13 MiB` `-17.5%`）、**`Private_Dirty = 69.58 MiB`**（较 M2 `89.14 MiB` `-21.9%`）、**`DMA-BUF = 3 FDs (36.00 MiB)`**（较 M2 `8 FDs` `-62.5%`）。
- **⚠️ 未验证 / 搁置项说明（Deferred — Pending Multi-Monitor Hardware）**：
  - 参考校准机仅有单台物理显示器。输出策略和帧回调已在[双输出虚拟机](#隔离环境与复验范围)复验。物理双屏的混合刷新率、独立显卡组合和显示器休眠行为仍待验证。
