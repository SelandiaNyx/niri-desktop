# Selandia Nyx · 通用多显卡遥测、渲染守护与路由指南 (GPU Telemetry & Routing)

> 关联文档：[../AGENTS.md](../AGENTS.md) · [FILE_MAP.md](FILE_MAP.md) · [ARCHITECTURE.md](ARCHITECTURE.md)

Selandia Nyx（`crates/selandia-sys/src/hardware.rs`、`tools/niri-render-guard.sh`、`niri/scripts/gpu-run` 与 `selandia-studio` 第 6/8 域）面向 **所有 `x86_64` Arch Linux 平台** 设计，通过 `/sys/bus/pci/devices` 与 `/dev/dri/by-path` 动态枚举并自适应支持 **AMD (`amdgpu`)、Intel (`xe` / `i915`)、NVIDIA (`nvidia` / `nouveau`)** 的**单核显、单独显及多显卡混合拓扑**，并针对各驱动特性（含校准参考平台 Intel `xe` + `i915` 等）做精确无特权适配。

---

## 1. 无特权多厂商显卡遥测架构 (`selandia-sys::hardware`)

全部硬件采样均以普通桌面用户权限通过内核 ioctl、`/sys` 与 `/proc` 完成，**无需 root 提权或额外后台常驻采集守护进程**：

1. **动态 PCI DRM 自动发现 (`discover_gpus`)**：
   - 自动扫描 `/sys/bus/pci/devices` 中 `0x03*` 显卡设备与 `/dev/dri/by-path/pci-*-render` 节点，结合 DRM 连接器 `connected` 状态、驱动类型（`xe`、`amdgpu`、`i915`、`nvidia`、`nouveau`）与设备定位，自动排序并识别 `iGPU` 与 `dGPU`（彻底避免写死 `0000:03:00.0` 或单一厂商）。
2. **分驱动精确 VRAM 与引擎利用率采样**：
   - **Intel `xe`（如 Arc B580 参考平台）**：直接对渲染节点（如 `/dev/dri/renderD129`）发起单次无特权 ioctl（`DRM_IOCTL_XE_DEVICE_QUERY = 0xc0286440`, `DRM_XE_DEVICE_QUERY_MEM_REGIONS = 1`），读取 `DRM_XE_MEM_REGION_CLASS_VRAM` 整卡真实显存容量与占用（避免共享 DMA-BUF `fdinfo` 重复计数）。
   - **AMD `amdgpu`**：直接读取 sysfs `mem_info_vram_total`、`mem_info_vram_used`、`mem_info_gtt_used` 与 `pp_dpm_sclk`（解析当前激活/最高核心频率 `MHz`）；引擎利用率优先解析 `/proc/<pid>/fdinfo/*` 中的 **`drm-engine-*` 单调纳秒增量**（按 `drm-client-id` 去重），缺失时平滑回退至 sysfs **`gpu_busy_percent`**。
   - **真实引擎利用率 (`fdinfo`)**：Intel 平台对 `/proc/<pid>/fdinfo/*` 中的 `drm-cycles-{rcs,vcs,vecs,bcs,ccs}` 与 `drm-total-cycles-*` 做两次采样增量比值（按 `drm-client-id` 去重），规避高刷输出（如 `160Hz`）下 `gtidle` 常驻 `gt-c0` 造成的假满载误报；AMD 平台使用 `drm-engine-*` 纳秒增量与 `gpu_busy_percent` 双轨兼容。
3. **频率、功耗、温度与风扇传感器**：
   - **核心频率**：按驱动读取 `xe`（`tile0/gt0/freq0/{act_freq,cur_freq,rp0_freq,power_profile}`）、`i915`（`gt/gt0/rps_{act,cur,RP0}_freq_mhz`）或 `amdgpu`（`pp_dpm_sclk`）等对应 sysfs 路径。
   - **实时功耗**：优先按 `hwmon` `energy1_input` 微焦耳差分 `Δenergy1_input / 1e6 / Δt` 计算板载功耗，缺失时平滑回退至 `power1_average` / `power1_input` 与 `power1_cap`。
   - **温度与风扇**：动态解析 `hwmon` 核心/显存温度传感器（如 `temp2_input` / `temp3_input` 及扩展通道）与风扇转速 `fan*_input`。
   - **NVIDIA 兼容降级**：开源 `nouveau` 纳入 DRM 发现；专有 `nvidia` 驱动环境下在检测到可选 `nvidia-utils` (`nvidia-smi`) 且设备**未处于运行时挂起状态**时，采用有界 **`nvidia-smi` 回退（`800 ms` 超时、`8 KiB` 输出上限）**补充利用率、显存、频率、功耗与温度指标；缺失工具时优雅降级，不阻塞系统其他监控。
4. **运行时电源管理保护 (`runtime_status` 守卫 & 按需采样)**：
   - 采样前先检查 `/sys/bus/pci/devices/<slot>/power/runtime_status != "suspended"`，**绝不因读取遥测数据唤醒正在 `D3cold` 休眠的独显**。
   - 轮询仅在 `Quick Control Deck` 展开或 `selandia-studio` 第 6 域 (`PerformanceGaming`) 可见时激活；面板收起后 **0% 空闲采样开销**。

---

## 2. 合成器主渲染卡与驱动规避守护 (`tools/niri-render-guard.sh`)

`tools/niri-render-guard.sh` 与 `niri/scripts/gpu-run` 共同 `source` 单一真源共享分类库 **`tools/lib-gpu-topology.sh`**（只读 sysfs 识别 Intel / AMD Ryzen APU / NVIDIA 核显与独显，不打开 `/dev/dri/*` 也不唤醒休眠独显），避免两份脚本规则漂移。

通过 `~/.config/systemd/user/niri.service.d/10-gpu-render-guard.conf`（由 `systemd/niri.service.d/10-gpu-render-guard.conf.in` 渲染）在 `niri.service` 启动前（`ExecStartPre`）运行纯 Bash 的 `tools/niri-render-guard.sh`，并将受管输出**物理隔离至已被 `.gitignore` 忽略的机器本地文件 `niri/conf/render-guard.kdl`**（模板见 `niri/conf/render-guard.kdl.example`，与 `conf/custom-binds.kdl` 和 `conf/local.kdl` 完全解耦）：

- 动态扫描 `/dev/dri/by-path/pci-*-render` 及各卡 DRM 接口的 `connected` 状态；
- 在多显卡主机上自动锁定已连接显示器的独立显卡至 `niri/conf/render-guard.kdl` 的 `// BEGIN SELANDIA-RENDER-GUARD` .. `// END SELANDIA-RENDER-GUARD` 标记块；
- **可选且无硬编码的 Intel `xe` VRR 规避**：脚本内**不**硬编码任何个人游戏名单。仅在检测到主显示显卡实际使用 Intel `xe` 驱动、未设置 `SELANDIA_DISABLE_XE_VRR_QUIRK=1` 且存在用户自建的 **`niri/conf/xe-vrr-matches.conf`**（git-ignore，模板见 `niri/conf/xe-vrr-matches.conf.example`）时，过滤畸形/越界行并经 `niri validate -c` 校验后才注入 `variable-refresh-rate false` 规则；**AMD (`amdgpu`)、Intel `i915` 与 NVIDIA 平台均保持原生按需 VRR 不受任何误伤**；
- 常规开机标记块一致时执行 **0 次磁盘写入**；若更换 PCIe 插槽、拔除独显退回单卡环境，自动重选或解除 `render-drm-device` 锁定，并自动剥离旧版 `conf/local.kdl` 遗留的 `SELANDIA-RENDER-GUARD` 块，避免 Niri 黑屏或规则重复。

```bash
./tools/niri-render-guard.sh --dry-run --config niri/conf/render-guard.kdl
# 如遇 Intel xe 驱动 VRR 异常排查，可临时禁用可选 xe VRR 规避规则：
SELANDIA_DISABLE_XE_VRR_QUIRK=1 ./tools/niri-render-guard.sh --dry-run --config niri/conf/render-guard.kdl
```

---

## 3. 单应用显卡定向启动与 Studio 集成 (`gpu-run` & `MangoHud`)

在 `selandia-studio` 第 6 域（性能与游戏）或第 8 域（统一应用控制内联 `管理` 弹出层）中，可直接为任意应用配置 **自动 / 独显 (`dgpu`) / 核显 (`igpu`)** 路由（持久化至 `$XDG_STATE_HOME/selandia-niri/gpu_app_prefs.json`），Studio 与 `Omni-Ray` 启动应用时自动注入对应环境变量；同时也可使用纯 Bash 的 `niri/scripts/gpu-run`（共享 `tools/lib-gpu-topology.sh`）直接启动命令行程序或作为 Steam 启动项（`~/.config/niri/scripts/gpu-run dgpu -- %command%`）：

```bash
# 列出当前主机检测到的全部 PCI 渲染节点与对应路由标识（Mesa DRI_PRIME 或 offload=nvidia）
~/.config/niri/scripts/gpu-run --list

# 查看独显/核显动态解析出的环境变量：
# - Mesa (Intel xe/i915、AMD amdgpu、nouveau)：输出 DRI_PRIME=pci-xxxx_xx_xx_x（及可用的 MESA_VK_DEVICE_SELECT=...）
# - 专有 NVIDIA PRIME offload：刻意省略并 unset DRI_PRIME / MESA_VK_DEVICE_SELECT，仅导出
#   __NV_PRIME_RENDER_OFFLOAD=1、__GLX_VENDOR_LIBRARY_NAME=nvidia、__VK_LAYER_NV_optimus=NVIDIA_only
~/.config/niri/scripts/gpu-run --env dgpu
~/.config/niri/scripts/gpu-run --env igpu

# 按需将轻量媒体播放器路由至核显，或将 3D 应用路由至独显
~/.config/niri/scripts/gpu-run igpu -- mpv video.mkv
~/.config/niri/scripts/gpu-run dgpu -- vkcube
```

此外，Studio 第 6 域提供 **MangoHud 4 预设一键切换**（`Minimal` 极简 / `Horizontal` 横向 / `Detailed` 详细 / `Full` 完整诊断）与四角定位控制，原子写入 `~/.config/MangoHud/MangoHud.conf`（与核心桌面完全隔离，无 `mangohud` 时优雅降级）。
