# Selandia Nyx · Intel Arc B580 (`xe`) 硬件遥测与双显卡路由指南

Selandia Nyx (`crates/selandia-sys/src/hardware.rs`、`tools/niri-render-guard.sh` 与 `niri/scripts/gpu-run`) 针对 **Linux 7.x `xe` + `i915` 双显卡架构**（例如 **Intel Core Ultra 7 270K Plus 核显 `0000:00:02.0` + Intel Arc B580 独显 `0000:03:00.0`**，以及 AMD `amdgpu` / NVIDIA 平台）进行了底层实机校准。

---

## 1. 无特权 `xe` 驱动遥测技术细节 (`selandia-sys`)

全部硬件采样均以普通桌面用户权限直接通过内核 ioctl 与 `/sys`、`/proc` 完成，**无需 root 提权或后台监控守护进程**：

1. **整卡精确 VRAM 总量与实时占用 (`DRM_IOCTL_XE_DEVICE_QUERY`)**：
   - 传统 sysfs 在 Intel `xe` 驱动下不暴露 `mem_info_vram_total`，而逐进程累加 `fdinfo` 会因共享 DMA-BUF 缓冲区造成严重重复计数。
   - `selandia-sys::hardware::query_xe_vram_ioctl` 直接对 `/dev/dri/renderD129` 发起单次无特权 ioctl（`DRM_IOCTL_XE_DEVICE_QUERY = 0xc0286440`, `DRM_XE_DEVICE_QUERY_MEM_REGIONS = 1`），一次系统调用即可读取 `DRM_XE_MEM_REGION_CLASS_VRAM` 的精确整卡 `total_size`（Arc B580 实测 `12,809,404,416 B = 11.93 GiB`）与实时 `used` 字节数。
2. **真实引擎利用率（规避 160Hz `gtidle` 假满载陷阱）**：
   - 在 `3840×2160 @ 160Hz` 高刷合成输出下，Arc B580 的 `gtidle/idle_residency_ms` 持续驻留在 `gt-c0` 状态，若按驻留反比计算会错误报告 `99.8%` 满载。
   - `selandia-sys` 直接采样 `/proc/<pid>/fdinfo/*` 中 `drm-cycles-{rcs,vcs,vecs,bcs,ccs}` 与 `drm-total-cycles-*` 的两次采样增量比值（对共享 `drm-client-id` 自动去重），报告真实渲染/编解码/计算引擎负载（空闲桌面实测 `0–2%`）。
3. **频率、板载功耗、双温度与风扇转速**：
   - 核心频率：读取 `device/tile0/gt0/freq0/{act_freq,cur_freq,rp0_freq,power_profile}`（Arc B580 `rp0 = 2850 MHz`）。
   - 实时功耗：读取 `hwmon` 下 `energy1_input` 微焦耳累计值，按 `Δenergy1_input / 1e6 / Δt` 计算精确板载瓦数。
   - 温度与风扇：分别读取 `temp2_input` (`pkg` 核心温度)、`temp3_input` (`vram` 显存温度) 与 `fan1..3_input` (RPM)。
4. **运行时电源管理保护 (`runtime_status` 守卫 & 按需采样)**：
   - 探测前必先检查 `/sys/bus/pci/devices/<slot>/power/runtime_status != "suspended"`，绝不因读取传感器强行唤醒休眠显卡。
   - 硬件轮询**仅在 `Quick Control Deck` 展开或 `selandia-studio` 性能与游戏域 (`PerformanceGaming`) 可见时激活**；面板关闭时采样定时器彻底停摆（**0% 空闲 CPU 开销**）。

---

## 2. 合成器主渲染卡拓扑守护 (`tools/niri-render-guard.sh`)

通过 `~/.config/systemd/user/niri.service.d/10-gpu-render-guard.conf` 在 `niri.service` 启动前（`ExecStartPre`）运行纯 Bash 的 `tools/niri-render-guard.sh`：
- 扫描 `/dev/dri/by-path/pci-*-render` 及各卡 DRM 接口的 `connected` 状态；
- 在多显卡主机上自动锁定已连接显示器的独立显卡（如 `/dev/dri/by-path/pci-0000:03:00.0-render`）至 `niri/conf/local.kdl` 的受管标记块；
- 常规开机标记块一致时执行 **0 次磁盘写入**；若更换主板插槽或拔除独显退回单卡环境，自动改写或解除 `render-drm-device` 锁定，彻底杜绝 Niri 启动黑屏。

```bash
./tools/niri-render-guard.sh --dry-run --config niri/conf/local.kdl
```

---

## 3. 单应用显卡定向启动 (`niri/scripts/gpu-run` & `gpu_app_prefs.json`)

可在 `selandia-studio` 性能与游戏域中配置单应用显卡偏好（持久化至 `gpu_app_prefs.json`），或通过纯 Bash 的 `niri/scripts/gpu-run` 在核显与独显之间按应用精确分流（可直接用于命令行、`.desktop` 覆盖或 Steam 启动项 `~/.config/niri/scripts/gpu-run dgpu -- %command%`）：

```bash
# 列出当前主机检测到的全部 PCI 渲染节点与对应 DRI_PRIME 标签
~/.config/niri/scripts/gpu-run --list

# 查看独显/核显注入环境变量（如 DRI_PRIME=pci-0000_03_00_0）
~/.config/niri/scripts/gpu-run --env dgpu
~/.config/niri/scripts/gpu-run --env igpu

# 指定在核显运行轻量播放器（降低独显高负载或显存占用），或在 Arc B580 独显运行 3D 程序
~/.config/niri/scripts/gpu-run igpu -- mpv video.mkv
~/.config/niri/scripts/gpu-run dgpu -- vkcube
```
