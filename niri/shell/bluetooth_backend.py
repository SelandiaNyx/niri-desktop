"""Pure BlueZ D-Bus backend (zero bluetoothctl dependency): rfkill, scan, pair, connect, battery."""
from __future__ import annotations

import logging
import math
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import time

import gi
gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib

from i18n import tr
import io_utils

_LOG = logging.getLogger(__name__)
_BLUEZ_PATH_RE = re.compile(r"^/org/bluez/[A-Za-z0-9_]+(?:/[A-Za-z0-9_]+)*$")
_RFKILL_HEADER_RE = re.compile(r"^(\d+):\s+([^:]+):\s+(.+?)\s*$")

# Linux <linux/rfkill.h> UAPI constants (bluetooth ONLY — never ALL or WLAN).
_RFKILL_TYPE_BLUETOOTH = 2
_RFKILL_OP_CHANGE_ALL = 3
_RFKILL_EVENT_STRUCT = struct.Struct("=IBBBB")

_SYS_RFKILL = Path("/sys/class/rfkill")
_DEV_RFKILL = Path("/dev/rfkill")

_UNBLOCK_WAIT_SECONDS = 3.0
_RETRY_WAIT_SECONDS = 1.5
_VERIFY_WAIT_SECONDS = 1.5
_POLL_INTERVAL_SECONDS = 0.1

_UNVERIFIABLE = object()

_TRANSIENT_POWER_MARKERS = (
    "failed (0x03)",
    "org.bluez.error.failed",
    "org.bluez.error.notready",
    "org.bluez.error.inprogress",
    "org.bluez.error.busy",
    "org.bluez.error.blocked",
    "blocked through rfkill",
    "rfkill",
    "unknownobject",
    "not ready",
    "failed to set mode",
    "operation failed",
)


def _hard_block_message() -> str:
    return tr(
        "Bluetooth is blocked by a hardware kill switch (rfkill hard block). Disable the physical switch or BIOS/UEFI lock first.",
        "蓝牙已被硬件开关锁定（rfkill 硬禁用），请先关闭机身物理无线开关或 BIOS/UEFI 锁定。",
    )


def _soft_block_message(detail: str = "") -> str:
    base = tr(
        "Bluetooth is soft-blocked (rfkill) and could not be unblocked automatically.",
        "蓝牙处于软件禁用状态（rfkill 软禁用），且未能自动解除。",
    )
    return f"{base} ({detail})" if detail else base


def _select_rfkill_entries(entries: list[dict], adapter_name: str | None) -> list[dict]:
    if not entries:
        return []
    if not adapter_name:
        return list(entries)
    exact = [e for e in entries if e["name"] == adapter_name]
    platform = [e for e in entries if not str(e["name"]).startswith("hci")]
    if exact:
        seen = {id(e) for e in exact}
        return exact + [e for e in platform if id(e) not in seen]
    return list(entries)


def _summarize_rfkill(entries: list[dict], adapter_name: str | None = None) -> dict:
    selected = _select_rfkill_entries(entries, adapter_name)
    soft = any(bool(e["soft_blocked"]) for e in selected)
    hard = any(bool(e["hard_blocked"]) for e in selected)
    return {
        "present": bool(selected),
        "soft_blocked": soft,
        "hard_blocked": hard,
        "blocked": soft or hard,
        "entries": selected,
    }


def _read_rfkill_sysfs(sys_root: Path) -> list[dict]:
    entries: list[dict] = []
    try:
        if not sys_root.is_dir():
            return entries
        dirs = sorted(sys_root.iterdir(), key=lambda p: p.name)
    except OSError:
        return entries
    for entry in dirs:
        if not entry.name.startswith("rfkill"):
            continue
        try:
            rtype = (entry / "type").read_text(encoding="utf-8", errors="replace").strip().lower()
            if rtype != "bluetooth":
                continue
            name = (entry / "name").read_text(encoding="utf-8", errors="replace").strip()
            soft_raw = (entry / "soft").read_text(encoding="utf-8", errors="replace").strip()
            hard_raw = (entry / "hard").read_text(encoding="utf-8", errors="replace").strip()
        except OSError:
            continue
        suffix = entry.name[len("rfkill"):]
        idx = int(suffix) if suffix.isdigit() else None
        entries.append({
            "index": idx,
            "name": name or entry.name,
            "soft_blocked": soft_raw == "1",
            "hard_blocked": hard_raw == "1",
        })
    return entries


def _parse_rfkill_list(output: str) -> list[dict]:
    entries: list[dict] = []
    current: dict | None = None
    for raw_line in (output or "").splitlines():
        header = _RFKILL_HEADER_RE.match(raw_line)
        if header:
            if current is not None:
                entries.append(current)
            idx_s, name, kind = header.groups()
            if kind.strip().lower() == "bluetooth":
                current = {
                    "index": int(idx_s),
                    "name": name.strip(),
                    "soft_blocked": False,
                    "hard_blocked": False,
                }
            else:
                current = None
            continue
        if current is None:
            continue
        lower = raw_line.strip().lower()
        if lower.startswith("soft blocked:"):
            current["soft_blocked"] = lower.split(":", 1)[1].strip() == "yes"
        elif lower.startswith("hard blocked:"):
            current["hard_blocked"] = lower.split(":", 1)[1].strip() == "yes"
    if current is not None:
        entries.append(current)
    return entries


def _read_rfkill_all(*, sys_root: Path | None = None) -> list[dict]:
    root = _SYS_RFKILL if sys_root is None else Path(sys_root)
    entries = _read_rfkill_sysfs(root)
    if entries or sys_root is not None:
        return entries
    if shutil.which("rfkill"):
        try:
            res = subprocess.run(
                ["rfkill", "list", "bluetooth"],
                capture_output=True,
                text=True,
                env=io_utils.c_utf8_env(),
                timeout=3,
            )
            if res.returncode == 0:
                return _parse_rfkill_list(res.stdout)
        except (OSError, subprocess.SubprocessError) as err:
            _LOG.debug("rfkill list bluetooth failed: %s", err)
    return []


def read_rfkill_state(*, adapter_name: str | None = None, sys_root: Path | None = None) -> dict:
    """Read Bluetooth-only rfkill soft/hard block state via sysfs with CLI fallback."""
    entries = _read_rfkill_all(sys_root=sys_root)
    return _summarize_rfkill(entries, adapter_name=adapter_name)


def _unblock_rfkill_dev(*, dev_path: Path = _DEV_RFKILL) -> tuple[bool, str]:
    """Unblock ONLY Bluetooth via Linux /dev/rfkill UAPI (never WLAN or ALL)."""
    payload = _RFKILL_EVENT_STRUCT.pack(0, _RFKILL_TYPE_BLUETOOTH, _RFKILL_OP_CHANGE_ALL, 0, 0)
    fd = -1
    try:
        fd = os.open(str(dev_path), os.O_WRONLY | os.O_NONBLOCK)
        written = os.write(fd, payload)
        if written != len(payload):
            return False, f"short write to {dev_path} ({written}/{len(payload)})"
        return True, ""
    except OSError as err:
        return False, err.strerror or str(err)
    finally:
        if fd >= 0:
            try:
                os.close(fd)
            except OSError:
                pass


def unblock_bluetooth_rfkill(
    *,
    adapter_name: str | None = None,
    sys_root: Path | None = None,
    dev_path: Path | None = None,
) -> None:
    """Soft-unblock ONLY Bluetooth via `rfkill unblock bluetooth` or `/dev/rfkill` fallback."""
    rf = read_rfkill_state(adapter_name=adapter_name, sys_root=sys_root)
    if rf["hard_blocked"]:
        raise RuntimeError(_hard_block_message())

    errors: list[str] = []
    if shutil.which("rfkill"):
        try:
            res = subprocess.run(
                ["rfkill", "unblock", "bluetooth"],
                capture_output=True,
                text=True,
                env=io_utils.c_utf8_env(),
                timeout=5,
            )
            if res.returncode == 0:
                return
            detail = (res.stderr or res.stdout).strip()
            errors.append(detail or f"rfkill exited {res.returncode}")
        except (OSError, subprocess.SubprocessError) as err:
            errors.append(str(err))

    target_dev = _DEV_RFKILL if dev_path is None else Path(dev_path)
    ok, dev_err = _unblock_rfkill_dev(dev_path=target_dev)
    if ok:
        return
    if dev_err:
        errors.append(f"{target_dev}: {dev_err}")
    raise RuntimeError(_soft_block_message("; ".join(errors)))


def _is_transient_power_error(err: Exception) -> bool:
    msg = str(err).lower()
    return any(marker in msg for marker in _TRANSIENT_POWER_MARKERS)


def _sync_airplane_state(powered: bool) -> None:
    try:
        import network_backend
        network_backend.sync_airplane_for_bluetooth(bool(powered))
    except Exception as err:
        _LOG.debug("airplane sync after Bluetooth power=%s skipped: %s", powered, err)


def _validate_bluez_path(path: str) -> str:
    if not isinstance(path, str) or len(path) > 256 or not _BLUEZ_PATH_RE.fullmatch(path):
        raise ValueError(tr("Invalid BlueZ object path", "无效的蓝牙 D-Bus 对象路径"))
    return path


def _bus():
    return Gio.bus_get_sync(Gio.BusType.SYSTEM, None)


def _safe_rssi_sort(value: object) -> float:
    if isinstance(value, (int, float)) and not isinstance(value, bool):
        num = float(value)
        if math.isfinite(num):
            return -num
    return 999.0


def _safe_battery_pct(batt: dict) -> int | None:
    if "Percentage" not in batt:
        return None
    raw = batt["Percentage"]
    if isinstance(raw, bool):
        return None
    try:
        return max(0, min(100, int(raw)))
    except (TypeError, ValueError):
        return None


def _call(path: str, interface: str, method: str, params=None, *, timeout_ms: int = 12000):
    clean_path = _validate_bluez_path(path)
    try:
        return _bus().call_sync(
            "org.bluez", clean_path, interface, method,
            params, None, Gio.DBusCallFlags.NONE, timeout_ms, None,
        )
    except GLib.Error as error:
        raise RuntimeError(error.message or str(error)) from error


def _set_prop(path: str, interface: str, prop: str, variant: GLib.Variant):
    _call(path, "org.freedesktop.DBus.Properties", "Set",
          GLib.Variant("(ssv)", (interface, prop, variant)), timeout_ms=8000)


def _get_adapter_props(adapter_path: str, *, timeout_ms: int = 2500):
    """Fetch ``org.bluez.Adapter1`` properties; returns dict, None on GLib.Error, or _UNVERIFIABLE."""
    clean_path = _validate_bluez_path(adapter_path)
    try:
        res = _bus().call_sync(
            "org.bluez",
            clean_path,
            "org.freedesktop.DBus.Properties",
            "GetAll",
            GLib.Variant("(s)", ("org.bluez.Adapter1",)),
            GLib.VariantType.new("(a{sv})"),
            Gio.DBusCallFlags.NO_AUTO_START,
            timeout_ms,
            None,
        )
    except GLib.Error:
        return None
    if res is None or not hasattr(res, "unpack"):
        return _UNVERIFIABLE
    unpacked = res.unpack()
    if isinstance(unpacked, tuple) and unpacked and isinstance(unpacked[0], dict):
        return unpacked[0]
    return _UNVERIFIABLE


def _discover_adapter_path(*, preferred: str | None = None) -> str | None:
    st = read_state()
    adapter = st.get("adapter")
    if isinstance(adapter, dict) and adapter.get("path"):
        return str(adapter["path"])
    if preferred:
        props = _get_adapter_props(preferred, timeout_ms=1500)
        if isinstance(props, dict):
            return preferred
    return None


def _wait_for_adapter_ready(
    adapter_path: str,
    adapter_name: str,
    *,
    timeout_s: float,
) -> tuple[str, dict | None]:
    """Poll briefly after rfkill unblock for rfkill release and BlueZ HCI bring-up."""
    active_path = adapter_path
    active_name = adapter_name
    deadline = time.monotonic() + max(0.0, float(timeout_s))
    last_props: dict | None = None
    while True:
        rf = read_rfkill_state(adapter_name=active_name)
        if rf["hard_blocked"]:
            raise RuntimeError(_hard_block_message())
        if not rf["soft_blocked"]:
            props = _get_adapter_props(active_path, timeout_ms=1500)
            if props is _UNVERIFIABLE:
                return active_path, None
            if props is None:
                found = _discover_adapter_path(preferred=active_path)
                if found:
                    active_path = _validate_bluez_path(found)
                    active_name = active_path.rsplit("/", 1)[-1]
                    props = _get_adapter_props(active_path, timeout_ms=1500)
                    if props is _UNVERIFIABLE:
                        return active_path, None
            if isinstance(props, dict):
                last_props = props
                if bool(props.get("Powered", False)):
                    return active_path, props
                if str(props.get("PowerState") or "") != "off-blocked":
                    return active_path, props
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return active_path, last_props
        time.sleep(min(_POLL_INTERVAL_SECONDS, remaining))


def _wait_for_adapter_path(*, timeout_s: float) -> str | None:
    deadline = time.monotonic() + max(0.0, float(timeout_s))
    while True:
        rf = read_rfkill_state()
        if rf["hard_blocked"]:
            raise RuntimeError(_hard_block_message())
        found = _discover_adapter_path()
        if found and not rf["soft_blocked"]:
            return found
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return found
        time.sleep(min(_POLL_INTERVAL_SECONDS, remaining))


def _verify_powered_on(adapter_path: str, *, timeout_s: float) -> None:
    adapter_name = adapter_path.rsplit("/", 1)[-1]
    deadline = time.monotonic() + max(0.0, float(timeout_s))
    while True:
        props = _get_adapter_props(adapter_path, timeout_ms=1500)
        if props is _UNVERIFIABLE:
            return
        if isinstance(props, dict):
            if "Powered" not in props or bool(props["Powered"]):
                return
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            rf_final = read_rfkill_state(adapter_name=adapter_name)
            if rf_final["hard_blocked"]:
                raise RuntimeError(_hard_block_message())
            if rf_final["soft_blocked"]:
                raise RuntimeError(_soft_block_message())
            if props is None:
                raise RuntimeError(tr(
                    "Bluetooth adapter became unavailable while powering on.",
                    "开启蓝牙时适配器暂时不可用。",
                ))
            raise RuntimeError(tr(
                "Bluetooth adapter did not stay powered on (Powered remained false).",
                "蓝牙适配器未能成功开启电源（状态仍为关闭）。",
            ))
        time.sleep(min(_POLL_INTERVAL_SECONDS, remaining))


def read_state() -> dict:
    """Read BlueZ adapter(s), rfkill block state, paired/connected/discovered devices, and battery levels."""
    rf_entries = _read_rfkill_all()
    rf_global = _summarize_rfkill(rf_entries)
    try:
        res = _bus().call_sync(
            "org.bluez", "/", "org.freedesktop.DBus.ObjectManager",
            "GetManagedObjects", None, GLib.VariantType.new("(a{oa{sa{sv}}})"),
            Gio.DBusCallFlags.NO_AUTO_START, 3000, None,
        )
        objects = res.unpack()[0]
    except GLib.Error as error:
        raw_err = error.message or str(error)
        lower_err = raw_err.lower()
        if "serviceunknown" in lower_err or "namehasnoowner" in lower_err or "not provided by any .service" in lower_err:
            err_msg = tr(
                "Bluetooth service (bluetooth.service) is not running.",
                "蓝牙服务（bluetooth.service）未运行。",
            )
        else:
            err_msg = raw_err
        return {
            "available": False,
            "error": err_msg,
            "adapter": None,
            "devices": [],
            "rfkill": rf_global,
        }

    adapters = []
    devices = []
    for path, ifaces in objects.items():
        adapter = ifaces.get("org.bluez.Adapter1")
        if adapter is not None:
            adapter_name = path.rsplit("/", 1)[-1]
            adapter_rf = _summarize_rfkill(rf_entries, adapter_name=adapter_name)
            power_state = str(adapter.get("PowerState") or "")
            hard_blocked = bool(adapter_rf["hard_blocked"])
            soft_blocked = bool(adapter_rf["soft_blocked"]) or (
                power_state == "off-blocked" and not hard_blocked and not adapter_rf["present"]
            )
            adapters.append({
                "path": path,
                "name": str(adapter.get("Alias") or adapter.get("Name") or path),
                "address": str(adapter.get("Address") or ""),
                "powered": bool(adapter.get("Powered", False)),
                "power_state": power_state,
                "soft_blocked": soft_blocked,
                "hard_blocked": hard_blocked,
                "blocked": hard_blocked or soft_blocked or power_state == "off-blocked",
                "discovering": bool(adapter.get("Discovering", False)),
                "discoverable": bool(adapter.get("Discoverable", False)),
                "discoverable_timeout": adapter.get("DiscoverableTimeout"),
            })
        dev = ifaces.get("org.bluez.Device1")
        if dev is not None:
            batt = ifaces.get("org.bluez.Battery1") or {}
            name = str(dev.get("Alias") or dev.get("Name") or dev.get("Address") or "").strip()
            if not name:
                continue
            devices.append({
                "path": path,
                "adapter": str(dev.get("Adapter") or ""),
                "address": str(dev.get("Address") or ""),
                "name": name,
                "icon": str(dev.get("Icon") or "bluetooth-active"),
                "paired": bool(dev.get("Paired", False)),
                "connected": bool(dev.get("Connected", False)),
                "trusted": bool(dev.get("Trusted", False)),
                "rssi": dev.get("RSSI"),
                "battery": _safe_battery_pct(batt),
            })

    adapters.sort(key=lambda a: (not a["powered"], a["path"]))
    primary = adapters[0] if adapters else None
    if primary:
        devices = [d for d in devices if not d["adapter"] or d["adapter"] == primary["path"]]
    devices.sort(key=lambda d: (
        not d["connected"],
        not d["paired"],
        _safe_rssi_sort(d["rssi"]),
        d["name"].casefold(),
    ))
    return {
        "available": primary is not None,
        "error": "",
        "adapter": primary,
        "devices": devices,
        "rfkill": rf_global,
    }


def set_power(adapter_path: str, powered: bool) -> None:
    """Power a BlueZ adapter on or off, auto-unblocking Bluetooth-only rfkill when enabling."""
    clean_path = _validate_bluez_path(adapter_path)
    target = bool(powered)
    if not target:
        _set_prop(clean_path, "org.bluez.Adapter1", "Powered", GLib.Variant("b", False))
        _sync_airplane_state(False)
        return

    active_path = clean_path
    adapter_name = active_path.rsplit("/", 1)[-1]
    rf = read_rfkill_state(adapter_name=adapter_name)
    if rf["hard_blocked"]:
        raise RuntimeError(_hard_block_message())

    unblocked = False
    if rf["soft_blocked"]:
        unblock_bluetooth_rfkill(adapter_name=adapter_name)
        unblocked = True
        active_path, props = _wait_for_adapter_ready(
            active_path, adapter_name, timeout_s=_UNBLOCK_WAIT_SECONDS,
        )
        adapter_name = active_path.rsplit("/", 1)[-1]
        rf_after = read_rfkill_state(adapter_name=adapter_name)
        if rf_after["hard_blocked"]:
            raise RuntimeError(_hard_block_message())
        if rf_after["soft_blocked"]:
            raise RuntimeError(_soft_block_message())
        if isinstance(props, dict) and bool(props.get("Powered", False)):
            _sync_airplane_state(True)
            return

    try:
        _set_prop(active_path, "org.bluez.Adapter1", "Powered", GLib.Variant("b", True))
    except RuntimeError as first_err:
        rf_now = read_rfkill_state(adapter_name=adapter_name)
        if rf_now["hard_blocked"]:
            raise RuntimeError(_hard_block_message()) from first_err
        if not _is_transient_power_error(first_err):
            raise
        if not unblocked:
            cur_props = _get_adapter_props(active_path, timeout_ms=1500)
            lower_err = str(first_err).lower()
            if (
                rf_now["soft_blocked"]
                or (isinstance(cur_props, dict) and str(cur_props.get("PowerState") or "") == "off-blocked")
                or "blocked" in lower_err
                or "rfkill" in lower_err
            ):
                unblock_bluetooth_rfkill(adapter_name=adapter_name)
                unblocked = True
        if _RETRY_WAIT_SECONDS > 0:
            time.sleep(min(0.25, _RETRY_WAIT_SECONDS))
        active_path, props = _wait_for_adapter_ready(
            active_path, adapter_name, timeout_s=_RETRY_WAIT_SECONDS,
        )
        adapter_name = active_path.rsplit("/", 1)[-1]
        if isinstance(props, dict) and bool(props.get("Powered", False)):
            _sync_airplane_state(True)
            return
        rf_retry = read_rfkill_state(adapter_name=adapter_name)
        if rf_retry["hard_blocked"]:
            raise RuntimeError(_hard_block_message()) from first_err
        if rf_retry["soft_blocked"]:
            raise RuntimeError(_soft_block_message(str(first_err))) from first_err
        try:
            _set_prop(active_path, "org.bluez.Adapter1", "Powered", GLib.Variant("b", True))
        except RuntimeError as retry_err:
            rf_end = read_rfkill_state(adapter_name=adapter_name)
            if rf_end["hard_blocked"]:
                raise RuntimeError(_hard_block_message()) from retry_err
            if rf_end["soft_blocked"]:
                raise RuntimeError(_soft_block_message(str(retry_err))) from retry_err
            raise RuntimeError(tr(
                f"Failed to power on Bluetooth adapter: {retry_err}",
                f"无法开启蓝牙适配器电源：{retry_err}",
            )) from retry_err

    _verify_powered_on(active_path, timeout_s=_VERIFY_WAIT_SECONDS)
    _sync_airplane_state(True)


def enable_bluetooth(*, adapter_path: str | None = None) -> str:
    """Unblock Bluetooth-only rfkill if needed, wait for an adapter, and power it on."""
    if adapter_path is not None:
        clean = _validate_bluez_path(adapter_path)
        set_power(clean, True)
        return clean
    rf = read_rfkill_state()
    if rf["hard_blocked"]:
        raise RuntimeError(_hard_block_message())
    if rf["soft_blocked"]:
        unblock_bluetooth_rfkill()
    path = _wait_for_adapter_path(timeout_s=_UNBLOCK_WAIT_SECONDS)
    if not path:
        rf_after = read_rfkill_state()
        if rf_after["hard_blocked"]:
            raise RuntimeError(_hard_block_message())
        if rf_after["soft_blocked"]:
            raise RuntimeError(_soft_block_message())
        raise RuntimeError(tr("No Bluetooth adapter detected.", "未检测到蓝牙适配器。"))
    set_power(path, True)
    return path


def set_discovery(adapter_path: str, active: bool) -> None:
    try:
        _call(adapter_path, "org.bluez.Adapter1", "StartDiscovery" if active else "StopDiscovery", timeout_ms=5000)
    except RuntimeError as err:
        # Ignore benign "already in progress" / "no discovery started" states.
        msg = str(err).lower()
        if "in progress" in msg or "no discovery" in msg:
            return
        raise


def pair_device(device_path: str) -> None:
    _call(device_path, "org.bluez.Device1", "Pair", timeout_ms=25000)


def connect_device(device_path: str, connect: bool) -> None:
    _call(device_path, "org.bluez.Device1", "Connect" if connect else "Disconnect", timeout_ms=15000)


def set_trusted(device_path: str, trusted: bool) -> None:
    _set_prop(device_path, "org.bluez.Device1", "Trusted", GLib.Variant("b", bool(trusted)))


def remove_device(adapter_path: str, device_path: str) -> None:
    clean_adapter = _validate_bluez_path(adapter_path)
    clean_device = _validate_bluez_path(device_path)
    _call(clean_adapter, "org.bluez.Adapter1", "RemoveDevice", GLib.Variant("(o)", (clean_device,)), timeout_ms=10000)
