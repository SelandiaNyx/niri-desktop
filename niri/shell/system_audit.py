#!/usr/bin/env python3
"""Live 7-Layer Arch Linux & Niri Underlying System Configuration Auditor.

Strictly read-only (never requires sudo or mutates system files). Probes the
real running kernel, hardware, systemd timers/services, Niri KDL layout, GPU
driver guards, ZRAM/EarlyOOM tuning, Btrfs/Snapper/Restic backup posture, and
package hygiene to return a structured health report and score (0-100).
"""
from __future__ import annotations

import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys

import _sys_common
from i18n import tr
import io_utils

BASE = Path(__file__).resolve().parent.parent
_XE_PSR_LINE_RE = re.compile(r"^options\s+xe\b.*\benable_psr=0\b")
_CMDLINE_XE_PSR_RE = re.compile(r"(?:^|\s)xe\.enable_psr=0(?:\s|$)")
_ENABLED_STATES = frozenset({"enabled", "static", "enabled-runtime"})
_SYSTEM_AUDIT_UNITS = (
    "fstrim.timer",
    "snapper-timeline.timer",
    "snapper-cleanup.timer",
    "ufw.service",
    "docker.service",
)
_USER_AUDIT_UNITS = (
    "selandia-niri@waybar.service",
    "swaync.service",
    "selandia-niri@notifications.service",
    "selandia-niri@polkit.service",
    "selandia-niri@clipboard-text.service",
    "pipewire.service",
    "wireplumber.service",
    "pipewire-pulse.service",
    "pipewire-pulse.socket",
)


def _read_text(path: str | Path) -> str:
    try:
        return Path(path).read_text(encoding="utf-8", errors="ignore").strip()
    except OSError:
        return ""


def _read_int(path: str | Path) -> int | None:
    raw = _read_text(path)
    if not raw:
        return None
    try:
        return int(raw.splitlines()[0].strip())
    except ValueError:
        return None


def _has_active_xe_psr_guard(
    *,
    modprobe_dir: Path = Path("/etc/modprobe.d"),
    cmdline_path: Path = Path("/proc/cmdline"),
) -> bool:
    """Match active ``options xe ... enable_psr=0`` ignoring ``#`` comments (or kernel cmdline)."""
    if modprobe_dir.is_dir():
        for conf in sorted(modprobe_dir.glob("*.conf")):
            for raw in _read_text(conf).splitlines():
                line = raw.split("#", 1)[0].strip()
                if line and _XE_PSR_LINE_RE.match(line):
                    return True
    cmdline = _read_text(cmdline_path)
    if cmdline and _CMDLINE_XE_PSR_RE.search(cmdline):
        return True
    return False


def _read_zswap_disabled(path: Path = Path("/sys/module/zswap/parameters/enabled")) -> bool | None:
    raw = _read_text(path)
    if not raw:
        return None
    val = raw.strip().lower()
    if val in ("n", "0", "false", "off"):
        return True
    if val in ("y", "1", "true", "on"):
        return False
    return None


def _read_zram_sysctls(proc_sys: Path = Path("/proc/sys")) -> dict[str, int | None]:
    return {
        "vm.swappiness": _read_int(proc_sys / "vm/swappiness"),
        "vm.watermark_boost_factor": _read_int(proc_sys / "vm/watermark_boost_factor"),
        "vm.watermark_scale_factor": _read_int(proc_sys / "vm/watermark_scale_factor"),
        "vm.page-cluster": _read_int(proc_sys / "vm/page-cluster"),
    }


def _has_btrfs_async_discard(mounts_path: Path = Path("/proc/mounts")) -> bool:
    """Return True when Btrfs mount(s) exist and all of them carry ``discard=async``."""
    btrfs_opts: list[set[str]] = []
    for raw in _read_text(mounts_path).splitlines():
        parts = raw.split()
        if len(parts) >= 4 and parts[2] == "btrfs":
            btrfs_opts.append(set(parts[3].split(",")))
    return bool(btrfs_opts) and all("discard=async" in opts for opts in btrfs_opts)


def _unit_active(unit: str, *, user: bool = False) -> bool:
    if not shutil.which("systemctl"):
        return False
    cmd = ["systemctl", "--user", "is-active", unit] if user else ["systemctl", "is-active", unit]
    try:
        r = subprocess.run(cmd, capture_output=True, text=True, timeout=3, env=io_utils.c_utf8_env())
        return r.stdout.strip() == "active"
    except (OSError, subprocess.SubprocessError):
        return False


def _unit_enabled(unit: str, *, user: bool = False) -> bool:
    if not shutil.which("systemctl"):
        return False
    cmd = ["systemctl", "--user", "is-enabled", unit] if user else ["systemctl", "is-enabled", unit]
    try:
        r = subprocess.run(cmd, capture_output=True, text=True, timeout=3, env=io_utils.c_utf8_env())
        return r.stdout.strip() in _ENABLED_STATES
    except (OSError, subprocess.SubprocessError):
        return False


_DEFAULT_UNIT_ACTIVE = _unit_active
_DEFAULT_UNIT_ENABLED = _unit_enabled


def _batch_systemctl_show(units: tuple[str, ...], *, user: bool = False) -> dict[str, dict[str, str]]:
    """Query ActiveState & UnitFileState for all units in a single systemctl subprocess."""
    if not units or not shutil.which("systemctl"):
        return {}
    cmd = ["systemctl"]
    if user:
        cmd.append("--user")
    cmd.extend(["show", "-p", "Id,ActiveState,UnitFileState", "--", *units])
    try:
        res = subprocess.run(cmd, capture_output=True, text=True, timeout=4, env=io_utils.c_utf8_env())
        if res.returncode != 0:
            return {}
    except (OSError, subprocess.SubprocessError):
        return {}
    return _sys_common.parse_systemctl_show(res.stdout)


class _UnitQueries:
    """Batched unit lookup (2 systemctl calls total) honoring monkeypatched helpers in tests."""

    def __init__(self) -> None:
        self._sys: dict[str, dict[str, str]] | None = None
        self._user: dict[str, dict[str, str]] | None = None

    def _table(self, *, user: bool) -> dict[str, dict[str, str]]:
        if user:
            if self._user is None:
                self._user = _batch_systemctl_show(_USER_AUDIT_UNITS, user=True)
            return self._user
        if self._sys is None:
            self._sys = _batch_systemctl_show(_SYSTEM_AUDIT_UNITS, user=False)
        return self._sys

    def active(self, unit: str, *, user: bool = False) -> bool:
        if _unit_active is not _DEFAULT_UNIT_ACTIVE:
            return _unit_active(unit, user=user)
        info = self._table(user=user).get(unit)
        return bool(info and info.get("ActiveState") == "active")

    def enabled(self, unit: str, *, user: bool = False) -> bool:
        if _unit_enabled is not _DEFAULT_UNIT_ENABLED:
            return _unit_enabled(unit, user=user)
        info = self._table(user=user).get(unit)
        return bool(info and info.get("UnitFileState", "") in _ENABLED_STATES)


def _check(layer: str, title: str, status: str, detail: str, fix_hint: str = "") -> dict:
    return {
        "layer": layer,
        "title": title,
        "status": status,  # "ok" | "warn" | "err"
        "detail": detail,
        "fix_hint": fix_hint,
    }


def _strip_hash_comments(text: str) -> str:
    return "\n".join(raw.split("#", 1)[0] for raw in text.splitlines())


def _audit_layer_niri(root: Path) -> list[dict]:
    """Layer 1: Niri Compositor & Modular KDL Integrity."""
    checks: list[dict] = []
    layer = tr("1. Niri & KDL", "1. Niri 与模块化配置")
    cfg = root / "config.kdl"
    if shutil.which("niri") and cfg.is_file():
        try:
            res = subprocess.run(
                ["niri", "validate", "-c", str(cfg)],
                capture_output=True, text=True, timeout=8, env=io_utils.c_utf8_env(),
            )
            if res.returncode == 0:
                checks.append(_check(layer, tr("Niri KDL validation", "Niri 配置语法校验"), "ok",
                                     tr("config.kdl & all conf/*.kdl modules valid", "config.kdl 及所有子模块校验通过")))
            else:
                checks.append(_check(layer, tr("Niri KDL validation", "Niri 配置语法校验"), "err",
                                     (res.stderr or res.stdout).strip()[-180:],
                                     tr("Use Load Default Config to restore valid KDL", "可点击「恢复默认配置」安全修复")))
        except (OSError, subprocess.SubprocessError) as err:
            checks.append(_check(layer, tr("Niri KDL validation", "Niri 配置语法校验"), "warn",
                                 str(err)[:180]))
    else:
        checks.append(_check(layer, tr("Niri KDL validation", "Niri 配置语法校验"), "warn",
                             tr("niri binary or config.kdl not found", "未找到 niri 或 config.kdl")))

    expected_modules = (
        "conf/00-environment.kdl", "conf/01-startup.kdl", "conf/layout.kdl",
        "conf/animations.kdl", "conf/layer-rules.kdl", "conf/workspaces.kdl",
        "conf/windows.kdl", "conf/window-rules-games.kdl", "conf/binds/apps.kdl",
    )
    missing_mods = [m for m in expected_modules if not (root / m).is_file()]
    if not missing_mods:
        checks.append(_check(layer, tr("Modular KDL layout", "KDL 多文件拆分结构"), "ok",
                             tr(f"All {len(expected_modules)} focused KDL modules present",
                                f"全部 {len(expected_modules)} 份独立 KDL 模块完整")))
    else:
        checks.append(_check(layer, tr("Modular KDL layout", "KDL 多文件拆分结构"), "warn",
                             tr("Missing: ", "缺失模块：") + ", ".join(missing_mods)))

    local_kdl = _read_text(root / "conf/local.kdl")
    if "SELANDIA-RENDER-GUARD" in local_kdl:
        checks.append(_check(layer, tr("GPU render-device guard", "独立显卡渲染守护块"), "ok",
                             tr("SELANDIA-RENDER-GUARD active in conf/local.kdl", "conf/local.kdl 显卡渲染保护区块完整")))
    else:
        checks.append(_check(layer, tr("GPU render-device guard", "独立显卡渲染守护块"), "warn",
                             tr("No render-guard marker in conf/local.kdl", "conf/local.kdl 中未检测到显卡保护区块")))
    return checks


def _audit_layer_gpu(perf_st: dict) -> list[dict]:
    """Layer 2: GPU Driver, PCIe Runtime PM & Display Stack."""
    checks: list[dict] = []
    layer = tr("2. GPU & Display", "2. 显卡与显示管线")
    if perf_st.get("gpu_driver"):
        g_detail = f"{perf_st.get('gpu_card', '')} ({perf_st['gpu_driver']})"
        if perf_st.get("gpu_temp_c") is not None:
            g_detail += f" · Pkg {perf_st['gpu_temp_c']:.0f}°C"
        if perf_st.get("gpu_power_cap_w"):
            g_detail += f" · PL {perf_st['gpu_power_cap_w']:.0f}W"
        checks.append(_check(layer, tr("Discrete GPU telemetry", "独立显卡驱动与传感器"), "ok", g_detail))
        if perf_st["gpu_driver"] == "xe":
            xe_psr_ok = _has_active_xe_psr_guard()
            udev_pm = Path("/etc/udev/rules.d/99-intel-arc-no-runtime-pm.rules").is_file()
            if xe_psr_ok and udev_pm:
                checks.append(_check(layer, tr("Intel Arc xe stability guards", "Arc/xe 显卡稳定性防护"), "ok",
                                     tr("enable_psr=0 & PCIe D0 udev rule active", "已配置 enable_psr=0 与 PCIe 常供电防休眠规则")))
            else:
                checks.append(_check(layer, tr("Intel Arc xe stability guards", "Arc/xe 显卡稳定性防护"), "warn",
                                     tr("Missing xe PSR or PCIe runtime-PM guard", "缺少部分 Arc 显卡稳定性防护规则")))
    else:
        checks.append(_check(layer, tr("Discrete GPU telemetry", "独立显卡驱动与传感器"), "warn",
                             tr("No discrete DRM GPU detected", "未探测到独立 DRM 显卡")))

    ddc_ok = bool(shutil.which("ddcutil"))
    checks.append(_check(
        layer, tr("External monitor DDC/CI", "显示器 DDC/CI 硬件控制"),
        "ok" if ddc_ok else "warn",
        tr("ddcutil ready for hardware brightness & contrast", "ddcutil 已就绪，支持硬件亮度与对比度")
        if ddc_ok else tr("ddcutil not installed", "未安装 ddcutil"),
    ))
    return checks


def _audit_layer_cpu(perf_st: dict) -> list[dict]:
    """Layer 3: CPU, Performance Engine & Schedulers."""
    checks: list[dict] = []
    layer = tr("3. CPU & Performance", "3. 处理器与性能调度")
    ppd_ok = bool(perf_st.get("ppd_available"))
    checks.append(_check(
        layer, tr("Dynamic power-profiles-daemon", "底层电源档案引擎"),
        "ok" if ppd_ok else "warn",
        f"{perf_st['governor']} / EPP {perf_st['epp']} · "
        + (tr("Auto Dynamic ON", "智能动切开启") if perf_st["auto_dynamic"] else tr("Manual", "手动模式")),
        "" if ppd_ok else tr("Install & enable power-profiles-daemon", "安装并启用 power-profiles-daemon"),
    ))

    gm_ini = _strip_hash_comments(_read_text(io_utils.xdg_config_home() / "gamemode.ini"))
    if perf_st.get("gamemode_installed") and "perf-restore-auto" in gm_ini:
        checks.append(_check(layer, tr("GameMode dynamic hook", "GameMode 双向动态联动"), "ok",
                             tr("gamemode.ini synced with Selandia dynamic restore hook", "gamemode.ini 已同步动态切档与退出回落钩子")))
    elif perf_st.get("gamemode_installed"):
        checks.append(_check(layer, tr("GameMode dynamic hook", "GameMode 双向动态联动"), "warn",
                             tr("gamemode installed but custom hook not synced", "GameMode 已安装但未同步动态回落钩子")))
    else:
        checks.append(_check(layer, tr("GameMode dynamic hook", "GameMode 双向动态联动"), "warn",
                             tr("gamemode not installed", "未安装 gamemode")))

    scx_avail = bool(perf_st.get("scx_available"))
    if scx_avail:
        import live_probe
        scx_installed = bool(live_probe.installed_scx_names())
        if scx_installed:
            checks.append(_check(layer, tr("Linux sched_ext BPF scheduler", "内核 sched_ext 低延迟调度"), "ok",
                                 f"state={perf_st.get('scx_state')} · scx-scheds installed"))
        else:
            checks.append(_check(layer, tr("Linux sched_ext BPF scheduler", "内核 sched_ext 低延迟调度"), "warn",
                                 tr("Kernel supports sched_ext; scx-scheds optional pack not installed yet",
                                    "当前内核已原生支持 sched_ext，推荐安装 scx-scheds 进一步降低游戏延迟"),
                                 tr("Install Optional Desktop Utilities Pack in Packages", "可在「软件套件」安装常用功能扩展包")))
    return checks


def _audit_layer_memory(perf_st: dict) -> list[dict]:
    """Layer 4: Memory, ZRAM & OOM Protection."""
    checks: list[dict] = []
    layer = tr("4. Memory & ZRAM", "4. 内存与防卡死机制")
    swaps_txt = _read_text("/proc/swaps")
    zram_ok = ("/dev/zram" in swaps_txt) if swaps_txt else bool(perf_st.get("zram_active"))
    zswap_disabled = _read_zswap_disabled()
    zram_sysctls = _read_zram_sysctls()
    swap_val = zram_sysctls["vm.swappiness"] if zram_sysctls["vm.swappiness"] is not None else perf_st.get("swappiness")
    boost_val = zram_sysctls["vm.watermark_boost_factor"]
    scale_val = zram_sysctls["vm.watermark_scale_factor"]
    cluster_val = zram_sysctls["vm.page-cluster"]

    zram_issues: list[str] = []
    if not zram_ok:
        zram_issues.append("zram0 inactive")
    if zswap_disabled is False:
        zram_issues.append("zswap=Y")
    if swap_val is None or swap_val < 100:
        zram_issues.append(f"vm.swappiness={swap_val}")
    if boost_val is not None and boost_val != 0:
        zram_issues.append(f"vm.watermark_boost_factor={boost_val}")
    if scale_val is not None and scale_val != 125:
        zram_issues.append(f"vm.watermark_scale_factor={scale_val}")
    if cluster_val is not None and cluster_val != 0:
        zram_issues.append(f"vm.page-cluster={cluster_val}")

    zswap_str = "off" if zswap_disabled is True else ("on" if zswap_disabled is False else "n/a")
    zram_detail = (
        f"zram0 {'active' if zram_ok else 'inactive'} · zswap={zswap_str} · "
        f"swappiness={swap_val}, boost={boost_val}, scale={scale_val}, page-cluster={cluster_val}"
    )
    checks.append(_check(
        layer, tr("ZRAM, zswap & sysctl tuning", "ZRAM 压缩内存、zswap 与内核参数"),
        "ok" if not zram_issues else "warn",
        zram_detail,
        "" if not zram_issues else tr(
            "Disable zswap (zswap.enabled=0) and tune ZRAM sysctls per Arch Wiki",
            "建议禁用 zswap 并按 Arch 规范配置 ZRAM 四项内核参数",
        ),
    ))
    earlyoom_ok = bool(perf_st.get("earlyoom_active"))
    checks.append(_check(
        layer, tr("EarlyOOM freeze guard", "EarlyOOM 内存防冻守护"),
        "ok" if earlyoom_ok else "warn",
        tr("earlyoom.service active", "earlyoom.service 运行正常") if earlyoom_ok else tr("earlyoom.service stopped", "earlyoom.service 未运行"),
    ))
    return checks


def _audit_layer_storage(perf_st: dict, units: _UnitQueries) -> list[dict]:
    """Layer 5: Storage, Btrfs & I/O Scheduler."""
    checks: list[dict] = []
    layer = tr("5. Storage & Btrfs", "5. 存储与文件系统")
    nvme_sched = perf_st.get("nvme_scheduler", "none")
    checks.append(_check(
        layer, tr("NVMe I/O scheduler", "NVMe 队列调度策略"),
        "ok" if nvme_sched in ("none", "kyber") else "warn",
        f"nvme -> [{nvme_sched}]",
    ))
    fstrim_ok = units.enabled("fstrim.timer")
    btrfs_async = _has_btrfs_async_discard()
    if btrfs_async and not fstrim_ok:
        trim_status = "ok"
        trim_detail = tr("Btrfs discard=async active (fstrim.timer not needed)", "Btrfs 异步 TRIM（discard=async）已启用，无需重复开启 fstrim.timer")
        trim_hint = ""
    elif fstrim_ok and not btrfs_async:
        trim_status = "ok"
        trim_detail = tr("fstrim.timer enabled", "fstrim.timer 已开启")
        trim_hint = ""
    elif fstrim_ok and btrfs_async:
        trim_status = "warn"
        trim_detail = tr("Both Btrfs discard=async and fstrim.timer are enabled (choose one)", "同时开启了 Btrfs 异步 discard=async 与 fstrim.timer（建议二选一）")
        trim_hint = tr("Disable fstrim.timer when using Btrfs discard=async", "使用 discard=async 时建议禁用 fstrim.timer")
    else:
        trim_status = "warn"
        trim_detail = tr("Neither fstrim.timer nor Btrfs discard=async detected", "未启用 fstrim.timer 且未检测到 Btrfs 异步 discard=async")
        trim_hint = ""
    checks.append(_check(layer, tr("SSD TRIM posture", "固态硬盘 TRIM 策略"), trim_status, trim_detail, trim_hint))
    try:
        st_fs = os.statvfs("/")
        free_pct = round(100.0 * st_fs.f_bavail / max(1, st_fs.f_blocks), 1)
        checks.append(_check(
            layer, tr("Root filesystem free space", "根分区剩余可用空间"),
            "ok" if free_pct >= 15.0 else ("warn" if free_pct >= 8.0 else "err"),
            f"{free_pct}% free",
        ))
    except OSError:
        pass
    return checks


def _audit_layer_security(units: _UnitQueries) -> list[dict]:
    """Layer 6: Snapshots, Backup, Security & Multi-Kernel."""
    checks: list[dict] = []
    layer = tr("6. Backup, Boot & Security", "6. 快照备份、多内核与安全")
    snapper_cfg = Path("/etc/snapper/configs/root").is_file()
    timeline_on = units.enabled("snapper-timeline.timer")
    cleanup_on = units.enabled("snapper-cleanup.timer")
    if timeline_on and cleanup_on:
        snap_status = "ok"
        snap_detail = tr("snapper-timeline.timer & snapper-cleanup.timer enabled", "snapper-timeline.timer 与 snapper-cleanup.timer 均已启用")
        snap_hint = ""
    elif timeline_on and not cleanup_on:
        snap_status = "warn"
        snap_detail = tr("snapper-timeline.timer enabled without snapper-cleanup.timer", "已启用 snapper-timeline.timer 但未启用 snapper-cleanup.timer，快照可能无限堆积")
        snap_hint = tr("Enable snapper-cleanup.timer alongside snapper-timeline.timer", "建议同时启用 snapper-cleanup.timer 自动清理旧快照")
    elif snapper_cfg and cleanup_on:
        snap_status = "ok"
        snap_detail = tr("Snapper root config & snapper-cleanup.timer ready", "Snapper 根分区配置与自动清理定时器已就绪")
        snap_hint = ""
    elif snapper_cfg:
        snap_status = "warn"
        snap_detail = tr("Snapper root config found, but timeline/cleanup timers disabled", "检测到 Snapper 根配置，但定时快照与自动清理定时器均未启用")
        snap_hint = tr("Enable snapper-cleanup.timer alongside snapper-timeline.timer", "建议同时启用 snapper-cleanup.timer 自动清理旧快照")
    else:
        snap_status = "warn"
        snap_detail = tr("Snapper not configured", "未检测到 Snapper 快照配置")
        snap_hint = ""
    checks.append(_check(layer, tr("Btrfs Snapper snapshots", "Btrfs/Snapper 系统快照"), snap_status, snap_detail, snap_hint))

    import security_backend
    ufw_svc = units.active("ufw.service")
    ufw_conf = security_backend.read_ufw_conf_enabled()
    docker_active = units.active("docker.service")
    if ufw_svc and ufw_conf is False:
        ufw_status = "warn"
        ufw_detail = tr(
            "ufw.service active (exited) but /etc/ufw/ufw.conf has ENABLED=no — firewall is OFF",
            "ufw.service 虽为 active 但 /etc/ufw/ufw.conf 中 ENABLED=no，防火墙实际处于关闭状态",
        )
        ufw_hint = tr("Enable UFW in Security page or disable ufw.service", "请在安全页启用 UFW，或禁用 ufw.service")
    elif ufw_svc and ufw_conf is True:
        ufw_status = "ok"
        ufw_detail = (
            tr("UFW active (Docker active — check DOCKER-USER rules for published ports)",
               "UFW 已启用（检测到 Docker 运行，暴露端口请注意 DOCKER-USER 链限制）")
            if docker_active else tr("UFW active and enabled", "UFW 防火墙已启用保护")
        )
        ufw_hint = ""
    elif ufw_svc and ufw_conf is None:
        ufw_status = "warn"
        ufw_detail = tr(
            "ufw.service active, but /etc/ufw/ufw.conf could not be verified (unreadable or missing ENABLED=)",
            "ufw.service 运行中，但无法验证 /etc/ufw/ufw.conf（不可读或缺少 ENABLED=）",
        )
        ufw_hint = tr("Verify UFW firewall rules", "请使用 ufw 命令核查防火墙规则状态")
    else:
        ufw_status = "warn"
        ufw_detail = tr("UFW firewall inactive", "UFW 防火墙未启用")
        ufw_hint = ""
    checks.append(_check(layer, tr("UFW Firewall protection", "UFW 系统防火墙"), ufw_status, ufw_detail, ufw_hint))

    boot = Path("/boot")
    kernels: list[str] = []
    try:
        if boot.is_dir():
            kernels = sorted(p.name for p in boot.glob("vmlinuz-*"))
    except OSError:
        kernels = []
    if not kernels:
        try:
            modules_dir = Path("/usr/lib/modules")
            if modules_dir.is_dir():
                kernels = sorted(p.name for p in modules_dir.iterdir() if p.is_dir())
        except OSError:
            kernels = []
    has_fallback = any("lts" in k.lower() for k in kernels)
    checks.append(_check(
        layer, tr("Fallback LTS kernel", "双内核容灾（LTS 备用内核）"),
        "ok" if (len(kernels) >= 2 and has_fallback) else "warn",
        f"{platform.release()} · installed: {', '.join(kernels) or 'none'}",
    ))
    return checks


def _audit_layer_session(units: _UnitQueries) -> list[dict]:
    """Layer 7: Desktop Services, Audio & Package Hygiene."""
    checks: list[dict] = []
    layer = tr("7. Session, Audio & Hygiene", "7. 桌面服务、音频与软件整洁度")
    down_svcs: list[str] = []
    for svc_label, candidates in (
        ("waybar", ("selandia-niri@waybar.service",)),
        ("notifications", ("swaync.service", "selandia-niri@notifications.service")),
        ("polkit", ("selandia-niri@polkit.service",)),
        ("clipboard-text", ("selandia-niri@clipboard-text.service",)),
    ):
        if not any(units.active(u, user=True) for u in candidates):
            down_svcs.append(svc_label)
    if not down_svcs:
        checks.append(_check(layer, tr("Selandia native desktop daemons", "Selandia 原生会话守护"), "ok",
                             tr("All core daemons active (bar, notifications, polkit, clipboard)",
                                "状态栏、通知、Polkit 鉴权与剪贴板守护全部正常")))
    else:
        checks.append(_check(layer, tr("Selandia native desktop daemons", "Selandia 原生会话守护"), "warn",
                             tr("Not active: ", "未运行服务：") + ", ".join(down_svcs)))

    pw_active = units.active("pipewire.service", user=True)
    wp_active = units.active("wireplumber.service", user=True)
    pulse_active = units.active("pipewire-pulse.service", user=True) or units.active("pipewire-pulse.socket", user=True)
    if pw_active and wp_active and pulse_active:
        checks.append(_check(
            layer, tr("PipeWire & WirePlumber audio stack", "PipeWire 与 WirePlumber 音频服务栈"), "ok",
            tr("pipewire.service, wireplumber.service & pipewire-pulse active",
               "pipewire.service、wireplumber.service 与 pipewire-pulse 运行正常"),
        ))
    elif pw_active and wp_active:
        checks.append(_check(
            layer, tr("PipeWire & WirePlumber audio stack", "PipeWire 与 WirePlumber 音频服务栈"), "warn",
            tr("pipewire.service & wireplumber.service active (pipewire-pulse inactive)",
               "pipewire.service 与 wireplumber.service 运行正常（pipewire-pulse 未激活）"),
        ))
    else:
        down_audio = [
            u for u, ok_u in (("pipewire.service", pw_active), ("wireplumber.service", wp_active))
            if not ok_u
        ]
        checks.append(_check(
            layer, tr("PipeWire & WirePlumber audio stack", "PipeWire 与 WirePlumber 音频服务栈"), "warn",
            tr("Audio service inactive: ", "未运行的音频服务：") + ", ".join(down_audio),
            tr("Start user pipewire.service and wireplumber.service", "请启动用户级 pipewire.service 与 wireplumber.service"),
        ))

    import software_deps
    dups = software_deps.find_category_duplicates()
    submenu_count = len(software_deps.SUBMENU_DEPS)
    checks.append(_check(
        layer, tr("Control Center recommendation deduplication", "控制中心推荐软件功能去重"),
        "ok" if not dups else "err",
        tr(f"No functional duplicates across all {submenu_count} submenus",
           f"全部 {submenu_count} 个子菜单推荐软件无功能重复")
        if not dups else str(dups),
    ))

    redundant = software_deps.detect_redundant_packages()
    if not redundant:
        checks.append(_check(layer, tr("Redundant legacy packages", "可替代旧软件清理度"), "ok",
                             tr("Zero redundant packages installed", "已完全清理所有可被原生替代的旧软件包")))
    else:
        names = ", ".join(r["package"] for r in redundant)
        checks.append(_check(
            layer, tr("Redundant legacy packages", "可替代旧软件清理度"), "warn",
            tr(f"{len(redundant)} legacy packages superseded by Niri/Control Center: {names}",
               f"检测到 {len(redundant)} 项已被原生替代的旧软件包：{names}"),
            tr("Run ./tools/system_optimize.sh --cleanup or use Packages -> Pacman cleanup",
               "可在「软件套件」一键卸载或运行项目根目录的清理脚本"),
        ))
    return checks


def run_audit(*, base: Path | None = None) -> dict:
    """Run all 7 underlying configuration checks and compute overall health score."""
    root = BASE if base is None else Path(base)
    import performance_backend
    perf_st = performance_backend.read_state(detailed=True)
    units = _UnitQueries()

    checks: list[dict] = []
    checks.extend(_audit_layer_niri(root))
    checks.extend(_audit_layer_gpu(perf_st))
    checks.extend(_audit_layer_cpu(perf_st))
    checks.extend(_audit_layer_memory(perf_st))
    checks.extend(_audit_layer_storage(perf_st, units))
    checks.extend(_audit_layer_security(units))
    checks.extend(_audit_layer_session(units))

    ok_n = sum(1 for c in checks if c["status"] == "ok")
    warn_n = sum(1 for c in checks if c["status"] == "warn")
    err_n = sum(1 for c in checks if c["status"] == "err")
    total = max(1, len(checks))
    score = max(0, min(100, round(100 * (ok_n + 0.55 * warn_n) / total)))
    grade = "S+" if score >= 95 else ("A" if score >= 85 else ("B" if score >= 70 else "C"))

    return {
        "score": score,
        "grade": grade,
        "counts": {"ok": ok_n, "warn": warn_n, "err": err_n, "total": len(checks)},
        "host": platform.node(),
        "kernel": platform.release(),
        "checks": checks,
    }


def format_report(audit: dict) -> str:
    """Format audit dictionary as a concise, copy-ready plain-text report."""
    lines = [
        tr("Selandia System Audit — ", "Selandia 系统体检 — ") + f"{audit['host']} ({audit['kernel']})",
        f"{tr('Health Score', '体检评分')}: {audit['score']}/100 ({audit['grade']}) "
        f"[OK: {audit['counts']['ok']} | Warn: {audit['counts']['warn']} | Error: {audit['counts']['err']}]",
        "-" * 72,
    ]
    for item in audit["checks"]:
        mark = {"ok": "[OK]  ", "warn": "[WARN]", "err": "[ERR] "}.get(item["status"], "[INFO]")
        lines.append(f"{mark} [{item['layer']}] {item['title']}: {item['detail']}")
        if item.get("fix_hint"):
            lines.append(f"       -> {item['fix_hint']}")
    return "\n".join(lines) + "\n"


def main(argv: list[str] | None = None) -> int:
    args = sys.argv[1:] if argv is None else argv
    audit = run_audit()
    if "--json" in args:
        print(json.dumps(audit, ensure_ascii=False, indent=2))
    else:
        print(format_report(audit), end="")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
