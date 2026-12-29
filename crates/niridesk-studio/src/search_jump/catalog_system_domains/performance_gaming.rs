//! Static `Ctrl+K` jump-bar card specs for Domain 6 (`Performance & Gaming`).
//!
//! - **What this file owns**: Ordered `StaticCardSpec` entries for `StudioTab::PerformanceGaming`
//!   (excluding Wave E convergence cards kept in `wave_e_convergence.rs` to preserve catalog order).
//! - **Does NOT own**: Catalog assembly (`mod.rs`), ranking logic, or widget registration.
//! - **Purity invariant**: Every `zh`/`en` title and subtitle must remain single-language pure.

use niridesk_ipc::StudioTab;

use super::super::model_and_search::StaticCardSpec;

pub(super) const CARDS: &[StaticCardSpec] = &[
    // Domain 6: Performance & Gaming
    StaticCardSpec {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-modes",
        zh: "性能模式与自动游戏识别",
        en: "Performance profiles and automatic gaming mode",
        sub_zh: "核对电源档位，切换或撤销偏好，按需启用游戏临时加速",
        sub_en: "Review the active power profile, switch or undo preferences, and opt in to game detection",
        kw: "perf-modes performance eco balanced gaming auto game focus power profiles daemon gamemode undo 性能 节能 均衡 游戏模式 自动游戏 电源档位 撤销",
    },
    StaticCardSpec {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-scx-silicon",
        zh: "内核调度与处理器性能",
        en: "Kernel scheduler and CPU performance",
        sub_zh: "核对扩展调度状态，预览、保存或撤销调度预设，调节处理器调速与睿频",
        sub_en: "Check sched_ext, review, save or undo defaults, and adjust CPU frequency and boost",
        kw: "sched_ext scx scx_loader scx_loader.toml scx.service eevdf scx_eevdf scx_cosmos scx_cake scx_lavd scx_bpfland scx_rusty scx_flash cpu governor epp turbo boost 内核调度 睿频 调速器 调度器 调度预设 撤销",
    },
    StaticCardSpec {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-hwmon-matrix",
        zh: "全系统 hwmon 温度与风扇转速矩阵",
        en: "Full-System hwmon Thermal & Fan RPM Matrix",
        sub_zh: "按处理器、显卡、存储与主板分类监控全机传感器温度与风扇 RPM 转速",
        sub_en: "Monitor full-system hwmon temperatures and fan RPM sensors across CPU, GPU, storage, and motherboard",
        kw: "hwmon temperature thermal fan rpm sensors cpu gpu nvme motherboard 温度 风扇 转速 传感器 散热",
    },
    StaticCardSpec {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-device-tree",
        zh: "PCIe / IOMMU 与 USB 设备拓扑树及脱敏诊断",
        en: "PCIe / IOMMU & USB Device Tree and Diagnostic Export",
        sub_zh: "查看全机 PCIe 链路、内核驱动与 IOMMU 分组，检查 USB 速率并一键复制脱敏诊断报告",
        sub_en: "Inspect PCIe link speeds, drivers, IOMMU groups, and USB speeds with one-click sanitized diagnostics",
        kw: "pcie pci iommu vfio usb speed mbps driver lspci lsusb diagnostic report sanitize 设备树 拓扑 诊断报告 脱敏",
    },
    StaticCardSpec {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-wireless-battery",
        zh: "无线外设电量中心",
        en: "Wireless Device Batteries",
        sub_zh: "查看正在运行的服务报告的外设电量，按需读取单个设备或前往鼠标设置",
        sub_en: "View battery reports from running services. Read one device on demand or open mouse controls",
        kw: "perf-wireless-battery wireless battery mouse keyboard headset gamepad bluetooth bluez upower hid razer 无线外设 无线设备 电量 鼠标 键盘 耳机 手柄 蓝牙电量",
    },
    StaticCardSpec {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-usb-power",
        zh: "USB 省电、电池限充与电源键策略",
        en: "USB power, battery limits and power buttons",
        sub_zh: "管理单个 USB 连接的自动休眠，检查和调整电池充电上限、电源键与合盖动作",
        sub_en: "Manage USB autosuspend for one connection and review charge limits, power buttons and lid actions",
        kw: "perf-usb-power usb autosuspend udev runtime connection battery charge threshold limit power button lid logind USB防断连 防休眠 自动休眠 省电 当前连接 电池充电上限 限充 充电起点 充电模式 撤销 合盖 电源键 battery stop charge ceiling charging mode undo power key long press docked external power lid switch inhibitors systemd-logind login1 长按 短按 接入电源 外接电源 扩展坞 抑制 登录服务",
    },
    StaticCardSpec {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-mangohud",
        zh: "MangoHud 游戏性能浮层四档预设",
        en: "MangoHud 4-Preset Gaming HUD Overlay",
        sub_zh: "一键切换极简帧率、横条基础信息、详细监控与完整信息四种 MangoHud 样式与角落位置",
        sub_en: "Switch between Minimal FPS, Horizontal Bar, Detailed, and Full MangoHud presets and corner positions",
        kw: "mangohud hud fps overlay minimal horizontal detailed full frametime 帧率 浮层 监控 极简 横条 详细 完整",
    },
    StaticCardSpec {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-cockpit",
        zh: "处理器与显卡实时监控图表",
        en: "Processor & GPU Live Telemetry Curves",
        sub_zh: "实时查看 CPU 负载、温度频率及显卡显存占用、功耗与风扇转速",
        sub_en: "Monitor live CPU load, clocks, and GPU VRAM usage, board power, and thermals",
        kw: "cpu gpu processor graphics vram watts temp fan 处理器 显卡 显存 温度 功耗 风扇",
    },
    StaticCardSpec {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-net-disk-io",
        zh: "网络吞吐与物理磁盘读写实时波形",
        en: "Live Network & Physical Disk I/O Waveforms",
        sub_zh: "实时采样活跃网卡收发速率、物理硬盘读写 MB/s 与 IOPS 波形及设备状态",
        sub_en: "Stream real-time network RX/TX, physical disk read/write MB/s, and IOPS waveforms",
        kw: "network disk io throughput waveform mb/s kb/s iops nvme nic rx tx packets 网络吞吐 磁盘读写 波形 网卡 硬盘 流量 速率",
    },
    StaticCardSpec {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-gpu-routing",
        zh: "应用级显卡路由、CPU 绑核与启动配方",
        en: "Per-App GPU Routing, CPU Affinity & Launch Recipes",
        sub_zh: "为软件配置独显/核显策略、CPU 核心绑定、GameMode、MangoHud、强制 Wayland 与环境变量",
        sub_en: "Assign dGPU/iGPU policy, CPU core pinning, GameMode, MangoHud, Force Wayland, and custom env recipes",
        kw: "gpu routing dgpu igpu discrete integrated cpu affinity core pin p-core e-core ht smt taskset gamemode mangohud wayland proton env 独显 核显 显卡分配 核心绑定 绑核 P核 E核 超线程 启动配方 环境变量",
    },
    StaticCardSpec {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-app-profiles",
        zh: "应用启动配方 (GameMode / MangoHud / Wayland)",
        en: "Per-App Launch Profiles (GameMode / MangoHud / Wayland)",
        sub_zh: "定制单个应用的 GameMode、MangoHud、强制 Wayland 与自定义环境变量启动配方",
        sub_en: "Configure per-application GameMode, MangoHud, Force Wayland, and custom environment variables",
        kw: "app launch profiles gamemode gamemoderun mangohud force wayland proton sdl electron custom env app_launch_profiles.json 启动配方 游戏模式 环境变量",
    },
    StaticCardSpec {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-processes",
        zh: "实时进程、优先级、绑核与 GPU 任务管理器",
        en: "Live Process, Priority, Affinity & GPU Task Manager",
        sub_zh: "支持实时刷新、进程优先级调节、即时 CPU 绑核、暂停恢复、cgroup 详情与安全结束进程",
        sub_en: "Live auto-refresh task manager with nice priority, CPU affinity, suspend/resume, cgroup inspection, and kill",
        kw: "process task manager pid cpu ram kill terminate sigkill sigstop suspend resume nice renice priority affinity cgroup live 进程 任务管理器 内存 结束进程 优先级 绑核 暂停 恢复 实时刷新",
    },
    StaticCardSpec {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-power-timers",
        zh: "空闲自动锁屏、息屏与休眠计时器",
        en: "Idle Auto-Lock, Screen-Off & Suspend Power Timers",
        sub_zh: "配置无操作自动锁定会话、关闭显示器背光与系统待机休眠时间",
        sub_en: "Configure idle durations before locking session, turning off displays, and suspending",
        kw: "power idle lock screen suspend sleep timer 电源 锁屏 息屏 休眠 待机",
    },
];
