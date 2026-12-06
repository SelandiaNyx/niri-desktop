"""Niri/Arch hardware brightness via Linux backlight and monitor DDC/CI.

Run read_state/set_percent off the GTK thread: DDC communication can be slow.
DRM connector links select the exact I²C bus; enumeration display numbers are
deliberately not used because they can change when a monitor is unplugged.
"""
from __future__ import annotations

import argparse
from contextlib import contextmanager
import copy
import hashlib
import json
import math
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import threading
import time

if str(Path(__file__).resolve().parent) not in sys.path:
    sys.path.insert(0, str(Path(__file__).resolve().parent))
from i18n import tr
import io_utils


SYSFS = Path("/sys")
DEVICES = Path("/dev")
READ_INTERVAL = 15
FAILED_INTERVAL = 30
COMMAND_TIMEOUT = 6
_STEP_REUSE_WINDOW = 2.0
_lock = threading.RLock()
_cache = {}
_VCP_RE = re.compile(r"^VCP\s+10\s+C\s+(\d+)\s+(\d+)\s*$", re.MULTILINE)
_CARD_PREFIX_RE = re.compile(r"^card\d+-")
_I2C_BUS_RE = re.compile(r"i2c-(\d+)")


@contextmanager
def ddc_lock(timeout: float = 10.0):
    """Serialize DDC/CI I²C operations both within this process and across helper processes."""
    with _lock:
        lock_path = io_utils.xdg_runtime_dir() / "selandia-ddc.lock"
        try:
            cm = io_utils.reentrant_file_lock(lock_path, timeout=timeout)
        except OSError:
            cm = None
        if cm is None:
            yield
            return
        try:
            with cm:
                yield
        except TimeoutError as error:
            raise RuntimeError(tr("Brightness request timed out waiting for DDC/CI lock", "等待显示器 DDC/CI 总线锁超时")) from error
        except OSError:
            yield


def discover_ddc_buses() -> list[int]:
    """Return attached DDC I²C bus numbers via cheap sysfs discovery (no ddcutil I/O)."""
    if read_state is not _DEFAULT_READ_STATE:
        st = read_state()
        return [
            int(dev["bus"])
            for dev in (st.get("devices") or [])
            if dev.get("backend") == "ddc" and dev.get("bus") is not None
        ]
    return [
        int(dev["bus"])
        for dev in _discover()
        if dev.get("backend") == "ddc" and dev.get("bus") is not None
    ]


def _text(path):
    try:
        return path.read_text().strip()
    except (OSError, UnicodeError):
        return ""


def _run(arguments):
    try:
        result = subprocess.run(arguments, capture_output=True, text=True,
                                timeout=COMMAND_TIMEOUT,
                                env=io_utils.c_utf8_env())
    except subprocess.TimeoutExpired as error:
        raise RuntimeError(tr("Brightness request timed out; check monitor DDC/CI", "亮度操作超时；请检查显示器 DDC/CI")) from error
    except OSError as error:
        raise RuntimeError(tr("Brightness command unavailable: ", "亮度命令不可用: ") + str(error)) from error
    if result.returncode:
        detail = (result.stderr or result.stdout).strip()[-400:]
        raise RuntimeError(tr("Brightness request failed", "亮度操作失败") + (f": {detail}" if detail else ""))
    return result.stdout.strip()


def parse_vcp(output):
    """ddcutil --brief getvcp 10 returns decimal current and maximum values."""
    match = _VCP_RE.search(output)
    if not match:
        raise RuntimeError(tr("Brightness VCP 0x10 unavailable; enable DDC/CI in the monitor menu", "显示器未返回亮度；请在屏幕菜单启用 DDC/CI"))
    current, maximum = map(int, match.groups())
    if maximum <= 0 or current > maximum:
        raise RuntimeError(tr("Invalid monitor brightness range", "显示器返回的亮度范围无效"))
    return current, maximum


def _edid(connector):
    try:
        data = (connector / "edid").read_bytes()
    except OSError:
        data = b""
    model = ""
    if len(data) >= 128:
        for start in (54, 72, 90, 108):
            if data[start:start + 5] == b"\x00\x00\x00\xfc\x00":
                model = data[start + 5:start + 18].decode("ascii", errors="replace").strip("\x00\n \r")
                break
    return (hashlib.sha256(data).hexdigest()[:16] if data else "unknown"), model


def _discover():
    """Cheap sysfs inventory on each poll also invalidates hotplugged buses."""
    devices = []
    for backlight in sorted((SYSFS / "class/backlight").glob("*")):
        if not (backlight / "brightness").exists():
            continue
        devices.append({"id": f"backlight:{backlight.name}", "label": tr("Built-in", "内置屏幕") + f" ({backlight.name})",
                        "backend": "backlight", "output": "", "name": backlight.name,
                        "path": str(backlight), "percent": None, "available": False, "reason": ""})
    has_backlight = bool(devices)
    for connector in sorted((SYSFS / "class/drm").glob("card*-*")):
        if _text(connector / "status") != "connected":
            continue
        output = _CARD_PREFIX_RE.sub("", connector.name)
        if has_backlight and output.startswith(("eDP-", "LVDS-")):
            continue
        fingerprint, model = _edid(connector)
        try:
            bus_name = (connector / "ddc").resolve().name
        except OSError:
            bus_name = ""
        bus_match = _I2C_BUS_RE.fullmatch(bus_name)
        devices.append({"id": f"ddc:{connector.name}:{fingerprint}",
                        "label": f"{model} · {output}" if model else output,
                        "backend": "ddc", "output": output, "connector": connector.name,
                        "fingerprint": fingerprint,
                        "bus": int(bus_match.group(1)) if bus_match else None,
                        "percent": None, "available": False, "reason": ""})
    return devices


def _set_backlight_logind(name, target):
    """Set built-in backlight natively via systemd-logind D-Bus (no brightnessctl required)."""
    if SYSFS != Path("/sys"):
        raise RuntimeError("fake sysfs active; skipping host logind D-Bus")
    import gi
    gi.require_version("Gio", "2.0")
    from gi.repository import Gio, GLib
    bus = Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
    bus.call_sync(
        "org.freedesktop.login1",
        "/org/freedesktop/login1/session/auto",
        "org.freedesktop.login1.Session",
        "SetBrightness",
        GLib.Variant("(ssu)", ("backlight", str(name), int(target))),
        None,
        Gio.DBusCallFlags.NONE,
        3000,
        None,
    )


def _read_device(device):
    if device["backend"] == "backlight":
        path = Path(device["path"])
        try:
            current, maximum = int(_text(path / "brightness")), int(_text(path / "max_brightness"))
        except ValueError as error:
            raise RuntimeError(tr("Backlight brightness unavailable", "无法读取内置屏幕亮度")) from error
        if maximum <= 0 or current < 0 or current > maximum:
            raise RuntimeError(tr("Invalid backlight range", "内置背光范围无效"))
    else:
        if not shutil.which("ddcutil"):
            raise RuntimeError(tr("Install ddcutil with: ", "请安装 ddcutil：") + "./control.sh repair")
        bus = device["bus"]
        if bus is None:
            raise RuntimeError(tr("No DDC bus for this connector", "此接口未提供 DDC 总线；请检查连接线或转接器"))
        node = DEVICES / f"i2c-{bus}"
        if not node.exists():
            if not (SYSFS / "module/i2c_dev").exists():
                raise RuntimeError(tr("Load i2c-dev: ", "请加载 I²C 内核模块：") + "sudo modprobe i2c-dev")
            raise RuntimeError(f"{node}: " + tr("I²C device unavailable; check monitor connection and permissions", "I²C 设备不可访问；请检查显示器连接与设备访问权限"))
        if not os.access(node, os.R_OK | os.W_OK):
            raise RuntimeError(tr(f"No read/write access to {node}; re-login after installing ddcutil", f"无 {node} 的 I²C 读写权限；安装 ddcutil 后请重新登录以应用 udev 权限"))
        current, maximum = parse_vcp(_run(["ddcutil", "--noconfig", "--bus", str(bus), "--brief", "getvcp", "10"]))
    device.update(percent=round(current / maximum * 100), current=current, maximum=maximum,
                  available=True, reason="")
    return device


def read_state(force=False):
    """Hardware values are cached 15 s (READ_INTERVAL); failures 30 s. No brightness is changed."""
    with ddc_lock():
        now = time.monotonic()
        devices = _discover()
        active = {device["id"] for device in devices}
        for identifier in list(_cache):
            if identifier not in active:
                del _cache[identifier]
        for index, device in enumerate(devices):
            cached = _cache.get(device["id"])
            # Include bus/path in comparison: a stable connector may move buses.
            identity = (device.get("bus"), device.get("path"))
            if cached and cached[2] == identity and not force:
                interval = READ_INTERVAL if cached[1]["available"] else FAILED_INTERVAL
                if now - cached[0] < interval:
                    devices[index] = copy.deepcopy(cached[1])
                    continue
            try:
                _read_device(device)
            except RuntimeError as error:
                device.update(available=False, percent=None, reason=str(error))
            _cache[device["id"]] = (time.monotonic(), copy.deepcopy(device), identity)
        reason = "" if any(device["available"] for device in devices) else (
            "\n".join(f'{device["label"]}: {device["reason"]}' for device in devices)
            or tr("No connected brightness device", "未检测到可调亮度的屏幕"))
        return {"devices": devices, "reason": reason}


def set_percent(device_id, value):
    """Validate a currently attached device, then set verified hardware brightness."""
    if isinstance(value, bool) or not isinstance(value, (int, float)) or not math.isfinite(value) or not 0 <= value <= 100:
        raise ValueError(tr("Brightness must be 0–100%", "亮度必须在 0–100% 范围内"))
    if not isinstance(device_id, str) or not device_id:
        raise ValueError(tr("Select a brightness device", "请选择亮度设备"))
    with ddc_lock():
        devices = _discover()
        device = next((item for item in devices if item["id"] == device_id), None)
        if device is None:
            raise RuntimeError(tr("Selected display disconnected or replaced", "所选屏幕已断开或被替换，请重新选择"))
        # Read the live maximum; never assume monitors use a 0–100 VCP range.
        # Reuse a very fresh cached reading (e.g., from step()) to avoid double DDC I2C.
        identity = (device.get("bus"), device.get("path"))
        cached = _cache.get(device_id)
        if (cached and cached[2] == identity and cached[1].get("available")
                and cached[1].get("maximum") and time.monotonic() - cached[0] < _STEP_REUSE_WINDOW):
            device.update(maximum=cached[1]["maximum"], current=cached[1]["current"],
                          percent=cached[1]["percent"], available=True, reason="")
        else:
            _read_device(device)
        target = max(0, min(device["maximum"], round(value * device["maximum"] / 100)))
        if device["backend"] == "backlight":
            try:
                _set_backlight_logind(device["name"], target)
            except Exception as logind_error:
                sysfs_node = Path(device["path"]) / "brightness"
                wrote_sysfs = False
                if os.access(sysfs_node, os.W_OK):
                    try:
                        sysfs_node.write_text(f"{target}\n")
                        wrote_sysfs = True
                    except OSError:
                        wrote_sysfs = False
                if not wrote_sysfs:
                    if shutil.which("brightnessctl"):
                        _run(["brightnessctl", "--class=backlight", "--device", device["name"], "set", str(target)])
                    else:
                        raise RuntimeError(
                            tr("Built-in backlight write failed via systemd-logind: ", "无法通过 systemd-logind 调节内置背光：")
                            + str(logind_error)
                        ) from logind_error
            _read_device(device)
        else:
            # Recheck EDID/bus after the read so a hotplug cannot redirect a write.
            current = next((item for item in _discover() if item["id"] == device_id), None)
            if current is None or current["bus"] != device["bus"]:
                raise RuntimeError(tr("Display connection changed; retry", "显示器连接已变化，请重试"))
            _run(["ddcutil", "--noconfig", "--bus", str(device["bus"]), "--verify", "setvcp", "10", str(target)])
            device.update(current=target, percent=round(target / device["maximum"] * 100))
        _cache[device_id] = (time.monotonic(), copy.deepcopy(device), identity)
        return device


_DEFAULT_RUN = _run
_DEFAULT_READ_STATE = read_state


def _focused_output():
    if _run is _DEFAULT_RUN and os.environ.get("NIRI_SOCKET"):
        try:
            from niri_events import request as niri_request
            output = niri_request("FocusedOutput", timeout=2)
            return output.get("name", "") if isinstance(output, dict) else ""
        except (ImportError, OSError, RuntimeError, ValueError):
            pass
    try:
        output = json.loads(_run(["niri", "msg", "--json", "focused-output"]))
        return output.get("name", "") if isinstance(output, dict) else ""
    except (RuntimeError, ValueError):
        return ""


def step(direction, device_id=None):
    if direction not in ("up", "down"):
        raise ValueError(tr("Use up or down", "请使用 up 或 down"))
    with ddc_lock():
        discovered = _discover()
        if not discovered:
            raise RuntimeError(tr("No connected brightness device", "未检测到可调亮度的屏幕"))
        target = None
        focused = None
        if device_id:
            target = next((item for item in discovered if item["id"] == device_id), None)
            if target is None:
                raise RuntimeError(tr("Selected brightness device unavailable", "所选亮度设备不可用"))
        else:
            focused = _focused_output()
            target = next((item for item in discovered if item["output"] == focused), None)
            if target is None:
                target = next((item for item in discovered if item["backend"] == "backlight"), None)
            if target is None and len(discovered) == 1:
                target = discovered[0]
        if target is not None:
            try:
                _read_device(target)
                _cache[target["id"]] = (time.monotonic(), copy.deepcopy(target), (target.get("bus"), target.get("path")))
                device = target
            except RuntimeError as error:
                if device_id or len(discovered) == 1:
                    raise RuntimeError(f'{target["label"]}: {error}') from error
                device = None
        else:
            device = None
        if device is None:
            state = read_state(force=True)
            devices = [item for item in state["devices"] if item["available"]]
            if focused is None:
                focused = _focused_output()
            device = next((item for item in devices if item["output"] == focused), None)
            if device is None:
                device = next((item for item in devices if item["backend"] == "backlight"), None)
            if device is None and len(devices) == 1:
                device = devices[0]
            if device is None:
                raise RuntimeError(state["reason"] or tr("Select a monitor in Control Center", "请在控制中心选择显示器"))
        delta = 5 if direction == "up" else -5
        next_pct = max(0, min(100, device["percent"] + delta))
        maximum = device.get("maximum")
        current = device.get("current")
        if isinstance(maximum, int) and maximum > 0 and isinstance(current, int):
            raw_target = max(0, min(maximum, round(next_pct * maximum / 100)))
            # Prevent low-granularity backlights (e.g. max_brightness <= 10) from locking up on round().
            if direction == "up" and current < maximum and raw_target <= current:
                next_pct = min(100.0, (current + 1) * 100.0 / maximum)
            elif direction == "down" and current > 0 and raw_target >= current:
                next_pct = max(0.0, (current - 1) * 100.0 / maximum)
        return set_percent(device["id"], next_pct)


def main():
    parser = argparse.ArgumentParser(description=tr("Hardware brightness", "硬件亮度控制"))
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("get")
    stepping = commands.add_parser("step")
    stepping.add_argument("direction", choices=("up", "down"))
    stepping.add_argument("--device")
    setting = commands.add_parser("set")
    setting.add_argument("device")
    setting.add_argument("percent", type=float)
    arguments = parser.parse_args()
    try:
        if arguments.command == "get":
            print(json.dumps(read_state(), ensure_ascii=False))
        else:
            device = (step(arguments.direction, arguments.device) if arguments.command == "step"
                      else set_percent(arguments.device, arguments.percent))
            print(f'{device["label"]}: {device["percent"]}%')
    except (RuntimeError, ValueError) as error:
        print(str(error), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
