# NiriDesk · 安装、部署与增强工具指南 (Install & Lifecycle)

> 关联文档：[../AGENTS.md](../AGENTS.md) · [FILE_MAP.md](FILE_MAP.md) · [ARCHITECTURE.md](ARCHITECTURE.md)

面向 **所有 `x86_64` Arch Linux 系发行版（Arch Linux、EndeavourOS、CachyOS、Garuda、Manjaro 等）与任意硬件平台** 的纯原生 Rust + GTK4 空间桌面部署方案。所有核心依赖均来自 **Arch 官方仓库**（**0 必需 AUR 包，0 Python 依赖**）。

---

## 0. 从最小化 Arch Linux 一键开箱即用 (`bootstrap.sh`)

如果你刚装完一台只有命令行终端的**最小化 `x86_64` Arch Linux（或 EndeavourOS / CachyOS / Garuda 等衍生版）**，不需要背命令、不需要查显卡驱动、也不需要逐个折腾输入法、防火墙和常用软件——以普通用户运行一条命令即可从零直达完整桌面与控制中心：

```bash
./bootstrap.sh                    # 交互式选择档位（标准主力 [★ 默认] / 轻量完备 / 全量旗舰）
./bootstrap.sh --profile lite     # 轻量完备档：完整桌面核心 + 驱动/音频/中文输入法 + Nautilus/Loupe/File-Roller
./bootstrap.sh --profile standard # 标准主力档（默认推荐）：含 lite + Firefox/Evince/Zed/Neovim/Yazi/CUPS/MangoHud/GameMode
./bootstrap.sh --profile full     # 全量满血旗舰档：含 standard + Docker/Podman/KVM/Flatpak/[multilib] Steam/Snapper/fwupd/OBS/GIMP/LibreOffice
./bootstrap.sh --dry-run --yes --profile standard  # 零副作用预演本机硬件探测与完整安装计划
./bootstrap.sh --profile standard --enable-greeter  # 明确选择 greetd 作为下次启动的登录器
# 旧别名兼容映射：minimal -> lite、desktop -> standard、gaming / creator -> full
# 或通过统一入口调用：
./control.sh bootstrap
```

| 档位 | 适用人群 | 严格递进超集 (`lite ⊂ standard ⊂ full`，0 AUR) |
| :--- | :--- | :--- |
| **`lite`** | 轻薄本 / 小硬盘 / 极简党 | 核心桌面 + 驱动/音频/输入法 + `nautilus` / `loupe` / `file-roller` |
| **`standard`**（★ 默认推荐） | 日常主力台式机与笔记本 | `lite` + `firefox` / `evince` / `ffmpeg` / `fish` / `yazi` / `neovim` / `zed` / `btop` / `nvtop` / `cups` / `gamemode` / `mangohud` 等 |
| **`full`** | 全栈开发 / 重度游戏 / 创作用户 | `standard` + `docker` / `podman` / `libvirt` / `qemu-desktop` / `flatpak` / `[multilib]` `steam` / `lutris` / `wine-staging` / `scx-scheds` / `snapper` / `fwupd` / `obs-studio` / `gimp` / `libreoffice-fresh` |

`bootstrap.sh` 自动完成的全部底层工作（严格遵守 `AGENTS.md` 规则 1–3）：
1. **全硬件动态探测（零写死）**：识别 CPU 厂商自动匹配 `intel-ucode` / `amd-ucode`，遍历 PCI 显卡自动匹配 Intel (`mesa` + `vulkan-intel` + `intel-media-driver`) / AMD (`mesa` + `vulkan-radeon`，注：原独立 `libva-mesa-driver` 已并入 `extra/mesa` 无需单独请求) / NVIDIA (`nvidia-open` 用于无 DKMS 需求的标准 `linux` 内核，其余内核或存在多内核时使用 **`nvidia-open-dkms`** + `nvidia-utils`) 驱动，自动识别笔记本电源/背光、蓝牙及 `>= 96 kHz` 高采样率 USB 声卡。
2. **安全官方仓同步（严禁 `pacman -Sy`）**：统一使用 `pacman -Syu --needed` 安装 Niri、中文输入法（Fcitx5 + Rime）、字体、PipeWire 音频、greetd 登录器、UFW 防火墙、ZRAM、桌面门户（`niri-portals.conf` 显式固定 `FileChooser=gtk;`，无 Nautilus 的环境同样可用；默认光标为官方 **`Adwaita`**）与所选档位（`lite` / `standard` / `full`）的官方仓库软件；`standard` / `full` 自动启用按需激活的 `cups.socket`。
3. **部署桌面和控制中心**。`./control.sh install --no-packages` 构建工作区并链接 9 个用户程序。引导脚本只在目标不存在时创建 PipeWire、WirePlumber 音频配置和输入法初始配置。
4. **安装系统模板**。脚本部署 RGB 设备规则、THP 模板和网络等服务。已有的 `99-niridesk-studio.conf`、ZRAM 主配置和 `50-niridesk.conf` 均会保留。替换系统文件前，会把原件保存到 `/var/backups/niridesk/` 下本次安装专用的私有目录，检查新文件内容、属主和权限后再原子替换。

**默认保留现有登录器、TTY 和防火墙状态**，`--yes` 也不改变这两个选择。

- 传入 `--enable-greeter` 才安装系统级登录程序和 greetd 模板。脚本先校验登录会话 KDL，再备份 `display-manager.service` 的已有别名。启用失败会尝试恢复该别名，全程不停止现有图形会话。已有的普通文件型显示管理器单元会阻止切换。`--no-greeter` 可显式保留现状。
- 传入 `--enable-firewall` 才尝试按现有策略启用 UFW。SSH 远程会话、已启动或启用的 SSH 服务、其他防火墙、既有过滤规则、外部 TCP 监听和无法确认的状态都会阻止启用。脚本不会猜测端口、添加放行规则或重置默认策略。

系统引导把 `niridesk-scheduler`、`niridesk-admin` 和 `niridesk-accounts` 安装至 `/usr/local/bin`。Arch 软件包使用 `/usr/bin`。三个助手须由 `root:root` 持有，权限为 `0755`，禁止硬链接、setuid 和文件能力。普通用户部署只链接九个桌面程序。缺少助手时仍可查看本地账户和系统配置、编辑用户文件、检查进程和降低优先级。需要授权的操作会给出提示，不会从用户构建目录提权。

进入 Niri 会话后，按 **`Super+I`** 打开 **All-in-One Studio (`niridesk-studio`)**。软件管理、系统设置、防火墙端口和硬件诊断均可从这里进入。

---

## 1. 已有桌面的增量安装与日常更新

将仓库克隆或放置于长期保留的目录（如 `~/NiriDesk`），以**普通桌面用户**执行（切勿使用 `sudo` 运行脚本本身）：

```bash
./control.sh install
```

> 兼容入口 `./install.sh` 会自动透传至 `./control.sh`（默认 `install`，亦支持 `bootstrap`、`doctor`、`print-cutover`、`repair`、`status`、`check`、`clean-cache`、`print-sudo-cleanup`、`--no-packages` 与 `--uninstall` 等动作与参数）。

### `control.sh` 完整动作流程
1. **只读依赖核查 (`packages.txt`)**：使用 `pacman -Q` 检查官方仓库依赖。若存在未安装的包，脚本仅打印精确的 `sudo pacman -Syu --needed -- ...` 命令并安全退出（严格遵循 Arch 防部分升级铁律，绝不使用 `pacman -Sy`，也绝不擅自自动运行 `sudo`）。
2. **Niri KDL 预校验**：执行 `niri validate -c niri/config.kdl` 与 `niri validate -c niri/preview.kdl`。
3. **编译并链接二进制**。`./control.sh build` 执行 `cargo build --workspace --release --locked`，固定使用仓库的 `target/`，避免链接旧构建结果。确认全部 12 个程序齐备后，脚本会暂存 Bash、Fish、Zsh 的补全和下列 9 个指向 `target/release/` 的链接。链接目录为 `${XDG_BIN_HOME:-~/.local/bin}/`。
   - `niridesk-shell`（常驻空间桌面守护进程，运行于 `Slice=session.slice`；用户应用经 `systemd-run --user --scope --slice=app.slice` 隔离）
   - `niridesk-studio`（All-in-One **11 页：`Home` 系统总览 + 10 大控制域**系统设置工作台）
   - `niridesk-ctl`（`<0.5ms` CLI 控制器与 Chaos Monkey 压测器）
   - `niridesk-lock`（原生 `ext-session-lock-v1` + `libpam` 会话锁）
   - `niridesk-wallpaperd`（原生 `zwlr_layer_shell_v1` + `libmpv` FFI + `EGL/GLES 3.2` 动态壁纸引擎）
   - `niridesk-stage`（零 GTK 单 `EGL/GLES 3.2` 原生 Wayland 光学舞台，承载 Rail / Micro-OSD / Tooltip 与严格 Idle 0 FPS 渲染）
   - `niridesk-greeter`（原生 Wayland `greetd` 登录界面）
   - `niridesk-capture`（纯 Rust `zwlr_screencopy_manager_v1` 截图、磁吸选区、矢量标注、隐私脱敏与离线 OCR 套件）
   - `niridesk-rgb`（零常驻纯 Rust Linux `hidraw` 主板 ARGB 与 Razer HyperSpeed 鼠标控制器）
4. **备份和部署**。`install`、`repair` 和 `update` 还会在私有目录生成并校验渲染守护配置，然后一并处理下表中的 6 处用户配置。首次接管的原件存入 `${XDG_STATE_HOME:-~/.local/state}/niridesk/backups/<UTC时间戳>.<随机后缀>/`。`deployment-originals.tsv` 记录原件位置、上次部署的摘要和目标路径。更新时保留首份备份与后续手动改动。
5. **校验和重载**。脚本在各目标的同一文件系统中暂存，已有文件通过 GNU `mv --exchange` 交换。交换失败或最终 Niri 校验不通过会逆序回退本次用户文件变更。成功后才重载用户态 systemd。此回退范围不含 Cargo 输出、系统包升级或其他系统配置。

### 托管配置路径清单
| 托管目标 (`$XDG_CONFIG_HOME` 默认 `~/.config`) | 类型 | 来源 |
| :--- | :--- | :--- |
| `~/.config/niri` | 符号链接 | `<repo>/niri` |
| `~/.config/systemd/user/niridesk-niri.target` | 符号链接 | `<repo>/systemd/niridesk-niri.target` |
| `~/.config/systemd/user/niridesk-shell.service` | 渲染单元 | `<repo>/systemd/niridesk-shell.service.in` |
| `~/.config/systemd/user/niri.service.d/10-gpu-render-guard.conf` | 渲染 drop-in | `<repo>/systemd/niri.service.d/10-gpu-render-guard.conf.in`（运行 `tools/niri-render-guard.sh`） |
| `~/.config/xdg-desktop-portal/niri-portals.conf` | 符号链接 | `<repo>/portals/niri-portals.conf`（显式固定 `FileChooser=gtk;`） |
| `~/.config/xdg-desktop-portal-wlr/config` | 符号链接 | `<repo>/portals/xdg-desktop-portal-wlr.conf` |

> **机器本地 Niri 配置与模板说明**：`niri/monitor.kdl`、`niri/conf/display-settings.kdl`、`niri/conf/render-guard.kdl` 与 `niri/conf/xe-vrr-matches.conf` 均已被 `.gitignore` 取消追踪（仓库仅随附硬件无关的 `*.example` 模板：`monitor.kdl.example`、`conf/display-settings.kdl.example`、`conf/render-guard.kdl.example`、`conf/xe-vrr-matches.conf.example`）。新克隆机器无需复制即可直接通过 `niri validate -c niri/config.kdl`（全部 `optional=true`），按需从 `.example` 复制启用或交由 Studio Domain 3 / `niri-render-guard.sh` 自动生成；默认光标主题使用官方 `Adwaita`（由 `gtk4` 依赖 `adwaita-cursors` 提供），可在 Studio Domain 1 按需替换为自定义主题。

> **硬件与衍生版兼容说明**：无论宿主机使用 `paru`、`yay` 或仅官方 `pacman`，也不论使用 Intel / AMD / NVIDIA 单卡或多卡、内置笔记本背光或外接 DDC/CI 显示器、Btrfs/Snapper 或 ext4，核心安装流程完全通用；缺少可选组件（如 `waydroid`、`mangohud`、`scx-scheds`、`gamemode`、`ddcutil`、`niridesk-rgb` 对应硬件）时均优雅降级，不阻断部署与启动。亦可使用 `./control.sh repair`（`install` 的等价修复别名）修复链接与用户单元。

---

## 2. 清理冗余第三方桌面组件

NiriDesk 已原生集成状态栏、启动器、系统托盘、D-Bus 通知、壁纸交叉渐变、截图标注、Wayland 剪贴板、空闲定时器、硬件色温夜览与会话锁。运行以下命令可只读分析本机逆向依赖并打印精确清理指令：

```bash
./control.sh print-sudo-cleanup
# 或使用系统优化审计脚本预览：
./tools/system_optimize.sh --dry-run
```

先核对 `./control.sh print-sudo-cleanup` 输出的本机清单和反向依赖。确需移除旧桌面组件时，逐项确认后使用 `pacman -R`，保留软件包的备份文件处理和依赖保护。以下包名仅作示例，可保留 `swaylock` 用于应急。

```bash
sudo pacman -R -- eww gtk-layer-shell anyrun swaync swaybg swayidle cliphist wlsunset
```

> **关于 PAM 锁屏兼容性**：卸载 `swaylock` 会移除 `/etc/pam.d/swaylock`。`niridesk-lock` 与 `niridesk-sys::pam` 内置三级无特权回退探测（`/etc/pam.d/niridesk-lock` $\rightarrow$ `/etc/pam.d/swaylock` $\rightarrow$ `util-linux` 自带的 `/etc/pam.d/login`），解锁链路始终可用。

---

## 3. 可选官方仓库增强包与系统级切换（零 AUR 依赖）

核心桌面仅依赖 `packages.txt` 列出的官方仓库必需包。截图与剪贴板可在未安装文字识别引擎时正常使用。需要文字识别时可选装 `tesseract` 和对应语言包。录屏、性能调度、传感器、开发工具和登录管理器也可按需选择。以下为可选套装示例。

```bash
# 通用现代开发与桌面伴侣（按需增删）：
sudo pacman -Syu --needed -- greetd nautilus yazi zed neovim fd fzf lazygit rust-analyzer lua-language-server doggo power-profiles-daemon scx-scheds gamemode earlyoom zram-generator lm_sensors nvtop btop ffmpeg tesseract tesseract-data-eng tesseract-data-chi_sim pacman-contrib mangohud

# 按实际显卡选装驱动/遥测伴侣（仅安装本机存在的硬件对应包）：
# Intel:  intel-media-driver mesa
# AMD:    mesa
# NVIDIA: nvidia-utils
```

### 可选系统级切入检查 (`print-cutover`)
所有系统级文件（`/etc`、`/usr/local/bin`）均**不会**被安装脚本静默写入。如需启用 `niridesk-greeter` 登录器、非特权 ARGB/鼠标 `udev` 规则、THP `madvise` 游戏防抖动规则或 `snapper-cleanup` 重试 drop-in，请先只读检查：

```bash
./control.sh print-cutover   # 只读比对仓库模板与宿主 /etc 状态并打印精确手动 sudo 命令
```

涵盖的可选系统级映射：
- `/usr/local/bin/niridesk-greeter` $\leftarrow$ `target/release/niridesk-greeter`
- `/usr/local/bin/niridesk-scheduler` $\leftarrow$ `target/release/niridesk-scheduler`
- `/usr/local/bin/niridesk-admin` $\leftarrow$ `target/release/niridesk-admin`
- `/usr/local/bin/niridesk-accounts` $\leftarrow$ `target/release/niridesk-accounts`
- `/etc/udev/rules.d/65-niridesk-rgb.rules` $\leftarrow$ `systemd/udev/65-niridesk-rgb.rules`（Razer `uaccess` 仅限定鼠标 HID 接口 `03/01/02`）
- `/etc/greetd/{config.toml,niri-greeter.kdl}` $\leftarrow$ `systemd/greetd/{config.toml,niri-greeter.kdl}`（默认 `Adwaita` 光标 + `2s` 缺失/崩溃退避保护）
- `/etc/pam.d/greetd-greeter` $\leftarrow$ `systemd/greetd/pam-greetd-greeter`
- `/etc/systemd/system/snapper-cleanup.service.d/10-retry-lock.conf` $\leftarrow$ `systemd/system/snapper-cleanup-retry.conf`
- `/etc/tmpfiles.d/99-niridesk-thp-madvise.conf` $\leftarrow$ `systemd/tmpfiles/99-niridesk-thp-madvise.conf`（亦可在 `niridesk-studio` 第 10 域通过 Polkit 一键启用）
- 另附只读状态审计行：`/etc/systemd/zram-generator.conf.d/50-niridesk.conf`（兼容检测旧版 `/etc/systemd/zram-generator.conf`）、`/etc/sysctl.d/99-niridesk-studio.conf` 与 `/etc/bluetooth/main.conf` (`Experimental = true`)。

---

## 4. 安全卸载与回退

```bash
./control.sh uninstall --dry-run   # 仅预览将移除的托管链接与将恢复的原备份
./control.sh uninstall             # 确认后恢复可识别的托管项，成功移除托管服务时才停止它
```

卸载仅处理清单中可确认归属的链接、补全和配置。脚本会保留用户后来修改的文件、未登记的同名文件、历史备份和应用数据。旧版两列清单只在目标仍与当前仓库的链接或渲染结果一致时恢复备份。项目改名前的记录仅在旧目录已消失、对应原件位于当前私有备份树内时识别。旧服务和目标单元的备份只保留，不自动移交给新单元。若检测到备份缺失、路径越界或 XDG 目录变动，脚本会先停止并提示。系统软件包和引导安装的系统级模板不在用户态卸载范围内。

## 5. 使用发布包或 Arch 构建配方

正式发布包含 `niridesk-<版本>-x86_64.tar.zst`、`niridesk-<版本>-source.tar.gz`、Arch 软件包、`niridesk-<版本>-recipes.tar.gz` 和 `SHA256SUMS`。解压前核对来源和摘要。若提供签名，请用已独立核实的发布公钥验证。手动触发的工作流只提供未签名的预览产物，不会发布到 GitHub Release 或 Pages。

配方压缩包中的 `niridesk/` 用于源码构建，`niridesk-bin/` 用于预编译包。两者都包含写入该版本真实摘要的 `PKGBUILD` 和由 `makepkg --printsrcinfo` 生成的 `.SRCINFO`。在选定目录以普通用户执行 `makepkg`。本地已有对应的已验证归档时，放到同一目录即可复用。仓库中的配方是发版模板，直接使用模板还需提供可信的 `NIRIDESK_RELEASE_SHA256` 和匹配版本的 `NIRIDESK_PKGVER`，预发布版本中的连字符用下划线表示。
