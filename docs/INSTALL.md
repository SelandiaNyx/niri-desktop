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
3. **编译并原子链接二进制 (`./control.sh build`)**：执行 `cargo build --workspace --release`（LTO + 符号裁剪），并以 POSIX 原子 `mv -Tf` 将全部 8 个原生二进制软链接至 `${XDG_BIN_HOME:-~/.local/bin}/`：
   - `selandia-shell`（常驻空间桌面守护进程，运行于 `Slice=session.slice`；通过 `systemd-run --user --scope --slice=app.slice` 隔离启动的用户应用进程树）
   - `selandia-studio`（10 大控制域系统设置工作台）
   - `selandia-ctl`（`<0.5ms` CLI 控制器与 Chaos Monkey 压测器）
   - `selandia-lock`（原生 `ext-session-lock-v1` + `libpam` 4K 会话锁）
   - `selandia-wallpaperd`（原生 `zwlr_layer_shell_v1` + `libmpv` FFI + `EGL/GLES 3.2` 300ms GPU 交叉淡入动态壁纸引擎）
   - `selandia-greeter`（原生 Wayland `greetd` 登录界面，4K 磨砂玻璃视觉统一）
   - `selandia-capture`（纯 Rust `zwlr_screencopy_manager_v1` 截图、磁吸选区、矢量标注、隐私脱敏与离线 OCR 套件）
   - `selandia-rgb`（零常驻纯 Rust Linux `hidraw` 主板 ARGB 与 Razer HyperSpeed 鼠标控制器）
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

在标准环境下，可直接在终端手动执行以下命令移除冗余包（**务必使用 `pacman -Rn`，禁止使用 `-Rns`**，以免级联卸载曾以 `--asdeps` 安装的核心系统守护进程；截图/选区/标注现已由原生 `selandia-capture` 提供，视频壁纸由原生 `selandia-wallpaperd` + `mpv` 提供，`swaylock` 默认保留为应急锁屏回退）：

```bash
sudo pacman -Rn -- eww gtk-layer-shell anyrun swaync swaybg swayidle cliphist wlsunset
```

> **关于 PAM 锁屏兼容性**：卸载 `swaylock` 会一并移除 `/etc/pam.d/swaylock`。`selandia-lock` 与 `selandia-sys::pam` 内置了三级无特权回退探测（`/etc/pam.d/selandia-lock` $\rightarrow$ `/etc/pam.d/swaylock` $\rightarrow$ `util-linux` 自带的 `/etc/pam.d/login`），因此卸载 `swaylock` 后锁屏与解锁依然 100% 正常工作。

---

## 3. 可选官方仓库伴侣工具与系统级切换（零 AUR 依赖）

动态视频壁纸（`selandia-wallpaperd` + 官方 `mpv`/`libmpv`）、截图磁吸标注与离线 OCR 采集（`selandia-capture`）、Qt6 融合样式与图标（`qt6ct` + `papirus-icon-theme`）、`tesseract`、`tesseract-data-eng` 与 `xdg-desktop-portal-gnome` 均已纳入 `packages.txt` 核心清单（**0 必需 AUR 包**）。如需额外开启现代开发伴侣、硬件屏幕录制 (`Mod+Shift+R`)、中文 OCR 字库或 `greetd` 原生登录，可按需从 Arch 官方 `extra` 仓库选装：
- **官方 `extra` 仓库现代伴侣与增强包**：
  ```bash
  sudo pacman -Syu --needed -- greetd nautilus yazi zed neovim fd fzf lazygit rust-analyzer lua-language-server doggo power-profiles-daemon scx-scheds tesseract-data-chi_sim gpu-screen-recorder ffmpeg btop nvtop
  ```
- **可选系统级切换检查（`selandia-greeter` / `99-selandia-rgb.rules` / `greetd` / `snapper-cleanup`）**：
  ```bash
  ./control.sh print-cutover   # 只读检查系统文件状态并打印精确的手动 sudo install 指引（绝不自动执行 sudo）
  ```

---

## 4. 安全卸载与回退

```bash
./control.sh uninstall --dry-run   # 仅预览将移除的托管链接与将恢复的原备份
./control.sh uninstall             # 交互确认后停止 selandia-shell、恢复原配置并重载 systemd --user
```

卸载操作仅移除本项目托管的符号链接/单元并还原首次备份，**完整保留**系统软件包与 `~/.local/state/selandia-niri/` 中的用户壁纸配置、AI 会话与剪贴板/通知 SQLite 数据库及历史备份归档。
