# NiriDesk · 通用多显卡遥测、渲染守护与路由指南 (GPU Telemetry & Routing)

> 关联文档：[../AGENTS.md](../AGENTS.md) · [FILE_MAP.md](FILE_MAP.md) · [ARCHITECTURE.md](ARCHITECTURE.md)

NiriDesk（`crates/niridesk-sys/src/hardware/`、`tools/niri-render-guard.sh`、`niri/scripts/gpu-run` 与 `niridesk-studio` 第 6/8 域）面向 **所有 `x86_64` Arch Linux 平台** 设计，通过 `/sys/bus/pci/devices` 与 `/dev/dri/by-path` 动态枚举并自适应支持 **AMD (`amdgpu`)、Intel (`xe` / `i915`)、NVIDIA (`nvidia` / `nouveau`)** 的**单核显、单独显及多显卡混合拓扑**，并针对各驱动特性（含校准参考平台 Intel `xe` + `i915` 等）做精确无特权适配。

---

## 1. 无特权多厂商显卡遥测架构 (`niridesk-sys::hardware`)

全部硬件采样均以普通桌面用户权限通过内核 ioctl、`/sys` 与 `/proc` 完成，**无需 root 提权或额外后台常驻采集守护进程**：

1. **独立的显卡清单**
   - 枚举 `/sys/class/drm/cardN` 与对应设备、驱动和渲染节点。型号优先读取本机已有的 udev 硬件数据库标签，缺失时显示厂商与设备编号。标签只供阅读。休眠设备仍可出现在启动选项里。
   - 通过总线拓扑、同槽功能和驱动属性是否存在来判断集成或独立显卡。大容量共享显存和小容量独立显存都可能存在，不能按容量猜测。启动分类不读取 PCIe 链路属性，连[查询最大链路宽度](https://codebrowser.dev/linux/linux/drivers/pci/pci-sysfs.c.html#215)都可能使设备恢复供电。
2. **分驱动精确 VRAM 与引擎利用率采样**：
   - **Intel `xe`** 检查渲染节点字符设备号、驱动与目标设备，打开前后再次检查。以只读方式通过两次 `DRM_IOCTL_XE_DEVICE_QUERY` 分别获取缓冲区大小与显存区域。设备变化时不使用旧结果。
   - **AMD `amdgpu`**：直接读取 sysfs `mem_info_vram_total`、`mem_info_vram_used`、`mem_info_gtt_used` 与 `pp_dpm_sclk`（解析当前激活/最高核心频率 `MHz`）；引擎利用率优先解析 `/proc/<pid>/fdinfo/*` 中的 **`drm-engine-*` 单调纳秒增量**（按 `drm-client-id` 去重），缺失时平滑回退至 sysfs **`gpu_busy_percent`**。
   - **真实引擎利用率 (`fdinfo`)**：Intel 平台对 `/proc/<pid>/fdinfo/*` 中的 `drm-cycles-{rcs,vcs,vecs,bcs,ccs}` 与 `drm-total-cycles-*` 做两次采样增量比值（按 `drm-client-id` 去重），规避高刷输出（如 `160Hz`）下 `gtidle` 常驻 `gt-c0` 造成的假满载误报；AMD 平台使用 `drm-engine-*` 纳秒增量与 `gpu_busy_percent` 双轨兼容。
   - 只为允许轮询的显卡采样。扫描限制进程数、描述符数、计数器数和总字节数，无需读取命令行或打开渲染设备。超过全局预算时舍弃本轮文件描述符样本。单卡计数无效时单独降级。如无可靠驱动读数或可比较的两次样本，侧栏与 Studio 显示未知。旧版侧栏消息中的显式零值仍按 0% 显示。
3. **频率、功耗、温度与风扇传感器**：
   - **核心频率**：按驱动读取 `xe`（`tile0/gt0/freq0/{act_freq,cur_freq,rp0_freq,power_profile}`）、`i915`（`gt/gt0/rps_{act,cur,RP0}_freq_mhz`）或 `amdgpu`（`pp_dpm_sclk`）等对应 sysfs 路径。
   - **实时功耗**：优先按 `hwmon` `energy1_input` 微焦耳差分 `Δenergy1_input / 1e6 / Δt` 计算板载功耗，缺失时平滑回退至 `power1_average` / `power1_input` 与 `power1_cap`。
   - **温度与风扇**：动态解析 `hwmon` 核心/显存温度传感器（如 `temp2_input` / `temp3_input` 及扩展通道）与风扇转速 `fan*_input`。
   - **NVIDIA** 支持 `nouveau` 枚举。专有驱动的可选 `nvidia-smi` 回退限时 800 毫秒、输出上限 8 KiB。仅所有绑定的同驱动设备均符合轮询条件时调用，按 PCI 地址请求并核对唯一返回行。
4. **运行时电源管理**
   - 只有 [Linux 运行状态](https://github.com/torvalds/linux/blob/master/drivers/base/power/sysfs.c) 为 `active` 且 PCI 状态为 `D0` 或无该可选属性时，才允许读取实时数据。禁用运行时电源管理的 `unsupported` 设备还须明确报告 `D0`。休眠、过渡态、冲突或读失败均跳过。
   - 周期采样还要求 `power/control=on`，或处于 `auto` 且至少一个连接器同时报告已连接与已启用。纯渲染副卡即使在执行任务也可能没有读数。显卡睡眠和暂停采样分开展示，不把缺失功耗当零。断开、换卡或中断采样会丢弃原计数基线。
   - 读取 [xe 的进程计数器](https://github.com/torvalds/linux/blob/master/drivers/gpu/drm/xe/xe_drm_client.c) 也可能申请电源引用。查询前按实际设备号再核对。用户态检查不能锁定下一瞬间的内核状态，模拟测试无法证明所有硬件组合的唤醒次数。程序不会为采样修改任何电源设置。

---

## 2. 合成器主渲染卡与驱动规避守护 (`tools/niri-render-guard.sh`)

`tools/niri-render-guard.sh` 与 `niri/scripts/gpu-run` 共同 `source` 单一真源共享分类库 **`tools/lib-gpu-topology.sh`**（只读 sysfs 识别 Intel / AMD Ryzen APU / NVIDIA 核显与独显，不打开 `/dev/dri/*` 也不唤醒休眠独显），避免两份脚本规则漂移。

通过 `~/.config/systemd/user/niri.service.d/10-gpu-render-guard.conf`（由 `systemd/niri.service.d/10-gpu-render-guard.conf.in` 渲染）在 `niri.service` 启动前（`ExecStartPre`）运行纯 Bash 的 `tools/niri-render-guard.sh`，并将受管输出**物理隔离至已被 `.gitignore` 忽略的机器本地文件 `niri/conf/render-guard.kdl`**（模板见 `niri/conf/render-guard.kdl.example`）。

- 动态扫描 `/dev/dri/by-path/pci-*-render` 及各卡 DRM 接口的 `connected` 状态；
- 在多显卡主机上自动锁定已连接显示器的独立显卡至 `niri/conf/render-guard.kdl` 的 `// BEGIN NIRIDESK-RENDER-GUARD` .. `// END NIRIDESK-RENDER-GUARD` 标记块；
- **可选且无硬编码的 Intel `xe` VRR 规避**：脚本内**不**硬编码任何个人游戏名单。仅在检测到主显示显卡实际使用 Intel `xe` 驱动、未设置 `NIRIDESK_DISABLE_XE_VRR_QUIRK=1` 且存在用户自建的 **`niri/conf/xe-vrr-matches.conf`**（git-ignore，模板见 `niri/conf/xe-vrr-matches.conf.example`）时，过滤畸形/越界行并经 `niri validate -c` 校验后才注入 `variable-refresh-rate false` 规则；**AMD (`amdgpu`)、Intel `i915` 与 NVIDIA 平台均保持原生按需 VRR 不受任何误伤**；
- 常规开机时已识别的标记块保持一致就不会写盘。更换插槽或退回单卡时可重选或解除锁定。

**手写设置与旧版迁移**。脚本只接受一对独占整行的标记。它核对新生成的内容摘要，对旧版仅接受已知模板、标准选卡格式或与当前生成结果相同的内容。标记缺失且文件非空、重复、嵌套、顺序错误、内容被编辑或块外已指定渲染设备时，都会保留原件。自定义目标可用新文件、空文件或已受管文件，已知的其他配置分片受保护。支持整个 Niri 目录的符号链接，拒绝文件本身的链接和多重硬链接。

仅在目标名为 `render-guard.kdl` 时检查相邻的 `local.kdl`。如果旧块可确认来源且与目标一致或目标尚未初始化，脚本会保留原来块外的字节和换行。设定 `NIRIDESK_DISABLE_RENDER_GUARD_MIGRATION=1` 后，发现旧块就跳过整组更新。

**冲突与恢复**。每份参与变更的配置都会先通过 `niri validate`。文件超过 256 KiB、权限或归属不安全、工具和文件系统不支持原子交换时，脚本会提示并停止更新。提交时逐份复核实际换出的文件。第二份写入失败时，脚本仅回退还保持本次写入状态的部分。两次交换之间有短暂间隔，突然断电或强制终止可能中断自动回退。

出现更新或冲突时，日志会给出同目录内的私有恢复目录 `.niridesk-render-guard.*`。`before-0.kdl` 保存已有的渲染文件，`before-1.kdl` 保存要迁移的 `local.kdl`，对应的 `.sha256` 可核对原文。首次新建没有旧文件快照。若检测到并发保存，`swap-*.kdl` 可能包含更晚的版本。请先核实两份文件的当前内容。

```bash
./tools/niri-render-guard.sh --dry-run --config niri/conf/render-guard.kdl
# 如遇 Intel xe 驱动 VRR 异常排查，可临时禁用可选 xe VRR 规避规则：
NIRIDESK_DISABLE_XE_VRR_QUIRK=1 ./tools/niri-render-guard.sh --dry-run --config niri/conf/render-guard.kdl
```

---

## 3. 单应用显卡定向启动与 Studio 集成 (`gpu-run` & `MangoHud`)

在 `niridesk-studio` 第 6 域（性能与游戏）或第 8 域（统一应用控制内联 `管理` 弹出层）中，可直接为任意应用配置 **自动 / 独显 (`dgpu`) / 核显 (`igpu`)** 路由（持久化至 `$XDG_STATE_HOME/niridesk/gpu_app_prefs.json`），Studio 与 `Omni-Ray` 启动应用时自动注入对应环境变量；同时也可使用纯 Bash 的 `niri/scripts/gpu-run`（共享 `tools/lib-gpu-topology.sh`）直接启动命令行程序或作为 Steam 启动项（`~/.config/niri/scripts/gpu-run dgpu -- %command%`）：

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
