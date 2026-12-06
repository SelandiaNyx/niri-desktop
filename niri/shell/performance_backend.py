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
import copy
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import sys
import threading
import time

from i18n import tr
import io_utils

MODES = (
    {
        "id": "eco",
        "en": "Power Saver",
        "zh": "节能模式",
        "short_en": "Eco",
        "short_zh": "节能",
        "glyph": "󰌪",
        "icon": "power-profile-power-saver-symbolic",
        "ppd": "power-saver",
        "desc_en": "power-saver profile with reduced CPU frequency and lower fan speed",
        "desc_zh": "启用 power-saver 电源档位，降低处理器频率、功耗与风扇转速",
    },
    {
        "id": "balanced",
        "en": "Balanced",
        "zh": "平衡模式",
        "short_en": "Bal",
        "short_zh": "平衡",
        "glyph": "󰾅",
        "icon": "power-profile-balanced-symbolic",
        "ppd": "balanced",
        "desc_en": "balanced profile for general desktop, development, and media workloads",
        "desc_zh": "启用 balanced 电源档位，兼顾日常办公、开发与影音负载",
    },
    {
        "id": "performance",
        "en": "Performance",
        "zh": "高性能",
        "short_en": "Perf",
        "short_zh": "性能",
        "glyph": "󱐋",
        "icon": "power-profile-performance-symbolic",
        "ppd": "performance",
        "desc_en": "performance profile with unrestricted CPU boost clocks and 512-frame PipeWire buffer",
        "desc_zh": "启用 performance 电源档位，解除睿频限制并将 PipeWire 设为 512 帧缓冲",
    },
    {
        "id": "gaming",
        "en": "Gaming",
        "zh": "游戏模式",
        "short_en": "Game",
        "short_zh": "游戏",
        "glyph": "󰊗",
        "icon": "input-gaming-symbolic",
        "ppd": "performance",
        "desc_en": "Maximum-performance EPP + dynamic VRR + 256-frame low-latency audio + gaming DND",
        "desc_zh": "最高性能 EPP + 动态 VRR + 256 帧低延迟音频 + 游戏免打扰",
    },
)
MODE_IDS = tuple(m["id"] for m in MODES)
MODE_MAP = {m["id"]: m for m in MODES}
_MODE_PRIORITY = {"eco": 0, "balanced": 1, "performance": 2, "gaming": 3}
_PPD_TO_MODE = {"power-saver": "eco", "balanced": "balanced", "performance": "performance"}
_WRAPPER_APP_IDS = frozenset({
    "gamescope",
    "steam_app_0",
    "steam_app_default",
    "wine",
    "explorer.exe",
})
_EXEC_WRAPPERS = frozenset({
    "env", "sh", "bash", "zsh", "fish", "python", "python3",
    "flatpak", "gamemoderun", "gamescope", "mangohud", "gpu-run",
    "prime-run", "dbus-launch", "xdg-open", "setsid", "nohup",
})

DEFAULT_POLICY = {
    "mode": "balanced",
    "work_mode": "balanced",
    "auto_dynamic": True,
    "app_rules": [],
    "auto_rule_active": False,
    "gaming_vrr": True,
    "gaming_low_latency_audio": True,
    "gaming_auto_dnd": True,
    "gaming_mute_wallpaper": True,
    "gaming_pause_wallpaper": False,
    "source": "manual",
    "reason": "",
    "manual_lock": False,
    "hw_applied": False,
    "auto_vrr_outputs": [],
    "auto_dnd_restorable": False,
    "auto_audio_quantum_override": "",
    "auto_wallpaper_paused": False,
    "subsystems_applied": [],
}

_PERF_LOCK = threading.RLock()
_SAVED_CACHE_LOCK = threading.Lock()
_SAVED_CACHE: tuple[str, int, int, dict] | None = None
_AMD_APU_MAX_VRAM_BYTES = 2 * 1024 ** 3

# Known game clients, Proton/Wine/Gamescope wrappers & popular native/Wine titles.
_GAME_APP_TOKENS = (
    "steam_app_",
    "gamescope",
    "lutris",
    "wine",
    "proton",
    "retroarch",
    "rpcs3",
    "ryujinx",
    "yuzu",
    "suyu",
    "dolphin-emu",
    "pcsx2",
    "ppsspp",
    "cemu",
    "minecraft",
    "hmcl",
    "prismlauncher",
    "azurpromilia",
    "wuthering",
    "client-win64-shipping",
    "starrail",
    "genshin",
    "zenless",
    "eldenring",
    "cyberpunk",
    "cs2",
    "dota2",
    "factorio",
    "terraria",
    "stardew",
    "hollow_knight",
    "waydroid",
)

# Media players, browsers & productivity apps that should NEVER trigger Gaming mode
# even when fullscreen.
_NON_GAME_APP_TOKENS = (
    "firefox",
    "firefox-developer-edition",
    "chromium",
    "google-chrome",
    "brave",
    "zen",
    "zen-browser",
    "vivaldi",
    "mpv",
    "vlc",
    "celluloid",
    "totem",
    "alacritty",
    "kitty",
    "foot",
    "wezterm",
    "ghostty",
    "code",
    "code-oss",
    "codium",
    "antigravity",
    "jetbrains",
    "neovide",
    "obsidian",
    "libreoffice",
    "gimp",
    "blender",
    "kdenlive",
    "obs",
    "dolphin",
    "nautilus",
    "thunar",
    "discord",
    "vesktop",
    "telegram",
    "telegram-desktop",
    "spotify",
    "protonvpn",
    "proton-vpn",
    "protonvpn-app",
    "protonmail",
    "proton-mail",
    "protonpass",
    "proton-pass",
    "winecfg",
    "selandia",
    "steam",  # Steam launcher UI itself (actual games have steam_app_<id>)
)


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
            m = re.search(r"\bdefault\.clock\.quantum\s*=\s*(\d+)\b", line)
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


def _clean_rule_text(value: object, *, limit: int = 128) -> str:
    if not isinstance(value, str):
        return ""
    cleaned = value.replace("\r", "").replace("\n", "").replace("\0", "").strip()
    return cleaned[:limit]


def normalize_app_rule(rule: dict) -> dict:
    """Validate and normalize a single running-app scheduling filter rule."""
    if not isinstance(rule, dict):
        raise ValueError(tr("Invalid application rule", "无效的应用调度规则"))
    match = _clean_rule_text(rule.get("match"), limit=128)
    title = _clean_rule_text(rule.get("title"), limit=128)
    if not match and not title:
        raise ValueError(tr("Specify an app_id/process name or window title keyword", "请填写应用标识（app_id/进程名）或窗口标题关键词"))
    mode = str(rule.get("mode") or "performance").strip().lower()
    if mode not in MODE_MAP:
        raise ValueError(tr("Unsupported performance mode", "不支持的性能模式"))
    raw_aliases = rule.get("aliases")
    aliases: list[str] = []
    seen_alias: set[str] = set()
    if isinstance(raw_aliases, (list, tuple)):
        for item in raw_aliases:
            tok = _clean_rule_text(item, limit=128).lower()
            if tok and tok != match.lower() and tok not in seen_alias:
                seen_alias.add(tok)
                aliases.append(tok)
                if len(aliases) >= 8:
                    break
    rule_id = _clean_rule_text(rule.get("id"), limit=160)
    if not rule_id:
        rule_id = f"{match.lower()}|{title.lower()}" if title else match.lower()
    label = _clean_rule_text(rule.get("label"), limit=128)
    if not label:
        label = f"{title} ({match})" if (match and title) else (match or title)
    icon = _clean_rule_text(rule.get("icon"), limit=256)
    return {
        "id": rule_id,
        "label": label,
        "match": match,
        "title": title,
        "aliases": aliases,
        "mode": mode,
        "enabled": bool(rule.get("enabled", True)),
        "match_process": bool(rule.get("match_process", False)),
        "icon": icon,
    }


def _normalize_app_rules(raw: object) -> list[dict]:
    if not isinstance(raw, list):
        return []
    out: list[dict] = []
    seen: set[str] = set()
    for item in raw:
        try:
            norm = normalize_app_rule(item)
        except ValueError:
            continue
        if norm["id"] in seen:
            continue
        seen.add(norm["id"])
        out.append(norm)
    return out


def _load_saved() -> dict:
    global _SAVED_CACHE
    path = state_path()
    path_key = str(path)
    try:
        st = path.stat()
        mtime_ns, size = st.st_mtime_ns, st.st_size
    except OSError:
        merged = copy.deepcopy(DEFAULT_POLICY)
        merged["app_rules"] = []
        return merged

    with _SAVED_CACHE_LOCK:
        cached = _SAVED_CACHE
        if cached is not None and cached[0] == path_key and cached[1] == mtime_ns and cached[2] == size:
            return copy.deepcopy(cached[3])

    merged = copy.deepcopy(DEFAULT_POLICY)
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
            for str_key in ("source", "reason", "auto_audio_quantum_override"):
                if not isinstance(merged.get(str_key), str):
                    merged[str_key] = DEFAULT_POLICY[str_key]
        with _SAVED_CACHE_LOCK:
            _SAVED_CACHE = (path_key, mtime_ns, size, copy.deepcopy(merged))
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
    try:
        return Path(path).read_text(encoding="utf-8").strip()
    except OSError:
        return ""


def _probe_ppd() -> tuple[str | None, list[str]]:
    if not shutil.which("powerprofilesctl"):
        return None, []
    try:
        res = subprocess.run(["powerprofilesctl", "list"], capture_output=True, text=True, timeout=3)
        if res.returncode != 0:
            return None, []
        active_m = re.search(r"^\s*\*\s*(power-saver|balanced|performance):", res.stdout, re.MULTILINE)
        available = re.findall(r"^\s*\*?\s*(power-saver|balanced|performance):", res.stdout, re.MULTILINE)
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
    except Exception:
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
        for line in Path("/proc/cpuinfo").read_text(encoding="utf-8", errors="ignore").splitlines():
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
    if drv == "nvidia":
        return True
    try:
        addr = dev.resolve().name.lower()
    except OSError:
        addr = ""
    if addr.startswith("0000:00:02."):
        return False
    vendor = _read_sysfs(dev / "vendor").lower()
    if vendor == "0x1002":
        raw_vram = _read_sysfs(dev / "mem_info_vram_total")
        if raw_vram.isdigit() and 0 < int(raw_vram) <= _AMD_APU_MAX_VRAM_BYTES:
            return False
    return not addr.startswith("0000:00:")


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
    # Prefer discrete GPUs over integrated GPUs (even on dual-xe or dual-amdgpu systems).
    scored: list[tuple[int, Path, str]] = []
    for card in candidates:
        dev = card / "device"
        drv_link = dev / "driver"
        drv = drv_link.resolve().name if drv_link.exists() else ""
        discrete = _is_discrete_card(dev, drv)
        if drv in ("xe", "amdgpu", "nvidia"):
            priority = 4 if discrete else 2
        elif drv == "i915":
            priority = 3 if discrete else 1
        else:
            priority = 0
        scored.append((priority, card, drv))
    scored.sort(key=lambda item: item[0], reverse=True)
    for _prio, card, drv in scored:
        dev = card / "device"
        suspended = _read_sysfs(dev / "power/runtime_status") in ("suspended", "suspending", "resuming")
        if drv in ("xe", "amdgpu", "nvidia", "i915") and suspended:
            return {
                **best,
                "gpu_card": card.name,
                "gpu_driver": drv,
                "gpu_power_profile": "suspended",
            }
        if drv == "xe":
            freq_dir = dev / "tile0/gt0/freq0"
            act = _read_sysfs(freq_dir / "act_freq")
            cur = _read_sysfs(freq_dir / "cur_freq")
            rp0 = _read_sysfs(freq_dir / "rp0_freq")
            mx = _read_sysfs(freq_dir / "max_freq")
            act_v = int(act) if act.isdigit() else None
            cur_v = int(cur) if cur.isdigit() else None
            freq_v = act_v if (act_v is not None and act_v > 0) else (cur_v if (cur_v is not None and cur_v > 0) else act_v)
            max_v = int(rp0) if rp0.isdigit() else (int(mx) if mx.isdigit() else None)
            prof_raw = _read_sysfs(dev / "power_profile")
            m = re.search(r"\[([^\]]+)\]", prof_raw)
            prof = m.group(1) if m else prof_raw
            temp = None
            temp_is_pkg = False
            vram_temp = None
            pcap = None
            fan_rpm = None
            for hw in sorted((dev / "hwmon").glob("hwmon*")):
                for t_input in sorted(hw.glob("temp*_input")):
                    raw_t = _read_sysfs(t_input)
                    if not raw_t.isdigit():
                        continue
                    lbl = _read_sysfs(t_input.with_name(t_input.name.replace("_input", "_label"))).lower()
                    val_c = round(int(raw_t) / 1000.0, 1)
                    if lbl == "vram":
                        vram_temp = val_c
                    elif lbl == "pkg":
                        temp = val_c
                        temp_is_pkg = True
                    elif not temp_is_pkg and temp is None:
                        temp = val_c
                if pcap is None:
                    pw = _read_sysfs(hw / "power1_cap")
                    if pw.isdigit():
                        pcap = round(int(pw) / 1_000_000.0, 1)
                for f_in in sorted(hw.glob("fan*_input")):
                    raw_f = _read_sysfs(f_in)
                    if raw_f.isdigit():
                        fan_rpm = max(fan_rpm or 0, int(raw_f))
            return {
                "gpu_card": card.name,
                "gpu_driver": drv,
                "gpu_freq_mhz": freq_v,
                "gpu_max_freq_mhz": max_v,
                "gpu_power_profile": prof or "auto",
                "gpu_temp_c": temp,
                "gpu_vram_temp_c": vram_temp,
                "gpu_power_cap_w": pcap,
                "gpu_fan_rpm": fan_rpm,
            }
        if drv == "amdgpu":
            temp = None
            temp_is_core = False
            pcap = None
            fan_rpm = None
            for hw in sorted((dev / "hwmon").glob("hwmon*")):
                for t_input in sorted(hw.glob("temp*_input")):
                    raw_t = _read_sysfs(t_input)
                    if not raw_t.isdigit():
                        continue
                    lbl = _read_sysfs(t_input.with_name(t_input.name.replace("_input", "_label"))).lower()
                    val_c = round(int(raw_t) / 1000.0, 1)
                    if lbl in ("mem", "vram"):
                        continue
                    if lbl in ("edge", "junction"):
                        temp = val_c
                        temp_is_core = True
                    elif not temp_is_core and temp is None:
                        temp = val_c
                if pcap is None:
                    pw = _read_sysfs(hw / "power1_cap")
                    if pw.isdigit():
                        pcap = round(int(pw) / 1_000_000.0, 1)
                for f_in in sorted(hw.glob("fan*_input")):
                    raw_f = _read_sysfs(f_in)
                    if raw_f.isdigit():
                        fan_rpm = max(fan_rpm or 0, int(raw_f))
            return {
                "gpu_card": card.name,
                "gpu_driver": drv,
                "gpu_freq_mhz": None,
                "gpu_max_freq_mhz": None,
                "gpu_power_profile": _read_sysfs(dev / "power_dpm_force_performance_level"),
                "gpu_temp_c": temp,
                "gpu_power_cap_w": pcap,
                "gpu_fan_rpm": fan_rpm,
            }
        if drv == "nvidia":
            temp = None
            pcap = None
            freq_v = None
            max_v = None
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
                            try:
                                temp = round(float(parts[0]), 1)
                            except ValueError:
                                pass
                            try:
                                pcap = round(float(parts[1]), 1)
                            except ValueError:
                                pass
                            try:
                                freq_v = int(round(float(parts[2])))
                            except ValueError:
                                pass
                            try:
                                max_v = int(round(float(parts[3])))
                            except ValueError:
                                pass
                except (OSError, subprocess.SubprocessError):
                    pass
            return {
                "gpu_card": card.name,
                "gpu_driver": drv,
                "gpu_freq_mhz": freq_v,
                "gpu_max_freq_mhz": max_v,
                "gpu_power_profile": "auto",
                "gpu_temp_c": temp,
                "gpu_power_cap_w": pcap,
            }
        if drv == "i915":
            gt0 = card / "gt/gt0"
            if gt0.is_dir():
                act = _read_sysfs(gt0 / "rps_act_freq_mhz")
                cur = _read_sysfs(gt0 / "rps_cur_freq_mhz")
                rp0 = _read_sysfs(gt0 / "rps_RP0_freq_mhz")
            else:
                act = _read_sysfs(card / "gt_act_freq_mhz")
                cur = _read_sysfs(card / "gt_cur_freq_mhz")
                rp0 = _read_sysfs(card / "gt_RP0_freq_mhz")
            act_v = int(act) if act.isdigit() else None
            cur_v = int(cur) if cur.isdigit() else None
            freq_v = act_v if (act_v is not None and act_v > 0) else (cur_v if (cur_v is not None and cur_v > 0) else act_v)
            temp = None
            for hw in sorted((dev / "hwmon").glob("hwmon*")):
                t = _read_sysfs(hw / "temp1_input")
                if t.isdigit():
                    temp = round(int(t) / 1000.0, 1)
                    break
            return {
                "gpu_card": card.name,
                "gpu_driver": drv,
                "gpu_freq_mhz": freq_v,
                "gpu_max_freq_mhz": int(rp0) if rp0.isdigit() else None,
                "gpu_power_profile": "auto",
                "gpu_temp_c": temp,
                "gpu_power_cap_w": None,
            }
    return best


def _parse_bracketed_token(raw: str) -> str:
    m = re.search(r"\[([^\]]+)\]", raw or "")
    return m.group(1).strip() if m else ""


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
        m = re.search(r"\[([^\]]+)\]", raw)
        nvme_sched = m.group(1) if m else raw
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
        except Exception:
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


def _apply_wallpaper_pause(pause: bool) -> bool:
    try:
        import wallpaper_remote
        res = wallpaper_remote.request("set_paused", paused=bool(pause))
        return res is not wallpaper_remote.NO_SERVICE
    except Exception:
        return False


def _apply_wallpaper_game_mute(muted: bool) -> bool:
    try:
        import wallpaper_remote
        res = wallpaper_remote.request("set_game_mute", muted=bool(muted))
        return res is not wallpaper_remote.NO_SERVICE
    except Exception:
        return False


def mode_meta(mode_id: str) -> dict:
    spec = MODE_MAP.get(mode_id, MODE_MAP["balanced"])
    return {
        "id": spec["id"],
        "label": tr(spec["en"], spec["zh"]),
        "short": tr(spec["short_en"], spec["short_zh"]),
        "glyph": spec["glyph"],
        "icon": spec["icon"],
        "description": tr(spec["desc_en"], spec["desc_zh"]),
    }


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
            if not isinstance(kwargs["app_rules"], list):
                raise ValueError(tr("app_rules must be a list", "应用规则必须为列表"))
            deduped: list[dict] = []
            seen_ids: set[str] = set()
            for item in kwargs["app_rules"]:
                norm = normalize_app_rule(item)
                if norm["id"] in seen_ids:
                    continue
                seen_ids.add(norm["id"])
                deduped.append(norm)
            saved["app_rules"] = deduped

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
                    if _apply_pipewire_quantum("balanced", enabled=False):
                        baseline = _pipewire_baseline_quantum()
                        applied.append(f"pipewire:{baseline}" if baseline != "0" else "pipewire:auto")
                        audio_override = ""
                if saved.get("gaming_auto_dnd", True):
                    dnd_ok, auto_dnd_restorable = _apply_gaming_dnd(True, saved)
                    if dnd_ok:
                        applied.append("swaync:dnd-on")
                if saved.get("gaming_pause_wallpaper", False):
                    if _apply_wallpaper_pause(True):
                        auto_wp_paused = True
                        applied.append("wallpaper:paused")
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
                        if _apply_pipewire_quantum("balanced", enabled=False):
                            baseline = _pipewire_baseline_quantum()
                            applied.append(f"pipewire:{baseline}" if baseline != "0" else "pipewire:auto")
                            audio_override = ""
                elif had_audio_override:
                    if _apply_pipewire_quantum(mode_id, enabled=False):
                        baseline = _pipewire_baseline_quantum()
                        applied.append(f"pipewire:{baseline}" if baseline != "0" else "pipewire:auto")
                        audio_override = ""
                if auto_dnd_restorable:
                    dnd_ok, auto_dnd_restorable = _apply_gaming_dnd(False, saved)
                    if dnd_ok:
                        applied.append("swaync:dnd-restored")
                if mode_id == "eco" and saved.get("gaming_pause_wallpaper", False):
                    if _apply_wallpaper_pause(True):
                        auto_wp_paused = True
                        applied.append("wallpaper:paused")
                elif auto_wp_paused:
                    if _apply_wallpaper_pause(False):
                        auto_wp_paused = False
                        applied.append("wallpaper:resumed")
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
    if not isinstance(rules, list):
        raise ValueError(tr("app_rules must be a list", "应用规则必须为列表"))
    normalized: list[dict] = []
    seen: set[str] = set()
    for item in rules:
        norm = normalize_app_rule(item)
        if norm["id"] in seen:
            continue
        seen.add(norm["id"])
        normalized.append(norm)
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
        raw = (Path(proc_dir) / "cmdline").read_bytes()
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
    proc_dir = Path(f"/proc/{pid}")
    try:
        comm = (proc_dir / "comm").read_text(encoding="utf-8", errors="ignore").strip().lower()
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
                    comm = Path(entry.path, "comm").read_text(encoding="utf-8", errors="ignore").strip().lower()
                    if comm:
                        names.add(comm)
                        full = _full_cmdline_basename(entry.path, comm)
                        if full != comm:
                            names.add(full)
                except OSError:
                    continue
    except OSError:
        return names
    return names


def _token_matches_window(token: str, app_id: str, proc_name: str = "") -> bool:
    tok = (token or "").strip().lower()
    if not tok:
        return False
    if app_id:
        if app_id == tok:
            return True
        if app_id.endswith("." + tok):
            return True
        if len(app_id) >= 3 and tok.endswith("." + app_id):
            return True
        if tok.endswith("_") and app_id.startswith(tok):
            return True
        if len(tok) >= 4 and (app_id.startswith(tok + ".") or app_id.startswith(tok + "-")):
            return True
    if proc_name and proc_name == tok:
        return True
    return False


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
) -> tuple[str | None, str, list[dict]]:
    """Evaluate enabled rules against all running windows (and optional processes).

    Returns ``(target_mode, reason, matched_rules)``. When multiple rules match,
    the highest-priority target mode wins (gaming > performance > balanced > eco).
    """
    enabled = [r for r in _normalize_app_rules(rules) if r.get("enabled", True)]
    if not enabled:
        return None, "", []
    win_list = [w for w in (windows or []) if isinstance(w, dict)]
    win_procs = [_read_pid_comm(w.get("pid")) for w in win_list]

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


def _extract_exec_binary(orig_exec: str) -> str:
    """Extract the primary executable basename from a desktop ``Exec=`` command."""
    if not isinstance(orig_exec, str) or not orig_exec.strip():
        return ""
    try:
        tokens = shlex.split(orig_exec)
    except ValueError:
        tokens = orig_exec.split()
    idx = 0
    while idx < len(tokens):
        token = tokens[idx]
        idx += 1
        if not token or token == "--" or token.startswith("%") or token.startswith("-"):
            continue
        if "=" in token and not token.startswith("/"):
            left = token.split("=", 1)[0]
            if left and all(ch.isalnum() or ch == "_" for ch in left):
                continue
        base = os.path.basename(token).strip().lower()
        if not base:
            continue
        if base == "env":
            while idx < len(tokens):
                arg = tokens[idx]
                if arg == "--":
                    idx += 1
                    break
                if arg in ("-u", "--unset", "-C", "--chdir", "-S", "--split-string"):
                    idx += 2
                    continue
                if arg.startswith("-"):
                    idx += 1
                    continue
                if "=" in arg and not arg.startswith("/"):
                    left = arg.split("=", 1)[0]
                    if left and all(ch.isalnum() or ch == "_" for ch in left):
                        idx += 1
                        continue
                break
            continue
        if base == "flatpak":
            if idx < len(tokens) and tokens[idx] == "run":
                idx += 1
            while idx < len(tokens) and tokens[idx].startswith("-"):
                if tokens[idx] in ("--branch", "--arch", "--command", "--cwd", "--env", "--filesystem", "--socket", "--device"):
                    idx += 2
                else:
                    idx += 1
            continue
        if base == "gpu-run":
            if idx < len(tokens) and not tokens[idx].startswith("-"):
                idx += 1  # skip mode (igpu/dgpu/pci-...)
            if idx < len(tokens) and tokens[idx] == "--":
                idx += 1
            continue
        if base == "gamescope":
            try:
                sep = tokens.index("--", idx)
                idx = sep + 1
                continue
            except ValueError:
                pass
            continue
        if base in _EXEC_WRAPPERS:
            continue
        return base
    return ""


def desktop_app_rule_spec(app: dict) -> dict:
    """Build a canonical rule template from an installed ``.desktop`` application entry."""
    desktop_id = str(app.get("desktop_id") or "").strip()
    stem = desktop_id[:-8] if desktop_id.lower().endswith(".desktop") else desktop_id
    wm_class = str(app.get("wm_class") or "").strip()
    exec_bin = _extract_exec_binary(str(app.get("orig_exec") or app.get("exec") or ""))
    primary = wm_class or stem or exec_bin
    aliases: list[str] = []
    for candidate in (stem, exec_bin, wm_class):
        tok = candidate.strip().lower()
        if tok and tok != primary.lower() and tok not in aliases:
            aliases.append(tok)
    name = str(app.get("name") or primary or desktop_id).strip()
    return {
        "id": f"app:{desktop_id.lower()}" if desktop_id else f"app:{primary.lower()}",
        "label": name,
        "match": primary,
        "title": "",
        "aliases": aliases,
        "icon": str(app.get("icon") or "application-x-executable"),
        "desktop_id": desktop_id,
        "match_process": False,
    }


def window_rule_spec(win: dict) -> dict:
    """Build a canonical rule template from a live Niri window dict."""
    app_id = str(win.get("app_id") or "").strip()
    title = str(win.get("title") or "").strip()
    low_id = app_id.lower()
    use_title = title if (not app_id or low_id in _WRAPPER_APP_IDS) else ""
    if use_title:
        rule_id = f"win:{low_id}|{use_title.lower()}"
        label = f"{use_title} ({app_id})" if app_id else use_title
    else:
        rule_id = f"win:{low_id}"
        label = app_id
    return {
        "id": rule_id,
        "label": label,
        "match": app_id,
        "title": use_title,
        "aliases": [],
        "icon": "application-x-executable",
        "window_title": title,
        "match_process": False,
    }


def _live_niri_windows() -> list[dict]:
    if not os.environ.get("NIRI_SOCKET"):
        return []
    try:
        from niri_events import request as niri_request
        raw = niri_request("Windows", timeout=2)
        return [w for w in raw if isinstance(w, dict)] if isinstance(raw, list) else []
    except Exception:
        return []


def list_selectable_apps(
    *,
    running_windows: list[dict] | None = None,
    installed_apps: list[dict] | None = None,
) -> dict:
    """Return configured rules, deduplicated live windows, and installed desktop apps for the filter UI."""
    rules = list_app_rules()
    windows = list(running_windows) if running_windows is not None else _live_niri_windows()
    _best_mode, _reason, matched_rules = evaluate_app_rules(rules, windows)
    active_ids = {r["id"] for r in matched_rules}

    if installed_apps is None:
        try:
            import gpu_routing_backend as gpu_routing
            installed_apps = gpu_routing.list_installed_apps()
        except Exception:
            installed_apps = []

    rules_by_id = {r["id"]: r for r in rules}
    rules_view = [
        {**r, "is_running": r["id"] in active_ids}
        for r in rules
    ]

    # Precompute /proc/<pid>/comm once per open window instead of per (app x window) pair.
    win_list = [w for w in windows if isinstance(w, dict)]
    win_procs = [_read_pid_comm(w.get("pid")) for w in win_list]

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
    cur = read_state()["mode"]
    idx = MODE_IDS.index(cur) if cur in MODE_IDS else 1
    nxt = MODE_IDS[(idx + step) % len(MODE_IDS)]
    return set_mode(nxt, source="manual")


def detect_workload(window: dict | None, *, gamemode_active: bool = False) -> tuple[str, str]:
    """Classify a single window as ``('gaming', reason)`` or ``('work', reason)``."""
    if gamemode_active:
        return "gaming", tr("GameMode active", "检测到 GameMode 活跃")
    if not isinstance(window, dict):
        return "work", tr("Desktop / Work", "常规桌面")
    app_id = str(window.get("app_id") or "").strip().lower()
    title = str(window.get("title") or "").strip().lower()
    hay = f"{app_id} {title}"
    # Exact non-game filter first (unless steam_app_* explicitly matches).
    if app_id and not app_id.startswith("steam_app_"):
        for ng in _NON_GAME_APP_TOKENS:
            if app_id == ng or app_id.startswith(ng + ".") or app_id.endswith("." + ng):
                return "work", tr("Desktop / Work", "常规桌面")
    for token in _GAME_APP_TOKENS:
        if token in app_id or (len(token) >= 5 and token in hay):
            label = str(window.get("app_id") or window.get("title") or token)[:36]
            return "gaming", tr(f"Game window detected: {label}", f"检测到游戏窗口：{label}")
    return "work", tr("Desktop / Work", "常规桌面")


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
