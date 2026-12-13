# Selandia Nyx · 安装、部署与增强工具指南 (Install & Lifecycle)

面向 **Arch Linux** 与 **Niri 26.04+** 的纯原生 Rust + GTK4 用户级空间桌面部署方案。所有核心依赖均来自 **Arch 官方仓库**（**0 必需 AUR 包，0 Python 依赖**）。

---

## 1. 首次安装与日常更新

将仓库克隆或放置于长期保留的目录（如 `~/Selandia's Niri`），以**普通桌面用户**执行（切勿使用 `sudo` 运行脚本本身）：

```bash
./control.sh install
```

### `control.sh` 完整动作流程
1. **只读依赖核查 (`packages.txt`)**：使用 `pacman -Q` 检查官方仓库依赖。若存在未安装的包，脚本仅打印精确的 `sudo pacman -Syu --needed -- ...` 命令并安全退出（严格遵循 Arch 防部分升级铁律，绝不使用 `pacman -Sy`，也绝不擅自自动运行 `sudo`）。
2. **Niri KDL 预校验**：执行 `niri validate -c niri/config.kdl` 与 `niri validate -c niri/preview.kdl`。
3. **编译并原子链接二进制 (`./control.sh build`)**：执行 `cargo build --workspace --release`（LTO + 符号裁剪），并以 POSIX 原子 `mv -Tf` 将以下 4 个原生二进制软链接至 `${XDG_BIN_HOME:-~/.local/bin}/`：
   - `selandia-shell`（常驻空间桌面守护进程，运行于 `Slice=session.slice`；通过 `systemd-run --user --scope --slice=app.slice` 隔离启动的用户应用进程树）
   - `selandia-studio`（10 大控制域系统设置工作台）
   - `selandia-ctl`（`<0.5ms` CLI 控制器与 Chaos Monkey 压测器）
   - `selandia-lock`（原生 `ext-session-lock-v1` + `libpam` 4K 会话锁）
4. **备份与部署配置**：首次接管非本项目的原有文件时，自动备份至 `${XDG_STATE_HOME:-~/.local/state}/selandia-niri/backups/<UTC时间戳>/` 并登记至 `deployment-originals.tsv`，随后部署 6 处托管配置。
5. **重载用户态 systemd**：执行 `systemctl --user daemon-reload`。

### 托管配置路径清单
| 托管目标 (`$XDG_CONFIG_HOME` 默认 `~/.config`) | 类型 | 来源 |
| :--- | :--- | :--- |
| `~/.config/niri` | 符号链接 | `<repo>/niri` |
| `~/.config/systemd/user/selandia-niri.target` | 符号链接 | `<repo>/systemd/selandia-niri.target` |
| `~/.config/systemd/user/selandia-shell.service` | 渲染单元 | `<repo>/systemd/selandia-shell.service.in` |
| `~/.config/systemd/user/niri.service.d/10-gpu-render-guard.conf` | 渲染 drop-in | `<repo>/tools/niri-render-guard.sh` |
| `~/.config/xdg-desktop-portal/niri-portals.conf` | 符号链接 | `<repo>/portals/niri-portals.conf` |
| `~/.config/xdg-desktop-portal-wlr/config` | 符号链接 | `<repo>/portals/xdg-desktop-portal-wlr.conf` |

---

## 2. 清理冗余第三方桌面组件

Selandia Nyx 已原生集成状态栏、启动器、系统托盘、D-Bus 通知、壁纸交叉渐变、Wayland 剪贴板、空闲定时器、硬件色温夜览与会话锁。运行以下命令可只读分析本机逆向依赖并打印精确清理指令：

```bash
./control.sh print-sudo-cleanup
# 或使用系统优化审计脚本预览：
./tools/system_optimize.sh --dry-run
```

在标准环境下，可直接在终端手动执行以下命令移除冗余包（**务必使用 `pacman -Rn`，禁止使用 `-Rns`**，以免级联卸载曾以 `--asdeps` 安装的核心系统守护进程；`grim`、`slurp` 为 OCR/截图所需运行依赖，`swaylock` 默认保留为应急锁屏回退）：

```bash
sudo pacman -Rn -- eww gtk-layer-shell anyrun swaync swaybg swayidle cliphist wlsunset
```

> **关于 PAM 锁屏兼容性**：卸载 `swaylock` 会一并移除 `/etc/pam.d/swaylock`。`selandia-lock` 与 `selandia-sys::pam` 内置了三级无特权回退探测（`/etc/pam.d/selandia-lock` $\rightarrow$ `/etc/pam.d/swaylock` $\rightarrow$ `util-linux` 自带的 `/etc/pam.d/login`），因此卸载 `swaylock` 后锁屏与解锁依然 100% 正常工作。

---

## 3. 可选屏幕录屏、离线 OCR 与动态壁纸增强包

静态高清壁纸（PNG/JPEG/WebP/SVG）及 Steam Workshop 预览帧均由 `selandia-shell` 内置的原生 GTK4 `Layer::Background` GPU 交叉淡入层直接渲染。

`grim`、`slurp`、`tesseract`、`tesseract-data-eng` 与 `xdg-desktop-portal-gnome`（支持逐窗口共享与 Niri 动态投屏目标；未安装时自动回退 `wlr`）已纳入 `packages.txt` 核心清单。如需额外开启硬件屏幕录制 (`Mod+Shift+R`)、中文 OCR 字库、截图交互标注或动态视频/创意工坊场景壁纸，可按需选装（也可在 `selandia-studio` 第 8 域 **软件与安全** 中一键调起终端安装）：
- **官方仓库增强包**：
  ```bash
  sudo pacman -Syu --needed -- power-profiles-daemon scx-scheds satty tesseract-data-chi_sim gpu-screen-recorder ffmpeg btop nvtop cava mpv lsp-plugins-lv2
  ```
- **可选 AUR 动态壁纸与指针主题**：
  ```bash
  paru -S --needed mpvpaper bibata-cursor-theme-bin
  # Steam Workshop 431960 实时场景渲染器（需本机正版 Wallpaper Engine 资源目录）：
  paru -S --needed linux-wallpaperengine-git
  ```

---

## 4. 安全卸载与回退

```bash
./control.sh uninstall --dry-run   # 仅预览将移除的托管链接与将恢复的原备份
./control.sh uninstall             # 交互确认后停止 selandia-shell、恢复原配置并重载 systemd --user
```

卸载操作仅移除本项目托管的符号链接/单元并还原首次备份，**完整保留**系统软件包与 `~/.local/state/selandia-niri/` 中的用户壁纸配置、AI 会话与剪贴板/通知 SQLite 数据库及历史备份归档。
