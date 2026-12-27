# NiriDesk · 通用 x86_64 Arch Linux 原生 Rust + GTK4 空间桌面环境 (Niri 26.04+)

**NiriDesk** 是面向 **所有 `x86_64` Arch Linux 系发行版（Arch Linux、EndeavourOS、CachyOS、Garuda、Manjaro 等）与任意 CPU / GPU / 显示器硬件** 构建的纯原生 **Rust 2024 + GTK `>= 4.12`（参考校准机 `4.24`）+ `gtk4-layer-shell` `>= 1.0` + `libadwaita` `>= 1.5`（仅 Studio）** 空间桌面环境（全仓无 Python 运行时依赖，0 必需 AUR 包，0 `libddcutil` 硬链接依赖，无需额外第三方状态栏、通知、锁屏、截图或剪贴板后台服务）。

整套桌面由 **14 个原生 Rust Crate** 与 **一键从零部署引导器 `bootstrap.sh`** 协同构成：常驻空间守护进程 `niridesk-shell`（默认 `VulkanFirst` 渲染器与 `StageUiResidencePolicy::BalancedResident`）、**All-in-One 全系统控制中枢 `niridesk-studio`**（`Home` 系统总览 + 10 大控制域 + 页内分段子标签，深入 Linux 内核与硬件底层又像现代控制台般简单直观）、零 GTK 共享磨砂背景库 `niridesk-backdrop`、`<0.5ms` CLI 控制器 `niridesk-ctl`、原生 `ext-session-lock-v1` + `libpam` 会话锁 `niridesk-lock`、GPU 交叉淡入动态壁纸守护进程 `niridesk-wallpaperd`、Phase 2 零 GTK 单 `EGL/GLES 3.2` 光学舞台进程 **`niridesk-stage`**（`--role full` 统一承载 4K 静态壁纸与单边光学 `Spatial Rail`、活跃投屏胶囊、Pango/Cairo `dlopen` 文字图集、Hash 增量 HiDPI SNI 托盘图标、强制 `adaptive_fade` Squircle Snell 折射、`eglSwapInterval(0)` + 严格 Idle 0 FPS、`main_device` 显式验卡与被动 PipeWire FFT）、原生 `greetd` 登录界面 `niridesk-greeter`、纯 Rust 截图标注与 OCR 套件 `niridesk-capture`，以及零常驻 `hidraw` 硬件灯效/外设控制器 `niridesk-rgb`。

> **工程治理与仓库地图**：任何开发者或 AI 代理在修改代码或配置前，请先阅读 [AGENTS.md](AGENTS.md)（六大最高工程准则）、[docs/FILE_MAP.md](docs/FILE_MAP.md)（全仓 14-Crate、模块化子系统、分布式 KDL 与故障隔离地图）、[docs/ROADMAP.md](docs/ROADMAP.md)（`v0.2.0 → v1.0.0` 路线图）与 [CHANGELOG.md](CHANGELOG.md)。

---

## 1. 核心架构特性

### 1.1 自适应空间布局、通用硬件探测与 `Spatial Rail`
- **硬件零写死与通用缩放网格（Rule 1）**：全面兼容 Intel（`xe` / `i915`）、AMD（`amdgpu`）、NVIDIA（`nvidia` / `nouveau`）单显/双显/混合显卡，兼容 Intel 混合大小核与 AMD/Intel 同构多核（含/不含 SMT/超线程），并自动适配任意分辨率、刷新率与 DPI 缩放（`1.0×` / `1.25×` / `1.5×` / `2.0×`，其中 `3840×2160 @ 1.25×` 为高刷 4K 校准参考基线）。
- **Spatial Glass v2 光学多段悬浮岛与四向即时重排 (`Left` / `Right` / `Top` / `Bottom`)**：正式会话中默认由零 GTK 的 **`niridesk-stage --role full`** 在单一紧贴边栏表面（`niridesk-stage-rail`）上统一渲染 **5 岛悬浮架构 (`RailStyle::FloatingIslands`)** 与经典连续通栏 (`UnifiedSpine`)，内置 `dlopen` Pango/Cairo 文字图集、强制 `adaptive_fade` Squircle Snell 折射、Hash 增量 HiDPI SNI 托盘图标槽位与严格事件驱动 **Idle 0 FPS**；接管后 `niridesk-shell` 自动挂起并 `unrealize` 其 5 座 GTK4 悬浮岛（`niridesk-shell` 常驻 DMA-BUF 降至 `0`），而在 Stage 异常退出、`--ephemeral` 或设置 `NIRIDESK_DISABLE_STAGE_RAIL=1` 时无缝自动回退至 GTK4 5 岛（`niridesk-rail{,-apps,-center,-telemetry,-end}`）。支持通过 **`niridesk-ctl rail-style <floating_islands|unified_spine> [--telemetry|--no-telemetry]`** 或 Studio 外观页热切换形态，并通过 `niridesk-ctl dock-edge <left|right|top|bottom>` 实时重排四向停靠。
- **二维空间工作区、滚轮直控、运行中应用栏与原生 SNI 系统托盘**：`Spatial Rail` 集成 Niri 工作区与横向滚动列指示点 (`WorkspaceColumnPips`)、**工作区滚轮步进 (`110ms` 节流) 与音量按钮受限滚轮步进 (`[0..=100]` / `[0..=150]`)**、Cairo 微仪表负荷条（`telemetry/` `3×22` 竖条 / `24×2` 横条）、GTK4 回退层的显示器变更重绑（注：`niridesk-stage` 已内置 Per-Output 多显示器 `OutputManager` 与 `Primary|Focused|All` 策略，物理异构双屏仍待硬件实测）、实时运行窗口图标栏、原生 Freedesktop/KDE `StatusNotifierWatcher` + `com.canonical.dbusmenu` 系统托盘以及硬件录屏状态胶囊。按 `Super+J` 可一键切换沉浸自动隐藏。
- **纯净单语界面实时切换 (`zh_CN` / `en_US`)**：全桌面图层、锁屏、登录器与 Studio 11 页（`Home` + 10 大控制域）严格遵循纯净单语排版规范（简体中文模式零冗余英文拼接，English 模式零残留汉字），支持 `niridesk-ctl locale <zh_CN|en_US|toggle>` 实时热切换。
- **三大结构几何原型、19 套 WCAG AAA 预设与跨生态同步**：
  1. **`ArchitecturalCrisp`（建筑锐角）**：`48px` 贴边侧栏、`12/8/6/4px` 几何圆角、`1px` 细边框与 `2px` 强调脊线。
  2. **`SoftTactile`（温润触感）**：`52px` 悬浮内缩侧栏、`14/10/999px` 胶囊圆角与柔和环境投影。
  3. **`TechnicalChamfer`（工程切角）**：`44px` 紧凑仪表栏、`4/2/0px` 工业切角与 `3px` 遥测脊线。
  - 内置 **19 套精选深/浅双模预设（38 种组合，含低噪哑光 `dusk_material`「暮岚星蓝 / Dusk Material」）** 与 **动态色彩生态 2.0（`Wu + OKLab WSMeans` 五候选种子、共享 SHA-256 缓存、8 种 OKLCH 情绪变体、光学中性霜环、`.ndtheme` 可移植主题包 `theme_pack/`、`ColorFieldDamper` 与自适应 `edge_luma_p95` 暗化遮罩、持久化 `hue_nudge_deg`/`chroma_scale`、零网络本地时钟与 NOAA 太阳升落昼夜极性调度 `day_night_schedule/` [在 `niridesk-shell` 实时执行且含手动覆盖锁存]）**，全部通过 3 级 IEC 61966-2-1 **WCAG AAA (`≥ 7.0:1`)** + `APCA 0.0.98G-4g` `|Lc|` 对比度护盾，全仓统一输出 **GTK 4.12 静态展平实色 CSS 方言**（0 `var(--*)` / 0 `color-mix()` / 0 `:root` / 0 `@media`），支持自定义面板透明度（`65%–100%`）与字号缩放（`85%–135%`），并通过模块化 `writers/` 双极性事务写入 (`write_cross_app_themes_pair`) 原子同步 **Niri、GTK 3/4、Qt6/KDE (`qt6ct`/`kdeglobals`)、Alacritty、Fcitx5、btop、cava、mpv、Fish、Neovim (`SIGUSR1`)、Yazi** 等 31 个目标文件。

### 1.2 原生 Wayland 与系统能力矩阵
| 桌面子系统 | 原生 Rust 实现模块 | 核心技术规格 |
| :--- | :--- | :--- |
| 空间侧栏、快捷面板、OSD、电源、Polkit | `niridesk-shell` | `gtk4-layer-shell`（无冗余 `libadwaita`）、惰性 `LRU(2)` CSS、无启动预热按需构建、`pending_unmaps` 帧时钟安全退隐 + `350ms` `unrealize`/`malloc_trim(0)` 回收、Quick Deck 2.0（可折叠 PipeWire 单应用混音 `per_app_mixer.rs`、麦克风静音胶囊、MPRIS 2.0 进度条/多播放器/CPU `MemoryTexture` `LRU(4)` 专辑封面、`Instant` 零空转番茄钟/20-20-20 护眼计时 `focus_timer/` 同步至 Rail 胶囊）、模块化电源菜单 `surfaces/power/{mod,state_shared,ui_build,inhibitors,tests}.rs`（`/proc/uptime`、`systemd-inhibit` 阻止横幅、UEFI 重启与 3s 可取消倒计时） |
| 启动器、窗口直达、速算、`>` 命令面板与剪贴板 2.0 | `niridesk-shell` (**Omni-Ray**) | `760×480` 双栏虚拟化列表、20 秒 `.desktop` 热刷新、`BoundedIconCache` (256 上限)、前缀路由（`:` 350+ 双语表情/颜文字 `omniray_emoji/`、`;` 故障隔离片段 `omniray_snippets.rs`、`.` 有界异步 `$HOME` 文件快跳 `power_modes/`、`!` UID 过滤 `/proc` 进程管理、Unix 时间戳/时区换算、离线工具集 v13 含 `ppi`/`dpi`、`mask`/`netmask`、`freq`/`period`、`base`/`radix`、`mime`、`ascii`、`semver`、`mac`、`jwt`、`html`、`ip`、`bits`、`hex`、`sha512`、`crc32`、`case`、`slug`、`glob`、`ieee`、`wc`、`rot13`、`dur`、`b32`、`json` 与 `roman`、模糊窗口切换 `Ctrl+W` 关闭）、剪贴板 2.0（`Ctrl+P` 固定、`All/Pinned/Text/Links/Images` 分类过滤、异步内联 `tesseract` 图片 OCR 与安全本地粘贴转换 `clipboard_ops/`），以及 **`>` 命令面板（27 项即时 OS 动作含 Niri 26.04 投屏/总览、桌面模式直切与欢迎向导 + 109 项 Studio 设置项）** |
| AI 助手侧栏 2.0 (`Super+A`) | `niridesk-shell` & `niridesk-sys::ai` | `420px` 贴边图层抽屉、SQLite WAL 多轮会话、SSRF 防护、OpenAI/Gemini/DeepSeek/Ollama 流式输出、提示词芯片、代码块一键复制胶囊与 **离主线程零 PII 脱敏硬件诊断上下文芯片** |
| 智能 D-Bus 通知中心 2.0、规则引擎与农历/提醒日历抽屉 | `niridesk-shell` & `niridesk-sys` | 模块化 `surfaces/notifications/{mod,calendar_panel/,grouping,otp_extract,dnd_schedule,tests}` + `niridesk-sys::lunar_calendar`：`org.freedesktop.Notifications`、全量 500 条可滚通知与可折叠应用堆叠栈、**1900–2100 中国农历/24 节气/节日 + 周条/月历切换 + 内联 SQLite 提醒与 15s 自动弹窗**、Toast 与抽屉双语 2FA/OTP 一键复制胶囊、定时 DND 贪睡、一键静音应用、SwayNC 正则过滤、`Ctrl+F` 检索与全键盘导航 (`j/k/d/c/v/a/t/Esc`) |
| 原生系统托盘 (`SNI` + `DBusMenu`) & 双行悬停识别 | `niridesk-sys::sni_tray` & `niridesk-shell` | `org.kde/freedesktop.StatusNotifierWatcher`、异步 `GetConnectionUnixProcessID` + `/proc/<pid>` 进程识别、`ARGB32` 像素转换、递归 `DBusMenu`、`NameOwnerChanged` 自动回收，以及 `200ms` 快速双行语义悬停胶囊（软件名 + 等宽 `tech_id` + 窗口/状态提示，GTK4 回退 100% 对齐） |
| 原生 GPU 动态壁纸与创意工坊引擎 2.0 | `niridesk-wallpaperd` & `niridesk-sys::wallpaper_engine` | `zwlr_layer_shell_v1` + `libmpv` FFI + `EGL/GLES 3.2` 300ms GPU 交叉淡入、防重复洗牌 `ShuffleDeck` (`shuffle_bag/`)、多屏同步/逐屏覆盖、全屏遮挡暂停、智能静音与“播完切换” |
| 原生截图、贴图、二维码/OCR 与硬件录屏 | `niridesk-capture` & `niridesk-sys::capture` | `zwlr_screencopy_manager_v1` 冻结选区、12px 窗口磁吸、8× 放大镜、10 工具矢量标注与脱敏、**Pin-to-Screen 悬浮贴图 (`pin_window/`)**、异步离线二维码/OCR (`qr_scan/`，无硬链接 `zbarimg`)、原生 `niridesk-capture record` (+ `ffmpeg` 硬件编码) 录制 |
| 空闲调度、唤醒抑制与硬件色温夜览 | `niridesk-wayland` | `ext-idle-notify-v1` v2、`zwp-idle-inhibit-v1`、`zwlr-gamma-control-v1` (`2500K–6500K`) |
| 原生会话锁与 `greetd` 登录界面 | `niridesk-lock` & `niridesk-greeter` | `ext-session-lock-v1`、`wp-fractional-scale-v1`、三缓冲 SHM、零 GTK 共享库 `niridesk-backdrop` 三角抖动磨砂玻璃、`libpam` 与 `PR_SET_DUMPABLE=0`；**双端 0 `libgtk-4`/`libgdk-4`/`libadwaita` 链接**；锁屏内置 MPRIS 正在播放/多电池/Caps-Lock-XKB (`media_status/`)，登录器内置动态多电池徽章 (`power_badge/`) |
| 主板 ARGB 与 Razer 无线鼠标外设控制 | `niridesk-rgb` | 零常驻纯 Rust Linux `hidraw`（Track 1B 动态主题同步与 `rgb mode` 桌面模式灯效 + Razer HyperSpeed 电量/DPI/回报率/休眠；无对应硬件安全隐藏降级） |
| All-in-One 全系统控制中枢 (`Super+I`) | `niridesk-studio` | `libadwaita >= 1.5`、`opt-level = "s"` 体积优化、`<60ms` 瞬时呈现、柔和粉彩圆底图标分组侧栏、`Home` 总览与 **新手 5 项就绪引导条 (`onboarding_strip/`)** + **一键桌面场景模式 (`modes_card.rs`)**、10 大控制域分段子标签（含 EDID 三态防串屏选择器、总览与手势、双轨命名工作区、Niri 26.04 动态投屏控制卡、Domain 1「桌面 + 锁屏」双联预览 +「终端与外壳」、Domain 3 置顶 **Fcitx5 输入法中心**、Domain 8 **AUR 助手引导/迁移助手**、19 套 WCAG AAA 预设含暮岚星蓝）、`Ctrl+K` 及 `niridesk-ctl studio <tab> --card <id>` 深跳转（`109` 唯一卡片 / `111` 跳转锚点，含 4 步可跳过 OOBE 欢迎向导 `--welcome`/`--oobe`） |
| `<0.5ms` IPC 控制器、补全与 5 阶段混沌压测 | `niridesk-ctl` | 8 字节帧头 `Bincode`/`Json` Unix Socket RPC、直达子命令（`windows`/`commands`/`theme-toggle`/`night-light-toggle`/`mode`/`rail-reload`/`island`/`doctor --bundle`）、原生 **`bash`/`fish`/`zsh` 补全生成 (`completions/`，由 `control.sh` 与 Arch/AUR PKGBUILD 自动安装)**、模块化 `src/monkey/`（10 子模块，含 Wave 2–5 探针）及 Wayland 虚拟键鼠门禁 |

---

## 2. 14-Crate 工作区与分布式配置拓扑

```text
NiriDesk/
├── AGENTS.md              # 最高工程准则（规则 1 通用适配 / 规则 2 All-in-One Studio / 规则 3 模块化与隔离文档）
├── CHANGELOG.md           # 版本变更记录 (v0.2.0 / v0.1.0)
├── crates/                # 14 个纯 Rust 2024 Crate（5 核心库 + 9 可执行组件；完整文件职责见 docs/FILE_MAP.md）
│   ├── niridesk-ipc/      # 8-byte (b"ND" + ver + codec + LE len) framed Bincode/Json Unix socket RPC、Niri 26.04 投屏/命名工作区/总览协议、SetRailStyle、11 页 StudioTab、UiLocale 与事件流
│   ├── niridesk-design/   # 3 种几何原型 × 19 套 WCAG AAA 深浅预设、OKLab 展平 GTK 4.12 CSS、APCA 辅助、Wu+WSMeans 壁纸动态色场与共享 SHA-256 缓存、256 B std140 ThemeUniformBlock & StageUiResidencePolicy、光学中性霜环、单语文案校验与 writers/ 31 文件双极性同步器
│   ├── niridesk-backdrop/ # 零 GTK 共享 Cairo/Pango/GdkPixbuf 磨砂背景库（3-pass 盒式模糊、三角 PDF 抖动、对比度光晕与电池徽章；供 lock/greeter 复用）
│   ├── niridesk-wayland/  # 纯 Rust data-control 剪贴板、虚拟键鼠、idle-notify、gamma LUT、screencopy、zwp_linux_dmabuf_v1 / wp_presentation 与 D3cold 无打开 dmabuf_device 探测
│   ├── niridesk-stage/    # Phase 2/3 零 GTK / 零 libmpv / 零 tiny-skia 单 EGL/GLES 3.2 光学舞台（1.7 MiB：4K 静态壁纸 + 单边光学 Spatial Rail + Micro-OSD/Tooltip 光学微浮层 + 多屏 OutputManager [待物理双屏实测] + Pango/Cairo dlopen 文字图集 + Hash 增量 HiDPI SNI 托盘槽 + 1/4 Dual-Kawase + 64×36 异步 PBO + 解析弹簧 + 强制 adaptive_fade Squircle Snell + 严格 Idle 0 FPS + main_device 显式验卡 + 被动 PipeWire FFT；--self-test 10/10）
│   ├── niridesk-sys/      # 全系统后端中枢：
│   │   └── src/
│   │       ├── system_ops/       # 模块化 7 子模块：kdl_and_prefs / notification_rules / gaming_and_affinity / storage_and_packages / config_manager (含 5 项隔离 drop-in) / health_audit (深化 Layer 6/7) / keyring_audit (6 态密钥环解锁诊断与独立 PAM 自动解锁修复)
│   │       ├── wallpaper_engine/ # 模块化 9 核心单元 + tests/*：mod / state/ / scanner/ / scene_props / policies / shuffle_bag / stage_client/ / wallpaperd_client / controller
│   │       ├── apps_and_store/   # 模块化（68 非测试 / 114 总 `.rs`）：desktop_scanner / frecency_rank / launch_spec / omniray_colors / omniray_dev/ (v41: ppi/mask/freq/base/mime/ascii/semver/mac/jwt/html/ip/bits/hex/sha512/crc32/case/slug/glob/ieee/wc/rot13/dur/b32/json/roman/gcd/prime/entropy/lev/morse/url/contrast/subnet/puny/uuid5/b58/comb/ip6/b85/ham/cidr6/ulid/fnv/uuid7/crc16/endian/b64u/varint/ipint/adler/ieee64/mask6/fletcher/ieee16/q16/crc8/gray/xxh32/siphash/bcd/luhn/damm/isbn/ean/verhoeff/iban/vin/crc32c/b62/z85/crc64/vlq/b36/cobs/geohash/b91/crc24/b45/b32c/bech32/b58c/nato/braille/soundex/polybius/atbash/vigenere/bacon/playfair/railfence/tapcode/rot47/affine/beaufort/scytale/bifid/autokey/gronsfeld/porta/trifid/adfgvx/nihilist/columnar/caesar/four_square/straddling/qp/netstr/a1z26) / omniray_eval / omniray_emoji / omniray_snippets / state_store / tests/*
│   │       ├── app_store_and_netsec/ # 模块化 6 子模块：catalog_store (77 款精选原名商店) / repo_upgrade / firewall_ports / account_greeter / mod / tests
│   │       ├── os_convergence/   # All-in-One OS 底层收敛：snapper_coredump / users_biometrics_locale / firmware_usb_trust / media_privacy / cups_printers / wakeup_sources / accessibility / power_endurance / rail_layout/ / oobe
│   │       ├── passkey/          # 纯 Rust WebAuthn / FIDO2 CTAP 2.1 通行密钥金库与 SO_PEERCRED SSH_AUTH_SOCK 代理（零浏览器登录态触碰）
│   │       ├── process_tree/     # 5 阶段并查集混合智能应用分组树与 smaps_rollup PSS 聚合
│   │       ├── desktop_modes/    # Focus / Gaming / Presentation / Eco 场景模式与原子 Undo 快照
│   │       ├── lunar_calendar/   # 纯 Rust 1900–2100 中国农历、24 节气与干支生肖算法
│   │       ├── http_client.rs    # 共享纯 Rust reqwest + rustls 协议钉扎有界客户端
│   │       ├── flatpak_containers/ # Flatseal 风格 Flatpak 用户权限覆写、Live Docker/Podman 容器控制与 Waydroid 应用启动器
│   │       ├── device_tree/      # 零子进程 PCIe/IOMMU & USB 设备树、零 PII 脱敏诊断报告与统一单应用启动配方 (app_launch_profiles.json)
│   │       ├── arch_mirrors_bundle/ # Arch mirrorlist 有界延迟测速、隔离 61-niridesk-user-env.conf 与防 Tar-Slip 便携 .tar.gz 迁移包
│   │       ├── aur_onboarding/   # AUR 助手引导 (paru-bin/yay-bin)、5 地区 HTTPS 镜像预设、助手配置无损读写与 AUR RPC v5 过期/移出包迁移推荐引擎
│   │       ├── fcitx5_manager/   # 官方 Arch Fcitx5 套装 Polkit 一键安装、输入法排序/热键/候选框/云拼音无损配置与 Electron Wayland IME 隔离区块
│   │       ├── terminal_config/  # 多终端动态发现 (Alacritty/Foot/Kitty/Ghostty/WezTerm/Konsole)、Mod+Return 默认终端切换与独立覆写文件治理
│   │       ├── resource_io/      # 零子进程 /proc/net/dev & /proc/diskstats 吞吐/IOPS 采样与单进程 FD/Socket/I/O 检视器
│   │       ├── arch_maintenance/ # 有界 .pacnew/.pacsave 扫描与 Polkit 合并、/proc/modules 浏览、modules-load.d/modprobe.d 与备份历史
│   │       ├── audio_profiles/   # 原生 libpulse FFI 声卡配置/蓝牙编码切换与隔离 52-niridesk-echo-cancel.conf WebRTC 降噪护盾
│   │       ├── desktop_appearance/ # Fontconfig 字体/Nerd Font、XDG 图标/光标主题枚举与 GTK/input.kdl/gsettings 同步
│   │       ├── input_devices/    # /proc/bus/input/devices 硬件检视、Fcitx5 诊断重启与扩展 XDG MIME 默认应用
│   │       ├── net_advanced/     # NM 已保存配置、WireGuard 隧道探测、隔离 60-niridesk-proxy.conf 与 /etc/hosts 隔离区块
│   │       ├── timers_smart/     # User+System systemd .timer 管理、SMART/NVMe 健康与严格只读 /etc/fstab 检验
│   │       ├── window_rules/     # 隔离 conf/custom-window-rules.kdl 可视化窗口规则引擎、shell.db 通知历史与测试派发
│   │       ├── deep_kernel/      # 实时 sched_ext/scx 调度切换、CPU 调速/EPP/睿频、GPU PCIe/ReBAR/Vulkan/VA-API、GRUB/systemd-boot 默认内核与快照
│   │       ├── hardware_control/ # 全系统 hwmon 温度/风扇矩阵、USB 防休眠断连 udev、电池充电上限、logind 电源策略与 ZRAM/oomd/fstrim
│   │       ├── audio_guard/      # 通用 >= 96 kHz USB 等比 ALSA 余量 & Wine/游戏 512/48000 防爆音底线
│   │       ├── autostart/        # 4 子模块：XDG 自启管理、动态 UFW/firewalld、容器服务 Polkit 控制、安全包维护命令
│   │       ├── kernel_tunables/  # THP madvise、sysctl VM/游戏预设、/etc/pacman.conf 无损修补与 Polkit 写回
│   │       ├── net_control/      # 4 子模块：双栈多网卡 IP/网关/DNS 探测、5 档 NM 一键 DNS 预设、SSH/Tailscale/Portal 控制
│   │       ├── process_ctrl/     # /proc 深度检视、nice/pkexec renice、SIGSTOP/SIGCONT 挂起恢复
│   │       ├── system_identity/  # OS/内核/主机名/NTP 校时 + 独立 conf/custom-binds.kdl 视觉快捷键管理
│   │       ├── systemd_ctrl/     # User+System Polkit 单元启停/自启、systemctl cat、启动耗时分析、Snapper 概览
│   │       ├── fs_safe/          # 安全 POSIX 原语：getpwuid_r 可信用户/家目录、严格 XDG 解析、O_NOFOLLOW 原子写/有界读取、0700 私有目录与图像魔数校验
│   │       ├── polkit.rs         # 加固 Polkit (pkexec) 与有界子进程 I/O（env_clear 清空危险环境变量、超时杀除与 stdout/stderr 字节上限）
│   │       └── hardware.rs / niri/ / audio.rs / brightness.rs / dbus_services.rs / sni_tray.rs / ai/ / capture/ / db/ / pam/ / telemetry.rs / wireless_battery/
│   ├── niridesk-shell/    # 常驻空间守护进程（默认 VulkanFirst 渲染器 + StageUiResidencePolicy；src/backend/ 7 子模块 + src/daemon/ 11 子模块 + src/surfaces/ 含 rail/、quick_deck/、dynamic_island/、omniray/、notifications/、ai_drawer/ 等）
│   ├── niridesk-studio/   # All-in-One 系统控制中枢（src/domains/ 11 个全模块化域目录 + 分段子标签工作区 + --tab/--card 深跳转 + --welcome/--oobe 向导）
│   ├── niridesk-ctl/      # <0.5ms CLI 控制器（含 rail-reload、island、doctor --bundle）与模块化 src/monkey/（10 子模块）5 阶段 Chaos Monkey 压测套件
│   ├── niridesk-lock/     # 原生 ext-session-lock-v1 + libpam 会话锁引擎
│   ├── niridesk-wallpaperd/# 原生 zwlr_layer_shell_v1 + libmpv FFI + EGL/GLES 3.2 动态壁纸引擎（daemon/ + renderer/ 模块化）
│   ├── niridesk-greeter/  # 原生 Wayland greetd 登录器（无常规用户时自动退回输入用户名模式）
│   ├── niridesk-capture/  # 原生 zwlr_screencopy_manager_v1 截图、磁吸标注与离线 OCR
│   └── niridesk-rgb/      # 零常驻纯 Rust hidraw 主板 ARGB 与 Razer 无线鼠标控制器
├── niri/
│   ├── config.kdl         # Niri >= 26.04 模块化主配置清单
│   ├── preview.kdl        # 隔离嵌套预览与 Chaos Monkey 专用配置（禁用 recent-windows 防止 Mod=Alt 时 Alt+Tab 冲突）
│   ├── monitor.kdl.example # 机器本地兜底显示器模板（真实 monitor.kdl 已被 .gitignore 忽略）
│   ├── conf/              # 分布式解耦配置：环境/自启/输入(默认 Adwaita 光标)/外观/工作区/窗口/游戏/binds/*.kdl、custom-binds.kdl、custom-window-rules.kdl、local.kdl；机器本地文件 display-settings.kdl/render-guard.kdl/xe-vrr-matches.conf 已 git-ignore 并附带 *.example 模板
│   ├── scripts/           # 零 Python 脚本：desktop (POSIX sh)、start-session、gpu-run (复用 tools/lib-gpu-topology.sh，NVIDIA offload 省略 DRI_PRIME)
│   └── theme/             # niridesk-design 同步生成的 theme.kdl 与 alacritty.toml
├── systemd/               # 用户单元与可选系统模板（greetd / 仅鼠标 HID 的 65-niridesk-rgb.rules / tmpfiles THP madvise / snapper 重试 / zram 50-niridesk.conf 引导）
├── portals/               # xdg-desktop-portal-gnome 优先并显式固定 FileChooser=gtk;、回退 wlr + gtk 的门户路由配置
├── tools/                 # lib-gpu-topology.sh (共享 PCI GPU 拓扑分类库)、niri-render-guard.sh (通用 PCI 拓扑守护) 与 system_optimize.sh (包清理审计)
├── packages.txt           # 纯 Arch 官方仓库依赖清单（45 个核心必需包，ddcutil 已改为按需 CLI 可选增强 + 36 条 # bootstrap 套装注释，0 必需 AUR 包）
├── packaging/             # Arch Linux x86-64 基准打包（packaging/arch/niridesk/PKGBUILD 与 packaging/aur/niridesk-bin/{PKGBUILD,.SRCINFO}）
├── .github/workflows/     # Arch CI、x86-64 可复现构建/可选 GPG 发布流水线与每周 Arch Rolling ABI 金丝雀探针
├── bootstrap.sh           # 一键从零三档引导器（lite ⊂ standard ⊂ full，0 AUR；主控 + tools/lib/*.sh）
├── control.sh             # 桌面生命周期管理脚本 (bootstrap/install/repair/build/update/status/doctor/check/clean-cache/uninstall/print-sudo-cleanup/print-cutover)
├── install.sh             # 兼容安装入口（转发至 control.sh）
└── check.sh               # 全量校验门禁 (--config / --tests / all；覆盖 19 个 shell 脚本与 hostile-path systemd 渲染校验)
```

更多细节请参阅 [docs/FILE_MAP.md](docs/FILE_MAP.md) 与 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。

---

## 3. 快速部署与生命周期管理

### 零基础从最小化 Arch Linux 一键直达完整桌面（推荐新装机）
```bash
./bootstrap.sh                    # 交互选择三档（标准主力 [★ 默认] / 轻量完备 / 全量旗舰；旧别名自动兼容）
./bootstrap.sh --profile standard # 默认主力档（lite ⊂ standard ⊂ full，100% Arch 官方仓库，0 AUR）
./bootstrap.sh --dry-run --yes --profile standard  # 零修改预演本机探测与安装计划
```

### 已有桌面的增量构建与日常运维（切勿 `sudo ./control.sh`）

```bash
./control.sh bootstrap            # 等价调用 ./bootstrap.sh（一键零基础安装）
./control.sh install              # 编译 14-crate release、原子链接 ~/.local/bin 全部 9 个二进制并部署 Niri 与 systemd 用户服务
./control.sh repair               # install 的等价修复别名（重建链接与用户单元并刷新渲染守护）
./control.sh build                # 仅编译 cargo build --workspace --release 并更新 ~/.local/bin 软链接
./control.sh status               # 只读审计 Arch 依赖包、全部 9 个原生二进制、配置软链接、systemd 与系统级 cutover 状态
./control.sh check                # 运行完整自检 (niri validate + 155 条键位去重 + 19 脚本 shellcheck + hostile-path systemd-analyze + clippy + tests + 8 端 self-test)
./control.sh clean-cache          # 清理过期 Cargo 调试构建缓存（优先 cargo-sweep --time 14，未装则安全清理 target/debug 并严格保留 target/release）
./control.sh print-cutover        # 只读核查可选系统级文件（greetd / udev RGB / THP tmpfiles / snapper drop-in + ZRAM 50-niridesk.conf / sysctl / BT Experimental）并输出手动 sudo 指引
./control.sh print-sudo-cleanup   # 检查逆向依赖并输出精确的 sudo pacman -Rn 清理命令（绝不自动执行 sudo）
./control.sh uninstall --dry-run  # 预览卸载与备份恢复计划
```

完整安装、可选官方增强包与回退说明见 [docs/INSTALL.md](docs/INSTALL.md)。

---

## 4. 快捷键速查

`Super`（嵌套预览下为 `Alt`）驱动全套 `<0.5ms` `niridesk-ctl` IPC 动作；用户还可在 Studio 第 9 域可视化增删自定义快捷键（独立写入 `niri/conf/custom-binds.kdl`）：

| 快捷键 | 功能说明 | 底层路由 (`niridesk-ctl`) |
| :--- | :--- | :--- |
| **`Super+Space`** | **Omni-Ray** 应用/窗口/速算、前缀模式（`:` `;` `.` `!`）与 `>` 命令面板（**27 项 OS 动作 + 109 项 Studio 设置项**） | `niridesk-ctl launcher` / `windows` / `commands` |
| **`Super+V`** / `Super+Shift+V` | **Omni-Ray** 剪贴板 2.0（`Ctrl+P` 固定、分类过滤、异步图片 OCR 与安全粘贴转换） / 清空未固定记录 | `niridesk-ctl clipboard` / `clipboard-clear` |
| **`Super+A`** | **AI 助手侧栏 (`AI Assistant Drawer`)**（支持一键附带脱敏硬件诊断上下文） | `niridesk-ctl ai` |
| **`Super+Shift+A`** | **快捷控制面板 (`Quick Control Deck`)**（支持一键深跳对应 Studio 设置卡片） | `niridesk-ctl quick` |
| **`Super+I`** | **All-in-One Studio (`niridesk-studio`)**（支持 `Ctrl+K` 与 `studio <tab> --card <id>` 直达） | `niridesk-ctl studio` / `studio <tab> --card <id>` |
| **`Super+N`** | **通知中心与月历抽屉**（支持 `j/k/d/c/Esc` 全键盘操控） | `niridesk-ctl notifications` |
| **`Super+J`** | 切换 **Spatial Rail** 常驻显示 / 自动隐藏 | `niridesk-ctl bar-toggle` |
| **`Super+/`** / `Super+Shift+/` | Studio 通知规则与快捷键矩阵页 / Niri 原生快捷键浮层 | `niridesk-ctl shortcuts` / `show-hotkey-overlay` |
| **`Super+L`** | 原生 `ext-session-lock-v1` + PAM 会话锁（守护进程不可达时直调兜底） | `niridesk-ctl lock` |
| **`Ctrl+Alt+Delete`** | 5 键触感电源面板 (`L/S/E/R/P/Esc`) | `niridesk-ctl power` |
| **`Super+Return`** / `Super+T` | 启动终端（Alacritty，自动加载当前动态主题） | `niridesk-ctl launch terminal` |
| **`Super+E` / `W` / `C`** | 文件管理器 / 浏览器 / 代码编辑器 | `niridesk-ctl launch files/browser/editor` |
| **`Super+Shift+S`** / `Print` | Niri 原生交互截图 / 全屏截图（另有 `niridesk-capture` 磁吸标注） | Niri `screenshot` / `screenshot-screen` |
| **`Super+Shift+C`** | Niri 原生屏幕像素取色 + 剪贴板写入 + 色卡 OSD | `niridesk-ctl color-pick` |
| **`Super+Shift+O`** | 选区离线屏幕识字 (`OCR`) 并自动复制至剪贴板 | `niridesk-ctl ocr` |
| **`Super+Shift+R`** | 切换原生硬件屏幕录制 (`niridesk-capture record` + `ffmpeg`) | `niridesk-ctl record` |
| **`Super+Ctrl+P`** / `Super+Ctrl+Shift+P` | 循环切换四档性能模式 / 开关自动游戏识别 | `niridesk-ctl perf-cycle` / `perf-toggle-auto` |
| **`Super+Ctrl+I`** | 开关 Wayland 空闲唤醒锁 | `niridesk-ctl idle-toggle` |
| **`Super+Ctrl+T`** | 切换壁纸播放列表 | `niridesk-ctl wallpaper` |
| **`Super+Ctrl+R`** | 热重载桌面主题与跨应用配色 | `niridesk-ctl reload` |
| **`XF86Audio*` / `XF86MonBrightness*`** | 锁屏可用的 PipeWire 音量/静音与 DDC/CI / 内建背光硬件亮度调节 | `niridesk-ctl volume ...` / `brightness ...` |
| **`Super+\``** / **`Super+Ctrl+Shift+PgUp/PgDn`** | 切换至上一工作区 / 将整列移至上/下一工作区 | Niri `focus-workspace-previous` / `move-column-to-workspace-*` |
| **`Super+,`** / **`Super+.`** / **`Super+Alt+C`** | 收入右侧窗口 / 移出底部窗口 / 居中所有可见列 | Niri `consume-window-into-column` / `expel-window-from-column` / `center-visible-columns` |

---

## 5. All-in-One Studio 11 页控制中枢 (`niridesk-studio`)

0. **系统总览首页 (`Home`，默认落地页)**：**新手 5 项就绪引导清单 (`home-onboarding`：AUR 助手 / 镜像源 / Fcitx5 输入法 / 默认终端 / 过期软件包，5/5 全通自动收起为单行绿带)**、整机硬件与系统概览、基于 7 层体检的**一键修复**（透明大页、USB 防爆音护盾、主机防火墙，均二次确认并经 Polkit 鉴权）、**有界 `.pacnew`/`.pacsave` 注意力横幅（一键跳转 Domain 10 处理）**与无线电量修复条、2×4 快捷控制磁贴 + **4 磁贴实时 Wave 1–2 子系统遥测条（`VPN`/`系统代理`/`Echo-Cancel`/`Systemd 定时器`）**，以及 2×2 快速直达工作台；左侧导航按「日常体验 / 连接与性能 / 系统与底层」分组呈现。

1. **外观与主题 (`Appearance`，5 分段子标签：主题与配色 / 侧栏、语言与动效 / 字体、图标与生态同步 / 系统身份、账户与登录 / 终端与外壳)**：三大几何原型、19 套 WCAG AAA 深浅预设、护眼模式、**Spatial Glass v2 侧栏形态与独立遥测岛开关**、**Phase 2 舞台驻留策略与 GTK4 渲染器偏好**、四向侧栏停靠边、界面语言、透明度与字号缩放、**Fontconfig UI/等宽/Nerd Font 字体与 XDG 图标/光标主题大小**、11 目标跨生态主题同步、系统身份 / RFC-1123 主机名 / NTP 校时 / 双时区时钟、账户 `chsh` 与一键同步 `greetd` 登录壁纸，以及 **专属「终端与外壳」工作台 (`appearance-terminal`：跨 Alacritty / Foot / Kitty / Ghostty / WezTerm 切换默认 `Mod+Return` 终端、实时微缩终端预览、排版/透明度/内边距/光标/回滚/响铃/主题同步隔离覆写与登录 Shell / Starship 状态)**。
2. **壁纸与动态工坊 (`Wallpapers`，4 分段子标签：壁纸画廊 / 画面与交互参数 / 播放列表与定时 / 多屏分配与智能策略)**：本地 `~/Pictures/Wallpapers` (SHA-256 去重导入) + Steam Workshop `431960` 资源库扫描、96 张缩略图 LRU 缓存、多分辨率适配与动态场景 `project.json` 交互参数、队列管理与定时/**播完 EOF 切换**、**动态多显示器逐屏壁纸与填充覆盖 (`outputs.<connector>`)**、全屏遮挡自动暂停及 PipeWire/游戏智能静音。
3. **显示与输入设备 (`DisplayInput`，5 分段子标签：显示与画布 / 亮度与护眼 / 布局与动效 / 输入法与外设 / 默认应用与灯效)**：Cairo 交互式多显示器空间画布（支持任意分辨率/刷新率/缩放/VRR 与 10 秒安全回退）、DDC/CI 与笔记本内建背光、硬件色温夜览、Niri 滚动布局与动效、**置顶展开的 `Fcitx5` 输入法一键安装与精细控制中心 (`input-fcitx5`：官方 Arch 拼音/Rime 套装一键装好 + 独立列出输入法增删排序/切换热键/跨窗共享/候选框横竖排/主题同步/云拼音与模糊音/Wayland `text-input-v3` 与 Electron IME 集成)**、键鼠触控板/XKB 与实时 `/proc/bus/input/devices` 输入硬件检测、4 核心 + 5 扩展 `xdg-mime` 默认应用，以及主板 ARGB 与 Razer 无线鼠标外设控制（无硬件时安全隐藏降级）。
4. **音频与录屏捕获 (`AudioCapture`，4 分段子标签：设备与配置文件 / 混音与防爆音护盾 / 截图与硬件录屏 / 识字与取色历史)**：PipeWire 输出/输入设备路由（真实声卡与设备名通过 `.nd-user-content` 原样保留）、`150%` 过载警示、**动态声卡配置文件与蓝牙编码切换（`LDAC`/`aptX`/`AAC`/`SBC-XQ`/`SBC`/`HFP`）**、**隔离 PipeWire 内置 WebRTC 回声消除与降噪 (`52-niridesk-echo-cancel.conf`) + `EasyEffects` 检测**、低延迟时钟周期切换（含安全 `512` (`10.7 ms`) 游戏均衡量子）、通用高采样率 USB (`>= 96 kHz`) 等比 ALSA 余量与 Wine/游戏 `512/48000` 防爆音护盾、单应用混音流，以及原生 `niridesk-capture` 截图/标注/硬件录屏 (`record` + `ffmpeg`)、Tesseract OCR 与 24 色取色历史。
5. **网络、蓝牙与远程 (`NetworkRemote`，4 分段子标签：网络与连接 / VPN、代理与 Hosts / 蓝牙与设备 / 远程与门户)**：纯 `zbus` NetworkManager Wi-Fi 扫描/连接（真实 SSID/蓝牙设备名通过 `.nd-user-content` 原样保留）、活跃接口详情（IP/网关/DNS/一键复制）与 5 档快速 DNS 预设切换、**NM 已保存连接配置管理**、**WireGuard 隧道与 NM VPN 状态**、**隔离用户会话代理 (`~/.config/environment.d/60-niridesk-proxy.conf`)**、**可视化 `/etc/hosts` 隔离区块 (`# BEGIN NIRIDESK HOSTS`) 备份写回**、BlueZ 蓝牙设备与电量卡片，以及 `SSH` / `Tailscale` Polkit 实时启停与 `XDG Portal` 重启。
6. **性能、游戏与进程 (`PerformanceGaming`，5 分段子标签：性能与调度 / 监控与传感器 / 游戏与绑核 / 任务管理器 / 外设与电源)**：四档性能模式与自动游戏识别、**实时 `sched_ext`/`scx` 内核调度器热切换 + CPU 调速器/EPP/睿频控制**、多厂商 CPU + GPU 实时 Cairo 波形图（含 `amdgpu` `drm-engine-*`/`gpu_busy_percent`/`pp_dpm_sclk` 与有界 `nvidia-smi` 回退）+ GPU PCIe/ReBAR/Vulkan/VA-API 硬件深度 + **零子进程网络 RX/TX 与物理盘 Read/Write + IOPS 实时双波形（按子标签可见按需采样）** + 全系统 `hwmon` 温度与风扇 RPM 矩阵 + **可检索 PCIe/IOMMU/USB 硬件设备树与一键复制零 PII 脱敏 Markdown 诊断报告**、MangoHud 4 预设一键切换、**通用多厂商单应用核显/独显/APU 分流 (`gpu_app_prefs.json`)** + 动态 CPU 绑核（含 Waydroid LXC cgroup v2 `cpuset.cpus`）+ **统一单应用启动配方（`GameMode` / `MangoHud` / `Force Wayland` / `custom_env` 写回 `app_launch_profiles.json`）**、2s 实时刷新任务管理器（`/proc` 详情、`nice`、`SIGSTOP`/`SIGCONT` 与 **零特权单进程 Disk I/O、有界 `/proc/<pid>/fd` 分类及 TCP/UDP 套接字检视**）、无线外设电量中心（含 **Polkit 一键安装仅匹配鼠标 HID 接口的 `65-niridesk-rgb.rules` `uaccess` 规则** 与 `BlueZ Experimental`）+ USB 防休眠断连 + 笔记本电池充电上限 + `logind` 电源键/合盖策略（详见 [docs/GPU_MONITORING.md](docs/GPU_MONITORING.md)）。
7. **存储、服务与日志 (`StorageServices`，4 分段子标签：磁盘与内存优化 / 内核引导与快照 / 系统服务与定时任务 / 实时系统日志)**：磁盘挂载与 NVMe 温度、UDisks2 移动存储挂载/弹出、**物理块设备 SMART/NVMe 健康与只读 `/etc/fstab` 检验**、**可视化 ZRAM 隔离 drop-in (`/etc/systemd/zram-generator.conf.d/50-niridesk.conf`) 与 `systemd-oomd`/`fstrim.timer` 维护开关**、缓存与回收站清理、GRUB/`systemd-boot` 默认内核切换与 Snapper 快照创建、User + System (`Polkit`) `systemd` 服务与 **`.timer` 定时任务管理/立即触发**、`systemd-analyze` 启动耗时分析及 `journalctl` 实时日志检视器。
8. **软件、容器与安全 (`PackagesSecurity`，5 分段子标签：精选软件商店 / 仓库与滚更 / 已装软件与自启 / 防火墙与端口 / 容器与虚拟化)**：6 大类 77 款原名精选主流软件商店（一键安装/卸载）、**AUR 社区软件源助手一键引导与镜像/行为配置 (`pkg-aur-onboarding`：`paru-bin`/`yay-bin` + `AurUrl` + `BottomUp`/`SudoLoop`/`CleanAfter`)**、更新前自动 Snapper 快照安全全系统滚更（内置 **38 项核心受保护包护盾** `PROTECTED_CORE_PACKAGES`）+ 实时 Arch 仓库/AUR 搜索 + **过期/无维护者/移出 AUR 软件包迁移助手 (`pkg-deprecated-migration`：自动比对 AUR RPC v5 与官方仓并推荐替代包一键终端安全迁移)** + **5 地区 Arch HTTPS 镜像预设与 `/etc/pacman.d/mirrorlist` 延迟测速重排**、全系统桌面应用统一控制与内联 GPU/CPU/自启弹出层 + 完整 XDG 开机自启 + `pacman` 浏览器 + **内置 Flatseal 风格 Flatpak 应用管理与可视化用户级沙箱权限治理 (`flatpak override --user`)**、动态检测 `UFW` / `firewalld` 的 Polkit 主机防火墙（含 `firewalld` `--remove-port` 规则删除）与实时监听端口/规则管理，以及 Docker/Podman/Waydroid/Libvirt 服务控制 + **实时 Docker/Podman 容器启停重启与 80 行日志检视及 Waydroid Android 应用启动器**。
9. **通知与快捷键 (`NotificationsKeybinds`，3 分段子标签：通知规则与历史 / 快捷键管理与矩阵 / 应用窗口规则)**：单应用通知正则/紧急度过滤规则增删改查、快捷勿扰/清空控制、**SQLite 通知历史 (`shell.db`) 与实时测试通知发送**、可视化自定义 Niri 快捷键管理器（冲突检测后隔离写入 `niri/conf/custom-binds.kdl`）、可搜索全局快捷键矩阵，以及 **可视化 Niri 应用窗口规则构建器（校验后隔离写入 `niri/conf/custom-window-rules.kdl`）**。
10. **配置管理与体检 (`ConfigsAudit`，4 分段子标签：内核与模块调优 / 全系统配置编辑 / 健康体检与 Pacnew / 备份与出厂重置)**：快速内核与包管理器调优面板（THP `madvise`、`sysctl` VM/游戏预设、`pacman.conf` 并行下载与彩色输出）、**零子进程 `/proc/modules` 内核模块浏览器与隔离 `modules-load.d`/`modprobe.d` drop-in 治理**、**隔离用户会话环境变量编辑器 (`~/.config/environment.d/61-niridesk-user-env.conf`)**、全 OS 三分类配置编辑器（全面纳管 Wave 1–6 隔离 drop-in，含 Polkit 编辑 `/etc`、统一 Diff、语法校验、备份与撤销）、深化 Layer 6/7 的 7 层健康体检 + **Arch `.pacnew`/`.pacsave` 扫描与 Polkit 事务合并/清理**、KDL 快照、两步恢复出厂默认（保留 `render-guard.kdl`、`custom-binds.kdl`、`custom-window-rules.kdl` 与 `local.kdl`）、本地 `.bak` 归档浏览清理，以及 **防 Tar-Slip 便携式 `.tar.gz` 跨机迁移配置包导出、预览与校验导入**。

---

## 6. 验证与 5 阶段 Chaos Monkey 自动化压测

```bash
./check.sh --config   # 校验 niri/config.kdl（含无本地文件全新克隆）& preview.kdl & workspaces.kdl & niri-greeter.kdl、FileChooser=gtk;、5/5 悬浮岛规则对等、155 条键位去重、8 条永久回归门禁（2,327 个 src .rs max 796 LoC / 1,880 prod max 500 LoC / 1,865 生产 0 unwrap/expect / 1,868 生产 0 无界 fs::read & 0 裸 thread::spawn / 297 unsafe 0 缺失 // SAFETY: / 10 活文档 0 断链 0 陈旧 / Zero-GTK / 0 Python / 0 libddcutil）、19 脚本 shellcheck 零警告、hostile-path systemd-analyze 及无损脚本自检矩阵
./check.sh --tests    # cargo clippy -D warnings + 14-crate 全工作区 39 套件测试（2,131 passed / 0 failed / 0 ignored）+ 全部 8 个原生组件 --self-test（含 niridesk-stage 10/10 与 niridesk-studio 19 预设/109 唯一卡片/111 跳转锚点）
./check.sh            # 全量配置 + 编译测试 + 26 项核心运行 CLI 工具与 12 个官方运行包 + 当前活跃 Niri 会话健康检查
```

在隔离嵌套 `niri --config niri/preview.kdl` 与私有 `dbus-daemon --session` 沙箱中，模块化 10 子模块 `niridesk-ctl monkey`（`crates/niridesk-ctl/src/monkey/`）执行确定性 `Xoshiro256**` 5 阶段混沌压测（含 Wave 2–5 探针）：覆盖高频图层翻转、8 客户端并发 RPC 与 **Stage 1B（`24` 项畸形 IPC 帧头/尾随字节模糊探测 + `25` 项 `OpenStudioCard` 参数校验探测）**、真实 Wayland `zwp_virtual_keyboard_v1` 硬件键码门禁（含 Stage 2 Omni-Ray 逐级 `Esc` 校验与 `AxisSource::Wheel` 滚轮注入）及 OSD/Toast 零抢焦点校验、`120 × rounds` 条畸形 D-Bus 通知洪峰（含限宽/限行 Toast 绘制守卫与有界 UTF-8 OTP 扫描）与 4 项 `SNI`+`DBusMenu` 系统托盘注册/断连自动回收、`56 × rounds` 组二进制/损坏图像/2MiB 剪贴板模糊注入，以及 **Stage 5A（`FloatingIslands <-> UnifiedSpine` × 4 `DockEdge` × `show_telemetry`）**、中英双语和 19 套预设 × 深浅（`38` 态）热切换与 `wait_for_reclaim_settled`（含零-`unsafe` `GdkGLContext` Mesa `dri2_wl` DMA-BUF 回收）稳态 RSS/FD 泄漏门禁。最新 `I95` 240 Hz 隔离无头基线双模均通过 `ACTUAL_MRC=0`（`CAIRO_SOLO`：`p50=0.264ms`/`p95=5.149ms`/`p99=15.445ms`/`max=19.158ms`、`RSS=+1,872 KiB`、`FD=+0`；`VulkanFirst`：`p50=0.210ms`/`p95=5.142ms`/`p99=8.058ms`/`max=13.525ms`、`RSS=+660 KiB`、`FD=+0`；5/5 阶段全绿、`0` GTK/Niri 警告、`0` 日志异常，详表见 [VALIDATION.md](VALIDATION.md) 与 [HANDOVER.md](HANDOVER.md)）；实机 4K@160Hz 联跑 `niridesk-shell + niridesk-stage --role full` 全系统合并 `PSS=98.31 MiB`、`Private_Dirty=69.58 MiB`、`DMA-BUF=3 (36.00 MiB)`（其中 `niridesk-shell` 常驻 DMA-BUF 为 `0`，`niridesk-stage` 含 Niri 实时毛玻璃与 48 槽高清图标缓存、0 副卡 FD 且 5 秒静置 `0` CPU ticks）。详见 [docs/MAINTENANCE.md](docs/MAINTENANCE.md) 与 [VALIDATION.md](VALIDATION.md)。
