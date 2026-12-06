#!/usr/bin/env python3
"""Official-docs compliant, least-change Gaming & Compatibility Layer backend.

Architectural principle (Arch Wiki / Valve / GameMode / MangoHud / Gamescope / Waydroid):
- Anything configurable per-game inside Steam, Lutris, or Proton MUST remain inside those
  apps (Proton version, PROTON_ENABLE_WAYLAND, PROTON_USE_NTSYNC, DXVK flags, Gamescope
  resolution/HDR/upscaling, per-game MangoHud toggle, FPS cap, VSync).
- Control Center NEVER writes global session gaming variables to ``~/.config/environment.d/``,
  NEVER injects ``MANGOHUD`` into ``lutris/system.yml``, NEVER forces ``fps_limit``/``vsync``
  in global ``MangoHud.conf``, and NEVER generates a competing wrapper script.
- Control Center manages ONLY desktop/host-level layers that Steam/Lutris cannot configure:
  1. Read-only compatibility runtime diagnostics (kernel NTSync, Vulkan/lib32, Gamescope WSI,
     GameMode/MangoHud binaries, and global environment hygiene audit).
  2. Pure display-only MangoHud visual template (layout preset & corner in ``MangoHud.conf``).
  3. Waydroid host integration (``persist.waydroid.multi_windows`` and host clipboard stack).
  4. Safe one-click cleanup of legacy global gaming overrides.
"""
from __future__ import annotations

import os
from pathlib import Path
import re
import shutil
import subprocess

from i18n import tr
import io_utils
import software_deps

GLOBAL_CONFLICT_VARS: tuple[str, ...] = (
    "PROTON_USE_NTSYNC",
    "PROTON_ENABLE_WAYLAND",
    "PROTON_ENABLE_NVAPI",
    "DXVK_ASYNC",
    "MANGOHUD",
    "MESA_SHADER_CACHE_DISABLE",
    "SELANDIA_UPSCALER",
    "SDL_VIDEO_DRIVER",
)

MANGOHUD_MANAGED_PREFIX = "# Managed by Selandia Control Center"
_WAYDROID_RUNNING_RE = re.compile(r"^\s*Session:\s*RUNNING\b", re.MULTILINE)

OFFICIAL_LAUNCH_TEMPLATES: tuple[dict[str, str], ...] = (
    {
        "id": "gamemode",
        "title_en": "Steam + GameMode (Recommended default)",
        "title_zh": "Steam + GameMode（常规推荐默认）",
        "cmd": "gamemoderun %command%",
        "note_en": "Raises CPU/I/O priority per game without altering graphics or overlay hooks.",
        "note_zh": "仅对该游戏启用 CPU/I/O 优先级调度，不干预画面与 Steam 覆盖层。",
    },
    {
        "id": "mangohud",
        "title_en": "Steam + MangoHud + GameMode",
        "title_zh": "Steam + MangoHud 监控 + GameMode",
        "cmd": "mangohud gamemoderun %command%",
        "note_en": "Enables MangoHud per game outside Gamescope using your display-only MangoHud.conf.",
        "note_zh": "不使用 Gamescope 时按游戏启用 MangoHud（仅套用样式与位置，不强改限帧）。",
    },
    {
        "id": "gamescope",
        "title_en": "Steam + Gamescope (Desktop 4K@160Hz)",
        "title_zh": "Steam + Gamescope 桌面微合成器（4K@160Hz）",
        "cmd": "gamescope -W 3840 -H 2160 -r 160 -f -- gamemoderun %command%",
        "note_en": "Desktop Steam omits -e so the window maps normally; Steam Overlay passes through automatically.",
        "note_zh": "桌面 Steam 不加 -e 避免隐藏窗口；游戏内可自由切 4K/2K 且自动透传 Steam 覆盖层。",
    },
    {
        "id": "gamescope_mangoapp",
        "title_en": "Steam + Gamescope + MangoApp (Official chaining)",
        "title_zh": "Steam + Gamescope + MangoApp（官方推荐组合）",
        "cmd": "gamescope -W 3840 -H 2160 -r 160 -f --mangoapp -- gamemoderun %command%",
        "note_en": "Per Arch Wiki & Gamescope docs, use --mangoapp inside Gamescope instead of mangohud.",
        "note_zh": "按 Arch Wiki 官方规范，Gamescope 内必须用 --mangoapp 而非外层叠套 mangohud。",
    },
    {
        "id": "proton_wayland",
        "title_en": "Per-game Proton Native Wayland",
        "title_zh": "单游戏启用 Proton 原生 Wayland 驱动",
        "cmd": "PROTON_ENABLE_WAYLAND=1 gamemoderun %command%",
        "note_en": "Set per title only for Wine/Proton games that do not depend on X11 Steam Overlay.",
        "note_zh": "仅对无需 X11 Steam 覆盖层的单款 Proton 游戏开启，避免全局影响其他游戏。",
    },
)


def _xdg_config() -> Path:
    return io_utils.xdg_config_home()


def _xdg_data() -> Path:
    return io_utils.xdg_data_home()


def _local_bin() -> Path:
    return _xdg_data().parent / "bin"


def mangohud_conf_path() -> Path:
    return _xdg_config() / "MangoHud/MangoHud.conf"


def legacy_global_env_path() -> Path:
    """Deprecated global session env file (audited & removed by cleanup; never created)."""
    return _xdg_config() / "environment.d/92-selandia-gaming.conf"


def legacy_runner_env_path() -> Path:
    """Deprecated per-game env mirror (audited & removed by cleanup; never created)."""
    return _xdg_config() / "selandia-niri/gaming-runner.env"


def legacy_runner_script_path() -> Path:
    """Deprecated global wrapper script (audited & removed by cleanup; never created)."""
    return _local_bin() / "selandia-game-run"


def _atomic_write(path: Path, text: str, *, mode: int = 0o644) -> None:
    io_utils.atomic_write_text(path, text, mode=mode, fsync_dir=True)


def _has(pkg: str, binary: str = "", *, installed_pkgs: set[str] | None = None) -> bool:
    pkgs = software_deps.installed_pacman_packages() if installed_pkgs is None else installed_pkgs
    if pkg in pkgs:
        return True
    return bool(binary and shutil.which(binary))


def sync_mangohud_config(state: dict, *, installed_pkgs: set[str] | None = None) -> bool:
    """Write display-only ``~/.config/MangoHud/MangoHud.conf`` (layout & corner ONLY).

    Strictly omits ``fps_limit`` and ``vsync`` so global MangoHud styling never overrides
    in-game frame limiters, Lutris DXVK_CONFIG, Gamescope, or Wayland VRR.
    """
    if not _has("mangohud", "mangohud", installed_pkgs=installed_pkgs):
        return False
    preset = str(state.get("gaming.mangohud_preset", "compact"))
    if preset not in ("fps", "compact", "full"):
        preset = "compact"
    position = str(state.get("gaming.mangohud_position", "top-left"))
    if position not in ("top-left", "top-right", "bottom-left", "bottom-right"):
        position = "top-left"

    lines = [
        f"{MANGOHUD_MANAGED_PREFIX} (Display Style Only — timing left to game/Steam/Lutris)",
    ]
    if preset == "fps":
        lines.append("fps_only")
    elif preset == "full":
        lines.extend(["full", "gpu_stats", "gpu_temp", "cpu_stats", "cpu_temp", "vram", "ram", "frame_timing=1"])
    else:
        lines.extend(["horizontal", "horizontal_stretch=0", "fps", "frametime=1", "gpu_stats", "cpu_stats", "vram", "ram"])
    lines.extend(["background_alpha=0", "text_outline", f"position={position}"])
    _atomic_write(mangohud_conf_path(), "\n".join(lines) + "\n")
    return True


def _systemd_user_env() -> dict[str, str]:
    if not shutil.which("systemctl"):
        return {}
    try:
        res = subprocess.run(
            ["systemctl", "--user", "show-environment"],
            capture_output=True, text=True, timeout=3, check=False,
        )
        if res.returncode != 0:
            return {}
        out: dict[str, str] = {}
        for line in res.stdout.splitlines():
            if "=" in line:
                k, v = line.split("=", 1)
                out[k] = v
        return out
    except (OSError, subprocess.SubprocessError):
        return {}


def _mangohud_has_timing_overrides(path: Path) -> bool:
    if not path.is_file():
        return False
    try:
        for raw in path.read_text(encoding="utf-8", errors="replace").splitlines():
            s = raw.strip()
            if not s or s.startswith("#"):
                continue
            key = s.split("=", 1)[0].strip()
            if key in ("fps_limit", "vsync"):
                return True
    except OSError:
        pass
    return False


def audit_global_conflicts(*, session_env: dict[str, str] | None = None) -> dict:
    """Detect legacy or conflicting global gaming files and session environment overrides."""
    stale_files: list[str] = []
    for candidate in (legacy_global_env_path(), legacy_runner_env_path(), legacy_runner_script_path()):
        if candidate.is_file() or candidate.is_symlink():
            stale_files.append(str(candidate))

    env_map = _systemd_user_env() if session_env is None else session_env
    polluted_vars = [var for var in GLOBAL_CONFLICT_VARS if var in env_map]

    mh_path = mangohud_conf_path()
    mh_timing = _mangohud_has_timing_overrides(mh_path)

    return {
        "clean": not stale_files and not polluted_vars and not mh_timing,
        "stale_files": stale_files,
        "polluted_vars": polluted_vars,
        "mangohud_timing_override": mh_timing,
    }


def clean_legacy_global_overrides(*, touch_systemd: bool = True) -> dict:
    """Remove legacy global gaming overrides so Steam and Lutris manage games without conflict."""
    removed_files: list[str] = []
    errors: list[str] = []
    for candidate in (legacy_global_env_path(), legacy_runner_env_path(), legacy_runner_script_path()):
        if candidate.is_file() or candidate.is_symlink():
            try:
                candidate.unlink(missing_ok=True)
                removed_files.append(str(candidate))
            except OSError as err:
                errors.append(f"{candidate}: {err}")

    unset_vars: list[str] = []
    if touch_systemd and shutil.which("systemctl"):
        env_map = _systemd_user_env()
        active_vars = [var for var in GLOBAL_CONFLICT_VARS if var in env_map]
        if removed_files or active_vars:
            # Flush systemd-environment-d-generator cached entries from deleted environment.d files.
            try:
                subprocess.run(
                    ["systemctl", "--user", "daemon-reload"],
                    capture_output=True, text=True, timeout=6, check=False,
                )
            except (OSError, subprocess.SubprocessError) as err:
                errors.append(f"daemon-reload: {err}")
        if active_vars:
            try:
                res = subprocess.run(
                    ["systemctl", "--user", "unset-environment", *active_vars],
                    capture_output=True, text=True, timeout=4, check=False,
                )
                if res.returncode == 0:
                    unset_vars = active_vars
                else:
                    errors.append((res.stderr or res.stdout).strip()[:160] or "unset-environment failed")
            except (OSError, subprocess.SubprocessError) as err:
                errors.append(f"unset-environment: {err}")

    stripped_mangohud = False
    mh_path = mangohud_conf_path()
    if not mh_path.is_symlink() and mh_path.is_file() and _mangohud_has_timing_overrides(mh_path):
        try:
            text = mh_path.read_text(encoding="utf-8", errors="replace")
            if MANGOHUD_MANAGED_PREFIX in text:
                kept = [
                    ln for ln in text.splitlines()
                    if ln.strip().split("=", 1)[0].strip() not in ("fps_limit", "vsync")
                ]
                _atomic_write(mh_path, "\n".join(kept).rstrip() + "\n")
                stripped_mangohud = True
        except OSError as err:
            errors.append(f"{mh_path}: {err}")

    return {
        "removed_files": removed_files,
        "unset_vars": unset_vars,
        "stripped_mangohud_timing": stripped_mangohud,
        "errors": errors,
        "audit": audit_global_conflicts(session_env={} if not touch_systemd else None),
    }


def read_runtime_diagnostics(*, installed_pkgs: set[str] | None = None) -> dict:
    """Read-only probe of host gaming/compatibility layer readiness (zero file mutations)."""
    pkgs = software_deps.installed_pacman_packages() if installed_pkgs is None else installed_pkgs
    ntsync_dev = Path("/dev/ntsync").exists()
    kernel_release = os.uname().release

    icd_dir = Path("/usr/share/vulkan/icd.d")
    icds = sorted(p.name for p in icd_dir.glob("*.json")) if icd_dir.is_dir() else []
    has_lib32_vk = any(
        p in pkgs for p in ("lib32-vulkan-intel", "lib32-vulkan-radeon", "lib32-nvidia-utils", "lib32-amdvlk")
    )

    layer_dir = Path("/usr/share/vulkan/implicit_layer.d")
    has_gs_wsi = bool(layer_dir.is_dir() and list(layer_dir.glob("*gamescope_wsi*.json")))

    has_gamemode = _has("gamemode", "gamemoded", installed_pkgs=pkgs)
    has_lib32_gm = "lib32-gamemode" in pkgs
    has_mangohud = _has("mangohud", "mangohud", installed_pkgs=pkgs)
    has_mangoapp = bool(shutil.which("mangoapp"))
    has_gamescope = _has("gamescope", "gamescope", installed_pkgs=pkgs)

    hygiene = audit_global_conflicts()
    return {
        "kernel_release": kernel_release,
        "ntsync_ready": ntsync_dev,
        "vulkan_icds": icds,
        "lib32_vulkan": has_lib32_vk,
        "gamescope_ready": has_gamescope,
        "gamescope_wsi": has_gs_wsi,
        "gamemode_ready": has_gamemode,
        "lib32_gamemode": has_lib32_gm,
        "mangohud_ready": has_mangohud,
        "mangoapp_ready": has_mangoapp,
        "hygiene": hygiene,
    }


def set_waydroid_multiwindow(enabled: bool) -> tuple[bool, str]:
    """Apply Waydroid multi-window property when waydroid is installed."""
    if not shutil.which("waydroid"):
        return False, tr("waydroid is not installed", "未安装 Waydroid")
    val = "true" if enabled else "false"
    try:
        res = subprocess.run(
            ["waydroid", "prop", "set", "persist.waydroid.multi_windows", val],
            capture_output=True, text=True, env=io_utils.c_utf8_env(), timeout=6,
        )
        if res.returncode == 0:
            return True, f"persist.waydroid.multi_windows={val}"
        return False, (res.stderr or res.stdout).strip()[:160] or "waydroid prop failed"
    except (OSError, subprocess.SubprocessError) as err:
        return False, str(err)


def set_waydroid_clipboard(enabled: bool) -> tuple[bool, str]:
    """Verify real Waydroid host clipboard stack (python-pyclip + wl-clipboard)."""
    import importlib.util
    if not shutil.which("waydroid"):
        return False, tr("waydroid is not installed", "未安装 Waydroid")
    has_pyclip = importlib.util.find_spec("pyclip") is not None
    has_wl = bool(shutil.which("wl-copy") and shutil.which("wl-paste"))
    if enabled:
        if not has_pyclip or not has_wl:
            missing = [pkg for pkg, ok in (("python-pyclip", has_pyclip), ("wl-clipboard", has_wl)) if not ok]
            return False, f"Missing {', '.join(missing)} (sudo pacman -S --needed {' '.join(missing)})"
        return True, tr(
            "pyclip + wl-clipboard ready (active automatically in Waydroid session)",
            "pyclip + wl-clipboard 已就绪（Waydroid 会话已自动启用剪贴板同步）",
        )
    if has_pyclip and has_wl:
        return False, tr(
            "Waydroid clipboard sync is automatic while python-pyclip is installed (remove python-pyclip to disable)",
            "已安装 python-pyclip 时 Waydroid 自动同步剪贴板（如需关闭请卸载 python-pyclip）",
        )
    return True, tr("Waydroid clipboard sync inactive (python-pyclip not installed)", "Waydroid 剪贴板同步未启用（未安装 python-pyclip）")


def read_waydroid_multiwindow() -> bool:
    if not shutil.which("waydroid"):
        return False
    try:
        st = subprocess.run(
            ["waydroid", "status"],
            capture_output=True, text=True, env=io_utils.c_utf8_env(), timeout=3,
        )
        if st.returncode != 0 or not _WAYDROID_RUNNING_RE.search(st.stdout):
            return False
        res = subprocess.run(
            ["waydroid", "prop", "get", "persist.waydroid.multi_windows"],
            capture_output=True, text=True, env=io_utils.c_utf8_env(), timeout=4,
        )
        return res.returncode == 0 and res.stdout.strip().lower() == "true"
    except (OSError, subprocess.SubprocessError):
        return False


def _parse_kv_file(path: Path) -> tuple[dict[str, str], dict[str, int]]:
    vals: dict[str, str] = {}
    lines_map: dict[str, int] = {}
    if not path.is_file():
        return vals, lines_map
    try:
        for lineno, raw in enumerate(path.read_text(encoding="utf-8", errors="replace").splitlines(), start=1):
            s = raw.split("#", 1)[0].strip()
            if not s:
                continue
            if "=" in s:
                k, v = s.split("=", 1)
                vals[k.strip()] = v.strip()
                lines_map[k.strip()] = lineno
            else:
                vals[s] = "1"
                lines_map[s] = lineno
    except OSError:
        pass
    return vals, lines_map


def _kv_truthy(vals: dict[str, str], key: str) -> bool:
    if key not in vals:
        return False
    return vals[key].strip().lower() not in ("0", "false", "no", "off", "")


def read_applied_state() -> dict[str, dict]:
    """Read real on-disk MangoHud display-only appearance settings."""
    out: dict[str, dict] = {}
    mh_path = mangohud_conf_path()
    mh_vals, mh_lines = _parse_kv_file(mh_path)
    if mh_path.is_file():
        if _kv_truthy(mh_vals, "fps_only"):
            preset, p_line = "fps", mh_lines.get("fps_only")
        elif _kv_truthy(mh_vals, "full"):
            preset, p_line = "full", mh_lines.get("full")
        else:
            preset, p_line = "compact", mh_lines.get("horizontal", 1)
        pos = mh_vals.get("position", "top-left")
        out["gaming.mangohud_preset"] = {
            "value": preset, "disk": preset, "sync": "live",
            "source": "MangoHud.conf", "config_id": None, "path": str(mh_path), "line": p_line,
        }
        out["gaming.mangohud_position"] = {
            "value": pos, "disk": pos, "sync": "live",
            "source": "MangoHud.conf", "config_id": None, "path": str(mh_path), "line": mh_lines.get("position"),
        }
    else:
        for k, dflt in (("gaming.mangohud_preset", "compact"), ("gaming.mangohud_position", "top-left")):
            out[k] = {
                "value": dflt, "disk": None, "sync": "absent",
                "source": "MangoHud.conf", "config_id": None, "path": str(mh_path), "line": None,
            }
    return out
