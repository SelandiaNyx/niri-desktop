# Selandia Niri 项目最高开发规范（AGENTS.md）

> **致所有阅读本仓库的人类开发者与 AI 代理（任何模型、任何会话）**：
> 本文档记录项目所有者（SelandiaNyx）定下的最高工程准则。在阅读代码、修改配置、新增功能、修复 Bug 或重构前，**必须先完整阅读并严格遵守本文档中的每一条规则**。任何违背以下规则的改动均视为不合格。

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

**核心愿景**：本项目的终极目标是打造一个真正的 **All-in-One Studio（`selandia-studio`）**——仅凭这**一个**统一应用，即可安全配置整个操作系统上所有层级（用户态与系统级）的配置文件，并对系统上所有软件、服务与进程进行统一且极简的控制，做到**比 Windows 控制中心更深入操作系统底层，同时比 Windows 与传统 Linux 更加简单直观**。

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
  - **拒绝半成品与碎片化**：严禁把本应在 Studio 内闭环的能力推诿成“请自行打开终端敲命令 / 去改某个隐藏文件”，也不鼓励堆砌十几个风格割裂的独立小工具；新增系统能力优先沉淀为 `selandia-sys` 统一后端 + `selandia-studio` 原生页面/控件。

### 2.4 设计与改动前必做产品自检
每次设计新功能或改造交互前，执行者必须明确核对：
> **「这项能力是否真正收束进了 All-in-One Studio，既直达操作系统底层，又能让用户不查文档、不背路径、不敲命令即可一键安全操作并随时回退？」**

---

*(后续新增规则请按编号依次追加在本文件下方。)*
