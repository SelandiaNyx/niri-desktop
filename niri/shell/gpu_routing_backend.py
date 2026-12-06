"""Windows-style per-application GPU preference backend for Arch Linux & Niri.

Discovers PCI DRM GPUs from ``/sys/class/drm`` (supporting Dual-Intel i915/xe,
AMD/Intel hybrid, and NVIDIA PRIME render offload), generates Arch-Wiki / Mesa
compliant environment variables (``DRI_PRIME``, ``MESA_VK_DEVICE_SELECT``,
``MESA_VK_DEVICE_SELECT_FORCE_DEFAULT_DEVICE``, and NVIDIA offload vars), and
manages XDG user desktop entry overrides in ``~/.local/share/applications/``
without ever modifying system files under ``/usr/share/applications/``.

Also serves as the zero-GTK CLI backend invoked by ``niri/scripts/gpu-run``.
"""
from __future__ import annotations

from contextlib import contextmanager
import datetime as _dt
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import stat as _stat
import subprocess
import sys
import threading

import io_utils

MANAGED_HEADER = "# Managed-By: Selandia-GPU-Preference"
MANAGED_SOURCE_PREFIX = "# Managed-Source: "
IN_PLACE_HEADER = "# Selandia-GPU-InPlace: true"
ORIG_DBUS_HEADER = "# Selandia-GPU-Orig-DBusActivatable: true"
PREF_KEY = "X-Selandia-GPU-Preference"

VALID_STATIC_MODES = ("default", "igpu", "dgpu")
NVIDIA_OFFLOAD_VARS = (
    "__NV_PRIME_RENDER_OFFLOAD",
    "__NV_PRIME_RENDER_OFFLOAD_PROVIDER",
    "__GLX_VENDOR_LIBRARY_NAME",
    "__VK_LAYER_NV_optimus",
)

VENDOR_SHORT_NAMES = {
    "8086": "Intel",
    "1002": "AMD",
    "10de": "NVIDIA",
}

_LSPCI_CACHE: dict[str, str] | None = None
_MUTATION_LOCK = threading.RLock()
_PCI_SLOT_RE = re.compile(r"^[0-9a-fA-F]{4}:[0-9a-fA-F]{2}:[0-9a-fA-F]{2}\.[0-7]$")
_RENDER_NODE_RE = re.compile(r"^/dev/dri/renderD[0-9]+$")
_GPU_RUN_EXEC_RE = re.compile(
    r'^(?:"(?:(?:[^"\\]|\\.)*/)?gpu-run"|(?:[^\s]*/)?gpu-run)\s+(\S+)\s+--\s+(.*)$'
)
_EXEC_NEEDS_QUOTE_RE = re.compile(r'[\s"\'`\\$><~|&;()*?#=]')


def _read_text(path: Path) -> str:
    try:
        return path.read_text(encoding="utf-8", errors="ignore").strip()
    except OSError:
        return ""


def _read_int(path: Path) -> int | None:
    raw = _read_text(path)
    if not raw:
        return None
    try:
        return int(raw, 0)
    except ValueError:
        return None


def _state_dir() -> Path:
    return io_utils.xdg_state_home() / "selandia-niri"


def _prefs_manifest_path() -> Path:
    return _state_dir() / "gpu_app_prefs.json"


def default_user_applications_dir() -> Path:
    return io_utils.xdg_data_home() / "applications"


def default_system_applications_dirs() -> list[Path]:
    dirs: list[Path] = []
    home = Path.home()
    candidates = [
        home / ".local/share/flatpak/exports/share/applications",
        Path("/var/lib/flatpak/exports/share/applications"),
        Path("/usr/local/share/applications"),
        Path("/usr/share/applications"),
    ]
    xdg_data_dirs = os.environ.get("XDG_DATA_DIRS", "")
    if xdg_data_dirs:
        for raw in xdg_data_dirs.split(":"):
            raw = raw.strip()
            if raw:
                candidates.append(Path(raw) / "applications")
    seen: set[str] = set()
    for p in candidates:
        key = str(p)
        if key not in seen:
            seen.add(key)
            dirs.append(p)
    return dirs


def default_gpu_run_path() -> Path:
    deployed = io_utils.xdg_config_home() / "niri/scripts/gpu-run"
    if deployed.exists():
        return deployed
    return Path(__file__).resolve().parent.parent / "scripts/gpu-run"


def format_desktop_exec_arg(arg: str) -> str:
    """Quote an Exec= argument per the FreeDesktop Desktop Entry Specification."""
    if any(ch in arg for ch in ("\n", "\r", "\x00")):
        raise ValueError(f"Desktop Exec argument contains forbidden control character: {arg!r}")
    escaped = arg.replace("%", "%%")
    if not escaped or _EXEC_NEEDS_QUOTE_RE.search(escaped):
        escaped = (
            escaped.replace("\\", "\\\\")
            .replace('"', '\\"')
            .replace("`", "\\`")
            .replace("$", "\\$")
        )
        return f'"{escaped}"'
    return escaped


def _format_pci_gpu_name(vendor_str: str, device_str: str, vendor_id: str) -> str:
    vendor_low = vendor_str.lower()
    if "intel" in vendor_low:
        brand = "Intel"
    elif "nvidia" in vendor_low:
        brand = "NVIDIA"
    elif "amd" in vendor_low or "advanced micro devices" in vendor_low:
        brand = "AMD"
    else:
        brand = VENDOR_SHORT_NAMES.get(vendor_id, vendor_str.strip() or "GPU")

    dev = device_str.strip()
    if not dev:
        return f"{brand} GPU"

    # Turn "Battlemage G21 [Arc B580]" -> "Intel Arc B580 (Battlemage G21)"
    # and "Arrow Lake-S [Intel Graphics]" -> "Intel Graphics (Arrow Lake-S)".
    m = re.match(r"^([^\[\]]+?)\s*\[([^\[\]]+)\]$", dev)
    if m:
        codename, marketing = m.group(1).strip(), m.group(2).strip()
        if marketing.lower().startswith(brand.lower()):
            return f"{marketing} ({codename})"
        return f"{brand} {marketing} ({codename})"

    if dev.lower().startswith(brand.lower()):
        return dev
    return f"{brand} {dev}"


def _probe_lspci_names() -> dict[str, str]:
    global _LSPCI_CACHE
    if _LSPCI_CACHE is not None:
        return _LSPCI_CACHE
    names: dict[str, str] = {}
    lspci = shutil.which("lspci")
    if not lspci:
        _LSPCI_CACHE = names
        return names
    try:
        proc = subprocess.run(
            [lspci, "-D", "-mm"],
            capture_output=True,
            text=True,
            timeout=2,
            check=False,
        )
        if proc.returncode == 0:
            for line in proc.stdout.splitlines():
                line = line.strip()
                if not line:
                    continue
                try:
                    toks = shlex.split(line)
                except ValueError:
                    continue
                if len(toks) < 4:
                    continue
                slot, cls_name, vendor_str, device_str = toks[0], toks[1], toks[2], toks[3]
                if not _PCI_SLOT_RE.match(slot):
                    continue
                low_cls = cls_name.lower()
                if not any(k in low_cls for k in ("vga", "3d", "display")):
                    continue
                names[slot] = _format_pci_gpu_name(vendor_str, device_str, "")
    except (OSError, subprocess.SubprocessError):
        pass
    _LSPCI_CACHE = names
    return names


def _classify_gpu_roles(gpus: list[dict]) -> None:
    """Assign deterministic ``igpu`` / ``dgpu`` roles across detected PCI GPUs."""
    if not gpus:
        return

    for gpu in gpus:
        slot = gpu["pci_slot"]
        vendor = gpu["vendor_id"]
        driver = gpu["driver"]
        pci_class = gpu["pci_class"]
        name_low = gpu["name"].lower()

        if vendor == "10de" or driver in ("nvidia", "nouveau") or pci_class.startswith("0x0302"):
            gpu["role"] = "dgpu"
        elif vendor == "8086":
            # Intel integrated GPUs live on root bus 0000:00:02.*; discrete Arc GPUs sit on PCIe bridges.
            if slot.startswith("0000:00:02."):
                gpu["role"] = "igpu"
            elif driver == "xe" or not slot.startswith("0000:00:"):
                gpu["role"] = "dgpu"
            else:
                gpu["role"] = "igpu"
        elif vendor == "1002":
            apu_hints = ("raphael", "phoenix", "rembrandt", "cezanne", "renoir", "strix", "hawk point", "granite ridge")
            vram = gpu.get("vram_bytes")
            if any(h in name_low for h in apu_hints):
                gpu["role"] = "igpu"
            elif vram is not None and vram <= 2 * 1024 * 1024 * 1024:
                gpu["role"] = "igpu"
            else:
                gpu["role"] = "dgpu"
        else:
            gpu["role"] = "igpu" if slot.startswith("0000:00:") else "dgpu"

    # Tie-breaker when multiple GPUs exist and all fell into the same bucket.
    if len(gpus) >= 2:
        roles = {g["role"] for g in gpus}
        if len(roles) == 1:
            # Prefer root-bus or smaller-VRAM card as iGPU, higher-VRAM/non-root as dGPU.
            ordered = sorted(
                gpus,
                key=lambda g: (
                    0 if g["pci_slot"].startswith("0000:00:") else 1,
                    g.get("vram_bytes") or 0,
                    g["pci_slot"],
                ),
            )
            ordered[0]["role"] = "igpu"
            for discrete in ordered[1:]:
                discrete["role"] = "dgpu"


def discover_gpus(
    *,
    drm_root: Path = Path("/sys/class/drm"),
    by_path_dir: Path = Path("/dev/dri/by-path"),
    include_names: bool = True,
    lspci_names: dict[str, str] | None = None,
) -> list[dict]:
    """Enumerate physical PCI GPUs from sysfs DRM nodes."""
    if not drm_root.is_dir():
        return []

    pci_names = lspci_names if lspci_names is not None else (_probe_lspci_names() if include_names else {})
    gpus: list[dict] = []
    seen_slots: set[str] = set()

    for entry in sorted(drm_root.iterdir(), key=lambda p: p.name):
        if not re.fullmatch(r"card[0-9]+", entry.name):
            continue
        dev_dir = entry / "device"
        if not dev_dir.exists():
            continue

        vendor_raw = _read_text(dev_dir / "vendor").lower()
        device_raw = _read_text(dev_dir / "device").lower()
        pci_class = _read_text(dev_dir / "class").lower()
        if not vendor_raw or not device_raw:
            continue
        if pci_class and not pci_class.startswith("0x03"):
            continue

        real_dev = Path(os.path.realpath(dev_dir))
        pci_slot = real_dev.name
        if not _PCI_SLOT_RE.match(pci_slot):
            # Allow synthetic test fixtures with pci_slot stored or standard name.
            uevent = _read_text(dev_dir / "uevent")
            m_slot = re.search(r"(?m)^PCI_SLOT_NAME=(\S+)$", uevent)
            if m_slot and _PCI_SLOT_RE.match(m_slot.group(1)):
                pci_slot = m_slot.group(1)
            else:
                continue
        if pci_slot in seen_slots:
            continue
        seen_slots.add(pci_slot)

        vendor_id = vendor_raw.removeprefix("0x").zfill(4)
        device_id = device_raw.removeprefix("0x").zfill(4)
        driver_link = dev_dir / "driver"
        driver = Path(os.path.realpath(driver_link)).name if driver_link.exists() else ""

        render_node = ""
        dev_drm_dir = dev_dir / "drm"
        if dev_drm_dir.is_dir():
            renders = sorted(p.name for p in dev_drm_dir.iterdir() if re.fullmatch(r"renderD[0-9]+", p.name))
            if renders:
                render_node = f"/dev/dri/{renders[0]}"
        if not render_node and by_path_dir.is_dir():
            by_path_render = by_path_dir / f"pci-{pci_slot}-render"
            if by_path_render.exists():
                resolved = Path(os.path.realpath(by_path_render))
                if re.fullmatch(r"renderD[0-9]+", resolved.name):
                    render_node = f"/dev/dri/{resolved.name}"

        connected_outputs: list[str] = []
        prefix = f"{entry.name}-"
        for child in sorted(drm_root.iterdir(), key=lambda p: p.name):
            if not child.name.startswith(prefix):
                continue
            if _read_text(child / "status") == "connected":
                connected_outputs.append(child.name[len(prefix):])

        boot_vga = _read_text(dev_dir / "boot_vga") == "1"
        vram_bytes = _read_int(dev_dir / "mem_info_vram_total")
        dri_prime_id = "pci-" + pci_slot.replace(":", "_").replace(".", "_")
        vulkan_id = f"{vendor_id}:{device_id}"
        vendor_brand = VENDOR_SHORT_NAMES.get(vendor_id, vendor_id)
        friendly_name = pci_names.get(pci_slot) or f"{vendor_brand} GPU ({vendor_id}:{device_id})"

        gpus.append({
            "card": entry.name,
            "card_path": f"/dev/dri/{entry.name}",
            "render_node": render_node,
            "pci_slot": pci_slot,
            "dri_prime_id": dri_prime_id,
            "vendor_id": vendor_id,
            "device_id": device_id,
            "vulkan_id": vulkan_id,
            "pci_class": pci_class,
            "driver": driver,
            "name": friendly_name,
            "boot_vga": boot_vga,
            "connected_outputs": connected_outputs,
            "is_primary_display": bool(connected_outputs),
            "vram_bytes": vram_bytes,
            "role": "dgpu",
        })

    _classify_gpu_roles(gpus)
    gpus.sort(key=lambda g: (0 if g["role"] == "dgpu" else 1, g["pci_slot"]))
    return gpus


def normalize_gpu_mode(mode: str) -> str:
    raw = str(mode or "").strip()
    low = raw.lower()
    if low in ("", "default", "auto", "system"):
        return "default"
    if low in ("igpu", "integrated", "power-saving", "powersaving", "eco"):
        return "igpu"
    if low in ("dgpu", "discrete", "high-performance", "performance"):
        return "dgpu"
    if low.startswith("pci-"):
        slot = low[4:]
        if _PCI_SLOT_RE.match(slot):
            return f"pci-{slot}"
    if _PCI_SLOT_RE.match(low):
        return f"pci-{low}"
    raise ValueError(f"Unsupported GPU mode: {mode!r}")


def resolve_gpu(mode: str, gpus: list[dict] | None = None) -> dict | None:
    """Resolve ``igpu``, ``dgpu``, or ``pci-<slot>`` to a discovered GPU dict."""
    norm = normalize_gpu_mode(mode)
    if norm == "default":
        return None
    devices = gpus if gpus is not None else discover_gpus(include_names=False)
    if not devices:
        return None
    if norm.startswith("pci-"):
        target_slot = norm[4:]
        for g in devices:
            if g["pci_slot"].lower() == target_slot:
                return g
        return None
    for g in devices:
        if g["role"] == norm:
            return g
    return None


def build_gpu_env(gpu: dict) -> dict[str, str]:
    """Build Arch-Wiki / Mesa / NVIDIA PRIME environment variables for ``gpu``.

    Notes:
    - ``DRI_PRIME`` MUST NOT carry a trailing ``!`` for GLX/EGL PCI slot tags
      (Mesa GLX/DRI3 compares ``pci-0000_xx_xx_x`` verbatim and falls back to
      the default GPU if ``!`` is appended).
    - ``MESA_VK_DEVICE_SELECT`` DOES carry a trailing ``!`` so the Mesa Vulkan
      implicit device-selection layer exposes ONLY the target GPU even when
      both GPUs share the same Intel ICD (``0x8086``).
    """
    env: dict[str, str] = {
        "DRI_PRIME": gpu["dri_prime_id"],
        "MESA_VK_DEVICE_SELECT": f"{gpu['vulkan_id']}!",
        "MESA_VK_DEVICE_SELECT_FORCE_DEFAULT_DEVICE": "1",
    }
    if gpu.get("driver") == "nvidia":
        env.update({
            "__NV_PRIME_RENDER_OFFLOAD": "1",
            "__NV_PRIME_RENDER_OFFLOAD_PROVIDER": "NVIDIA-G0",
            "__GLX_VENDOR_LIBRARY_NAME": "nvidia",
            "__VK_LAYER_NV_optimus": "NVIDIA_only",
        })
    return env


def apply_gpu_env_to_environ(gpu: dict, environ: dict[str, str] | None = None) -> dict[str, str]:
    """Mutate ``environ`` (defaults to ``os.environ``) cleanly for ``gpu``."""
    target = os.environ if environ is None else environ
    if gpu.get("driver") != "nvidia":
        for key in NVIDIA_OFFLOAD_VARS:
            target.pop(key, None)
    updates = build_gpu_env(gpu)
    target.update(updates)
    return updates


def _prefer_chinese() -> bool:
    try:
        import i18n
        return bool(i18n.is_chinese())
    except Exception:
        code = os.environ.get("LC_ALL") or os.environ.get("LC_MESSAGES") or os.environ.get("LANG", "")
        return str(code).lower().startswith("zh")


def unwrap_gpu_exec(exec_value: str) -> tuple[str | None, str]:
    """Return ``(mode, original_exec)`` if wrapped by ``gpu-run``, else ``(None, exec_value)``."""
    stripped = exec_value.strip()
    m = _GPU_RUN_EXEC_RE.match(stripped)
    if not m:
        return None, stripped
    raw_mode, inner = m.group(1), m.group(2).strip()
    try:
        norm = normalize_gpu_mode(raw_mode)
    except ValueError:
        norm = raw_mode
    return norm, inner


def wrap_gpu_exec(exec_value: str, mode: str, gpu_run_path: Path | str) -> str:
    """Wrap an Exec= command line with ``<gpu-run> <mode> -- <orig_exec>`` idempotently."""
    _, clean_exec = unwrap_gpu_exec(exec_value)
    norm = normalize_gpu_mode(mode)
    if norm == "default":
        return clean_exec
    runner = format_desktop_exec_arg(str(gpu_run_path))
    return f"{runner} {norm} -- {clean_exec}"


def is_waydroid_desktop_entry(
    desktop_id: str,
    orig_exec: str = "",
    categories: list[str] | tuple[str, ...] = (),
) -> bool:
    """Return True if a desktop entry launches Waydroid or an Android app inside Waydroid."""
    did_low = str(desktop_id or "").strip().lower()
    if did_low == "waydroid.desktop" or did_low.startswith("waydroid."):
        return True
    for cat in categories or ():
        if str(cat).strip().lower() == "x-waydroid-app":
            return True
    raw_exec = str(orig_exec or "").strip()
    if raw_exec:
        _, clean_exec = unwrap_gpu_exec(raw_exec)
        try:
            tokens = shlex.split(clean_exec)
        except ValueError:
            tokens = clean_exec.split()
        idx = 0
        if tokens and os.path.basename(tokens[0]).lower() == "env":
            idx = 1
            while idx < len(tokens):
                tok = tokens[idx]
                if tok == "--":
                    idx += 1
                    break
                if tok.startswith("-"):
                    if tok in ("-u", "--unset", "-C", "--chdir", "-S", "--split-string"):
                        idx += 2
                    else:
                        idx += 1
                    continue
                if "=" in tok and not tok.startswith("="):
                    idx += 1
                    continue
                break
        if idx < len(tokens) and os.path.basename(tokens[idx]).lower() == "waydroid":
            return True
    return False


def _is_waydroid_desktop_file(desktop_id: str, path: Path | None) -> bool:
    if is_waydroid_desktop_entry(desktop_id):
        return True
    if path is None or not path.is_file():
        return False
    try:
        text = path.read_text(encoding="utf-8-sig", errors="replace")
    except OSError:
        return False
    in_main = False
    exec_val = ""
    cats: list[str] = []
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if not line or line.startswith("#"):
            continue
        if line.startswith("[") and line.endswith("]"):
            if line == "[Desktop Entry]":
                in_main = True
            elif in_main:
                break
            continue
        if in_main and "=" in line:
            k, v = line.split("=", 1)
            k = k.strip()
            if k == "Exec" and not exec_val:
                exec_val = v.strip()
            elif k == "Categories" and not cats:
                cats = [c for c in v.strip().split(";") if c]
    return is_waydroid_desktop_entry(desktop_id, exec_val, cats)


def parse_desktop_entry(path: Path, *, prefer_zh: bool | None = None) -> dict | None:
    """Parse key metadata from the ``[Desktop Entry]`` section of a ``.desktop`` file."""
    try:
        text = path.read_text(encoding="utf-8-sig", errors="replace")
    except OSError:
        return None

    in_main = False
    fields: dict[str, str] = {}
    managed = False
    in_place = False
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if line == MANAGED_HEADER:
            managed = True
            continue
        if line == IN_PLACE_HEADER:
            in_place = True
            continue
        if not line or line.startswith("#"):
            continue
        if line.startswith("[") and line.endswith("]"):
            if line == "[Desktop Entry]":
                in_main = True
            elif in_main:
                break
            continue
        if in_main and "=" in line:
            k, v = line.split("=", 1)
            k = k.strip()
            if k not in fields:
                fields[k] = v.strip()

    if fields.get("Type") != "Application":
        return None
    if fields.get("NoDisplay", "").lower() == "true":
        return None
    if fields.get("Hidden", "").lower() == "true":
        return None
    exec_val = fields.get("Exec", "").strip()
    if not exec_val:
        return None

    zh = _prefer_chinese() if prefer_zh is None else prefer_zh
    if zh:
        name = (
            fields.get("Name[zh_CN]")
            or fields.get("Name[zh]")
            or fields.get("Name[zh_Hans]")
            or fields.get("Name")
            or path.stem
        )
    else:
        name = fields.get("Name") or path.stem

    exec_mode, orig_exec = unwrap_gpu_exec(exec_val)
    gpu_mode = exec_mode or "default"
    categories = [c for c in fields.get("Categories", "").split(";") if c]
    is_waydroid = is_waydroid_desktop_entry(path.name, orig_exec, categories)

    return {
        "desktop_id": path.name,
        "name": name,
        "name_en": fields.get("Name") or path.stem,
        "icon": fields.get("Icon") or "application-x-executable",
        "wm_class": fields.get("StartupWMClass", "").strip(),
        "exec": exec_val,
        "orig_exec": orig_exec,
        "gpu_mode": gpu_mode,
        "categories": categories,
        "is_waydroid": is_waydroid,
        "path": str(path),
        "managed": managed,
        "in_place": in_place,
        "dbus_activatable": fields.get("DBusActivatable", "").lower() == "true",
    }


def list_installed_apps(
    *,
    user_dir: Path | None = None,
    system_dirs: list[Path] | None = None,
    prefer_zh: bool | None = None,
) -> list[dict]:
    """List installed GUI desktop applications with their active GPU preference."""
    u_dir = user_dir if user_dir is not None else default_user_applications_dir()
    s_dirs = system_dirs if system_dirs is not None else default_system_applications_dirs()

    entries: dict[str, dict] = {}
    seen_ids: set[str] = set()
    system_sources: dict[str, Path] = {}

    for s_dir in s_dirs:
        if not s_dir.is_dir():
            continue
        for desktop_file in sorted(s_dir.glob("*.desktop"), key=lambda p: p.name.lower()):
            if desktop_file.name not in system_sources:
                system_sources[desktop_file.name] = desktop_file

    search_order = [u_dir, *s_dirs]
    for directory in search_order:
        if not directory.is_dir():
            continue
        for desktop_file in sorted(directory.glob("*.desktop"), key=lambda p: p.name.lower()):
            if not desktop_file.is_file():
                continue
            did = desktop_file.name
            if did in seen_ids:
                continue
            seen_ids.add(did)
            parsed = parse_desktop_entry(desktop_file, prefer_zh=prefer_zh)
            if parsed is None:
                continue
            parsed["is_user_file"] = directory == u_dir
            parsed["has_system_source"] = did in system_sources
            parsed["system_source"] = str(system_sources[did]) if did in system_sources else ""
            entries[did] = parsed

    apps = list(entries.values())
    apps.sort(key=lambda a: (0 if a["gpu_mode"] != "default" else 1, a["name"].casefold(), a["desktop_id"].casefold()))
    return apps


def _validate_desktop_id(desktop_id: str) -> str:
    if not isinstance(desktop_id, str):
        raise ValueError(f"Invalid desktop entry ID: {desktop_id!r}")
    if any(ch in desktop_id for ch in ("\r", "\n", "\x00")):
        raise ValueError(f"Invalid desktop entry ID: {desktop_id!r}")
    clean = desktop_id.strip()
    if (
        not clean
        or len(clean.encode("utf-8")) > 255
        or not clean.endswith(".desktop")
        or "/" in clean
        or "\\" in clean
        or clean.startswith(".")
        or any(ord(ch) < 0x20 or ord(ch) == 0x7F for ch in clean)
    ):
        raise ValueError(f"Invalid desktop entry ID: {desktop_id!r}")
    return clean


def _find_system_desktop(desktop_id: str, system_dirs: list[Path]) -> Path | None:
    for d in system_dirs:
        candidate = d / desktop_id
        if candidate.is_file():
            return candidate
    return None


def _rewrite_desktop_text(
    text: str,
    mode: str,
    gpu_run_path: Path | str,
    *,
    source_path: str = "",
    in_place: bool = False,
) -> str:
    """Line-preserving XDG desktop entry rewriter for GPU preference."""
    norm = normalize_gpu_mode(mode)
    if any(ch in str(gpu_run_path) for ch in ("\n", "\r", "\x00")):
        raise ValueError("gpu-run path contains forbidden control character")
    if source_path and any(ch in source_path for ch in ("\n", "\r", "\x00")):
        raise ValueError("Desktop source path contains forbidden control character")
    lines = text.splitlines()

    # Check if previous rewrite recorded original DBusActivatable=true.
    had_orig_dbus = any(ln.strip() == ORIG_DBUS_HEADER for ln in lines)

    # Remove our header comments; we will re-add them cleanly when active.
    body_lines: list[str] = []
    for ln in lines:
        s = ln.strip()
        if (
            s == MANAGED_HEADER
            or s.startswith(MANAGED_SOURCE_PREFIX)
            or s == IN_PLACE_HEADER
            or s == ORIG_DBUS_HEADER
        ):
            continue
        body_lines.append(ln)

    out_lines: list[str] = []
    section = ""
    pref_written = False
    flipped_dbus = had_orig_dbus

    def flush_pref_before_section_end() -> None:
        nonlocal pref_written
        if norm != "default" and section == "Desktop Entry" and not pref_written:
            out_lines.append(f"{PREF_KEY}={norm}")
            pref_written = True

    for ln in body_lines:
        stripped = ln.strip()
        if stripped.startswith("[") and stripped.endswith("]"):
            flush_pref_before_section_end()
            section = stripped[1:-1]
            out_lines.append(ln)
            continue

        if section == "Desktop Entry" or section.startswith("Desktop Action "):
            if "=" in ln and not stripped.startswith("#"):
                key, val = ln.split("=", 1)
                key_clean = key.strip()
                if key_clean == "Exec":
                    new_exec = wrap_gpu_exec(val, norm, gpu_run_path)
                    out_lines.append(f"Exec={new_exec}")
                    continue
                if section == "Desktop Entry" and key_clean == PREF_KEY:
                    if norm != "default":
                        out_lines.append(f"{PREF_KEY}={norm}")
                        pref_written = True
                    continue
                if section == "Desktop Entry" and key_clean == "DBusActivatable":
                    if norm != "default":
                        if val.strip().lower() == "true":
                            flipped_dbus = True
                        out_lines.append("DBusActivatable=false")
                        continue
                    elif had_orig_dbus:
                        out_lines.append("DBusActivatable=true")
                        continue
        out_lines.append(ln)

    flush_pref_before_section_end()

    headers: list[str] = []
    if norm != "default":
        if in_place:
            headers.append(IN_PLACE_HEADER)
        else:
            headers.append(MANAGED_HEADER)
            if source_path:
                headers.append(f"{MANAGED_SOURCE_PREFIX}{source_path}")
        if flipped_dbus:
            headers.append(ORIG_DBUS_HEADER)

    final_lines = headers + out_lines
    return "\n".join(final_lines).rstrip("\n") + "\n"


def _atomic_write_text(path: Path, content: str, mode: int = 0o644) -> None:
    io_utils.atomic_write_text(path, content, mode=mode, fsync_dir=True)


@contextmanager
def _gpu_prefs_lock(lock_dir: Path):
    with _MUTATION_LOCK:
        with io_utils.reentrant_file_lock(lock_dir / ".gpu_prefs.lock", timeout=15.0):
            yield


def _update_manifest(desktop_id: str, mode: str, *, manifest_path: Path | None = None) -> None:
    mpath = manifest_path if manifest_path is not None else _prefs_manifest_path()
    with _gpu_prefs_lock(mpath.parent):
        data: dict[str, dict] = {}
        if mpath.is_file():
            try:
                loaded = json.loads(mpath.read_text(encoding="utf-8"))
                if isinstance(loaded, dict):
                    data = loaded
            except (OSError, ValueError):
                data = {}
        if mode == "default":
            data.pop(desktop_id, None)
        else:
            data[desktop_id] = {
                "mode": mode,
                "updated_at": _dt.datetime.now(_dt.timezone.utc).isoformat(timespec="seconds"),
            }
        try:
            _atomic_write_text(mpath, json.dumps(data, ensure_ascii=False, indent=2) + "\n", mode=0o600)
        except OSError:
            pass


def _refresh_desktop_database(user_dir: Path) -> None:
    tool = shutil.which("update-desktop-database")
    if not tool or not user_dir.is_dir():
        return
    try:
        subprocess.run(
            [tool, str(user_dir)],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=5,
            check=False,
        )
    except (OSError, subprocess.SubprocessError):
        pass


def set_app_gpu_preference(
    desktop_id: str,
    mode: str,
    *,
    user_dir: Path | None = None,
    system_dirs: list[Path] | None = None,
    gpu_run_path: Path | None = None,
    manifest_path: Path | None = None,
    refresh_db: bool = True,
) -> tuple[bool, str]:
    """Set or clear a per-app GPU preference using XDG user desktop overrides."""
    did = _validate_desktop_id(desktop_id)
    norm = normalize_gpu_mode(mode)
    u_dir = user_dir if user_dir is not None else default_user_applications_dir()
    s_dirs = system_dirs if system_dirs is not None else default_system_applications_dirs()
    runner = gpu_run_path if gpu_run_path is not None else default_gpu_run_path()
    mpath = manifest_path if manifest_path is not None else _prefs_manifest_path()

    user_file = u_dir / did
    sys_file = _find_system_desktop(did, s_dirs)

    restored_default = False
    with _gpu_prefs_lock(mpath.parent):
        if norm == "default":
            if user_file.is_file():
                try:
                    raw = user_file.read_text(encoding="utf-8-sig", errors="replace")
                    file_mode = user_file.stat().st_mode & 0o777
                except FileNotFoundError:
                    raw = None
                    file_mode = 0o644
                if raw is not None:
                    is_managed_copy = any(ln.strip() == MANAGED_HEADER for ln in raw.splitlines())
                    if is_managed_copy and sys_file is not None:
                        user_file.unlink(missing_ok=True)
                    else:
                        restored = _rewrite_desktop_text(raw, "default", runner, in_place=True)
                        _atomic_write_text(user_file, restored, mode=file_mode or 0o644)
            _update_manifest(did, "default", manifest_path=mpath)
            restored_default = True
        else:
            # Setting a custom GPU preference.
            source_for_check = user_file if user_file.is_file() else sys_file
            if _is_waydroid_desktop_file(did, source_for_check):
                return (
                    False,
                    f"{did} runs inside the Waydroid LXC container; switch GPUs using the Waydroid Container GPU controls instead",
                )

            if user_file.is_file():
                raw = user_file.read_text(encoding="utf-8-sig", errors="replace")
                is_managed_copy = any(ln.strip() == MANAGED_HEADER for ln in raw.splitlines())
                file_mode = user_file.stat().st_mode & 0o777
                if is_managed_copy and sys_file is not None:
                    # Re-base from clean system file so system updates are preserved.
                    src_text = sys_file.read_text(encoding="utf-8-sig", errors="replace")
                    updated = _rewrite_desktop_text(
                        src_text, norm, runner, source_path=str(sys_file), in_place=False
                    )
                    _atomic_write_text(user_file, updated, mode=0o644)
                else:
                    updated = _rewrite_desktop_text(raw, norm, runner, in_place=True)
                    _atomic_write_text(user_file, updated, mode=file_mode or 0o644)
            elif sys_file is not None:
                src_text = sys_file.read_text(encoding="utf-8-sig", errors="replace")
                updated = _rewrite_desktop_text(
                    src_text, norm, runner, source_path=str(sys_file), in_place=False
                )
                _atomic_write_text(user_file, updated, mode=0o644)
            else:
                return False, f"Desktop entry not found: {did}"

            _update_manifest(did, norm, manifest_path=mpath)
    if refresh_db:
        _refresh_desktop_database(u_dir)
    if restored_default:
        return True, f"Restored {did} to system default GPU"
    return True, f"Set {did} GPU preference to {norm}"


def cleanup_stale_waydroid_overrides(
    *,
    user_dir: Path | None = None,
    system_dirs: list[Path] | None = None,
    gpu_run_path: Path | None = None,
    manifest_path: Path | None = None,
    refresh_db: bool = True,
) -> tuple[bool, list[str]]:
    """Remove or unwrap any ineffective per-app ``gpu-run`` overrides on Waydroid desktop entries."""
    u_dir = user_dir if user_dir is not None else default_user_applications_dir()
    s_dirs = system_dirs if system_dirs is not None else default_system_applications_dirs()
    apps = list_installed_apps(user_dir=u_dir, system_dirs=s_dirs)
    stale_ids: list[str] = [
        app["desktop_id"]
        for app in apps
        if app.get("is_waydroid") and app["gpu_mode"] != "default"
    ]
    seen = set(stale_ids)
    # Also catch hidden or NoDisplay user Waydroid overrides that still wrap gpu-run.
    if u_dir.is_dir():
        for desktop_file in sorted(u_dir.glob("*.desktop"), key=lambda p: p.name.lower()):
            did = desktop_file.name
            if did in seen or not _is_waydroid_desktop_file(did, desktop_file):
                continue
            try:
                raw = desktop_file.read_text(encoding="utf-8", errors="ignore")
            except OSError:
                continue
            if any(
                ln.strip().startswith("Exec=") and unwrap_gpu_exec(ln.split("=", 1)[1])[0] is not None
                for ln in raw.splitlines()
            ):
                stale_ids.append(did)
                seen.add(did)

    cleaned: list[str] = []
    for did in stale_ids:
        ok, _ = set_app_gpu_preference(
            did,
            "default",
            user_dir=u_dir,
            system_dirs=s_dirs,
            gpu_run_path=gpu_run_path,
            manifest_path=manifest_path,
            refresh_db=False,
        )
        if ok:
            cleaned.append(did)
    if cleaned and refresh_db:
        _refresh_desktop_database(u_dir)
    return True, cleaned


def reset_all_app_preferences(
    *,
    user_dir: Path | None = None,
    system_dirs: list[Path] | None = None,
    gpu_run_path: Path | None = None,
    manifest_path: Path | None = None,
) -> tuple[bool, int]:
    """Reset every customized app (including stale Waydroid overrides) back to system default GPU."""
    apps = list_installed_apps(user_dir=user_dir, system_dirs=system_dirs)
    count = 0
    for app in apps:
        if app["gpu_mode"] != "default":
            ok, _ = set_app_gpu_preference(
                app["desktop_id"],
                "default",
                user_dir=user_dir,
                system_dirs=system_dirs,
                gpu_run_path=gpu_run_path,
                manifest_path=manifest_path,
                refresh_db=False,
            )
            if ok:
                count += 1
    u_dir = user_dir if user_dir is not None else default_user_applications_dir()
    _refresh_desktop_database(u_dir)
    return True, count


WAYDROID_WATCH_PATHS = (
    Path("/var/lib/waydroid/waydroid.cfg"),
    Path("/var/lib/waydroid/waydroid_base.prop"),
    Path("/var/lib/waydroid/lxc/waydroid/config_nodes"),
    Path("/usr/local/libexec/waydroid-pin-arc-gpu.sh"),
)

WAYDROID_VERIFY_DEVICE_CMD = "sudo waydroid shell getprop gralloc.gbm.device"
WAYDROID_VERIFY_RENDERER_CMD = 'sudo waydroid shell dumpsys SurfaceFlinger | grep -E "GLES|Vulkan"'
WAYDROID_VERIFY_COMMAND = f"{WAYDROID_VERIFY_DEVICE_CMD} && {WAYDROID_VERIFY_RENDERER_CMD}"


def _extract_pin_slot(text: str) -> str:
    m = re.search(
        r"preferred\s*=\s*[^\n]*?pci-([0-9a-fA-F]{4}:[0-9a-fA-F]{2}:[0-9a-fA-F]{2}\.[0-7])-render",
        text,
    )
    if not m:
        m = re.search(
            r"pci-([0-9a-fA-F]{4}:[0-9a-fA-F]{2}:[0-9a-fA-F]{2}\.[0-7])-render",
            text,
        )
    return m.group(1).lower() if m else ""


def read_waydroid_gpu_status(
    gpus: list[dict] | None = None,
    *,
    cfg_path: Path = Path("/var/lib/waydroid/waydroid.cfg"),
    pin_script: Path = Path("/usr/local/libexec/waydroid-pin-arc-gpu.sh"),
    base_prop_path: Path | None = None,
    prop_path: Path | None = None,
    config_nodes_path: Path | None = None,
) -> dict:
    """Inspect all Waydroid GPU config files & pin hook and detect drift/mismatches."""
    wd_dir = cfg_path.parent
    b_prop = base_prop_path if base_prop_path is not None else (wd_dir / "waydroid_base.prop")
    r_prop = prop_path if prop_path is not None else (wd_dir / "waydroid.prop")
    c_nodes = config_nodes_path if config_nodes_path is not None else (wd_dir / "lxc/waydroid/config_nodes")

    installed = bool(shutil.which("waydroid") or cfg_path.exists() or b_prop.exists() or c_nodes.exists())
    if not installed:
        return {
            "installed": False,
            "drm_device": "",
            "cfg_device": "",
            "base_prop_device": "",
            "prop_device": "",
            "config_nodes_device": "",
            "pin_slot": "",
            "config_mismatch": False,
            "gpu": None,
            "has_pin_hook": False,
        }

    cfg_device = ""
    if cfg_path.is_file():
        m = re.search(r"(?m)^\s*drm_device\s*=\s*(\S+)", _read_text(cfg_path))
        if m:
            cfg_device = m.group(1).strip()

    base_prop_device = ""
    if b_prop.is_file():
        m = re.search(r"(?m)^\s*gralloc\.gbm\.device\s*=\s*(\S+)", _read_text(b_prop))
        if m:
            base_prop_device = m.group(1).strip()

    prop_device = ""
    if r_prop.is_file():
        m = re.search(r"(?m)^\s*gralloc\.gbm\.device\s*=\s*(\S+)", _read_text(r_prop))
        if m:
            prop_device = m.group(1).strip()

    config_nodes_device = ""
    config_nodes_all: list[str] = []
    if c_nodes.is_file():
        config_nodes_all = re.findall(
            r"(?m)^\s*lxc\.mount\.entry\s*=\s*(/dev/dri/renderD\d+)\b",
            _read_text(c_nodes),
        )
        if config_nodes_all:
            config_nodes_device = config_nodes_all[0].strip()

    has_pin_hook = pin_script.is_file()
    pin_slot = _extract_pin_slot(_read_text(pin_script)) if has_pin_hook else ""

    # Runtime precedence: LXC only mounts config_nodes; Android gralloc reads waydroid_base.prop -> waydroid.prop.
    drm_device = config_nodes_device or base_prop_device or prop_device or cfg_device

    devices = gpus if gpus is not None else discover_gpus(include_names=True)
    matched = None
    if drm_device:
        for g in devices:
            if g.get("render_node") == drm_device:
                matched = g
                break

    present_nodes = [d for d in (config_nodes_device, base_prop_device, prop_device, cfg_device) if d]
    config_mismatch = False
    if len(set(present_nodes)) > 1:
        config_mismatch = True
    if len(set(config_nodes_all)) > 1:
        config_mismatch = True
    if drm_device:
        if c_nodes.is_file() and not config_nodes_device:
            config_mismatch = True
        if b_prop.is_file() and not base_prop_device:
            config_mismatch = True
    if has_pin_hook and pin_slot:
        pin_gpu = next((g for g in devices if str(g.get("pci_slot", "")).lower() == pin_slot), None)
        if matched is not None and str(matched.get("pci_slot", "")).lower() != pin_slot:
            config_mismatch = True
        elif pin_gpu is not None and drm_device and pin_gpu.get("render_node") and pin_gpu["render_node"] != drm_device:
            config_mismatch = True

    return {
        "installed": True,
        "drm_device": drm_device,
        "cfg_device": cfg_device,
        "base_prop_device": base_prop_device,
        "prop_device": prop_device,
        "config_nodes_device": config_nodes_device,
        "pin_slot": pin_slot,
        "config_mismatch": config_mismatch,
        "gpu": matched,
        "has_pin_hook": has_pin_hook,
    }


def _py_dq(value: str) -> str:
    """Return a Python double-quoted string literal free of single quotes and '\\\\'."""
    out: list[str] = ['"']
    for ch in str(value):
        if ch == '"':
            out.append(r"\x22")
        elif ch == "'":
            out.append(r"\x27")
        elif ch == "\\":
            out.append(r"\x5c")
        elif ch == "\n":
            out.append(r"\n")
        elif ch == "\r":
            out.append(r"\r")
        elif ch == "\t":
            out.append(r"\t")
        elif ord(ch) < 0x20:
            out.append(f"\\x{ord(ch):02x}")
        else:
            out.append(ch)
    out.append('"')
    return "".join(out)


def _validate_waydroid_target(target_gpu: dict) -> tuple[str, str, str, str, str]:
    if not isinstance(target_gpu, dict):
        raise ValueError(f"Invalid target GPU specification: {target_gpu!r}")
    raw_slot = target_gpu.get("pci_slot")
    slot = raw_slot.strip() if isinstance(raw_slot, str) else ""
    if not _PCI_SLOT_RE.match(slot):
        raise ValueError(f"Invalid target GPU PCI slot: {raw_slot!r}")
    raw_node = target_gpu.get("render_node")
    node = raw_node.strip() if isinstance(raw_node, str) else ""
    if not _RENDER_NODE_RE.fullmatch(node):
        raise ValueError(f"Invalid target GPU render node: {raw_node!r}")
    vendor_id = str(target_gpu.get("vendor_id") or "").strip().lower().removeprefix("0x")
    vulkan_hal = {"8086": "intel", "1002": "radeon"}.get(vendor_id, "")
    rel = node.lstrip("/")
    name = str(target_gpu.get("name") or slot).strip()
    return slot, node, rel, vulkan_hal, name


_DEFAULT_WAYDROID_PIN_SCRIPT = Path("/usr/local/libexec/waydroid-pin-arc-gpu.sh")


def _verify_waydroid_pin_trust(pin_script: Path) -> None:
    st = os.lstat(pin_script)
    if _stat.S_ISLNK(st.st_mode) or not _stat.S_ISREG(st.st_mode):
        raise RuntimeError(f"Refusing symlink or non-regular Waydroid pin hook: {pin_script}")
    if os.geteuid() == 0 or pin_script == _DEFAULT_WAYDROID_PIN_SCRIPT:
        if st.st_uid != 0 or (st.st_mode & 0o022):
            raise RuntimeError(f"Refusing non-root or group/world-writable Waydroid pin hook: {pin_script}")


def patch_waydroid_gpu_files(
    target_gpu: dict,
    *,
    waydroid_dir: Path = Path("/var/lib/waydroid"),
    pin_script: Path = _DEFAULT_WAYDROID_PIN_SCRIPT,
    run_pin_script: bool = False,
) -> dict:
    """Pure Python helper that patches and verifies all Waydroid GPU files + optional pin hook."""
    slot, node, rel, vulkan_hal, _name = _validate_waydroid_target(target_gpu)
    pin_token = f"pci-{slot}-render"
    backups: list[tuple[Path, bytes, int]] = []

    def _safe_replace(path: Path, text: str) -> None:
        io_utils.ensure_regular_or_absent(path)
        st = os.lstat(path)
        mode = _stat.S_IMODE(st.st_mode) or 0o644
        backups.append((path, path.read_bytes(), mode))
        _atomic_write_text(path, text, mode=mode)

    cfg = waydroid_dir / "waydroid.cfg"
    nodes = waydroid_dir / "lxc/waydroid/config_nodes"

    try:
        if pin_script.is_file() or pin_script.is_symlink():
            _verify_waydroid_pin_trust(pin_script)
            pt = pin_script.read_text(encoding="utf-8")
            pt_new, n = re.subn(
                r"(preferred\s*=\s*[^\n]*?)pci-[0-9a-fA-F:.]+-render",
                r"\g<1>" + pin_token,
                pt,
                count=1,
            )
            if n == 0:
                pt_new, n = re.subn(r"pci-[0-9a-fA-F:.]+-render", pin_token, pt, count=1)
            if n == 0:
                raise RuntimeError(f"{pin_script} does not contain a pci-*-render token to update")
            _safe_replace(pin_script, pt_new)
            if run_pin_script:
                subprocess.run([str(pin_script)], check=True, timeout=30)

        if cfg.is_file() or cfg.is_symlink():
            io_utils.ensure_regular_or_absent(cfg)
            t = cfg.read_text(encoding="utf-8")
            if re.search(r"(?m)^\s*drm_device\s*=", t):
                t = re.sub(r"(?m)^\s*drm_device\s*=.*$", f"drm_device = {node}", t)
            else:
                out: list[str] = []
                inserted = False
                for ln in t.splitlines():
                    out.append(ln)
                    if not inserted and ln.strip() == "[waydroid]":
                        out.append(f"drm_device = {node}")
                        inserted = True
                if not inserted:
                    out = ["[waydroid]", f"drm_device = {node}"] + out
                t = "\n".join(out) + "\n"
            _safe_replace(cfg, t)

        for prop_name in ("waydroid_base.prop", "waydroid.prop"):
            prop = waydroid_dir / prop_name
            if not (prop.is_file() or prop.is_symlink()):
                continue
            io_utils.ensure_regular_or_absent(prop)
            t = prop.read_text(encoding="utf-8")
            if re.search(r"(?m)^\s*gralloc\.gbm\.device\s*=", t):
                t = re.sub(r"(?m)^\s*gralloc\.gbm\.device\s*=.*$", f"gralloc.gbm.device={node}", t)
            else:
                t = (t.rstrip("\n") + "\n" if t.strip() else "") + f"gralloc.gbm.device={node}\n"
            if vulkan_hal:
                if re.search(r"(?m)^\s*ro\.hardware\.vulkan\s*=", t):
                    t = re.sub(r"(?m)^\s*ro\.hardware\.vulkan\s*=.*$", f"ro.hardware.vulkan={vulkan_hal}", t)
                else:
                    t = (t.rstrip("\n") + "\n" if t.strip() else "") + f"ro.hardware.vulkan={vulkan_hal}\n"
            _safe_replace(prop, t)

        if nodes.is_file() or nodes.is_symlink():
            io_utils.ensure_regular_or_absent(nodes)
            entry = f"lxc.mount.entry = {node} {rel} none bind,create=file,optional 0 0"
            out_nodes: list[str] = []
            done = False
            for ln in nodes.read_text(encoding="utf-8").splitlines():
                if re.match(r"^\s*lxc\.mount\.entry\s*=\s*/dev/dri/renderD\d+\b", ln):
                    if not done:
                        out_nodes.append(entry)
                        done = True
                else:
                    out_nodes.append(ln)
            if not done:
                out_nodes.append(entry)
            _safe_replace(nodes, "\n".join(out_nodes) + "\n")
    except BaseException:
        for orig_path, orig_bytes, orig_mode in reversed(backups):
            try:
                io_utils.atomic_write_bytes(orig_path, orig_bytes, mode=orig_mode, fsync_dir=True)
            except OSError:
                pass
        raise

    checked: list[str] = []
    errors: list[str] = []
    if pin_script.is_file():
        if pin_token in pin_script.read_text(encoding="utf-8"):
            checked.append(pin_script.name)
        else:
            errors.append(f"{pin_script} does not contain {pin_token}")
    if cfg.is_file():
        m = re.search(r"(?m)^\s*drm_device\s*=\s*(\S+)", cfg.read_text(encoding="utf-8"))
        if m and m.group(1) == node:
            checked.append("waydroid.cfg")
        else:
            errors.append(f"waydroid.cfg drm_device mismatch: {m.group(1) if m else None}")
    for prop_name in ("waydroid_base.prop", "waydroid.prop"):
        prop = waydroid_dir / prop_name
        if prop.is_file():
            m = re.search(r"(?m)^\s*gralloc\.gbm\.device\s*=\s*(\S+)", prop.read_text(encoding="utf-8"))
            if m and m.group(1) == node:
                checked.append(prop_name)
            else:
                errors.append(f"{prop_name} gralloc.gbm.device mismatch: {m.group(1) if m else None}")
    if nodes.is_file():
        found = re.findall(
            r"(?m)^\s*lxc\.mount\.entry\s*=\s*(/dev/dri/renderD\d+)\b",
            nodes.read_text(encoding="utf-8"),
        )
        if found == [node]:
            checked.append("config_nodes")
        else:
            errors.append(f"config_nodes renderD mismatch: {found}")
    if errors:
        raise RuntimeError("; ".join(errors))
    return {"slot": slot, "node": node, "pin_token": pin_token, "checked": checked}


def build_waydroid_gpu_switch_command(
    target_gpu: dict,
    *,
    pin_script: Path = Path("/usr/local/libexec/waydroid-pin-arc-gpu.sh"),
    waydroid_dir: Path = Path("/var/lib/waydroid"),
    use_sudo: bool = True,
    manage_service: bool = True,
    run_pin_script: bool | None = None,
) -> str:
    """Build a single-sudo, bash+fish-safe root command to switch Waydroid's GPU render node."""
    slot, node, rel, vulkan_hal, gpu_name = _validate_waydroid_target(target_gpu)
    pin_token = f"pci-{slot}-render"
    if run_pin_script is None:
        should_run_pin = waydroid_dir == Path("/var/lib/waydroid")
    else:
        should_run_pin = bool(run_pin_script)

    script_lines = [
        "from pathlib import Path",
        "import os, re, stat, subprocess, tempfile",
        f"slot = {_py_dq(slot)}",
        f"node = {_py_dq(node)}",
        f"rel = {_py_dq(rel)}",
        f"hal = {_py_dq(vulkan_hal)}",
        f"name = {_py_dq(gpu_name)}",
        f"pin_token = {_py_dq(pin_token)}",
        f"pin = Path({_py_dq(str(pin_script))})",
        f"wd = Path({_py_dq(str(waydroid_dir))})",
        f"manage_svc = {bool(manage_service)!r}",
        f"run_pin = {bool(should_run_pin)!r}",
        'svc = "waydroid-container.service"',
        "backups = []",
        "def _write_bytes(p, raw, mode):",
        '    fd, tmp = tempfile.mkstemp(prefix=f".{p.name}.", suffix=".tmp", dir=str(p.parent))',
        "    try:",
        '        with os.fdopen(fd, "wb") as fh:',
        "            fh.write(raw)",
        "            fh.flush()",
        "            os.fsync(fh.fileno())",
        "        os.chmod(tmp, mode)",
        "        os.replace(tmp, p)",
        "    except BaseException:",
        "        try:",
        "            os.unlink(tmp)",
        "        except OSError:",
        "            pass",
        "        raise",
        "def _aw(p, txt):",
        "    st = os.lstat(p)",
        "    if stat.S_ISLNK(st.st_mode) or not stat.S_ISREG(st.st_mode):",
        '        raise SystemExit(f"[ERROR] Refusing symlink or non-regular file: {p}")',
        "    mode = stat.S_IMODE(st.st_mode) or 0o644",
        "    backups.append((p, p.read_bytes(), mode))",
        '    _write_bytes(p, txt.encode("utf-8"), mode)',
        "if manage_svc:",
        '    subprocess.run(["systemctl", "stop", svc], check=False, timeout=30)',
        'cfg = wd / "waydroid.cfg"',
        'nodes = wd / "lxc/waydroid/config_nodes"',
        "try:",
        "    if pin.is_file() or pin.is_symlink():",
        "        pst = os.lstat(pin)",
        "        if stat.S_ISLNK(pst.st_mode) or not stat.S_ISREG(pst.st_mode):",
        '            raise SystemExit(f"[ERROR] Refusing untrusted pin hook: {pin}")',
        '        if (os.geteuid() == 0 or str(pin) == "/usr/local/libexec/waydroid-pin-arc-gpu.sh") and (pst.st_uid != 0 or (pst.st_mode & 0o022)):',
        '            raise SystemExit(f"[ERROR] Refusing non-root or writable pin hook: {pin}")',
        '        pt = pin.read_text(encoding="utf-8")',
        '        pt_new, n = re.subn(r"(preferred\\s*=\\s*[^\\n]*?)pci-[0-9a-fA-F:.]+-render", r"\\g<1>" + pin_token, pt, count=1)',
        "        if n == 0:",
        '            pt_new, n = re.subn(r"pci-[0-9a-fA-F:.]+-render", pin_token, pt, count=1)',
        "        if n == 0:",
        '            raise SystemExit(f"[ERROR] {pin} missing pci-*-render token")',
        "        _aw(pin, pt_new)",
        "        if run_pin:",
        "            subprocess.run([str(pin)], check=True, timeout=30)",
        "    if cfg.is_file() or cfg.is_symlink():",
        "        cst = os.lstat(cfg)",
        "        if stat.S_ISLNK(cst.st_mode) or not stat.S_ISREG(cst.st_mode):",
        '            raise SystemExit(f"[ERROR] Refusing symlink or non-regular file: {cfg}")',
        '        t = cfg.read_text(encoding="utf-8")',
        '        if re.search(r"(?m)^\\s*drm_device\\s*=", t):',
        '            t = re.sub(r"(?m)^\\s*drm_device\\s*=.*$", f"drm_device = {node}", t)',
        "        else:",
        "            out, ins = [], False",
        "            for ln in t.splitlines():",
        "                out.append(ln)",
        '                if not ins and ln.strip() == "[waydroid]":',
        '                    out.append(f"drm_device = {node}")',
        "                    ins = True",
        "            if not ins:",
        '                out = ["[waydroid]", f"drm_device = {node}"] + out',
        '            t = "\\n".join(out) + "\\n"',
        "        _aw(cfg, t)",
        '    for pn in ("waydroid_base.prop", "waydroid.prop"):',
        "        p = wd / pn",
        "        if not (p.is_file() or p.is_symlink()):",
        "            continue",
        "        pst2 = os.lstat(p)",
        "        if stat.S_ISLNK(pst2.st_mode) or not stat.S_ISREG(pst2.st_mode):",
        '            raise SystemExit(f"[ERROR] Refusing symlink or non-regular file: {p}")',
        '        t = p.read_text(encoding="utf-8")',
        '        if re.search(r"(?m)^\\s*gralloc[.]gbm[.]device\\s*=", t):',
        '            t = re.sub(r"(?m)^\\s*gralloc[.]gbm[.]device\\s*=.*$", f"gralloc.gbm.device={node}", t)',
        "        else:",
        '            t = (t.rstrip("\\n") + "\\n" if t.strip() else "") + f"gralloc.gbm.device={node}\\n"',
        "        if hal:",
        '            if re.search(r"(?m)^\\s*ro[.]hardware[.]vulkan\\s*=", t):',
        '                t = re.sub(r"(?m)^\\s*ro[.]hardware[.]vulkan\\s*=.*$", f"ro.hardware.vulkan={hal}", t)',
        "            else:",
        '                t = (t.rstrip("\\n") + "\\n" if t.strip() else "") + f"ro.hardware.vulkan={hal}\\n"',
        "        _aw(p, t)",
        "    if nodes.is_file() or nodes.is_symlink():",
        "        nst = os.lstat(nodes)",
        "        if stat.S_ISLNK(nst.st_mode) or not stat.S_ISREG(nst.st_mode):",
        '            raise SystemExit(f"[ERROR] Refusing symlink or non-regular file: {nodes}")',
        '        entry = f"lxc.mount.entry = {node} {rel} none bind,create=file,optional 0 0"',
        "        out, done = [], False",
        '        for ln in nodes.read_text(encoding="utf-8").splitlines():',
        '            if re.match(r"^\\s*lxc[.]mount[.]entry\\s*=\\s*/dev/dri/renderD\\d+\\b", ln):',
        "                if not done:",
        "                    out.append(entry)",
        "                    done = True",
        "            else:",
        "                out.append(ln)",
        "        if not done:",
        "            out.append(entry)",
        '        _aw(nodes, "\\n".join(out) + "\\n")',
        "except BaseException:",
        "    for bp, braw, bmode in reversed(backups):",
        "        try:",
        "            _write_bytes(bp, braw, bmode)",
        "        except OSError:",
        "            pass",
        "    raise",
        "if manage_svc:",
        '    subprocess.run(["systemctl", "restart", svc], check=True, timeout=30)',
        "checked, errs = [], []",
        "if pin.is_file():",
        '    if pin_token in pin.read_text(encoding="utf-8"):',
        "        checked.append(pin.name)",
        "    else:",
        '        errs.append(f"{pin} does not contain {pin_token}")',
        "if cfg.is_file():",
        '    m = re.search(r"(?m)^\\s*drm_device\\s*=\\s*(\\S+)", cfg.read_text(encoding="utf-8"))',
        "    if m and m.group(1) == node:",
        '        checked.append("waydroid.cfg")',
        "    else:",
        '        errs.append(f"waydroid.cfg drm_device mismatch: {m.group(1) if m else None}")',
        'for pn in ("waydroid_base.prop", "waydroid.prop"):',
        "    p = wd / pn",
        "    if p.is_file():",
        '        m = re.search(r"(?m)^\\s*gralloc[.]gbm[.]device\\s*=\\s*(\\S+)", p.read_text(encoding="utf-8"))',
        "        if m and m.group(1) == node:",
        "            checked.append(pn)",
        "        else:",
        '            errs.append(f"{pn} gralloc.gbm.device mismatch: {m.group(1) if m else None}")',
        "if nodes.is_file():",
        '    found = re.findall(r"(?m)^\\s*lxc[.]mount[.]entry\\s*=\\s*(/dev/dri/renderD\\d+)\\b", nodes.read_text(encoding="utf-8"))',
        "    if found == [node]:",
        '        checked.append("config_nodes")',
        "    else:",
        '        errs.append(f"config_nodes renderD mismatch: {found}")',
        "if errs:",
        "    for e in errs:",
        '        print("[ERROR]", e)',
        "    raise SystemExit(1)",
        'print(f"[OK] Waydroid GPU -> {node} ({slot} · {name})")',
        'print("[OK] Verified:", ", ".join(checked) if checked else "no config files found")',
        'print("Verify device:   sudo waydroid shell getprop gralloc.gbm.device")',
        'print("Verify renderer: sudo waydroid shell dumpsys SurfaceFlinger | grep -E \\"GLES|Vulkan\\"")',
        'print("Note: Niri composites Waydroid windows on its own render-drm-device; Intel i915 gt_act_freq_mhz may read 0 between frames due to RC6 power-saving (check SurfaceFlinger renderer or card*/gt/gt0/rc6_residency_ms).")',
    ]
    py_script = "\n".join(script_lines)
    # Guarantee identical single-quote parsing in both bash and fish (fish interprets \\ and \' inside '...').
    if "'" in py_script or "\\\\" in py_script:
        raise RuntimeError("Generated Waydroid switch script must not contain single quotes or double backslashes")
    runner = "sudo python3 -c" if use_sudo else "python3 -c"
    return f"waydroid session stop 2>/dev/null; {runner} '{py_script}'"


def read_routing_summary(
    *,
    drm_root: Path = Path("/sys/class/drm"),
    user_dir: Path | None = None,
    system_dirs: list[Path] | None = None,
    prefer_zh: bool | None = None,
) -> dict:
    """Aggregate GPUs, desktop applications, Waydroid status, and helper path for the UI."""
    gpus = discover_gpus(drm_root=drm_root, include_names=True)
    apps = list_installed_apps(user_dir=user_dir, system_dirs=system_dirs, prefer_zh=prefer_zh)
    waydroid = read_waydroid_gpu_status(gpus)
    stale_waydroid = [a["desktop_id"] for a in apps if a.get("is_waydroid") and a["gpu_mode"] != "default"]
    runner = str(default_gpu_run_path())
    return {
        "gpus": gpus,
        "has_multi_gpu": len(gpus) >= 2,
        "igpu": next((g for g in gpus if g["role"] == "igpu"), None),
        "dgpu": next((g for g in gpus if g["role"] == "dgpu"), None),
        "apps": apps,
        "custom_count": sum(1 for a in apps if a["gpu_mode"] != "default"),
        "stale_waydroid_overrides": stale_waydroid,
        "waydroid": waydroid,
        "gpu_run_path": runner,
    }


def _cli_main(argv: list[str]) -> int:
    if not argv:
        print("Usage: gpu_routing_backend.py <list|env|exec> ...", file=sys.stderr)
        return 2

    cmd = argv[0]
    if cmd == "list":
        gpus = discover_gpus(include_names=True)
        for g in gpus:
            outs = ",".join(g["connected_outputs"]) or "headless"
            print(
                f"{g['role']:4s}  {g['pci_slot']}  {g['card']:5s}  {g['render_node'] or '-':18s}  "
                f"{g['driver'] or '-':8s}  {g['vulkan_id']}  [{outs}]  {g['name']}"
            )
        return 0

    if cmd == "env":
        if len(argv) < 2:
            print("Usage: gpu_routing_backend.py env <igpu|dgpu|pci-slot>", file=sys.stderr)
            return 2
        try:
            gpu = resolve_gpu(argv[1])
        except ValueError as exc:
            print(f"gpu-run: {exc}", file=sys.stderr)
            return 2
        if gpu is None:
            print(f"gpu-run: no matching GPU for mode '{argv[1]}'", file=sys.stderr)
            return 1
        for k, v in build_gpu_env(gpu).items():
            print(f"{k}={shlex.quote(v)}")
        return 0

    if cmd == "exec":
        if len(argv) < 3:
            print("Usage: gpu_routing_backend.py exec <mode> [--] <command> [args...]", file=sys.stderr)
            return 2
        mode = argv[1]
        rest = argv[2:]
        if rest and rest[0] == "--":
            rest = rest[1:]
        if not rest:
            print("gpu-run: missing command to execute", file=sys.stderr)
            return 2
        try:
            norm = normalize_gpu_mode(mode)
        except ValueError as exc:
            print(f"gpu-run: {exc}; launching with system default GPU", file=sys.stderr)
            norm = "default"
        if norm != "default":
            gpu = resolve_gpu(norm, discover_gpus(include_names=False))
            if gpu is not None:
                apply_gpu_env_to_environ(gpu)
            else:
                print(
                    f"gpu-run: target GPU '{norm}' not detected; falling back to system default GPU",
                    file=sys.stderr,
                )
        try:
            os.execvp(rest[0], rest)
        except FileNotFoundError:
            print(f"gpu-run: command not found: {rest[0]}", file=sys.stderr)
            return 127
        except PermissionError:
            print(f"gpu-run: permission denied: {rest[0]}", file=sys.stderr)
            return 126

    print(f"Unknown subcommand: {cmd}", file=sys.stderr)
    return 2


if __name__ == "__main__":
    raise SystemExit(_cli_main(sys.argv[1:]))
