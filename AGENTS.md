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

*(后续新增规则请按编号依次追加在本文件下方。)*
