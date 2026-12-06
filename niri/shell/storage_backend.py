"""Native storage (lsblk/udisksctl), USB/PCI hardware inventory, and CUPS probe."""
from __future__ import annotations

import json
import os
from pathlib import Path
import re
import shutil
import subprocess

import _sys_common
from i18n import tr
import io_utils

_DEV_PATH_RE = re.compile(r"^/dev/(?:[A-Za-z0-9][A-Za-z0-9._-]{0,63})(?:/[A-Za-z0-9][A-Za-z0-9._-]{0,63}){0,2}$")
_ENABLED_STATES = frozenset({"enabled", "enabled-runtime", "static"})


def _env() -> dict[str, str]:
    return io_utils.c_utf8_env()


def _decode_mount_field(raw: str) -> str:
    return _sys_common.decode_octal_escapes(raw)


def _validate_dev_path(dev_path: str) -> str:
    if (
        not isinstance(dev_path, str)
        or len(dev_path) > 256
        or ".." in dev_path
        or not _DEV_PATH_RE.fullmatch(dev_path)
    ):
        raise ValueError(tr("Invalid block device path", "无效的块设备路径"))
    return dev_path


def _capture(argv: list[str], *, timeout: int = 8) -> str | None:
    if not shutil.which(argv[0]):
        return None
    try:
        res = subprocess.run(argv, capture_output=True, text=True, env=_env(), timeout=timeout)
        return res.stdout if res.returncode == 0 else None
    except (OSError, subprocess.SubprocessError):
        return None


def _systemctl_state(action: str, unit: str) -> str:
    if not shutil.which("systemctl"):
        return ""
    try:
        res = subprocess.run(
            ["systemctl", action, unit],
            capture_output=True, text=True, env=_env(), timeout=4,
        )
        return (res.stdout or "").strip().lower()
    except (OSError, subprocess.SubprocessError):
        return ""


_DEFAULT_SYSTEMCTL_STATE = _systemctl_state


def _batch_unit_states(units: tuple[str, ...]) -> dict[str, dict[str, str]]:
    if not units or not shutil.which("systemctl"):
        return {}
    try:
        res = subprocess.run(
            ["systemctl", "show", "-p", "Id,ActiveState,UnitFileState", "--", *units],
            capture_output=True, text=True, env=_env(), timeout=4,
        )
        if res.returncode != 0:
            return {}
    except (OSError, subprocess.SubprocessError):
        return {}
    return _sys_common.parse_systemctl_show(res.stdout)


def _extract_mountpoints(node: dict) -> list[str]:
    raw = node.get("mountpoints")
    if isinstance(raw, list):
        return [str(m) for m in raw if isinstance(m, str) and m.strip()]
    single = node.get("mountpoint")
    if isinstance(single, str) and single.strip():
        return [single]
    return []


def _collect_partitions(nodes: list[dict], *, removable: bool) -> list[dict]:
    """Recursively flatten partitions, LUKS ``crypt`` mappers, and LVM logical volumes."""
    out: list[dict] = []
    for node in nodes or []:
        mps = _extract_mountpoints(node)
        children = node.get("children") or []
        if children and not mps:
            out.extend(_collect_partitions(children, removable=removable))
            continue
        real_mps = [m for m in mps if m.startswith("/")]
        mp = "/" if "/" in real_mps else next(
            (m for m in real_mps if os.path.isdir(m)),
            real_mps[0] if real_mps else (mps[0] if mps else ""),
        )
        used = total = percent = None
        if mp and mp.startswith("/") and os.path.isdir(mp):
            try:
                usage = shutil.disk_usage(mp)
                used, total = usage.used, usage.total
                percent = round((used / total) * 100, 1) if total > 0 else 0.0
            except OSError:
                pass
        out.append({
            "name": node.get("name", ""),
            "path": node.get("path") or f"/dev/{node.get('name', '')}",
            "size": _sys_common.safe_int(node.get("size"), 0),
            "type": node.get("type") or "",
            "fstype": node.get("fstype") or "",
            "mountpoint": mp,
            "mountpoints": mps,
            "label": node.get("label") or "",
            "used": used, "total": total, "percent": percent,
            "removable": removable,
        })
        if children:
            out.extend(_collect_partitions(children, removable=removable))
    return out


def read_disks() -> list[dict]:
    """List physical disks and their nested partitions/crypt/LVM volumes with mountpoints."""
    raw = _capture(["lsblk", "-J", "-b", "-o", "NAME,PATH,SIZE,TYPE,FSTYPE,MOUNTPOINTS,LABEL,MODEL,RM,TRAN,HOTPLUG"])
    if not raw:
        return []
    try:
        data = json.loads(raw)
    except ValueError:
        return []
    disks = []
    for dev in data.get("blockdevices") or []:
        if dev.get("type") != "disk":
            continue
        if str(dev.get("name", "")).startswith(("loop", "zram", "ram")):
            continue
        removable = bool(dev.get("rm") or dev.get("hotplug"))
        children = _collect_partitions(dev.get("children") or [], removable=removable)
        if not children and (_extract_mountpoints(dev) or dev.get("fstype")):
            children = _collect_partitions([dev], removable=removable)
        disks.append({
            "name": dev.get("name", ""),
            "path": dev.get("path") or f"/dev/{dev.get('name', '')}",
            "model": (dev.get("model") or dev.get("name") or "").strip(),
            "size": _sys_common.safe_int(dev.get("size"), 0),
            "tran": (dev.get("tran") or "").upper(),
            "removable": removable,
            "partitions": children,
        })
    return disks


def mount_partition(dev_path: str) -> str:
    clean_dev = _validate_dev_path(dev_path)
    if not shutil.which("udisksctl"):
        raise RuntimeError(tr("udisksctl is not installed", "未安装 udisksctl"))
    try:
        res = subprocess.run(["udisksctl", "mount", "-b", clean_dev], capture_output=True, text=True, env=_env(), timeout=15)
    except (OSError, subprocess.SubprocessError) as err:
        raise RuntimeError(str(err)) from err
    if res.returncode != 0:
        raise RuntimeError((res.stderr or res.stdout).strip() or tr("Mount failed", "挂载失败"))
    return res.stdout.strip()


def unmount_partition(dev_path: str, *, power_off: bool = False) -> str:
    clean_dev = _validate_dev_path(dev_path)
    if not shutil.which("udisksctl"):
        raise RuntimeError(tr("udisksctl is not installed", "未安装 udisksctl"))
    try:
        res = subprocess.run(["udisksctl", "unmount", "-b", clean_dev], capture_output=True, text=True, env=_env(), timeout=15)
    except (OSError, subprocess.SubprocessError) as err:
        raise RuntimeError(str(err)) from err
    if res.returncode != 0:
        raise RuntimeError((res.stderr or res.stdout).strip() or tr("Unmount failed", "卸载失败"))
    if power_off:
        try:
            po = subprocess.run(["udisksctl", "power-off", "-b", clean_dev], capture_output=True, text=True, env=_env(), timeout=10)
        except (OSError, subprocess.SubprocessError) as err:
            raise RuntimeError(tr("Unmounted, but power-off failed: ", "已卸载，但安全断电失败：") + str(err)) from err
        if po.returncode != 0:
            detail = (po.stderr or po.stdout).strip()
            raise RuntimeError(tr("Unmounted, but power-off failed: ", "已卸载，但安全断电失败：") + (detail or "exit " + str(po.returncode)))
    return res.stdout.strip()


def read_usb_devices() -> list[dict]:
    """Read connected USB devices straight from sysfs without external commands."""
    root = Path("/sys/bus/usb/devices")
    if not root.is_dir():
        return []
    items = []
    seen = set()
    try:
        entries = sorted(root.iterdir())
    except OSError:
        return []
    for entry in entries:
        # Skip interface sub-entries (e.g. 1-2:1.0) while preserving distinct identical devices (e.g. 1-2 vs 1-3).
        if ":" in entry.name:
            continue
        prod_file = entry / "product"
        if not prod_file.is_file():
            continue
        try:
            product = prod_file.read_text(errors="ignore").strip()
            vendor = (entry / "manufacturer").read_text(errors="ignore").strip() if (entry / "manufacturer").is_file() else ""
            vid = (entry / "idVendor").read_text(errors="ignore").strip() if (entry / "idVendor").is_file() else ""
            pid = (entry / "idProduct").read_text(errors="ignore").strip() if (entry / "idProduct").is_file() else ""
        except OSError:
            continue
        if not product or "root hub" in product.lower():
            continue
        key = entry.name
        if key in seen:
            continue
        seen.add(key)
        items.append({"name": product, "vendor": vendor, "id": f"{vid}:{pid}" if vid and pid else "", "bus_id": entry.name})
    return items[:24]


def read_pci_summary() -> list[dict]:
    import shlex
    raw = _capture(["lspci", "-mm"])
    if not raw:
        return []
    interesting = ("vga", "3d", "display", "audio", "network", "ethernet", "nvme")
    devices = []
    for line in raw.splitlines():
        try:
            parts = shlex.split(line)
        except ValueError:
            continue
        if len(parts) < 4:
            continue
        cls = parts[1]
        if any(tag in cls.lower() for tag in interesting):
            devices.append({"class": cls, "vendor": parts[2], "name": parts[3]})
    return devices[:16]


def read_trim_state(*, mounts_path: Path | None = None, _unit_states: dict[str, dict[str, str]] | None = None) -> dict:
    """Inspect ``/proc/mounts`` for Btrfs ``discard=async`` alongside ``fstrim.timer`` status."""
    target = Path(mounts_path) if mounts_path is not None else Path("/proc/mounts")
    async_mounts: list[str] = []
    async_devices: set[str] = set()
    try:
        for line in target.read_text(encoding="utf-8", errors="replace").splitlines():
            parts = line.split()
            if len(parts) < 4:
                continue
            dev, mp, fstype, opts = _decode_mount_field(parts[0]), _decode_mount_field(parts[1]), parts[2], parts[3]
            if fstype == "btrfs" and "discard=async" in opts.split(","):
                async_mounts.append(mp)
                async_devices.add(dev)
    except OSError:
        pass
    if _systemctl_state is _DEFAULT_SYSTEMCTL_STATE:
        info = (_unit_states if _unit_states is not None else _batch_unit_states(("fstrim.timer",))).get("fstrim.timer") or {}
        fstrim_active = info.get("ActiveState", "").lower() == "active"
        fstrim_enabled = info.get("UnitFileState", "").lower() in _ENABLED_STATES
    else:
        fstrim_active = _systemctl_state("is-active", "fstrim.timer") == "active"
        fstrim_enabled = _systemctl_state("is-enabled", "fstrim.timer") in _ENABLED_STATES
    return {
        "btrfs_discard_async": bool(async_mounts),
        "btrfs_async_mounts": async_mounts,
        "btrfs_async_devices": sorted(async_devices),
        "fstrim_timer_active": fstrim_active,
        "fstrim_timer_enabled": fstrim_enabled,
    }


def read_printers(*, _unit_states: dict[str, dict[str, str]] | None = None) -> dict:
    cups_installed = bool(shutil.which("lpstat") or shutil.which("cupsd"))
    if not cups_installed:
        return {
            "available": False,
            "running": False,
            "socket_active": False,
            "service_active": False,
            "printers": [],
        }
    socket_active = False
    service_active = False
    if shutil.which("systemctl"):
        if _systemctl_state is _DEFAULT_SYSTEMCTL_STATE:
            table = _unit_states if _unit_states is not None else _batch_unit_states(("cups.socket", "cups.service"))
            socket_active = (table.get("cups.socket") or {}).get("ActiveState", "").lower() == "active"
            service_active = (table.get("cups.service") or {}).get("ActiveState", "").lower() == "active"
        else:
            socket_active = _systemctl_state("is-active", "cups.socket") == "active"
            service_active = _systemctl_state("is-active", "cups.service") == "active"
        running = socket_active or service_active
        if not running:
            return {
                "available": True,
                "running": False,
                "socket_active": False,
                "service_active": False,
                "printers": [],
            }
    else:
        running = True
    printers: list[str] = []
    if shutil.which("lpstat"):
        out = _capture(["lpstat", "-p"])
        if out is not None:
            printers = [line.strip() for line in out.splitlines() if line.strip().startswith("printer ")]
        elif not shutil.which("systemctl"):
            running = False
    return {
        "available": True,
        "running": running,
        "socket_active": socket_active,
        "service_active": service_active,
        "printers": printers,
    }


def read_state() -> dict:
    unit_states = (
        _batch_unit_states(("fstrim.timer", "cups.socket", "cups.service"))
        if _systemctl_state is _DEFAULT_SYSTEMCTL_STATE
        else None
    )
    return {
        "disks": read_disks(),
        "usb": read_usb_devices(),
        "pci": read_pci_summary(),
        "printers": read_printers(_unit_states=unit_states),
        "trim": read_trim_state(_unit_states=unit_states),
        "udisks_available": bool(shutil.which("udisksctl")),
    }
