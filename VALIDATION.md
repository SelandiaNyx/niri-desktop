# NiriDesk · 验证门禁与压测规范 (Validation)

## 1. 自动化验证矩阵 (`./check.sh`)

NiriDesk 采用多层确定性验证门禁，所有检查均可在不干扰宿主正式桌面会话的前提下独立执行：

| 验证命令 | 覆盖范围与门禁标准 |
| :--- | :--- |
| `./check.sh --config` | 1. `niri validate -c niri/config.kdl`（含无机器本地文件的全新克隆暂存验证）、`niri/preview.kdl`（禁用 `recent-windows` 规避 `Mod=Alt` 下 `Alt+Tab` 冲突）、`niri/conf/{workspaces,custom-window-rules,custom-binds,local}.kdl` 与 `systemd/greetd/niri-greeter.kdl` (`exit 0`)；全部 9 项可选 `include optional=true` 隔离校验、4 份 `*.example` 模板存在与机器本地文件 git-untracked 校验（支持容器 `safe.directory` 与非 git 解压包回退）、必选 `include` 完整性与块注释感知的 `binds/*.kdl` + `custom-binds.kdl` 零重复键位校验（**155** 条顶层绑定）<br/>2. 全仓 `*.py` 扫描（强制 **0 个 Python 文件**）、**48** 个受跟踪配置/systemd/portal/脚本 Rule 1 硬编码与无效光标扫描、**5/5** Spatial Glass v2 悬浮岛命名空间与 `^niridesk-rail(-[a-z]+)?$` 对等校验、`packages.txt` ↔ `bootstrap.sh` 套装清单一致性校验，以及生产 Rust 源码永久门禁（**1,381** 个非空 `crates/*/src` `.rs` / **1,165** 生产文件：0 `todo!()` / 0 `unimplemented!()` / 0 Rule 1 硬编码；**Rule 3 永久 `<= 800` 行防回潮门禁**：**0** 个超标文件，最大 **`790`** 行；**Rule 5.1 纯 `awk` `// SAFETY:` 永久门禁**：**162** 个含 `unsafe` 文件 **0** 缺失证明）<br/>3. 主题、systemd 单元模板（含 `systemd/greetd/pam-greetd-greeter`）、`portals/niri-portals.conf` 显式固定 **`FileChooser=gtk;`**、`bootstrap.sh` 与 `packages.txt` 完整性检查；校验 `bootstrap.sh` Keyring PAM 修补器幂等性与自定义规则保留；直接 `source` `control.sh` 渲染器在包含空格、`'`、`&`、`\`、`%`、`$` 的恶意路径下验证字面替换（免疫 Bash 5.3 `patsub_replacement`），并在隔离 `0700` `XDG_RUNTIME_DIR` 临时目录执行 **`systemd-analyze --user verify`**<br/>4. 全量 **19 个** `.sh` 与 `niri/scripts/*`（含共享分类库 **`tools/lib-gpu-topology.sh`** 与 `tools/lib/*` 9 库）可执行权限、`bash -n` 语法与 `shellcheck --severity=warning`（**0 警告**）<br/>5. 无损脚本自检矩阵：`niri-render-guard.sh`、`gpu-run`、`system_optimize.sh --dry-run/--porcelain-cleanup`、`bootstrap.sh --dry-run`（`lite=60 < standard=81 < full=101`）与 `control.sh --dry-run` |
| `./check.sh --tests` | 1. `cargo clippy --workspace --all-targets --offline -- -D warnings`（**0 错误，0 警告**）<br/>2. `cargo test --workspace --offline`（全 **14 个工作区 Crate / 39 套件**：**`1,239` passed / `0` failed / `0` ignored** — 含 `niridesk-backdrop` 无头离屏渲染回归、I33 `pixbuf_rows_to_cairo_bgrx` 灰度解码及 I37 `wallpaper/` `64 MiB`/`64 MP` 与盒式模糊缓冲守卫、`niridesk-sys` Niri 26.04 投屏/命名工作区/EDID 三态、Omni-Ray 离线工具集 v3（`umask`/IPv6 CIDR/HiDPI 视口/速率换算）、I25 `net_control/` 双栈 IPv6 DNS 预设与泄漏拦截及 `fs_safe` `resolv.conf` 有界读、I26 `health_audit/gpu_vaapi.rs` 多卡优先 `render_node` 与 `i915` 省略 PSR 回归、I29 `keyring_audit/` Polkit PAM 防符号链接/`trap cleanup EXIT` 守卫、I30 `firewall_ports/` 有界 UFW 读取、Bidi 清洗与 IPv4 映射回环分类、I34 `audio/pulse_client/` `cstring_checked`/断连快速失败与 `classify_card_bus`、I35 `arch_mirrors_bundle/bundle_import/` `O_NOFOLLOW`/防 gzip 炸弹/防重复清单与 `.` 分段校验、I36 `wallpaper_engine/controller/` 锁屏与游戏智能静音不变量回归、I38 `shuffle_bag/` 跨轮严格去重与 `config_manager/validators/` NUL/内嵌引号/TOML 多行/尾换行 diff 回归、I39 `wallpaper_engine/policies/` 非有限遮挡与 `media_path` 反重复回归、I40 `deep_kernel/bootloader_snapper/` GRUB `$`/`` ` `` shell 转义、防 `..` 穿越与 Snapper Bidi 拒绝回归、I41 `dbus_services/nm_settings/` UUID/连接名校验、IPv6-only `ignore-auto-dns` 与活跃连接防误删回归、I42 `audio_guard/` Bidi/控制符清洗、有界子进程 stdout 读取与防符号链接删除回归、I20 全厂商 GPU VA-API/NVDEC 七层体检与 5 项并发 `JoinSet` 守卫校验及 I10/I11 零 TOCTOU 有界读取/防符号链接备份/TCP 回环自连接防护回归、`niridesk-ctl` `cast`/`workspace`/`overview-toggle`/`doctor --bundle`（9 文件含零隐私 `stage-snapshot.json` 与中文真实路径显示）、I31 `cli/` 非空工作区/尾随参数/`monkey-toggle-deck` 越界拒绝与单语/补全/有界读取单测及 I35 `wayland_input/` 陈旧套接字跳过/`64 KiB` 响应上限/完整按键映射与单调时钟回归、`niridesk-stage` CastPill/WebP & I23 PNG `IHDR` 炸弹拦截/Atlas 越界保护/非规范路径拦截、I24 PipeWire 安全 `spa_pod` 切片解析与零滞后环形排空、I17 次级输出 configure 门控/动态物理尺寸、I21 动态主题/非有限滑块清洗、I37 `self_test/` 有界 `4 MiB` `/proc/self/maps` 读取及 `NaN` `adaptive_fade` std140 UBO 断言、I39 `ipc_server/` 每 tick 防洪上限与慢订户驱逐及 I40 `text_atlas/` 非有限字号守卫与 `256B` UTF-8 截断单测、`niridesk-wallpaperd` EGL/RGBA8/解压炸弹预检/非阻塞目录拦截与 I28 `mpv_player/` 64 条有界条目映射单测、`niridesk-shell` URL 分离启动器参数、I15 单飞低优先级图标队列/日夜调度清理、I20 SNI 图标防路径穿越/动态搜索路径上限 32、I41 `stage_rail_bridge/icon_raster/` 复用共享路径校验/有界 `4 MiB` 零 TOCTOU 解码与 `32` 条动态搜索路径上限回归、I25 CJK/ASCII 字符公平评分/`performance.json` `fs_safe` `0o600`/离主线程图标解码及 I26 `backend/wallpaper/` 磁盘回退解析、I27 `ai_drawer/` 256 条有界回复耗时缓存与 I31 `chat_view/` 滚动夹紧/弱引用、I28 `toast/` Bidi/控制符清洗与弱引用定时器、I29 `omniray/preview_and_state/` 滚动夹紧与异步弱引用守卫、I30 `quick_deck/` 弱引用手风琴互斥与 `rail/telemetry/` `NaN`/越界温度/IPv4 清洗、I38 `quick_deck/connectivity/` Bidi/控制符清洗与 `.nd-user-content` 回归、I31 `omniray/callbacks/` OCR 单语吐司与全弱引用回调单测、I35/I37 `omniray/clipboard_ops/` 边界校验 HTML 剥离/共享 OCR 总超时预算与瞬态 `ETXTBSY` 重试回归、I36 `omniray/power_modes/` 有界 `/proc` 状态与 Bidi 清洗/字符级 CJK 公平评分回归、I32 `backend/launchers/` 可执行位校验/严格 XDG 目录解析、I32/I33 `surfaces/` 焦点与展开弱引用释放及 `pixbuf_rgba` 1/2/3/4 通道灰度/有界文件及 I40 `surfaces/wallpaper/` 有界 `64 MiB` 解码与退化视口模糊矩形回归、`niridesk-studio` I26 `boot_kernels/` 快照描述控制符清洗与 `mixer_guard/` USB DAC 摘要、I27 `themes_presets/` 非有限滑块夹紧、I28 `capture_record/` 离主线程目录回退、I29 `timers_panel/` 调度文案格式化、I32 `dynamic_remix/` 1/2/3/4 通道灰度 `Pixbuf` 解码与 `app_index/` `gpu-run` 包装剥离及 CLI 防劫持、I33 `wallpapers/` 灰度缩略图展开与输出旋转回归、I37 `hero_overview/` 有界 `/proc` 读取与 `MemFree` 回退、I38 `theme_packs_schedule/` 非有限夹紧与包名 Bidi 清洗、I39 `rail_modules_ui/`/`config_editor/save_undo/` 弱引用与目标分类、I40 `app_store/` 分类过滤与精确排序及 I41 `tunables_card/` 非有限并行下载数夹紧单测、I42 `backup_reset/snapshots_card/` 快照标签 Bidi 清洗与 `WeakSnapshotsWidgets` 回归、`niridesk-design` 19 预设/114 态 WCAG AAA 与单飞有界进程/原子 I/O 边界、I29 `tokens/` 字体与图标名防注入、I30 `stage_uniforms/` 非有限通道全路径清洗及 I31 `color_field/quantize/` 非有限色相/透明缓存降级单测及 I42 `writers/im_media_monitors/` Fcitx5 INI 注入防护与 `mpv`/字号非有限夹紧回归、`niridesk-lock` 状态文件边界降级、I22 Bidi 控制符剥离/队列满立即停机、I28 `xkb/` `fstat` 防 `SIGBUS` 回归及 I42 `state_loader/` 绝对 XDG 路径、壁纸路径防穿越、移除不可信 CWD 回退与非有限值夹紧回归、`niridesk-greeter` I22 `ZeroizeSliceGuard` 擦除、MockGreetd 套接字防符号链接/`0o600` 及 I41 `bin_app/` `64 MP` 像素上限/NUL/用户名校验回归、`niridesk-capture` I20 直连 `$NIRI_SOCKET` 快路径/越界拦截与 I23 `IHDR`/`PixbufLoader` 炸弹拦截、1 通道灰度及 OCR 令牌白名单、I27 `qr_scan/` Bidi/控制符欺骗拦截与 I34 `recorder/encoder/` 数值 `renderD` 排序/非 NVIDIA 禁用 NVENC/选项注入防护回归、`niridesk-ctl` I27 `doctor/` 数字 DRM 卡序与 D3cold 守卫单测与 `niridesk-rgb` I21 Razer 响应头匹配/DPI 档位校验及 I36 `hidraw` `O_NOFOLLOW`/字符设备拒收/有界 `report_descriptor` 单测；`ldd` 确认 `niridesk-stage` 零 GTK/MPV/glycin/gdk_pixbuf/cairo/pango，`niridesk-{lock,greeter}` 零 `libgtk-4`/`libgdk-4`/`libadwaita`，全部 9 二进制零 `libddcutil`）<br/>3. **全 8 端原生组件 `--self-test` 门禁**：`niridesk-lock`（`dumpable=false`）、`niridesk-shell`、`niridesk-wallpaperd`、**`niridesk-stage`**（**10/10** 检查，0 禁用库）、`niridesk-greeter`（`dumpable=false`）、`niridesk-capture`（**8/8** 检查）、`niridesk-rgb`（**7/7** 检查）与 `niridesk-studio`（活跃显示环境下校验 `Home` + 10 大控制域全 **23,137** 控件 / `11,770` `zh_CN` & `en_US` 单语文案、**19 预设 / 152 态**展平 CSS、`fast_init_ms = 5`、`max_domain_min_w = 706 <= 728`、`jump_cards_audited = 111`、`keybinds = 159`、`wallpapers = 586`） |
| `./check.sh` (`all`) | 串联 `--config` + `--tests` + **26 项核心运行 CLI 工具**（`ddcutil` 已改为按需可选 `[INFO]`，零 `libddcutil` 动态依赖）与 **12 个官方 Arch 运行时包** (`pacman -Q`) + 录屏门户检查 + 活跃 Niri 会话实时健康探测（`niri msg outputs`、`niridesk-niri.target`、`niridesk-shell.service` 与 `<0.5ms` `niridesk-ctl ping`） |

---

## 2. 5 阶段确定性 Chaos Monkey 压测套件 (`niridesk-ctl monkey`)

为确保 `niridesk-shell` 在高频交互、畸形 IPC 协议探测、真实 Wayland 键盘输入、系统托盘热插拔、异常剪贴板负载与 Spatial Glass v2 多段悬浮岛/四向停靠/主题热切换下零崩溃、零焦点劫持、零内存与句柄泄漏，`niridesk-ctl` 在 **`crates/niridesk-ctl/src/monkey/`（10 子模块）** 内置了基于 `Xoshiro256**` 伪随机数生成器的 5 阶段混沌压测引擎。

### 隔离执行方式（不触碰正式桌面会话）
在独立嵌套 `niri --config niri/preview.kdl` 与私有 `dbus-daemon --session` 中启动 `niridesk-shell --ephemeral --socket <temp.sock>`，随后运行：

```bash
niridesk-ctl --socket "$MONKEY_SOCK" monkey \
    --seed 0x5E1A4D1A20260100 \
    --rounds 1 \
    --dbus-address "$PRIVATE_DBUS_ADDR" \
    --wayland-input \
    --report /tmp/niridesk-monkey-report.json
```

### 5 大压测阶段与验收阈值
1. **Stage 1 — 高频图层状态机、并发 RPC 洪峰与 Stage 1B 畸形帧/卡片模糊探测 (`640 × rounds + 46` 次操作)**：
   - **Stage 1A (`stage1_surfaces.rs`)**：随机化 `Open / Close / Toggle` 全部图层表面（`Launcher`, `Clipboard`, `QuickDeck`, `AiDrawer`, `Studio` 10 大控制域切换, `Notifications`, `PowerMenu`, `Osd`），叠加 8 客户端 `Bincode` + `Json` 并发突发请求，并包含 **`CastClearTarget` 与平衡的 `ToggleOverview` 往返探测**，校验收敛关闭一致性与 **`p99 < 16 ms`** 响应延迟。
   - **Stage 1B (`malformed_ipc.rs`)**：向真实 Socket 注入 **`24` 项畸形 IPC 帧头/负载探测**（截断帧头、错误魔数/版本/编码、超限长度、中途 EOF 与 Bincode/JSON 尾随垃圾字节，探后 `Ping < 16 ms`）以及 **`25` 项 `OpenStudioCard` ID 校验探测**（含 `v0.2.0` 新增 3 张卡片 `display-overview-gestures`、`display-named-workspaces`、`capture-dynamic-cast`；拒绝空串、路径穿越、Shell 元字符、NUL、大写、Unicode 与 `>64` 字符 ID）。
2. **Stage 2 — 真实 Wayland `zwp_virtual_keyboard_v1` 键盘控制门禁与 OSD/Toast 零抢焦点验证 (`320+ × rounds` 次操作)**：
   - **真实 Wayland 硬件键码门禁（嵌套 Niri 会话激活时）**：
     - 打开 `Launcher` (`Mod+Space`)，注入真实 `KEY_A`、`KEY_L`、`KEY_DOWN`、`KEY_TAB` 与渐进式双 `KEY_ESC`（首次 `Esc` 清空查询保持开启，二次 `Esc` 通过真实键盘关闭 `niridesk-omniray`）；
     - 打开 `Clipboard` (`Mod+V`)，注入真实 `KEY_DOWN`、`KEY_UP`、`KEY_ESC`，断言 `niridesk-omniray` 通过真实键盘关闭；
     - 打开 `Notifications` (`Mod+N`)，注入真实 `KEY_DOWN`、`KEY_D`（断言 `snapshot.dnd_enabled` 勿扰状态翻转）、`KEY_D`（恢复原状态）、`KEY_RIGHT`（月历日期导航）、`KEY_ESC`，断言 `niridesk-notifications` 通过真实键盘关闭；
     - 打开 `AiDrawer` (`Mod+A`)，注入真实 `KEY_ESC`，断言 `niridesk-ai` 通过帧时钟安全路径通过真实键盘关闭（零 `GDK_FRAME_PREPARING` 警告）。
   - 叠加 `zwlr_virtual_pointer_manager_v1` 移动/点击/滚轮注入（严格按 `axis -> axis_source(Wheel) -> frame` 顺序发送，Niri 零 `AxisSource` 警告）、`InspectTree` 几何校验，以及连续 **50 次触发 `niridesk-osd` / `niridesk-toast` 断言键盘焦点零丢失**。
3. **Stage 3 — D-Bus 通知洪峰与 4 项 SNI 系统托盘注册/断连压测**：
   - 发送 **`120 × rounds` 条真实 `zbus` `org.freedesktop.Notifications.Notify` 调用**（覆盖空字符串、`>10 KB` 中日韩/Emoji/未闭合 Pango 标记、越界紧急度与异常 `Variant` 类型、`CloseNotification` 及 `NotificationsClear` 未读归零校验）。
   - **SNI 系统托盘混沌验证**：在隔离会话总线上启动 4 个独立连接，注册 4 项携带 `ARGB32` `IconPixmap` 像素数据的 `org.kde.StatusNotifierItem` + `com.canonical.dbusmenu` 对象至 `org.kde.StatusNotifierWatcher`，校验 `snapshot.tray_item_count >= 4`，随后主动断开连接并验证 `NameOwnerChanged` 将 `tray_item_count` 干净回收至基线。
4. **Stage 4 — 二进制与超大剪贴板模糊语料注入 (`56 × rounds` 次写入)**：
   - 注入 `0 B` 空负载、含 `NUL` 字节文本、非法 UTF-8 序列、截断/损坏的 PNG/WebP/JPEG 头、合法 CRC32+zlib `1×1` 与 `2×2` RGBA PNG、`2 MiB` 大文本块、重复 SHA-256 去重、`x-kde-passwordManagerHint` 隐私过滤与高频清空。
5. **Stage 5 — Spatial Glass v2 悬浮岛矩阵 (5A)、双语切换与 19 套预设 × 深浅（`38` 态）热切换门禁 (`stage5_themes_edges.rs`)**：
   - **Stage 5A**：交错执行 `SetRailStyle(FloatingIslands <-> UnifiedSpine)` × 四向 `SetDockEdge(Left -> Right -> Top -> Bottom -> Left)` 与 `show_telemetry` 实时切换（校验 `snapshot.rail_style`、`snapshot.rail_edge`、`mapped_surface_namespaces` 与 `0` GTK/CSS 警告）；
   - 执行 `SetLocale` (`en_US -> zh_CN`) 实时语言切换校验；
   - 遍历 `niridesk-design` 全部 **19 套 WCAG AAA 预设 × 深/浅模式（`38 × rounds` 次热切换；3 轮共 `114` 次，含新增 `dusk_material` 暮岚星蓝）**，并在基线 / Stage 5 / 终态三处经 `wait_for_reclaim_settled` 核验泄漏门禁。最新 `v0.2.0` 3 轮无头隔离实测（`gamescope --backend headless -W 1920 -H 1080 -r 240` + `ENABLE_GAMESCOPE_WSI=0` + 嵌套 `niri/preview.kdl` + 私有 `dbus-run-session`，`seed = 0x5E1A4D1A20260100`，`3,863 ops`、`9.757 s`）：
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
  - 当前参考校准机仅有单台物理显示器（`DP-6` 4K@160Hz），因此 **`niridesk-stage` 真正的多显示器 Per-Output `OutputManager`（逐屏独立壁纸/分数 DPI/帧回调/Rail `Primary|Focused|All` 策略）与物理异构刷新率双屏冒烟（如 `160Hz + 60Hz`）目前均标记为「搁置待硬件验证 (Deferred / Unverified)」**，待具备第二台物理显示器后再推进并补充实机验证数据。
