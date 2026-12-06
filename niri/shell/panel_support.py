"""Process, D-Bus and widget helpers shared by the panel and its page mixins."""
from __future__ import annotations

from pathlib import Path
import os
import subprocess

import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
gi.require_version("GtkLayerShell", "0.1")
from gi.repository import Gtk, Pango

from i18n import tr, tr_legacy

BASE = Path(__file__).resolve().parent.parent
DESKTOP = str(BASE / "scripts" / "desktop")
ENV = dict(os.environ, LC_ALL="C")


def capture(command, *, timeout: float = 4, check: bool = True) -> str:
    env = {**os.environ, "LC_ALL": "C"}
    result = subprocess.run(command, capture_output=True, text=True, env=env, timeout=timeout)
    if check and result.returncode:
        detail = (result.stderr or result.stdout).strip()[-400:]
        raise RuntimeError(detail or f"{command[0]} exited with status {result.returncode}")
    return result.stdout.strip()


def probe(command) -> str | None:
    try:
        return capture(command)
    except (OSError, subprocess.SubprocessError, RuntimeError):
        return None


def power_runtime_state():
    try:
        import sleep_guard
        return sleep_guard.status()
    except Exception as error:
        return {"available": False, "awake": False, "error": True,
                "label": tr("Power status unavailable", "无法读取电源状态"), "detail": str(error)}


def bluetooth_state():
    """Return primary BlueZ adapter plus rfkill block metadata (zero bluetoothctl dependency)."""
    try:
        import bluetooth_backend
        st = bluetooth_backend.read_state()
    except Exception:
        return None
    if not isinstance(st, dict):
        return None
    adapter = st.get("adapter")
    rfkill = st.get("rfkill") if isinstance(st.get("rfkill"), dict) else {}
    if isinstance(adapter, dict):
        return {
            **adapter,
            "soft_blocked": bool(
                adapter.get("soft_blocked")
                or adapter.get("power_state") == "off-blocked"
                or rfkill.get("soft_blocked")
            ),
            "hard_blocked": bool(adapter.get("hard_blocked") or rfkill.get("hard_blocked")),
        }
    if rfkill.get("present"):
        return {
            "path": None,
            "powered": False,
            "name": tr("Bluetooth", "蓝牙"),
            "soft_blocked": bool(rfkill.get("soft_blocked")),
            "hard_blocked": bool(rfkill.get("hard_blocked")),
            "error": str(st.get("error") or ""),
        }
    err = str(st.get("error") or "")
    return {"path": None, "powered": False, "error": err} if err else None


def set_bluetooth(path, powered):
    """Toggle BlueZ adapter power via ``bluetooth_backend.set_power`` (with rfkill unblock/retry)."""
    import bluetooth_backend
    bluetooth_backend.set_power(path, bool(powered))


def panel_monitor(display):
    """The output this panel should size itself for.

    Niri opens a new layer surface on the focused output, so the monitor under
    the pointer is a better guess than Wayland's "primary" (which GTK resolves to
    the first monitor). Everything falls back to the previous behaviour when the
    seat or the point lookup is unavailable.
    """
    if display is None:
        return None
    try:
        seat = display.get_default_seat()
        pointer = seat.get_pointer() if seat is not None else None
        if pointer is not None:
            _, x, y = pointer.get_position()
            monitor = display.get_monitor_at_point(x, y)
            if monitor is not None:
                return monitor
    except (AttributeError, TypeError, ValueError):
        pass
    try:
        return display.get_primary_monitor() or display.get_monitor(0)
    except (AttributeError, TypeError, ValueError):
        return None


def label(text, css=None, wrap=False, *, localize=True):
    widget = Gtk.Label(label=tr_legacy(text) if localize else text, xalign=0)
    if css:
        widget.get_style_context().add_class(css)
    if wrap:
        widget.set_line_wrap(True)
        widget.set_line_wrap_mode(Pango.WrapMode.WORD_CHAR)
    return widget


def box(vertical=True, spacing=10, css=None):
    widget = Gtk.Box(orientation=Gtk.Orientation.VERTICAL if vertical else Gtk.Orientation.HORIZONTAL,
                     spacing=spacing)
    if css:
        widget.get_style_context().add_class(css)
    return widget


def button(text, callback, css=None, tooltip=None):
    widget = Gtk.Button(label=tr_legacy(text)) if text else Gtk.Button()
    widget.connect("clicked", lambda _: callback())
    if css:
        widget.get_style_context().add_class(css)
    if tooltip:
        widget.set_tooltip_text(tr_legacy(tooltip))
    return widget


def pack(parent, child, expand=False):
    parent.pack_start(child, expand, expand, 0)
    return child


def scroller(child):
    widget = Gtk.ScrolledWindow()
    widget.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
    widget.set_overlay_scrolling(False)
    widget.set_shadow_type(Gtk.ShadowType.NONE)
    widget.add(child)
    return widget
