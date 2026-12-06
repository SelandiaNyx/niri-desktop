#!/usr/bin/env python3
"""Real-time Dynamic Performance Mode Engine (Eco / Balanced / Performance / Gaming).

Orchestrates multiple live Arch Linux & Niri subsystems together:
1. CPU / Platform EPP via ``power-profiles-daemon`` (``powerprofilesctl``)
2. Niri live Variable Refresh Rate (``niri msg output <name> vrr on-demand|off``)
3. PipeWire dynamic audio buffer quantum (``pw-metadata -n settings``)
4. SwayNC automatic Do Not Disturb during Gaming mode (preserving prior DND)
5. Optional live wallpaper pause/resume during Gaming / Eco modes
6. Real-time Work <-> Gaming automatic detection with hysteresis (``DynamicModeController``)
   fed by Niri's focused window stream and ``gamemoded -s`` + ``~/.config/gamemode.ini``.
"""
from __future__ import annotations

from contextlib import contextmanager
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import threading
import time

import _sys_common
import _sys_perf_rules as _rules
from i18n import tr
import io_utils

MODES = _rules.MODES
MODE_IDS = _rules.MODE_IDS
MODE_MAP = _rules.MODE_MAP
_MODE_PRIORITY = _rules.MODE_PRIORITY
_PPD_TO_MODE = _rules.PPD_TO_MODE
_WRAPPER_APP_IDS = _rules.WRAPPER_APP_IDS
_EXEC_WRAPPERS = _rules.EXEC_WRAPPERS
DEFAULT_POLICY = _rules.DEFAULT_POLICY
_GAME_APP_TOKENS = _rules.GAME_APP_TOKENS
_NON_GAME_APP_TOKENS = _rules.NON_GAME_APP_TOKENS

_PERF_LOCK = threading.RLock()
_SAVED_CACHE_LOCK = threading.Lock()
_SAVED_CACHE: tuple[str, int, int, dict] | None = None
_AMD_APU_MAX_VRAM_BYTES = _sys_common._AMD_APU_MAX_VRAM_BYTES
_PW_QUANTUM_RE = re.compile(r"\bdefault\.clock\.quantum\s*=\s*(\d+)\b")
_PPD_ACTIVE_RE = re.compile(r"^\s*\*\s*(power-saver|balanced|performance):", re.MULTILINE)
_PPD_AVAIL_RE = re.compile(r"^\s*\*?\s*(power-saver|balanced|performance):", re.MULTILINE)
_OUTPUT_NAME_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$")


def state_path() -> Path:
    return io_utils.xdg_state_home() / "selandia-niri/performance.json"


def audio_overamp_path() -> Path:
    return io_utils.xdg_state_home() / "selandia-niri/audio_overamp.json"


@contextmanager
def _state_lock():
    with _PERF_LOCK:
        lock_file = state_path().parent / "performance.lock"
        with io_utils.reentrant_file_lock(lock_file, timeout=10.0):
            yield


def read_audio_overamp() -> dict:
    """Read persisted audio over-amplification state (100% / 1.0 vs 150% / 1.5)."""
    path = audio_overamp_path()
    enabled = False
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
        if isinstance(data, dict):
            if "enabled" in data:
                enabled = bool(data["enabled"])
            elif isinstance(data.get("max_percent"), (int, float)):
                enabled = float(data["max_percent"]) > 100
    except (OSError, ValueError, TypeError):
        enabled = False
    return {
        "enabled": enabled,
        "max_percent": 150 if enabled else 100,
        "limit": 1.5 if enabled else 1.0,
    }


def write_audio_overamp(enabled: bool) -> dict:
    """Persist audio over-amplification cap atomically under XDG_STATE_HOME."""
    on = bool(enabled)
    payload = {
        "enabled": on,
        "max_percent": 150 if on else 100,
        "limit": 1.5 if on else 1.0,
    }
    path = audio_overamp_path()
    io_utils.atomic_write_text(
        path,
        json.dumps(payload, ensure_ascii=False, indent=2) + "\n",
        mode=0o600,
        fsync_dir=True,
    )
    return payload


def audio_volume_max_percent() -> int:
    return int(read_audio_overamp()["max_percent"])


def audio_volume_limit() -> float:
    return float(read_audio_overamp()["limit"])


def _pipewire_conf_path() -> Path:
    return io_utils.xdg_config_home() / "pipewire/pipewire.conf.d/90-selandia-audio.conf"


def _pipewire_baseline_quantum() -> str:
    """Read non-commented default.clock.quantum from 90-selandia-audio.conf, or '0' if absent."""
    conf = _pipewire_conf_path()
    if not conf.is_file():
        return "0"
    try:
        for raw in conf.read_text(encoding="utf-8", errors="replace").splitlines():
            line = raw.split("#", 1)[0].strip()
            if not line:
                continue
            m = _PW_QUANTUM_RE.search(line)
            if m:
                val = int(m.group(1))
                if 16 <= val <= 8192:
                    return str(val)
    except OSError:
        pass
    return "0"


def active_pipewire_quantum_override() -> dict | None:
    """Return active temporary gaming/performance PipeWire quantum override metadata, or None."""
    saved = _load_saved()
    mode = saved.get("mode", "balanced")
    enabled = bool(saved.get("gaming_low_latency_audio", True))
    tracked = str(saved.get("auto_audio_quantum_override") or "").strip()
    if mode == "gaming" and enabled:
        return {"mode": "gaming", "quantum": tracked or "256"}
    if mode == "performance" and enabled:
        return {"mode": "performance", "quantum": tracked or "512"}
    if tracked in ("256", "512"):
        return {"mode": mode, "quantum": tracked}
    return None


_clean_rule_text = _rules.clean_rule_text
normalize_app_rule = _rules.normalize_app_rule
_normalize_app_rules = _rules.normalize_app_rules
_normalize_app_rules_strict = _rules.normalize_app_rules_strict


def _load_saved() -> dict:
    global _SAVED_CACHE
    path = state_path()
    path_key = str(path)
    try:
        st = path.stat()
        mtime_ns, size = st.st_mtime_ns, st.st_size
    except OSError:
        return _rules.clone_policy(DEFAULT_POLICY)

    with _SAVED_CACHE_LOCK:
        cached = _SAVED_CACHE
        if cached is not None and cached[0] == path_key and cached[1] == mtime_ns and cached[2] == size:
            return _rules.clone_policy(cached[3])

    merged = _rules.clone_policy(DEFAULT_POLICY)
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
        if isinstance(data, dict):
            for key in DEFAULT_POLICY:
                if key in data:
                    merged[key] = data[key]
            if merged.get("mode") not in MODE_MAP:
                merged["mode"] = "balanced"
            if merged.get("work_mode") not in ("eco", "balanced", "performance"):
                merged["work_mode"] = "balanced"
            merged["app_rules"] = _normalize_app_rules(merged.get("app_rules"))
            merged["auto_rule_active"] = bool(merged.get("auto_rule_active", False))
            merged["auto_wallpaper_paused"] = bool(merged.get("auto_wallpaper_paused", False))
            if not isinstance(merged.get("auto_vrr_outputs"), list):
                merged["auto_vrr_outputs"] = []
            if not isinstance(merged.get("subsystems_applied"), list):
                merged["subsystems_applied"] = []
            for str_key in ("source", "reason", "auto_audio_quantum_override", "auto_wallpaper_pause_reason"):
                if not isinstance(merged.get(str_key), str):
                    merged[str_key] = DEFAULT_POLICY[str_key]
            if merged.get("auto_wallpaper_pause_reason") not in ("", "gamemode", "eco"):
                merged["auto_wallpaper_pause_reason"] = ""
        with _SAVED_CACHE_LOCK:
            _SAVED_CACHE = (path_key, mtime_ns, size, _rules.clone_policy(merged))
    except (OSError, ValueError, TypeError):
        merged["app_rules"] = []
    return merged


def _save_state(data: dict) -> None:
    global _SAVED_CACHE
    path = state_path()
    io_utils.atomic_write_text(
        path,
        json.dumps(data, ensure_ascii=False, indent=2) + "\n",
        mode=0o600,
        fsync_dir=True,
    )
    with _SAVED_CACHE_LOCK:
        _SAVED_CACHE = None


def _read_sysfs(path: str | Path) -> str:
    return _sys_common.read_text_quiet(path, encoding="utf-8", errors="replace")


def _probe_ppd() -> tuple[str | None, list[str]]:
    if not shutil.which("powerprofilesctl"):
        return None, []
    try:
        res = subprocess.run(["powerprofilesctl", "list"], capture_output=True, text=True, timeout=3)
        if res.returncode != 0:
            return None, []
        active_m = _PPD_ACTIVE_RE.search(res.stdout)
        available = _PPD_AVAIL_RE.findall(res.stdout)
        return (active_m.group(1) if active_m else None), available
    except (OSError, subprocess.SubprocessError):
        return None, []


def _probe_gamemode_dbus() -> bool | None:
    """Query GameMode ClientCount via session D-Bus without spawning a subprocess."""
    try:
        from gi.repository import Gio, GLib
        bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
        has_owner = bus.call_sync(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "NameHasOwner",
            GLib.Variant("(s)", ("com.feralinteractive.GameMode",)),
            GLib.VariantType("(b)"),
            Gio.DBusCallFlags.NONE,
            1000,
            None,
        ).unpack()[0]
        if not has_owner:
            return False
        res = bus.call_sync(
            "com.feralinteractive.GameMode",
            "/com/feralinteractive/GameMode",
            "org.freedesktop.DBus.Properties",
            "Get",
            GLib.Variant("(ss)", ("com.feralinteractive.GameMode", "ClientCount")),
            GLib.VariantType("(v)"),
            Gio.DBusCallFlags.NONE,
            1000,
            None,
        )
        return int(res.unpack()[0]) > 0
    except Exception as err:
        _sys_common.debug_log(__name__, "probe gamemode D-Bus", err)
        return None


def _probe_gamemode() -> tuple[bool, bool]:
    installed = bool(shutil.which("gamemoded"))
    if not installed:
        return False, False
    dbus_active = _probe_gamemode_dbus()
    if dbus_active is not None:
        return True, dbus_active
    try:
        res = subprocess.run(["gamemoded", "-s"], capture_output=True, text=True, timeout=2)
        active = res.returncode == 0 and "is active" in res.stdout.lower()
        return True, active
    except (OSError, subprocess.SubprocessError):
        return True, False


def _probe_cpu_telemetry() -> dict:
    model = ""
    try:
        with open("/proc/cpuinfo", "r", encoding="utf-8", errors="ignore") as handle:
            for line in handle:
                if line.startswith("model name"):
                    model = line.split(":", 1)[1].strip()
                    break
    except OSError:
        pass
    freqs: list[int] = []
    for freq_file in sorted(Path("/sys/devices/system/cpu").glob("cpu[0-9]*/cpufreq/scaling_cur_freq")):
        raw = _read_sysfs(freq_file)
        if raw.isdigit():
            freqs.append(int(raw) // 1000)
    hwp = _read_sysfs("/sys/devices/system/cpu/intel_pstate/hwp_dynamic_boost")
    cpu_temp = None
    for hwmon in sorted(Path("/sys/class/hwmon").glob("hwmon*")):
        name = _read_sysfs(hwmon / "name").lower()
        if name in ("coretemp", "k10temp", "zenpower"):
            raw = _read_sysfs(hwmon / "temp1_input")
            if raw.isdigit():
                cpu_temp = round(int(raw) / 1000.0, 1)
                break
    return {
        "cpu_model": model,
        "cpu_threads": os.cpu_count() or 0,
        "cpu_freq_mhz": max(freqs) if freqs else None,
        "cpu_avg_freq_mhz": round(sum(freqs) / len(freqs)) if freqs else None,
        "hwp_dynamic_boost": hwp == "1",
        "cpu_temp_c": cpu_temp,
    }


def _is_discrete_card(dev: Path, drv: str) -> bool:
    try:
        addr = dev.resolve().name.lower()
    except OSError:
        addr = ""
    vendor = _read_sysfs(dev / "vendor").lower()
    vram = None
    if vendor == "0x1002":
        raw_vram = _read_sysfs(dev / "mem_info_vram_total")
        if raw_vram.isdigit():
            vram = int(raw_vram)
    return _sys_common.classify_gpu_role(vendor, drv, addr, vram_bytes=vram) == "dgpu"


def _parse_bracketed_token(raw: str) -> str:
    return _sys_common.parse_bracketed_token(raw)


def _select_active_freq(act_raw: str, cur_raw: str) -> int | None:
    act_v = int(act_raw) if act_raw.isdigit() else None
    cur_v = int(cur_raw) if cur_raw.isdigit() else None
    if act_v is not None and act_v > 0:
        return act_v
    if cur_v is not None and cur_v > 0:
        return cur_v
    return act_v


def _read_gpu_hwmon(
    dev: Path,
    *,
    preferred_labels: frozenset[str],
    skip_labels: frozenset[str] = frozenset(),
    capture_vram: bool = False,
) -> tuple[float | None, float | None, float | None, int | None]:
    temp: float | None = None
    temp_preferred = False
    vram_temp: float | None = None
    pcap: float | None = None
    fan_rpm: int | None = None
    hw_root = dev / "hwmon"
    if not hw_root.is_dir():
        return temp, vram_temp, pcap, fan_rpm
    for hw in sorted(hw_root.glob("hwmon*")):
        for t_input in sorted(hw.glob("temp*_input")):
            raw_t = _read_sysfs(t_input)
            if not raw_t.isdigit():
                continue
            lbl = _read_sysfs(t_input.with_name(t_input.name.replace("_input", "_label"))).lower()
            val_c = round(int(raw_t) / 1000.0, 1)
            if capture_vram and lbl == "vram":
                vram_temp = val_c
            elif lbl in skip_labels:
                continue
            elif lbl in preferred_labels:
                temp = val_c
                temp_preferred = True
            elif not temp_preferred and temp is None:
                temp = val_c
        if pcap is None:
            pw = _read_sysfs(hw / "power1_cap")
            if pw.isdigit():
                pcap = round(int(pw) / 1_000_000.0, 1)
        for f_in in sorted(hw.glob("fan*_input")):
            raw_f = _read_sysfs(f_in)
            if raw_f.isdigit():
                fan_rpm = max(fan_rpm or 0, int(raw_f))
    return temp, vram_temp, pcap, fan_rpm


def _probe_xe_gpu(card: Path, dev: Path) -> dict:
    freq_dir = dev / "tile0/gt0/freq0"
    freq_v = _select_active_freq(_read_sysfs(freq_dir / "act_freq"), _read_sysfs(freq_dir / "cur_freq"))
    rp0 = _read_sysfs(freq_dir / "rp0_freq")
    mx = _read_sysfs(freq_dir / "max_freq")
    max_v = int(rp0) if rp0.isdigit() else (int(mx) if mx.isdigit() else None)
    prof_raw = _read_sysfs(dev / "power_profile")
    prof = _parse_bracketed_token(prof_raw) or prof_raw
    temp, vram_temp, pcap, fan_rpm = _read_gpu_hwmon(
        dev, preferred_labels=frozenset({"pkg"}), capture_vram=True,
    )
    return {
        "gpu_card": card.name,
        "gpu_driver": "xe",
        "gpu_freq_mhz": freq_v,
        "gpu_max_freq_mhz": max_v,
        "gpu_power_profile": prof or "auto",
        "gpu_temp_c": temp,
        "gpu_vram_temp_c": vram_temp,
        "gpu_power_cap_w": pcap,
        "gpu_fan_rpm": fan_rpm,
    }


def _probe_amdgpu_gpu(card: Path, dev: Path) -> dict:
    temp, _vram, pcap, fan_rpm = _read_gpu_hwmon(
        dev, preferred_labels=frozenset({"edge", "junction"}), skip_labels=frozenset({"mem", "vram"}),
    )
    return {
        "gpu_card": card.name,
        "gpu_driver": "amdgpu",
        "gpu_freq_mhz": None,
        "gpu_max_freq_mhz": None,
        "gpu_power_profile": _read_sysfs(dev / "power_dpm_force_performance_level"),
        "gpu_temp_c": temp,
        "gpu_power_cap_w": pcap,
        "gpu_fan_rpm": fan_rpm,
    }


def _parse_float_opt(raw: str) -> float | None:
    try:
        return float(raw)
    except ValueError:
        return None


def _probe_nvidia_gpu(card: Path, dev: Path) -> dict:
    temp = pcap = None
    freq_v = max_v = None
    if shutil.which("nvidia-smi"):
        try:
            addr = dev.resolve().name
            res = subprocess.run(
                [
                    "nvidia-smi",
                    f"--id={addr}",
                    "--query-gpu=temperature.gpu,power.limit,clocks.current.graphics,clocks.max.graphics",
                    "--format=csv,noheader,nounits",
                ],
                capture_output=True, text=True, timeout=1.5, env=io_utils.c_utf8_env(),
            )
            if res.returncode == 0 and res.stdout.strip():
                parts = [p.strip() for p in res.stdout.splitlines()[0].split(",")]
                if len(parts) >= 4:
                    if (v := _parse_float_opt(parts[0])) is not None:
                        temp = round(v, 1)
                    if (v := _parse_float_opt(parts[1])) is not None:
                        pcap = round(v, 1)
                    if (v := _parse_float_opt(parts[2])) is not None:
                        freq_v = int(round(v))
                    if (v := _parse_float_opt(parts[3])) is not None:
                        max_v = int(round(v))
        except (OSError, subprocess.SubprocessError):
            pass
    return {
        "gpu_card": card.name,
        "gpu_driver": "nvidia",
        "gpu_freq_mhz": freq_v,
        "gpu_max_freq_mhz": max_v,
        "gpu_power_profile": "auto",
        "gpu_temp_c": temp,
        "gpu_power_cap_w": pcap,
    }


def _probe_i915_gpu(card: Path, dev: Path) -> dict:
    gt0 = card / "gt/gt0"
    if gt0.is_dir():
        act, cur, rp0 = (
            _read_sysfs(gt0 / "rps_act_freq_mhz"),
            _read_sysfs(gt0 / "rps_cur_freq_mhz"),
            _read_sysfs(gt0 / "rps_RP0_freq_mhz"),
        )
    else:
        act, cur, rp0 = (
            _read_sysfs(card / "gt_act_freq_mhz"),
            _read_sysfs(card / "gt_cur_freq_mhz"),
            _read_sysfs(card / "gt_RP0_freq_mhz"),
        )
    temp = None
    for hw in sorted((dev / "hwmon").glob("hwmon*")):
        t = _read_sysfs(hw / "temp1_input")
        if t.isdigit():
            temp = round(int(t) / 1000.0, 1)
            break
    return {
        "gpu_card": card.name,
        "gpu_driver": "i915",
        "gpu_freq_mhz": _select_active_freq(act, cur),
        "gpu_max_freq_mhz": int(rp0) if rp0.isdigit() else None,
        "gpu_power_profile": "auto",
        "gpu_temp_c": temp,
        "gpu_power_cap_w": None,
    }


def _probe_gpu_telemetry() -> dict:
    """Probe primary discrete GPU (Intel Arc xe / amdgpu / nvidia / i915) without waking suspended GPUs."""
    best: dict = {
        "gpu_card": "",
        "gpu_driver": "",
        "gpu_freq_mhz": None,
        "gpu_max_freq_mhz": None,
        "gpu_power_profile": "",
        "gpu_temp_c": None,
        "gpu_power_cap_w": None,
    }
    drm = Path("/sys/class/drm")
    if not drm.is_dir():
        return best
    candidates = sorted(p for p in drm.glob("card[0-9]*") if "-" not in p.name)
    scored: list[tuple[int, Path, str]] = []
    for card in candidates:
        dev = card / "device"
        drv_link = dev / "driver"
        drv = drv_link.resolve().name if drv_link.exists() else ""
        discrete = _is_discrete_card(dev, drv)
        priority = (4 if discrete else 2) if drv in ("xe", "amdgpu", "nvidia") else ((3 if discrete else 1) if drv == "i915" else 0)
        scored.append((priority, card, drv))
    scored.sort(key=lambda item: item[0], reverse=True)
    probers = {
        "xe": _probe_xe_gpu,
        "amdgpu": _probe_amdgpu_gpu,
        "nvidia": _probe_nvidia_gpu,
        "i915": _probe_i915_gpu,
    }
    for _prio, card, drv in scored:
        prober = probers.get(drv)
        if prober is None:
            continue
        dev = card / "device"
        if _read_sysfs(dev / "power/runtime_status") in ("suspended", "suspending", "resuming"):
            return {**best, "gpu_card": card.name, "gpu_driver": drv, "gpu_power_profile": "suspended"}
        return prober(card, dev)
    return best


def _probe_zram(
    *,
    swaps_path: str | Path = "/proc/swaps",
    comp_algo_path: str | Path = "/sys/block/zram0/comp_algorithm",
) -> tuple[bool, str]:
    """Verify /dev/zram0 is an active swap in /proc/swaps and read its active compression algorithm."""
    zram_active = False
    swaps_text = _read_sysfs(swaps_path)
    for idx, line in enumerate(swaps_text.splitlines()):
        if idx == 0 and line.lstrip().startswith("Filename"):
            continue
        parts = line.split()
        if parts and parts[0] == "/dev/zram0":
            zram_active = True
            break
    zram_algorithm = _parse_bracketed_token(_read_sysfs(comp_algo_path)) if zram_active else ""
    return zram_active, zram_algorithm


def _probe_kernel_tuning() -> dict:
    swappiness = _read_sysfs("/proc/sys/vm/swappiness")
    scx_state = _read_sysfs("/sys/kernel/sched_ext/state")
    scx_ops = _read_sysfs("/sys/kernel/sched_ext/root/ops")
    nvme_sched = ""
    for blk in sorted(Path("/sys/block").glob("nvme*n1/queue/scheduler")):
        raw = _read_sysfs(blk)
        nvme_sched = _parse_bracketed_token(raw) or raw
        break
    zram_active, zram_algorithm = _probe_zram()
    earlyoom_active = False
    if shutil.which("systemctl"):
        try:
            r = subprocess.run(["systemctl", "is-active", "earlyoom.service"],
                               capture_output=True, text=True, timeout=2)
            earlyoom_active = r.stdout.strip() == "active"
        except (OSError, subprocess.SubprocessError):
            pass
    scx_sched = "disabled"
    if scx_state == "enabled" and scx_ops:
        try:
            import live_probe
            scx_sched = live_probe.parse_scx_ops(scx_ops, live_probe.installed_scx_names())
        except (ImportError, OSError, ValueError, RuntimeError) as err:
            _sys_common.debug_log(__name__, "parse scx ops via live_probe", err)
            scx_sched = scx_ops.split("_", 1)[0]
    return {
        "swappiness": int(swappiness) if swappiness.isdigit() else None,
        "zram_active": zram_active,
        "zram_algorithm": zram_algorithm,
        "earlyoom_active": earlyoom_active,
        "nvme_scheduler": nvme_sched or "none",
        "scx_available": Path("/sys/kernel/sched_ext").is_dir(),
        "scx_state": scx_state or "unsupported",
        "scx_ops": scx_ops,
        "scx_scheduler": scx_sched,
    }


def _apply_niri_vrr(enable_gaming_vrr: bool, saved: dict) -> tuple[bool, list[str]]:
    """Toggle Niri live VRR on-demand only on outputs not already permanently VRR-enabled."""
    if not os.environ.get("NIRI_SOCKET") or not shutil.which("niri"):
        return False, list(saved.get("auto_vrr_outputs") or [])
    prev_outputs = list(saved.get("auto_vrr_outputs") or [])
    if enable_gaming_vrr:
        try:
            from niri_events import request as niri_request
            outputs = niri_request("Outputs", timeout=2)
        except Exception:
            return False, prev_outputs
        toggled: list[str] = list(prev_outputs)
        changed = False
        for name, info in (outputs or {}).items():
            if not isinstance(name, str) or not _OUTPUT_NAME_RE.fullmatch(name):
                continue
            if info.get("vrr_supported") and not info.get("vrr_enabled"):
                try:
                    res = subprocess.run(
                        ["niri", "msg", "output", name, "vrr", "--on-demand", "on"],
                        capture_output=True, text=True, timeout=3,
                    )
                    if res.returncode == 0:
                        if name not in toggled:
                            toggled.append(name)
                        changed = True
                except (OSError, subprocess.SubprocessError):
                    pass
        return changed, toggled
    if not prev_outputs:
        return False, []
    restored_any = False
    remaining: list[str] = []
    for name in prev_outputs:
        if not isinstance(name, str) or not _OUTPUT_NAME_RE.fullmatch(name):
            continue
        try:
            res = subprocess.run(
                ["niri", "msg", "output", name, "vrr", "off"],
                capture_output=True, text=True, timeout=3,
            )
            if res.returncode == 0:
                restored_any = True
            else:
                remaining.append(name)
        except (OSError, subprocess.SubprocessError):
            remaining.append(name)
    return restored_any, remaining


def _apply_pipewire_quantum(mode_id: str, *, enabled: bool | None = None) -> bool:
    """Dynamically adjust PipeWire clock.force-quantum without restarting audio streams.

    When low-latency overrides are enabled, applies 256 (gaming) or 512 (performance).
    When exiting or disabled, restores the user's configured baseline from
    ~/.config/pipewire/pipewire.conf.d/90-selandia-audio.conf (or '0' if absent).
    """
    if not shutil.which("pw-metadata"):
        return False
    allow_override = (
        bool(_load_saved().get("gaming_low_latency_audio", True))
        if enabled is None
        else bool(enabled)
    )
    if allow_override and mode_id == "gaming":
        target = "256"
    elif allow_override and mode_id == "performance":
        target = "512"
    else:
        target = _pipewire_baseline_quantum()
    try:
        res = subprocess.run(
            ["pw-metadata", "-n", "settings", "0", "clock.force-quantum", target],
            capture_output=True, text=True, timeout=3,
        )
        return res.returncode == 0
    except (OSError, subprocess.SubprocessError):
        return False


def _apply_gaming_dnd(enter_gaming: bool, saved: dict) -> tuple[bool, bool]:
    """Enable SwayNC Do Not Disturb during gaming and cleanly restore prior state on exit."""
    if not shutil.which("swaync-client"):
        return False, bool(saved.get("auto_dnd_restorable", False))
    restorable = bool(saved.get("auto_dnd_restorable", False))
    if enter_gaming:
        if restorable:
            return True, True
        try:
            cur = subprocess.run(["swaync-client", "-D"], capture_output=True, text=True, timeout=2)
            if cur.returncode != 0:
                return False, False
            was_dnd = cur.stdout.strip().lower() == "true"
            if was_dnd:
                return False, False
            res = subprocess.run(["swaync-client", "--skip-wait", "-dn"], capture_output=True, text=True, timeout=2)
            return (res.returncode == 0), (res.returncode == 0)
        except (OSError, subprocess.SubprocessError):
            return False, False
    if restorable:
        try:
            res = subprocess.run(["swaync-client", "--skip-wait", "-df"], capture_output=True, text=True, timeout=2)
            if res.returncode == 0:
                return True, False
            return False, True
        except (OSError, subprocess.SubprocessError):
            return False, True
    return False, False


_AUTO_WALLPAPER_REASONS: dict[str, str] = {
    "gaming": "gamemode",
    "eco": "eco",
}


def _apply_wallpaper_pause_state(pause: bool, *, reason: str | None = None) -> tuple[bool, bool | None]:
    try:
        import wallpaper_remote
        kwargs: dict[str, object] = {"paused": bool(pause)}
        if reason is not None:
            kwargs["source"] = "auto"
            kwargs["reason"] = str(reason)
        res = wallpaper_remote.request("set_paused", **kwargs)
        if res is wallpaper_remote.NO_SERVICE:
            return False, None
        return True, bool(res)
    except (ImportError, OSError, RuntimeError, ValueError) as err:
        _sys_common.debug_log(__name__, "wallpaper set_paused", err)
        return False, None


def _apply_wallpaper_pause(pause: bool, *, reason: str | None = None) -> bool:
    ok, _effective = _apply_wallpaper_pause_state(pause, reason=reason)
    return ok


def _release_auto_wallpaper_pause(prev_reason: str) -> tuple[bool, bool | None]:
    targets = (prev_reason,) if prev_reason in ("gamemode", "eco") else ("gamemode", "eco")
    all_ok = True
    last_effective: bool | None = None
    for token in targets:
        ok, effective = _apply_wallpaper_pause_state(False, reason=token)
        if not ok:
            all_ok = False
        else:
            last_effective = effective
    return all_ok, last_effective


def _sync_auto_wallpaper_pause(
    target_mode: str,
    *,
    pause_enabled: bool,
    auto_wp_paused: bool,
    prev_reason: str,
    applied: list[str] | None = None,
) -> tuple[bool, str]:
    """Acquire or release performance-mode wallpaper pause without overriding manual pause."""
    desired = _AUTO_WALLPAPER_REASONS.get(target_mode, "") if pause_enabled else ""
    if desired:
        if auto_wp_paused and prev_reason == desired:
            return True, desired
        ok, _eff = _apply_wallpaper_pause_state(True, reason=desired)
        if not ok:
            return auto_wp_paused, prev_reason
        if auto_wp_paused and prev_reason and prev_reason != desired:
            # Release the previous mode's lease only after acquiring the new one (no unpause flicker).
            _apply_wallpaper_pause_state(False, reason=prev_reason)
        if applied is not None:
            applied.append("wallpaper:paused")
        return True, desired
    if auto_wp_paused or prev_reason:
        ok, eff_paused = _release_auto_wallpaper_pause(prev_reason)
        if ok:
            if applied is not None:
                applied.append("wallpaper:kept-paused" if eff_paused else "wallpaper:resumed")
            return False, ""
        return auto_wp_paused, prev_reason
    return False, ""


def _apply_wallpaper_game_mute(muted: bool) -> bool:
    try:
        import wallpaper_remote
        res = wallpaper_remote.request("set_game_mute", muted=bool(muted))
        return res is not wallpaper_remote.NO_SERVICE
    except (ImportError, OSError, RuntimeError, ValueError) as err:
        _sys_common.debug_log(__name__, "wallpaper set_game_mute", err)
        return False


mode_meta = _rules.mode_meta


def read_state(*, detailed: bool = False) -> dict:
    """Read current performance mode + live hardware governor, Arc GPU & dynamic auto telemetry."""
    saved = _load_saved()
    ppd_active, ppd_available = _probe_ppd()
    gm_installed, gm_active = _probe_gamemode()
    governor = _read_sysfs("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor")
    epp = _read_sysfs("/sys/devices/system/cpu/cpu0/cpufreq/energy_performance_preference")
    acpi_profile = _read_sysfs("/sys/firmware/acpi/platform_profile")

    mode = saved.get("mode", "balanced")
    if ppd_active:
        mapped = _PPD_TO_MODE.get(ppd_active, "balanced")
        # Preserve explicit gaming selection when hardware is in performance mode.
        if not (mode == "gaming" and mapped == "performance"):
            mode = mapped

    meta = mode_meta(mode)
    backend_name = (
        "power-profiles-daemon" if ppd_available
        else ("acpi-platform" if acpi_profile else "frontend-profile")
    )
    payload = {
        "mode": mode,
        **meta,
        "backend": backend_name,
        "ppd_installed": bool(shutil.which("powerprofilesctl")),
        "ppd_available": ppd_available,
        "ppd_active": ppd_active or "",
        "governor": governor or "powersave",
        "epp": epp or "balance_performance",
        "acpi_profile": acpi_profile,
        "gamemode_installed": gm_installed,
        "gamemode_active": gm_active,
        "auto_dynamic": bool(saved.get("auto_dynamic", True)),
        "app_rules": list(saved.get("app_rules") or []),
        "auto_rule_active": bool(saved.get("auto_rule_active", False)),
        "work_mode": saved.get("work_mode", "balanced"),
        "source": saved.get("source", "manual"),
        "reason": saved.get("reason", ""),
        "manual_lock": bool(saved.get("manual_lock", False)),
        "gaming_vrr": bool(saved.get("gaming_vrr", True)),
        "gaming_low_latency_audio": bool(saved.get("gaming_low_latency_audio", True)),
        "gaming_auto_dnd": bool(saved.get("gaming_auto_dnd", True)),
        "gaming_mute_wallpaper": bool(saved.get("gaming_mute_wallpaper", True)),
        "gaming_pause_wallpaper": bool(saved.get("gaming_pause_wallpaper", False)),
        "auto_dnd_restorable": bool(saved.get("auto_dnd_restorable", False)),
        "auto_wallpaper_paused": bool(saved.get("auto_wallpaper_paused", False)),
        "auto_wallpaper_pause_reason": str(saved.get("auto_wallpaper_pause_reason") or ""),
        "auto_audio_quantum_override": str(saved.get("auto_audio_quantum_override") or ""),
        "subsystems_applied": list(saved.get("subsystems_applied") or []),
    }
    if detailed:
        payload.update(_probe_cpu_telemetry())
        payload.update(_probe_gpu_telemetry())
        payload.update(_probe_kernel_tuning())
    return payload


def set_auto_policy(*, apply_subsystems: bool = True, **kwargs) -> dict:
    """Update persistent dynamic automation flags (auto_dynamic, work_mode, gaming_*)."""
    with _state_lock():
        saved = _load_saved()
        prev_low_lat = bool(saved.get("gaming_low_latency_audio", True))
        prev_override = str(saved.get("auto_audio_quantum_override") or "")
        allowed = {
            "auto_dynamic": bool,
            "gaming_vrr": bool,
            "gaming_low_latency_audio": bool,
            "gaming_auto_dnd": bool,
            "gaming_mute_wallpaper": bool,
            "gaming_pause_wallpaper": bool,
        }
        for key, conv in allowed.items():
            if key in kwargs and kwargs[key] is not None:
                saved[key] = conv(kwargs[key])
        if "work_mode" in kwargs and kwargs["work_mode"] in ("eco", "balanced", "performance"):
            saved["work_mode"] = str(kwargs["work_mode"])
        if "app_rules" in kwargs and kwargs["app_rules"] is not None:
            saved["app_rules"] = _normalize_app_rules_strict(kwargs["app_rules"])

        new_low_lat = bool(saved.get("gaming_low_latency_audio", True))
        cur_mode = saved.get("mode", "balanced")
        dry = os.environ.get("SELANDIA_PERF_DRY_RUN") == "1" or not apply_subsystems
        if "gaming_low_latency_audio" in kwargs and kwargs["gaming_low_latency_audio"] is not None:
            if not new_low_lat:
                restored_audio = True
                if not dry and (cur_mode in ("gaming", "performance") or prev_override):
                    restored_audio = _apply_pipewire_quantum("balanced", enabled=False)
                if restored_audio:
                    saved["auto_audio_quantum_override"] = ""
                    saved["subsystems_applied"] = [
                        item for item in (saved.get("subsystems_applied") or [])
                        if not str(item).startswith("pipewire:")
                    ]
            elif new_low_lat and not prev_low_lat and cur_mode in ("gaming", "performance"):
                if not dry and _apply_pipewire_quantum(cur_mode, enabled=True):
                    q_str = "256" if cur_mode == "gaming" else "512"
                    saved["auto_audio_quantum_override"] = q_str
                    subs = [
                        item for item in (saved.get("subsystems_applied") or [])
                        if not str(item).startswith("pipewire:")
                    ]
                    subs.append(f"pipewire:{q_str}")
                    saved["subsystems_applied"] = subs

        if "gaming_mute_wallpaper" in kwargs and kwargs["gaming_mute_wallpaper"] is not None:
            if not dry and not bool(saved.get("gaming_mute_wallpaper", True)):
                _apply_wallpaper_game_mute(False)

        if "gaming_pause_wallpaper" in kwargs and kwargs["gaming_pause_wallpaper"] is not None:
            new_wp_pause = bool(saved.get("gaming_pause_wallpaper", False))
            cur_auto_wp = bool(saved.get("auto_wallpaper_paused", False))
            cur_auto_reason = str(saved.get("auto_wallpaper_pause_reason") or "")
            if not dry:
                wp_events: list[str] = []
                next_auto_wp, next_auto_reason = _sync_auto_wallpaper_pause(
                    cur_mode,
                    pause_enabled=new_wp_pause,
                    auto_wp_paused=cur_auto_wp,
                    prev_reason=cur_auto_reason,
                    applied=wp_events,
                )
                saved["auto_wallpaper_paused"] = next_auto_wp
                saved["auto_wallpaper_pause_reason"] = next_auto_reason
                if wp_events:
                    subs = [
                        item for item in (saved.get("subsystems_applied") or [])
                        if not str(item).startswith("wallpaper:")
                    ]
                    subs.extend(wp_events)
                    saved["subsystems_applied"] = subs

        _save_state(saved)
    return read_state()


def toggle_auto() -> dict:
    """Toggle real-time Work <-> Gaming automatic mode switching."""
    with _state_lock():
        saved = _load_saved()
        saved["auto_dynamic"] = not bool(saved.get("auto_dynamic", True))
        if saved["auto_dynamic"]:
            saved["manual_lock"] = False
        _save_state(saved)
    return read_state()


def _restore_pipewire_baseline(mode_id: str, applied: list[str], current_override: str) -> str:
    if _apply_pipewire_quantum(mode_id, enabled=False):
        baseline = _pipewire_baseline_quantum()
        applied.append(f"pipewire:{baseline}" if baseline != "0" else "pipewire:auto")
        return ""
    return current_override


def set_mode(
    mode_id: str,
    *,
    source: str = "manual",
    reason: str = "",
    apply_subsystems: bool = True,
    auto_rule_active: bool | None = None,
) -> dict:
    """Switch active performance mode across CPU/PPD, live VRR, PipeWire & SwayNC."""
    if mode_id not in MODE_MAP:
        raise ValueError(tr("Unsupported performance mode", "不支持的性能模式"))
    spec = MODE_MAP[mode_id]
    with _state_lock():
        saved = _load_saved()
        hw_applied = False
        note = ""
        applied: list[str] = []
        dry = os.environ.get("SELANDIA_PERF_DRY_RUN") == "1" or not apply_subsystems

        if not dry and shutil.which("powerprofilesctl"):
            target_ppd = spec["ppd"]
            try:
                res = subprocess.run(["powerprofilesctl", "set", target_ppd],
                                     capture_output=True, text=True, timeout=4)
                hw_applied = res.returncode == 0
                if hw_applied:
                    applied.append(f"ppd:{target_ppd}")
                else:
                    note = (res.stderr or res.stdout).strip()[:160]
            except (OSError, subprocess.SubprocessError) as err:
                note = str(err)

        prev_mode = saved.get("mode", "balanced")
        auto_vrr_outputs = list(saved.get("auto_vrr_outputs") or [])
        auto_dnd_restorable = bool(saved.get("auto_dnd_restorable", False))
        auto_wp_paused = bool(saved.get("auto_wallpaper_paused", False))
        auto_wp_reason = str(saved.get("auto_wallpaper_pause_reason") or "")
        wp_pause_enabled = bool(saved.get("gaming_pause_wallpaper", False))
        prev_audio_override = str(saved.get("auto_audio_quantum_override") or "")
        audio_override = prev_audio_override
        low_latency_enabled = bool(saved.get("gaming_low_latency_audio", True))
        had_audio_override = bool(prev_audio_override) or (
            low_latency_enabled and prev_mode in ("gaming", "performance")
        )

        if not dry:
            if mode_id == "gaming":
                if saved.get("gaming_vrr", True):
                    vrr_ok, auto_vrr_outputs = _apply_niri_vrr(True, saved)
                    if vrr_ok or auto_vrr_outputs:
                        applied.append("niri:vrr-on-demand")
                if low_latency_enabled:
                    if _apply_pipewire_quantum("gaming", enabled=True):
                        applied.append("pipewire:256")
                        audio_override = "256"
                elif had_audio_override:
                    audio_override = _restore_pipewire_baseline("balanced", applied, audio_override)
                if saved.get("gaming_auto_dnd", True):
                    dnd_ok, auto_dnd_restorable = _apply_gaming_dnd(True, saved)
                    if dnd_ok:
                        applied.append("swaync:dnd-on")
                auto_wp_paused, auto_wp_reason = _sync_auto_wallpaper_pause(
                    mode_id,
                    pause_enabled=wp_pause_enabled,
                    auto_wp_paused=auto_wp_paused,
                    prev_reason=auto_wp_reason,
                    applied=applied,
                )
            else:
                if auto_vrr_outputs:
                    vrr_ok, auto_vrr_outputs = _apply_niri_vrr(False, saved)
                    if vrr_ok and not auto_vrr_outputs:
                        applied.append("niri:vrr-restored")
                if mode_id == "performance":
                    if low_latency_enabled:
                        if _apply_pipewire_quantum("performance", enabled=True):
                            applied.append("pipewire:512")
                            audio_override = "512"
                    elif had_audio_override:
                        audio_override = _restore_pipewire_baseline("balanced", applied, audio_override)
                elif had_audio_override:
                    audio_override = _restore_pipewire_baseline(mode_id, applied, audio_override)
                if auto_dnd_restorable:
                    dnd_ok, auto_dnd_restorable = _apply_gaming_dnd(False, saved)
                    if dnd_ok:
                        applied.append("swaync:dnd-restored")
                auto_wp_paused, auto_wp_reason = _sync_auto_wallpaper_pause(
                    mode_id,
                    pause_enabled=wp_pause_enabled,
                    auto_wp_paused=auto_wp_paused,
                    prev_reason=auto_wp_reason,
                    applied=applied,
                )
        else:
            if mode_id not in ("gaming", "performance") or not low_latency_enabled:
                audio_override = ""

        saved["mode"] = mode_id
        saved["hw_applied"] = hw_applied
        saved["source"] = source
        saved["reason"] = reason or (tr("Manual switch", "手动切换") if source == "manual" else tr("Automatic workload switch", "自动负载切换"))
        saved["auto_vrr_outputs"] = auto_vrr_outputs
        saved["auto_dnd_restorable"] = auto_dnd_restorable
        saved["auto_wallpaper_paused"] = auto_wp_paused
        saved["auto_wallpaper_pause_reason"] = auto_wp_reason
        saved["auto_audio_quantum_override"] = audio_override
        saved["subsystems_applied"] = applied
        if source == "manual":
            was_rule_active = bool(saved.get("auto_rule_active", False))
            was_manual_lock = bool(saved.get("manual_lock", False))
            has_enabled_rules = any(r.get("enabled", True) for r in (saved.get("app_rules") or ()))
            saved["auto_rule_active"] = False
            if mode_id == "gaming":
                saved["manual_lock"] = True
            elif was_rule_active or (was_manual_lock and (prev_mode != "gaming" or has_enabled_rules)):
                saved["manual_lock"] = True
            else:
                saved["work_mode"] = mode_id
                saved["manual_lock"] = False
        elif auto_rule_active is not None:
            saved["auto_rule_active"] = bool(auto_rule_active)
            if auto_rule_active:
                saved["manual_lock"] = False
        _save_state(saved)
    state = read_state()
    state["hw_applied"] = hw_applied
    state["note"] = note
    return state


def list_app_rules() -> list[dict]:
    """Return all configured running-app scheduling filter rules."""
    return list(_load_saved().get("app_rules") or [])


def set_app_rules(rules: list[dict]) -> dict:
    """Replace the entire running-app scheduling filter list atomically."""
    normalized = _normalize_app_rules_strict(rules)
    with _state_lock():
        saved = _load_saved()
        saved["app_rules"] = normalized
        _save_state(saved)
    return read_state()


def upsert_app_rule(rule: dict) -> dict:
    """Add or update a single running-app scheduling filter rule by ``id``."""
    norm = normalize_app_rule(rule)
    with _state_lock():
        saved = _load_saved()
        current = _normalize_app_rules(saved.get("app_rules"))
        updated = False
        for idx, existing in enumerate(current):
            if existing["id"] == norm["id"]:
                current[idx] = norm
                updated = True
                break
        if not updated:
            current.append(norm)
        saved["app_rules"] = current
        _save_state(saved)
    return read_state()


def remove_app_rule(rule_id: str) -> dict:
    """Delete a running-app scheduling filter rule by ``id``."""
    clean_id = _clean_rule_text(rule_id, limit=160)
    with _state_lock():
        saved = _load_saved()
        saved["app_rules"] = [r for r in _normalize_app_rules(saved.get("app_rules")) if r["id"] != clean_id]
        _save_state(saved)
    return read_state()


def toggle_app_rule(rule_id: str, enabled: bool) -> dict:
    """Enable or disable a configured running-app scheduling rule without removing it."""
    clean_id = _clean_rule_text(rule_id, limit=160)
    with _state_lock():
        saved = _load_saved()
        rules = _normalize_app_rules(saved.get("app_rules"))
        for item in rules:
            if item["id"] == clean_id:
                item["enabled"] = bool(enabled)
                break
        saved["app_rules"] = rules
        _save_state(saved)
    return read_state()


def _full_cmdline_basename(proc_dir: str | Path, comm: str) -> str:
    if len(comm) < 15:
        return comm
    try:
        with open(f"{proc_dir}/cmdline", "rb") as handle:
            raw = handle.read(4096)
    except OSError:
        return comm
    if not raw:
        return comm
    argv0 = raw.split(b"\x00", 1)[0].decode("utf-8", errors="ignore").strip()
    if not argv0:
        return comm
    base = os.path.basename(argv0.replace("\\", "/")).strip().lower()
    if base.startswith(comm):
        return base
    return comm


def _read_pid_comm(pid: object) -> str:
    if type(pid) is not int or pid <= 0:
        return ""
    proc_dir = f"/proc/{pid}"
    try:
        with open(f"{proc_dir}/comm", "rb") as handle:
            comm = handle.read(64).decode("utf-8", errors="ignore").strip().lower()
    except OSError:
        return ""
    return _full_cmdline_basename(proc_dir, comm) if comm else ""


def _read_user_process_names() -> set[str]:
    """Read running ``/proc/<pid>/comm`` names (plus full basename when 15-byte truncated) for current UID."""
    uid = os.getuid()
    names: set[str] = set()
    try:
        with os.scandir("/proc") as entries:
            for entry in entries:
                if not entry.name.isdigit():
                    continue
                try:
                    if entry.stat().st_uid != uid:
                        continue
                    with open(f"{entry.path}/comm", "rb") as handle:
                        comm = handle.read(64).decode("utf-8", errors="ignore").strip().lower()
                    if comm:
                        names.add(comm)
                        if len(comm) >= 15:
                            full = _full_cmdline_basename(entry.path, comm)
                            if full != comm:
                                names.add(full)
                except OSError:
                    continue
    except OSError:
        return names
    return names


_token_matches_window = _rules.token_matches_window


def rule_matches_window(rule: dict, window: dict | None, *, proc_name: str | None = None) -> bool:
    """Return True when ``rule`` matches the given Niri window dict."""
    if not isinstance(rule, dict) or not isinstance(window, dict):
        return False
    win_app_id = str(window.get("app_id") or "").strip().lower()
    win_title = str(window.get("title") or "").strip().lower()
    rule_title = str(rule.get("title") or "").strip().lower()
    if rule_title and rule_title not in win_title:
        return False
    tokens = []
    primary = str(rule.get("match") or "").strip().lower()
    if primary:
        tokens.append(primary)
    for alias in rule.get("aliases") or ():
        tok = str(alias or "").strip().lower()
        if tok and tok not in tokens:
            tokens.append(tok)
    if not tokens:
        return bool(rule_title)
    resolved_proc = _read_pid_comm(window.get("pid")) if proc_name is None else str(proc_name or "").strip().lower()
    return any(_token_matches_window(tok, win_app_id, resolved_proc) for tok in tokens)


def evaluate_app_rules(
    rules: list[dict],
    windows: list[dict] | None,
    *,
    running_processes: set[str] | None = None,
    _win_procs: list[str] | None = None,
) -> tuple[str | None, str, list[dict]]:
    """Evaluate enabled rules against all running windows (and optional processes).

    Returns ``(target_mode, reason, matched_rules)``. When multiple rules match,
    the highest-priority target mode wins (gaming > performance > balanced > eco).
    """
    enabled = [r for r in _normalize_app_rules(rules) if r.get("enabled", True)]
    if not enabled:
        return None, "", []
    win_list = [w for w in (windows or []) if isinstance(w, dict)]
    win_procs = _win_procs if (_win_procs is not None and len(_win_procs) == len(win_list)) else [_read_pid_comm(w.get("pid")) for w in win_list]

    proc_names: set[str] | None = None
    matched: list[dict] = []
    for rule in enabled:
        hit = any(
            rule_matches_window(rule, win, proc_name=proc)
            for win, proc in zip(win_list, win_procs)
        )
        if not hit and rule.get("match_process") and not rule.get("title"):
            if proc_names is None:
                proc_names = (
                    {str(p).strip().lower() for p in running_processes if str(p).strip()}
                    if running_processes is not None
                    else _read_user_process_names()
                )
            tokens = [str(rule.get("match") or "").strip().lower(), *(str(a).strip().lower() for a in (rule.get("aliases") or ()))]
            hit = any(tok and tok in proc_names for tok in tokens)
        if hit:
            matched.append(rule)

    if not matched:
        return None, "", []

    best = max(matched, key=lambda r: _MODE_PRIORITY.get(r["mode"], 1))
    mode_label = mode_meta(best["mode"])["label"]
    extra = len(matched) - 1
    if extra > 0:
        reason = tr(
            f"Running app rule: {best['label']} (+{extra}) → {mode_label}",
            f"运行中应用规则：{best['label']}（+{extra}）→ {mode_label}",
        )
    else:
        reason = tr(
            f"Running app rule: {best['label']} → {mode_label}",
            f"运行中应用规则：{best['label']} → {mode_label}",
        )
    return best["mode"], reason, matched


_extract_exec_binary = _rules.extract_exec_binary
desktop_app_rule_spec = _rules.desktop_app_rule_spec
window_rule_spec = _rules.window_rule_spec


def _live_niri_windows() -> list[dict]:
    if not os.environ.get("NIRI_SOCKET"):
        return []
    try:
        from niri_events import request as niri_request
        raw = niri_request("Windows", timeout=2)
        return [w for w in raw if isinstance(w, dict)] if isinstance(raw, list) else []
    except (ImportError, OSError, RuntimeError, ValueError, TypeError) as err:
        _sys_common.debug_log(__name__, "query live niri windows", err)
        return []


def list_selectable_apps(
    *,
    running_windows: list[dict] | None = None,
    installed_apps: list[dict] | None = None,
) -> dict:
    """Return configured rules, deduplicated live windows, and installed desktop apps for the filter UI."""
    rules = list_app_rules()
    windows = list(running_windows) if running_windows is not None else _live_niri_windows()
    # Precompute /proc/<pid>/comm once per open window and share across rule evaluation & views.
    win_list = [w for w in windows if isinstance(w, dict)]
    win_procs = [_read_pid_comm(w.get("pid")) for w in win_list]
    _best_mode, _reason, matched_rules = evaluate_app_rules(rules, win_list, _win_procs=win_procs)
    active_ids = {r["id"] for r in matched_rules}

    if installed_apps is None:
        try:
            import gpu_routing_backend as gpu_routing
            installed_apps = gpu_routing.list_installed_apps()
        except (ImportError, OSError, RuntimeError, ValueError) as err:
            _sys_common.debug_log(__name__, "list installed apps via gpu_routing", err)
            installed_apps = []

    rules_by_id = {r["id"]: r for r in rules}
    rules_view = [
        {**r, "is_running": r["id"] in active_ids}
        for r in rules
    ]

    # Deduplicated live running windows (preserving distinct titles for generic wrappers like gamescope)
    running_items: list[dict] = []
    seen_running: set[str] = set()
    for win, wproc in zip(win_list, win_procs):
        spec = window_rule_spec(win)
        key = spec["id"]
        if not (spec["match"] or spec["title"]) or key in seen_running:
            continue
        seen_running.add(key)
        existing = rules_by_id.get(key)
        if existing is None:
            existing = next((r for r in rules if rule_matches_window(r, win, proc_name=wproc)), None)
        running_items.append({
            **spec,
            "configured_mode": existing["mode"] if existing else "",
            "rule_id": existing["id"] if existing else spec["id"],
            "enabled": bool(existing["enabled"]) if existing else False,
            "is_running": True,
        })
    running_items.sort(key=lambda item: (0 if item["configured_mode"] else 1, item["label"].casefold()))

    # Installed desktop apps annotated with live running status and configured rule mode
    titleless_rules_by_tok: dict[str, dict] = {}
    for r in rules:
        if r.get("title"):
            continue
        for tok in (r.get("match"), *(r.get("aliases") or ())):
            low = str(tok or "").strip().lower()
            if low and low not in titleless_rules_by_tok:
                titleless_rules_by_tok[low] = r

    installed_items: list[dict] = []
    for app in installed_apps or ():
        spec = desktop_app_rule_spec(app)
        if not spec["match"]:
            continue
        existing = rules_by_id.get(spec["id"])
        if existing is None:
            for cand in (spec["match"], *(spec.get("aliases") or ())):
                low = str(cand or "").strip().lower()
                if low in titleless_rules_by_tok:
                    existing = titleless_rules_by_tok[low]
                    break
        is_run = any(rule_matches_window(spec, w, proc_name=wp) for w, wp in zip(win_list, win_procs))
        installed_items.append({
            **spec,
            "name_en": str(app.get("name_en") or spec["label"]),
            "categories": list(app.get("categories") or ()),
            "configured_mode": existing["mode"] if existing else "",
            "rule_id": existing["id"] if existing else spec["id"],
            "enabled": bool(existing["enabled"]) if existing else False,
            "is_running": is_run,
        })
    installed_items.sort(
        key=lambda item: (
            0 if item["configured_mode"] else 1,
            0 if item["is_running"] else 1,
            item["label"].casefold(),
        )
    )

    return {
        "rules": rules_view,
        "running": running_items,
        "installed": installed_items,
        "active_matches": matched_rules,
    }


def restore_auto_mode(*, reason: str = "", running_windows: list[dict] | None = None) -> dict:
    """Restore baseline work mode (or the highest-priority still-running rule when applicable)."""
    with _state_lock():
        saved = _load_saved()
        if not saved.get("auto_dynamic", True):
            return read_state()
        rules = _normalize_app_rules(saved.get("app_rules"))
        if rules:
            windows = running_windows if running_windows is not None else _live_niri_windows()
            matched_mode, matched_reason, _matched = evaluate_app_rules(rules, windows)
            if matched_mode is not None:
                saved["manual_lock"] = False
                _save_state(saved)
                return set_mode(matched_mode, source="auto", reason=matched_reason, auto_rule_active=True)
        target = saved.get("work_mode", "balanced")
        if target not in ("eco", "balanced", "performance"):
            target = "balanced"
        saved["manual_lock"] = False
        _save_state(saved)
        return set_mode(
            target,
            source="auto",
            reason=reason or tr("Work mode restored", "已恢复常规工作档位"),
            auto_rule_active=False,
        )


def cycle_mode(step: int = 1) -> dict:
    """Cycle forward (+1) or backward (-1) across the 4 performance modes."""
    with _state_lock():
        cur = read_state()["mode"]
        idx = MODE_IDS.index(cur) if cur in MODE_IDS else 1
        nxt = MODE_IDS[(idx + step) % len(MODE_IDS)]
        return set_mode(nxt, source="manual")


detect_workload = _rules.detect_workload


class DynamicModeController:
    """Stateful running-app rule-based performance switcher with enter/exit hysteresis.

    Switches performance mode ONLY when an enabled selected application in
    ``app_rules`` is currently running (evaluated across all open Niri windows
    so Alt-Tabbing between windows never causes mode flapping).
    """

    def __init__(self, *, enter_delay: float = 2.0, exit_delay: float = 4.0):
        self.enter_delay = float(enter_delay)
        self.exit_delay = float(exit_delay)
        self._pending_target: str | None = None
        self._pending_is_rule: bool = False
        self._pending_since: float = 0.0
        self._active_auto_mode: str | None = None

    def observe(
        self,
        window: dict | None = None,
        *,
        windows: list[dict] | None = None,
        gamemode_active: bool = False,
        running_processes: set[str] | None = None,
        now: float | None = None,
        apply_subsystems: bool = True,
    ) -> dict | None:
        _ = gamemode_active  # Strict selected-app filter ignores ambient heuristics.
        ts = time.monotonic() if now is None else float(now)
        saved = _load_saved()
        if not saved.get("auto_dynamic", True):
            self._pending_target = None
            return None

        cur_mode = saved.get("mode", "balanced")
        if saved.get("source") == "manual":
            self._active_auto_mode = None
        elif saved.get("auto_rule_active") and saved.get("source") == "auto" and self._active_auto_mode is None:
            self._active_auto_mode = cur_mode

        all_windows = (
            [w for w in windows if isinstance(w, dict)]
            if windows is not None
            else ([window] if isinstance(window, dict) else [])
        )
        rules = _normalize_app_rules(saved.get("app_rules"))
        matched_mode, reason, _matched = evaluate_app_rules(
            rules,
            all_windows,
            running_processes=running_processes,
        )

        if matched_mode is not None:
            if saved.get("manual_lock"):
                self._pending_target = None
                return None
            if cur_mode == matched_mode:
                self._pending_target = None
                if saved.get("source") == "auto":
                    self._active_auto_mode = matched_mode
                    if not saved.get("auto_rule_active"):
                        with _state_lock():
                            latest = _load_saved()
                            if latest.get("source") == "auto" and not latest.get("auto_rule_active"):
                                latest["auto_rule_active"] = True
                                _save_state(latest)
                return None
            delay = (
                self.enter_delay
                if _MODE_PRIORITY.get(matched_mode, 1) >= _MODE_PRIORITY.get(cur_mode, 1)
                else self.exit_delay
            )
            if self._pending_target != matched_mode or not self._pending_is_rule:
                self._pending_target = matched_mode
                self._pending_is_rule = True
                self._pending_since = ts
                return None
            if ts - self._pending_since >= delay:
                self._pending_target = None
                self._active_auto_mode = matched_mode
                return set_mode(
                    matched_mode,
                    source="auto",
                    reason=reason,
                    apply_subsystems=apply_subsystems,
                    auto_rule_active=True,
                )
            return None

        # No selected apps are currently running.
        # Respect an explicit manual Gaming lock indefinitely until restore_auto_mode() or manual exit.
        if saved.get("manual_lock"):
            if cur_mode == "gaming":
                self._active_auto_mode = None
                self._pending_target = None
                return None
            # Temporary manual override of an earlier non-gaming/rule session clears once apps exit.
            with _state_lock():
                latest = _load_saved()
                if latest.get("manual_lock") and latest.get("mode") != "gaming":
                    latest["manual_lock"] = False
                    _save_state(latest)

        if not self._active_auto_mode and not saved.get("auto_rule_active"):
            self._pending_target = None
            return None

        baseline = saved.get("work_mode", "balanced")
        if baseline not in ("eco", "balanced", "performance"):
            baseline = "balanced"
        if cur_mode == baseline:
            self._active_auto_mode = None
            self._pending_target = None
            if saved.get("auto_rule_active"):
                with _state_lock():
                    latest = _load_saved()
                    if latest.get("auto_rule_active") and latest.get("mode") == baseline:
                        latest["auto_rule_active"] = False
                        _save_state(latest)
            return None
        if self._pending_target != baseline or self._pending_is_rule:
            self._pending_target = baseline
            self._pending_is_rule = False
            self._pending_since = ts
            return None
        if ts - self._pending_since >= self.exit_delay:
            self._pending_target = None
            self._active_auto_mode = None
            return set_mode(
                baseline,
                source="auto",
                reason=tr("Selected apps exited; restored baseline mode", "已选应用均已退出，恢复默认基础档位"),
                apply_subsystems=apply_subsystems,
                auto_rule_active=False,
            )
        return None


def is_foreground_game(window: dict | None, *, saved: dict | None = None) -> bool:
    """Return True strictly when the currently focused foreground window is a game."""
    if detect_workload(window, gamemode_active=False)[0] == "gaming":
        return True
    if not isinstance(window, dict):
        return False
    policy = saved if saved is not None else _load_saved()
    rules = policy.get("app_rules") or ()
    gaming_rules = [r for r in rules if r.get("enabled", True) and r.get("mode") == "gaming"]
    if not gaming_rules:
        return False
    proc_name = _read_pid_comm(window.get("pid"))
    return any(rule_matches_window(rule, window, proc_name=proc_name) for rule in gaming_rules)


class ForegroundGameMuteController:
    """Mute live wallpaper audio strictly while a game window is focused in the foreground.

    Mutes immediately (0s delay) upon focusing a foreground game and unmutes after a brief
    debounce (default 0.5s) upon focusing a non-game window, never pausing wallpaper playback.
    """

    def __init__(self, *, unmute_delay: float = 0.5):
        self.unmute_delay = float(unmute_delay)
        self._muted: bool | None = None
        self._unmute_since: float | None = None

    def observe(self, window: dict | None, *, now: float | None = None) -> bool | None:
        ts = time.monotonic() if now is None else float(now)
        saved = _load_saved()
        want_mute = bool(saved.get("gaming_mute_wallpaper", True)) and is_foreground_game(window, saved=saved)

        # First observation reconciles runtime state once (ensures clean unmute after restart).
        if self._muted is None:
            self._muted = want_mute
            self._unmute_since = None
            return want_mute

        if want_mute:
            self._unmute_since = None
            if not self._muted:
                self._muted = True
                return True
            return None

        if not self._muted:
            self._unmute_since = None
            return None

        if not saved.get("gaming_mute_wallpaper", True):
            self._muted = False
            self._unmute_since = None
            return False

        if self._unmute_since is None:
            self._unmute_since = ts
            if self.unmute_delay <= 0:
                self._muted = False
                self._unmute_since = None
                return False
            return None
        if ts - self._unmute_since >= self.unmute_delay:
            self._muted = False
            self._unmute_since = None
            return False
        return None


def bar_payload(state: dict | None = None) -> dict:
    """Compact JSON fields consumed by Eww top bar and Dynamic Island."""
    st = state if isinstance(state, dict) else read_state()
    auto_on = bool(st.get("auto_dynamic", True))
    enabled_rules = [r for r in (st.get("app_rules") or []) if r.get("enabled", True)]
    if auto_on:
        auto_tip = (
            tr(f"Auto-switch: ON ({len(enabled_rules)} app rules)", f"自动切换：开启（{len(enabled_rules)} 条应用规则）")
            if enabled_rules
            else tr("Auto-switch: ON (no apps selected)", "自动切换：开启（筛选器为空）")
        )
    else:
        auto_tip = tr("Auto-switch: Manual", "自动切换：手动锁定")
    tip_parts = [
        tr(f"Performance: {st['label']}", f"性能模式：{st['label']}"),
        auto_tip,
        tr(f"EPP: {st['epp']}", f"能效偏好：{st['epp']}"),
    ]
    if st["gamemode_active"]:
        tip_parts.append(tr("GameMode active", "GameMode 运行中"))
    reason = st.get("reason")
    if isinstance(reason, str) and reason.strip():
        tip_parts.append(reason.strip())
    tip_parts.append(tr("Click Cycle · Scroll Switch · Right-click Performance · Middle-click Gaming",
                        "左键循环切换 · 滚轮切档 · 右键性能页 · 中键游戏页"))
    return {
        "perf_mode": st["mode"],
        "perf_icon": st["glyph"],
        "perf_label": st["short"],
        "perf_title": st["label"],
        "perf_desc": st["description"],
        "perf_auto": auto_on,
        "perf_auto_tag": "AUTO" if auto_on else "",
        "perf_rule_count": len(enabled_rules),
        "perf_tooltip": " · ".join(str(p) for p in tip_parts if p),
    }


def main(argv: list[str] | None = None) -> int:
    args = sys.argv[1:] if argv is None else argv
    try:
        if not args or args[0] == "status":
            print(json.dumps(read_state(detailed=True), ensure_ascii=False))
            return 0
        if args[0] == "cycle":
            step = -1 if len(args) > 1 and args[1] in ("prev", "down", "-1") else 1
            st = cycle_mode(step)
            print(json.dumps(st, ensure_ascii=False))
            return 0
        if args[0] == "set" and len(args) in (2, 3):
            source = args[2] if len(args) == 3 and args[2] in ("manual", "auto") else "manual"
            st = set_mode(args[1], source=source)
            print(json.dumps(st, ensure_ascii=False))
            return 0
        if args[0] == "restore-auto":
            st = restore_auto_mode()
            print(json.dumps(st, ensure_ascii=False))
            return 0
        if args[0] == "toggle-auto":
            st = toggle_auto()
            print(json.dumps(st, ensure_ascii=False))
            return 0
    except (ValueError, RuntimeError) as err:
        print(str(err), file=sys.stderr)
        return 1
    print(
        "Usage: performance_backend.py {status|cycle [next|prev]|set <eco|balanced|performance|gaming> [manual|auto]|restore-auto|toggle-auto}",
        file=sys.stderr,
    )
    return 2


if __name__ == "__main__":
    raise SystemExit(main())
