#!/usr/bin/env python3
"""Selandia Niri — Visual Clipboard History Picker & Auto-Paste Overlay.

Zero resident RAM: launches on demand via ``Super+V`` (history picker) or
``Super+Shift+V`` (``--confirm-clear`` safe confirmation modal).

Performance & UX invariants:
1. Never passes ``capture_output=True`` to ``wl-copy`` (which forks a persistent
   Wayland clipboard daemon that inherits pipe FDs and would hang for 5s!).
2. Prescales 4K images during decode via ``GdkPixbuf.PixbufLoader`` ``size-prepared``
   and caches tiny ``84x48`` PNG thumbnails on disk for < 5ms repeat opens.
3. Populates rows in responsive batches so keyboard & scroll stay locked at 160Hz.
4. Immediately hides the overlay and dispatches native Wayland ``Ctrl+V`` (or
   ``Ctrl+Shift+V`` for terminals) via ``wtype`` or built-in pure-Python
   ``zwp_virtual_keyboard_v1`` — zero extra dependencies required.
"""
from __future__ import annotations

import array
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time

import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
gi.require_version("GdkPixbuf", "2.0")
gi.require_version("GtkLayerShell", "0.1")
from gi.repository import Gdk, GdkPixbuf, Gio, GLib, Gtk, GtkLayerShell, Pango

BASE = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(Path(__file__).resolve().parent))

from appearance import load_settings
from control_widgets import icon, pack, prepare_icon_theme, style
import domain_art
from i18n import tr
import io_utils

_BINARY_IMAGE_RE = re.compile(r"^\[\[ binary data .+ (png|jpe?g|webp|bmp|gif|tiff|avif) .+ \]\]$", re.IGNORECASE)
_URL_RE = re.compile(r"^https?://\S+", re.IGNORECASE)
MAX_ENTRIES = 120
INITIAL_BATCH_ROWS = 40
IDLE_BATCH_ROWS = 20
MAX_THUMB_LOADS = 16
MAX_THUMB_CACHE_FILES = 200

_TERMINAL_APP_IDS = frozenset({
    "alacritty", "foot", "footclient", "kitty", "wezterm", "org.wezfurlong.wezterm",
    "ghostty", "com.mitchellh.ghostty", "konsole", "org.kde.konsole",
    "gnome-terminal", "org.gnome.terminal", "org.gnome.console", "kgx",
    "xterm", "urxvt", "st", "rio", "tilix", "terminator", "xfce4-terminal",
})

_CLIPBOARD_CSS = b"""
window.glass-window.clipboard-window .glass-surface {
    border: 1px solid @draft_line_strong;
    border-radius: 10px;
}
window.glass-window.clipboard-window .panel-header {
    min-height: 64px;
    padding: 10px 16px;
    border-bottom: 1px solid @draft_line;
}
window.glass-window.clipboard-window .miku-01-tag {
    padding: 1px 6px;
    border-radius: 3px;
    border: 1px solid @miku_crimson;
    background-color: transparent;
    color: @miku_crimson;
    font-family: "JetBrainsMono Nerd Font", monospace;
    font-size: 10.5px;
    font-weight: 800;
    letter-spacing: 1px;
}
window.glass-window.clipboard-window .clipboard-header-art {
    padding: 2px;
    border-radius: 3px;
    border: 1px solid @draft_line_strong;
    background-color: @md3_surface_container;
}
window.glass-window.clipboard-window .inline-confirm {
    padding: 8px 12px;
    border-radius: 4px;
    border: 1px solid @draft_line_strong;
    border-left: 2px solid @md3_error;
    background-color: @md3_surface_container_high;
}
window.glass-window.clipboard-window list.clipboard-list {
    background: transparent;
}
window.glass-window.clipboard-window list.clipboard-list row.clipboard-row {
    margin: 2px 0;
    border-radius: 4px;
    border: 1px solid @draft_line;
    border-left: 2px solid transparent;
    background-color: @md3_surface_container;
    transition: background-color 90ms ease-out, border-color 90ms ease-out;
}
window.glass-window.clipboard-window list.clipboard-list row.clipboard-row:hover {
    background-color: @md3_surface_container_high;
    border-color: @draft_line_strong;
}
window.glass-window.clipboard-window list.clipboard-list row.clipboard-row:selected {
    background-color: @md3_surface_container_high;
    border-color: @draft_line_strong;
    border-left: 2px solid @miku_crimson;
}
window.glass-window.clipboard-window .clipboard-thumb {
    border-radius: 3px;
    border: 1px solid @draft_line_strong;
    background-color: @md3_surface_sunken;
}
window.glass-window.clipboard-window .clipboard-index {
    min-width: 28px;
    color: @md3_on_surface_variant;
    font-family: "JetBrainsMono Nerd Font", monospace;
    font-size: 10.5px;
    font-weight: 700;
}
window.glass-window.clipboard-window .clipboard-type-chip {
    padding: 1px 5px;
    border-radius: 3px;
    border: 1px solid @draft_line_strong;
    background-color: transparent;
    color: @md3_on_surface_variant;
    font-family: "JetBrainsMono Nerd Font", monospace;
    font-size: 10px;
    font-weight: 700;
}
window.glass-window.clipboard-window .clipboard-type-chip.img {
    color: @miku_teal;
    border-color: @miku_teal;
}
"""


def _thumb_cache_dir() -> Path:
    return io_utils.xdg_cache_home() / "selandia-niri" / "cliphist-thumbs"


def _prune_thumb_cache(cache_dir: Path) -> None:
    try:
        if cache_dir.is_symlink() or not cache_dir.is_dir():
            return
        dated: list[tuple[float, Path]] = []
        for path in cache_dir.glob("*.png"):
            try:
                if path.is_symlink():
                    continue
                dated.append((path.stat().st_mtime, path))
            except OSError:
                continue
        dated.sort(key=lambda pair: pair[0], reverse=True)
        for _mtime, stale in dated[MAX_THUMB_CACHE_FILES:]:
            try:
                stale.unlink(missing_ok=True)
            except OSError:
                continue
    except OSError:
        pass


def parse_entries(raw: str) -> list[dict]:
    """Parse ``cliphist list`` lines into structured entry dicts."""
    items: list[dict] = []
    for line in raw.splitlines():
        if not line.strip():
            continue
        item_id, sep, preview = line.partition("\t")
        if not sep:
            preview = line
            item_id = ""
        is_image = bool(_BINARY_IMAGE_RE.match(preview.strip()))
        items.append({
            "raw": line,
            "id": item_id.strip(),
            "preview": preview.strip(),
            "is_image": is_image,
            "search": preview.casefold(),
        })
        if len(items) >= MAX_ENTRIES:
            break
    return items


def read_history() -> list[dict]:
    res = subprocess.run(["cliphist", "list"], capture_output=True, text=False, timeout=5)
    if res.returncode != 0:
        return []
    raw = res.stdout.decode("utf-8", errors="replace") if isinstance(res.stdout, (bytes, bytearray)) else str(res.stdout or "")
    return parse_entries(raw)


def copy_entry(raw_line: str) -> None:
    """Decode a cliphist entry and hand it to ``wl-copy`` without blocking on daemon pipes."""
    decoded = subprocess.run(
        ["cliphist", "decode"],
        input=raw_line.encode("utf-8", errors="replace"),
        capture_output=True,
        check=True,
        timeout=5,
    )
    # CRITICAL: Never pass capture_output=True to wl-copy; wl-copy forks a background
    # Wayland selection-owner daemon that inherits stdout/stderr FDs, causing pipe-EOF hangs!
    subprocess.run(
        ["wl-copy"],
        input=decoded.stdout,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        check=True,
        timeout=5,
    )


def delete_entry(raw_line: str) -> None:
    subprocess.run(
        ["cliphist", "delete"],
        input=(raw_line + "\n").encode("utf-8", errors="replace"),
        capture_output=True,
        check=True,
        timeout=5,
    )


def clear_all_history() -> None:
    for argv in (["cliphist", "wipe"], ["wl-copy", "--clear"]):
        try:
            subprocess.run(argv, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False, timeout=5)
        except (OSError, subprocess.SubprocessError):
            pass
    try:
        cache_dir = _thumb_cache_dir()
        if not cache_dir.is_symlink() and cache_dir.is_dir():
            for path in cache_dir.glob("*.png"):
                try:
                    path.unlink(missing_ok=True)
                except OSError:
                    continue
    except OSError:
        pass
    try:
        subprocess.Popen(
            ["notify-send", "-a", "Selandia Niri", "--", tr("Clipboard history cleared", "剪贴板历史已清空")],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
    except OSError:
        pass


def detect_target_is_terminal() -> bool:
    """Return True if the currently focused Niri toplevel window is a terminal emulator."""
    if not os.environ.get("NIRI_SOCKET") or not shutil.which("niri"):
        return False
    try:
        res = subprocess.run(
            ["niri", "msg", "-j", "focused-window"],
            capture_output=True,
            text=True,
            timeout=1.5,
            check=False,
        )
        if res.returncode != 0 or not res.stdout.strip():
            return False
        data = json.loads(res.stdout)
        if not isinstance(data, dict):
            return False
        app_id = str(data.get("app_id") or "").strip().casefold()
        return app_id in _TERMINAL_APP_IDS or any(tok in app_id for tok in ("terminal", "alacritty", "kitty", "wezterm", "ghostty"))
    except Exception:
        return False


def _wl_pack_msg(obj_id: int, opcode: int, payload: bytes = b"") -> bytes:
    size = 8 + len(payload)
    return struct.pack("<II", obj_id, (size << 16) | opcode) + payload


def _wl_pack_str(text: str) -> bytes:
    raw = text.encode("utf-8") + b"\x00"
    pad = (4 - (len(raw) % 4)) % 4
    return struct.pack("<I", len(raw)) + raw + (b"\x00" * pad)


def _send_paste_virtual_keyboard(*, shift: bool = False) -> bool:
    """Send Ctrl+V (or Ctrl+Shift+V) natively over Wayland ``zwp_virtual_keyboard_v1``."""
    runtime_dir = os.environ.get("XDG_RUNTIME_DIR", "")
    display = os.environ.get("WAYLAND_DISPLAY", "")
    if not runtime_dir or not display:
        return False
    sock_path = os.path.join(runtime_dir, display)
    if not os.path.exists(sock_path):
        return False

    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.settimeout(1.2)
    try:
        sock.connect(sock_path)
        # wl_display(1).get_registry(2) + sync(3)
        sock.sendall(_wl_pack_msg(1, 1, struct.pack("<I", 2)) + _wl_pack_msg(1, 0, struct.pack("<I", 3)))

        globals_found: dict[str, tuple[int, int]] = {}
        buf = b""
        done = False
        while not done:
            chunk = sock.recv(65536)
            if not chunk:
                break
            buf += chunk
            off = 0
            while off + 8 <= len(buf):
                oid, word = struct.unpack_from("<II", buf, off)
                size = word >> 16
                op = word & 0xFFFF
                if size < 8:
                    return False
                if off + size > len(buf):
                    break
                payload = buf[off + 8:off + size]
                off += size
                if oid == 2 and op == 0:
                    if len(payload) < 8:
                        return False
                    name, slen = struct.unpack_from("<II", payload, 0)
                    pad = (4 - (slen % 4)) % 4
                    if slen == 0 or 8 + slen + pad + 4 > len(payload):
                        return False
                    iface = payload[8:8 + slen - 1].decode("utf-8", "replace")
                    ver = struct.unpack_from("<I", payload, 8 + slen + pad)[0]
                    globals_found[iface] = (name, ver)
                elif oid == 3 and op == 0:
                    done = True
            buf = buf[off:]

        if "wl_seat" not in globals_found or "zwp_virtual_keyboard_manager_v1" not in globals_found:
            return False

        seat_name, seat_ver = globals_found["wl_seat"]
        vk_name, _vk_ver = globals_found["zwp_virtual_keyboard_manager_v1"]
        sock.sendall(
            _wl_pack_msg(2, 0, struct.pack("<I", seat_name) + _wl_pack_str("wl_seat") + struct.pack("<II", min(seat_ver, 5), 4))
            + _wl_pack_msg(2, 0, struct.pack("<I", vk_name) + _wl_pack_str("zwp_virtual_keyboard_manager_v1") + struct.pack("<II", 1, 5))
            + _wl_pack_msg(5, 0, struct.pack("<II", 4, 6))
        )

        # Minimal valid evdev XKB keymap covering LCTL(29+8=37), LFSH(42+8=50), V(47+8=55)
        keymap = (
            'xkb_keymap {\n'
            'xkb_keycodes "evdev" { minimum = 8; maximum = 255; <LCTL> = 37; <LFSH> = 50; <AB04> = 55; };\n'
            'xkb_types "basic" { virtual_modifiers LevelThree; '
            'type "ONE_LEVEL" { modifiers=none; level_name[Level1]="Any"; }; '
            'type "TWO_LEVEL" { modifiers=Shift; map[Shift]=Level2; level_name[Level1]="Base"; level_name[Level2]="Shift"; }; };\n'
            'xkb_compatibility "basic" { interpret Any+AnyOf(all) { action=SetMods(modifiers=modMapMods); }; };\n'
            'xkb_symbols "pc" { key <LCTL> { [ Control_L ] }; key <LFSH> { [ Shift_L ] }; key <AB04> { [ v, V ] }; '
            'modifier_map Control { <LCTL> }; modifier_map Shift { <LFSH> }; };\n'
            '};\n'
        ).encode("utf-8") + b"\x00"

        fd = os.memfd_create("selandia-vk-paste")
        try:
            os.write(fd, keymap)
            os.lseek(fd, 0, os.SEEK_SET)
            msg = _wl_pack_msg(6, 0, struct.pack("<II", 1, len(keymap)))
            sock.sendmsg([msg], [(socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array("i", [fd]))])
        finally:
            os.close(fd)

        # Linux evdev keycodes: KEY_LEFTCTRL=29, KEY_LEFTSHIFT=42, KEY_V=47
        # XKB modifier masks: Shift=1, Control=4
        ts = int(time.monotonic() * 1000) & 0xFFFFFFFF
        mods_mask = 5 if shift else 4
        press_seq = _wl_pack_msg(6, 1, struct.pack("<III", ts, 29, 1))
        if shift:
            press_seq += _wl_pack_msg(6, 1, struct.pack("<III", (ts + 2) & 0xFFFFFFFF, 42, 1))
        press_seq += _wl_pack_msg(6, 2, struct.pack("<IIII", mods_mask, 0, 0, 0))
        press_seq += _wl_pack_msg(6, 1, struct.pack("<III", (ts + 5) & 0xFFFFFFFF, 47, 1))
        sock.sendall(press_seq)
        time.sleep(0.025)

        ts2 = (ts + 30) & 0xFFFFFFFF
        rel_seq = _wl_pack_msg(6, 1, struct.pack("<III", ts2, 47, 0))
        if shift:
            rel_seq += _wl_pack_msg(6, 1, struct.pack("<III", (ts2 + 2) & 0xFFFFFFFF, 42, 0))
        rel_seq += _wl_pack_msg(6, 1, struct.pack("<III", (ts2 + 4) & 0xFFFFFFFF, 29, 0))
        rel_seq += _wl_pack_msg(6, 2, struct.pack("<IIII", 0, 0, 0, 0))
        rel_seq += _wl_pack_msg(6, 3)  # destroy virtual keyboard
        rel_seq += _wl_pack_msg(1, 0, struct.pack("<I", 7))  # wl_display.sync(7)
        sock.sendall(rel_seq)

        # Wait for sync roundtrip so compositor processes release before socket closes
        buf = b""
        done = False
        while not done:
            chunk = sock.recv(65536)
            if not chunk:
                break
            buf += chunk
            off = 0
            while off + 8 <= len(buf):
                oid, word = struct.unpack_from("<II", buf, off)
                size = word >> 16
                op = word & 0xFFFF
                if size < 8:
                    return False
                if off + size > len(buf):
                    break
                off += size
                if oid == 7 and op == 0:
                    done = True
            buf = buf[off:]
        return True
    except (OSError, struct.error, ValueError):
        return False
    finally:
        sock.close()


def trigger_paste_now(*, shift: bool = False, delay_ms: int = 85) -> bool:
    """Wait briefly for focus handoff after overlay unmap, then send Ctrl+V / Ctrl+Shift+V."""
    if delay_ms > 0:
        time.sleep(delay_ms / 1000.0)
    if _send_paste_virtual_keyboard(shift=shift):
        return True
    if shutil.which("wtype"):
        argv = ["wtype", "-M", "ctrl"]
        if shift:
            argv.extend(["-M", "shift"])
        argv.extend(["-k", "v"])
        if shift:
            argv.extend(["-m", "shift"])
        argv.extend(["-m", "ctrl"])
        res = subprocess.run(argv, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False, timeout=2)
        if res.returncode == 0:
            return True
    return False


def spawn_detached_paste(*, shift: bool = False) -> None:
    """Spawn a detached helper that sends Ctrl(+Shift)+V right after this window exits."""
    argv = [sys.executable, "-B", str(Path(__file__).resolve()), "--paste-now"]
    if shift:
        argv.append("--shift")
    try:
        subprocess.Popen(
            argv,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
    except OSError:
        pass


def decode_thumbnail(raw_line: str, max_w: int = 84, max_h: int = 48, *, item_id: str = "") -> GdkPixbuf.Pixbuf | None:
    """Decode a binary cliphist image into a prescaled, disk-cached GdkPixbuf thumbnail."""
    digest = hashlib.sha256(raw_line.encode("utf-8", errors="replace")).hexdigest()[:16]
    cache_path: Path | None = None
    if item_id and item_id.isdigit():
        cache_dir = _thumb_cache_dir()
        candidate = cache_dir / f"{item_id}-{max_w}x{max_h}.png"
        if not cache_dir.is_symlink() and not candidate.is_symlink():
            cache_path = candidate
            if cache_path.is_file():
                try:
                    cached = GdkPixbuf.Pixbuf.new_from_file(str(cache_path))
                    if cached is not None and cached.get_option("tEXt::selandia_hash") == digest:
                        return cached
                    cache_path.unlink(missing_ok=True)
                except (GLib.Error, OSError):
                    cache_path.unlink(missing_ok=True)
    try:
        res = subprocess.run(
            ["cliphist", "decode"],
            input=raw_line.encode("utf-8", errors="replace"),
            capture_output=True,
            check=True,
            timeout=4,
        )
        if not res.stdout or len(res.stdout) > 20 * 1024 * 1024:
            return None
        loader = GdkPixbuf.PixbufLoader()

        def _on_size_prepared(ldr, w: int, h: int):
            if w > 0 and h > 0:
                scale = min(max_w / w, max_h / h, 1.0)
                ldr.set_size(max(1, round(w * scale)), max(1, round(h * scale)))

        loader.connect("size-prepared", _on_size_prepared)
        closed = False
        try:
            loader.write(res.stdout)
            loader.close()
            closed = True
        finally:
            if not closed:
                try:
                    loader.close()
                except GLib.Error:
                    pass
        pix = loader.get_pixbuf()
        if pix is None:
            return None
        if cache_path is not None:
            tmp_name = None
            try:
                cache_path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
                if cache_path.parent.is_symlink() or cache_path.is_symlink():
                    return pix
                os.chmod(cache_path.parent, 0o700)
                ok, png_bytes = pix.save_to_bufferv("png", ["tEXt::selandia_hash"], [digest])
                if ok and png_bytes:
                    fd, tmp_name = tempfile.mkstemp(prefix=".thumb-", suffix=".png", dir=cache_path.parent)
                    try:
                        with os.fdopen(fd, "wb") as fh:
                            os.fchmod(fh.fileno(), 0o600)
                            fh.write(png_bytes)
                            fh.flush()
                            os.fsync(fh.fileno())
                        os.replace(tmp_name, cache_path)
                        tmp_name = None
                    finally:
                        if tmp_name:
                            Path(tmp_name).unlink(missing_ok=True)
                    _prune_thumb_cache(cache_path.parent)
            except (GLib.Error, OSError):
                if tmp_name:
                    Path(tmp_name).unlink(missing_ok=True)
        return pix
    except (OSError, subprocess.SubprocessError, GLib.Error, ValueError):
        return None


def load_theme() -> dict:
    """Load only lightweight base & generated theme CSS (avoids full Control Center overhead)."""
    prepare_icon_theme()
    prefs = load_settings()
    settings = Gtk.Settings.get_default()
    if settings is not None:
        settings.set_property("gtk-application-prefer-dark-theme", prefs.get("color_mode", "dark") == "dark")
    screen = Gdk.Screen.get_default()
    if screen is not None:
        for path in (BASE / "shell/style.css", BASE / "theme/panel.css"):
            if not path.is_file():
                continue
            try:
                provider = Gtk.CssProvider()
                provider.load_from_path(str(path))
                Gtk.StyleContext.add_provider_for_screen(screen, provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
            except (GLib.Error, OSError):
                continue
        try:
            local = Gtk.CssProvider()
            local.load_from_data(_CLIPBOARD_CSS)
            Gtk.StyleContext.add_provider_for_screen(screen, local, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION + 1)
        except GLib.Error:
            pass
    return prefs


def _configure_layer(window: Gtk.Window, width: int, height: int = -1):
    window.set_decorated(False)
    window.set_resizable(False)
    window.set_app_paintable(True)
    window.set_default_size(width, height)
    window.set_size_request(width, height)
    visual = window.get_screen().get_rgba_visual()
    if visual:
        window.set_visual(visual)
    ctx = window.get_style_context()
    ctx.add_class("glass-window")
    ctx.add_class("clipboard-window")
    if GtkLayerShell.is_supported():
        GtkLayerShell.init_for_window(window)
        GtkLayerShell.set_namespace(window, "selandia-clipboard")
        GtkLayerShell.set_layer(window, GtkLayerShell.Layer.OVERLAY)
        GtkLayerShell.set_keyboard_mode(window, GtkLayerShell.KeyboardMode.EXCLUSIVE)
        GtkLayerShell.set_exclusive_zone(window, -1)
    else:
        window.set_position(Gtk.WindowPosition.CENTER)


class ConfirmClearWindow(Gtk.ApplicationWindow):
    """Safe confirmation modal for ``Super+Shift+V`` with default focus on Cancel."""

    def __init__(self, app: Gtk.Application):
        super().__init__(application=app, title="Selandia · Clear Clipboard")
        prefs = load_theme()
        if prefs.get("reduced_motion"):
            self.get_style_context().add_class("reduce-motion")
        _configure_layer(self, 360, -1)

        surface = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=0), "glass-surface")
        self.add(surface)

        header = pack(surface, style(Gtk.Box(spacing=10), "panel-header"))
        pack(header, icon("edit-clear-all-symbolic", 18))
        pack(header, style(Gtk.Label(label=tr("Clear Clipboard", "清空剪贴板"), xalign=0), "control-heading"), True)
        close_btn = style(Gtk.Button(label="×"), "close-button")
        close_btn.connect("clicked", lambda _: self.get_application().quit())
        pack(header, close_btn)

        body = pack(surface, style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12), "panel-content"))
        q = style(Gtk.Label(
            label=tr("Permanently wipe all saved clipboard text and image history?",
                     "确定永久清空所有已保存的剪贴板文字与图片历史吗？"),
            xalign=0,
        ), "power-question")
        q.set_line_wrap(True)
        pack(body, q)

        btns = pack(body, Gtk.Box(spacing=10))
        self.cancel_btn = pack(btns, style(Gtk.Button(label=tr("Cancel", "取消")), "text-button"), True)
        self.cancel_btn.connect("clicked", lambda _: self.get_application().quit())
        self.confirm_btn = pack(btns, style(Gtk.Button(label=tr("Clear All", "确认清空")), "power-button"), True)
        self.confirm_btn.connect("clicked", self._confirm)

        self.connect("key-press-event", self._on_key)
        self.connect("map", lambda *_: self.cancel_btn.grab_focus())

    def _on_key(self, _w, event):
        if event.keyval == Gdk.KEY_Escape:
            self.get_application().quit()
            return True
        if event.keyval in (Gdk.KEY_Left, Gdk.KEY_Right, Gdk.KEY_KP_Left, Gdk.KEY_KP_Right):
            target = self.confirm_btn if self.get_focus() is self.cancel_btn else self.cancel_btn
            target.grab_focus()
            return True
        return False

    def _confirm(self, *_):
        self.cancel_btn.set_sensitive(False)
        self.confirm_btn.set_sensitive(False)
        app = self.get_application()

        def worker():
            try:
                clear_all_history()
            finally:
                if app is not None:
                    GLib.idle_add(lambda: (app.quit(), GLib.SOURCE_REMOVE)[1])

        threading.Thread(target=worker, daemon=True).start()


class ClipboardWindow(Gtk.ApplicationWindow):
    """Searchable visual clipboard picker with cached previews & instant auto-paste."""

    def __init__(self, app: Gtk.Application):
        super().__init__(application=app, title="Selandia · Clipboard")
        prefs = load_theme()
        if prefs.get("reduced_motion"):
            self.get_style_context().add_class("reduce-motion")
        _configure_layer(self, 580, 620)

        self.pool = ThreadPoolExecutor(max_workers=1)
        self.delete_pool = ThreadPoolExecutor(max_workers=1)
        self._alive = True
        self._target_is_terminal = False
        self._shift_click_copy_only = False
        self._pending_items: list[dict] = []
        self._thumbs_queued = 0
        self.entries: list[dict] = []
        self.rows: list[Gtk.ListBoxRow] = []
        self.connect("destroy", self._on_destroy)
        self.connect("key-press-event", self._on_key)

        surface = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=0), "glass-surface")
        self.add(surface)

        # Header with clipboard artwork and entry counter
        header = pack(surface, style(Gtk.Box(spacing=12), "panel-header"))
        art_path = domain_art.surface("clipboard")
        if art_path.is_file():
            try:
                scale = max(1, self.get_scale_factor())
                pix = GdkPixbuf.Pixbuf.new_from_file_at_scale(str(art_path), 40 * scale, 40 * scale, True)
                frame = style(Gtk.Box(), "clipboard-header-art")
                frame.set_valign(Gtk.Align.CENTER)
                pack(frame, Gtk.Image.new_from_surface(Gdk.cairo_surface_create_from_pixbuf(pix, scale, None)))
                pack(header, frame)
            except (GLib.Error, OSError):
                pass
        titles = pack(header, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2), True)
        titles.set_valign(Gtk.Align.CENTER)
        pack(titles, style(Gtk.Label(label=tr("Clipboard History", "剪贴板历史"), xalign=0), "control-heading"))
        self.count_label = pack(titles, style(Gtk.Label(label=tr("Loading…", "读取中…"), xalign=0), "control-caption"))

        self.clear_btn = style(Gtk.Button(label=tr("Clear all", "清空全部")), "small-button")
        self.clear_btn.set_valign(Gtk.Align.CENTER)
        self.clear_btn.connect("clicked", lambda _: self._show_confirm(True))
        pack(header, self.clear_btn)

        close_btn = style(Gtk.Button(label="×"), "close-button")
        close_btn.set_valign(Gtk.Align.CENTER)
        close_btn.connect("clicked", lambda _: self.get_application().quit())
        pack(header, close_btn)

        body = pack(surface, style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10), "panel-content"), True)

        # Inline clear confirmation bar (hidden until clicked)
        self.confirm_bar = pack(body, style(Gtk.Box(spacing=10), "inline-confirm"))
        self.confirm_bar.set_no_show_all(True)
        pack(self.confirm_bar, style(Gtk.Label(label=tr("Wipe entire clipboard history?", "确定清空全部剪贴板记录？"), xalign=0), "control-label"), True)
        self.confirm_cancel = style(Gtk.Button(label=tr("Cancel", "取消")), "small-button")
        self.confirm_cancel.connect("clicked", lambda _: self._show_confirm(False))
        self.confirm_ok = style(Gtk.Button(label=tr("Wipe", "确认清空")), "power-button")
        self.confirm_ok.connect("clicked", self._wipe_all)
        pack(self.confirm_bar, self.confirm_cancel)
        pack(self.confirm_bar, self.confirm_ok)

        self.search = Gtk.SearchEntry()
        self.search.set_placeholder_text(tr("Search clipboard text or images…", "搜索剪贴板文字或图片…"))
        self.search.connect("search-changed", self._filter)
        self.search.connect("activate", self._activate_selected)
        self.search.connect("key-press-event", self._on_search_key)
        pack(body, self.search)

        scroll = Gtk.ScrolledWindow()
        scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        scroll.set_shadow_type(Gtk.ShadowType.NONE)
        self.scroll = scroll
        self.listbox = style(Gtk.ListBox(), "clipboard-list")
        self.listbox.set_selection_mode(Gtk.SelectionMode.SINGLE)
        self.listbox.set_activate_on_single_click(True)
        self.listbox.set_filter_func(self._matches)
        self.listbox.connect("row-activated", self._on_row_activated)
        self.listbox.connect("button-press-event", self._on_list_button)
        scroll.add(self.listbox)
        pack(body, scroll, True)

        self.empty_label = pack(body, style(Gtk.Label(label=tr("Clipboard history is empty.", "剪贴板历史为空。")), "empty-state"))
        self.empty_label.set_no_show_all(True)

        footer = pack(body, style(Gtk.Label(
            label=tr("Enter / Click: Paste · Shift+Enter: Copy only · Ctrl+1…9: Quick paste · Shift+Del / Middle-click: Delete · Esc: Close",
                     "回车/单击：粘贴 · Shift+Enter：仅复制 · Ctrl+1…9：快速粘贴 · Shift+Del/中键：删除 · Esc：关闭"),
            xalign=0,
        ), "hint"))
        footer.set_ellipsize(Pango.EllipsizeMode.END)

        self.connect("map", lambda *_: self.search.grab_focus())
        self._load_async()

    def _on_destroy(self, *_):
        self._alive = False
        self.pool.shutdown(wait=False, cancel_futures=True)
        self.delete_pool.shutdown(wait=False, cancel_futures=False)

    def _show_confirm(self, show: bool):
        if show:
            self.confirm_bar.set_no_show_all(False)
            self.confirm_bar.show_all()
            self.confirm_bar.set_no_show_all(True)
            self.confirm_cancel.grab_focus()
        else:
            self.confirm_bar.hide()
            self.search.grab_focus()

    def _wipe_all(self, *_):
        self.confirm_cancel.set_sensitive(False)
        self.confirm_ok.set_sensitive(False)
        self.clear_btn.set_sensitive(False)
        app = self.get_application()

        def worker():
            try:
                clear_all_history()
            finally:
                if app is not None:
                    GLib.idle_add(lambda: (app.quit(), GLib.SOURCE_REMOVE)[1])

        threading.Thread(target=worker, daemon=True).start()

    def _load_async(self):
        def worker():
            is_term = False
            items: list[dict] = []
            load_failed = False
            try:
                is_term = detect_target_is_terminal()
                items = read_history()
            except Exception:
                load_failed = True
            GLib.idle_add(self._populate, items, is_term, load_failed)
        self.pool.submit(worker)

    def _make_row(self, item: dict, display_idx: int) -> Gtk.ListBoxRow:
        row = Gtk.ListBoxRow()
        row._item = item
        style(row, "clipboard-row")
        box = Gtk.Box(spacing=10)
        box.set_margin_top(6)
        box.set_margin_bottom(6)
        box.set_margin_start(10)
        box.set_margin_end(8)

        num = style(Gtk.Label(label=f"#{display_idx + 1:02d}", xalign=0.5), "clipboard-index")
        num.set_valign(Gtk.Align.CENTER)
        pack(box, num)

        kind = "IMG" if item["is_image"] else ("URL" if _URL_RE.match(item["preview"]) else "TXT")
        chip = style(Gtk.Label(label=kind, xalign=0.5), "clipboard-type-chip")
        if kind == "IMG":
            chip.get_style_context().add_class("img")
        chip.set_valign(Gtk.Align.CENTER)
        pack(box, chip)

        if item["is_image"]:
            img = Gtk.Image.new_from_icon_name("image-x-generic-symbolic", Gtk.IconSize.DND)
            img.set_size_request(84, 48)
            style(img, "clipboard-thumb")
            pack(box, img)
            col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
            col.set_valign(Gtk.Align.CENTER)
            pack(col, style(Gtk.Label(label=tr("Image", "图片"), xalign=0), "control-label"))
            meta = style(Gtk.Label(label=item["preview"].strip("[] "), xalign=0), "hint")
            meta.set_ellipsize(Pango.EllipsizeMode.END)
            meta.set_max_width_chars(36)
            pack(col, meta)
            pack(box, col, True)
            if self._thumbs_queued < MAX_THUMB_LOADS:
                self._thumbs_queued += 1
                self._queue_thumb(item["raw"], item.get("id", ""), img)
        else:
            lbl = Gtk.Label(label=item["preview"], xalign=0)
            lbl.set_ellipsize(Pango.EllipsizeMode.END)
            lbl.set_lines(2)
            lbl.set_line_wrap(True)
            lbl.set_line_wrap_mode(Pango.WrapMode.WORD_CHAR)
            lbl.set_max_width_chars(50)
            lbl.set_valign(Gtk.Align.CENTER)
            pack(box, lbl, True)

        del_btn = style(Gtk.Button(label="×"), "flat")
        del_btn.set_valign(Gtk.Align.CENTER)
        del_btn.set_tooltip_text(tr("Delete entry", "删除此条"))
        del_btn.connect("clicked", lambda _b, r=row: self._delete_row(r))
        pack(box, del_btn)

        row.add(box)
        return row

    def _populate(self, items: list[dict], target_is_terminal: bool = False, load_failed: bool = False):
        if not self._alive:
            return GLib.SOURCE_REMOVE
        self._target_is_terminal = target_is_terminal
        self.entries = items
        for child in self.listbox.get_children():
            child.destroy()
        self.rows.clear()
        self._thumbs_queued = 0

        first_batch = items[:INITIAL_BATCH_ROWS]
        self._pending_items = list(items[INITIAL_BATCH_ROWS:])
        for idx, item in enumerate(first_batch):
            row = self._make_row(item, idx)
            self.listbox.add(row)
            self.rows.append(row)

        self.listbox.show_all()
        if load_failed:
            self.count_label.set_text(tr("Failed to load clipboard history", "剪贴板历史读取失败"))
            self.empty_label.set_visible(True)
            self.clear_btn.set_sensitive(False)
        else:
            self._update_summary()
        if self.rows:
            self.listbox.select_row(self.rows[0])
        if self._pending_items:
            GLib.idle_add(self._append_next_batch)
        return GLib.SOURCE_REMOVE

    def _append_next_batch(self):
        if not self._alive or not self._pending_items:
            return GLib.SOURCE_REMOVE
        chunk = self._pending_items[:IDLE_BATCH_ROWS]
        del self._pending_items[:IDLE_BATCH_ROWS]
        start_idx = len(self.rows)
        for offset, item in enumerate(chunk):
            row = self._make_row(item, start_idx + offset)
            self.listbox.add(row)
            row.show_all()
            self.rows.append(row)
        self._update_summary()
        return GLib.SOURCE_CONTINUE if self._pending_items else GLib.SOURCE_REMOVE

    def _queue_thumb(self, raw_line: str, item_id: str, image_widget: Gtk.Image):
        def worker():
            if not self._alive:
                return
            pix = decode_thumbnail(raw_line, item_id=item_id)
            if pix is not None and self._alive:
                def apply():
                    if self._alive and image_widget.get_parent() is not None:
                        image_widget.set_from_pixbuf(pix)
                    return GLib.SOURCE_REMOVE
                GLib.idle_add(apply)
        self.pool.submit(worker)

    def _matches(self, row: Gtk.ListBoxRow) -> bool:
        terms = self.search.get_text().strip().casefold().split()
        if not terms:
            return True
        hay = row._item["search"]
        return all(t in hay for t in terms)

    def _update_summary(self):
        visible = sum(1 for r in self.rows if self._matches(r))
        total = len(self.entries) if self.entries else len(self.rows)
        img_count = sum(1 for item in self.entries if item.get("is_image"))
        self.count_label.set_text(
            tr(f"{visible} / {total} entries · {img_count} images", f"{visible} / {total} 条记录 · {img_count} 张图片")
            if self.search.get_text().strip()
            else tr(f"{total} entries · {img_count} images", f"{total} 条记录 · {img_count} 张图片")
        )
        self.empty_label.set_visible(visible == 0)
        self.clear_btn.set_sensitive(total > 0)

    def _filter(self, *_):
        self.listbox.invalidate_filter()
        self._update_summary()
        for row in self.rows:
            if self._matches(row):
                self.listbox.select_row(row)
                break

    def _on_row_activated(self, _lb, row: Gtk.ListBoxRow):
        copy_only = self._shift_click_copy_only
        self._shift_click_copy_only = False
        self._pick(row, auto_paste=not copy_only)

    def _pick(self, row: Gtk.ListBoxRow | None, *, auto_paste: bool = True):
        if row is None or not hasattr(row, "_item"):
            return
        raw = row._item["raw"]
        # Immediately unmap overlay so keyboard focus returns to the target window.
        self.hide()
        copied_ok = False
        try:
            copy_entry(raw)
            copied_ok = True
        except Exception:
            copied_ok = False
        if copied_ok and auto_paste:
            spawn_detached_paste(shift=self._target_is_terminal)
        app = self.get_application()
        if app is not None:
            app.quit()

    def _delete_row(self, row: Gtk.ListBoxRow):
        if row not in self.rows:
            return
        raw = row._item["raw"]
        idx = self.rows.index(row)
        self.rows.remove(row)
        self.entries = [e for e in self.entries if e["raw"] != raw]
        self.listbox.remove(row)
        row.destroy()
        self._update_summary()
        visible = [r for r in self.rows if self._matches(r)]
        if visible:
            self.listbox.select_row(visible[min(idx, len(visible) - 1)])
        def _do_delete():
            try:
                delete_entry(raw)
            except (OSError, subprocess.SubprocessError):
                pass
        self.delete_pool.submit(_do_delete)

    def _activate_selected(self, *_args, auto_paste: bool = True):
        row = self.listbox.get_selected_row()
        if row is None or not self._matches(row):
            row = next((r for r in self.rows if self._matches(r)), None)
        self._pick(row, auto_paste=auto_paste)

    def _reveal_row(self, row: Gtk.ListBoxRow | None):
        if row is None or getattr(self, "scroll", None) is None:
            return
        adj = self.scroll.get_vadjustment()
        alloc = row.get_allocation()
        if adj is not None and alloc.height > 0 and adj.get_page_size() > 0:
            adj.clamp_page(alloc.y, alloc.y + alloc.height)

    def _on_list_button(self, _lb, event):
        if event.button == Gdk.BUTTON_MIDDLE:
            row = self.listbox.get_row_at_y(int(event.y))
            if row is not None and row in self.rows:
                self._delete_row(row)
                return True
        if event.button == Gdk.BUTTON_PRIMARY:
            self._shift_click_copy_only = bool(getattr(event, "state", 0) & Gdk.ModifierType.SHIFT_MASK)
        return False

    def _move_selection(self, step: int, *, absolute: int | None = None):
        visible = [r for r in self.rows if self._matches(r)]
        if not visible:
            return
        if absolute is not None:
            target = visible[max(0, min(len(visible) - 1, absolute))]
        else:
            cur = self.listbox.get_selected_row()
            idx = visible.index(cur) if cur in visible else -1
            target = visible[(idx + step) % len(visible)]
        self.listbox.select_row(target)
        self._reveal_row(target)

    def _on_search_key(self, _entry, event):
        ctrl = bool(event.state & Gdk.ModifierType.CONTROL_MASK)
        shift = bool(event.state & Gdk.ModifierType.SHIFT_MASK)
        if shift and event.keyval in (Gdk.KEY_Return, Gdk.KEY_KP_Enter):
            self._activate_selected(auto_paste=False)
            return True
        if event.keyval in (Gdk.KEY_Down, Gdk.KEY_KP_Down) or (ctrl and event.keyval in (Gdk.KEY_n, Gdk.KEY_N)):
            self._move_selection(1)
            return True
        if event.keyval in (Gdk.KEY_Up, Gdk.KEY_KP_Up) or (ctrl and event.keyval in (Gdk.KEY_p, Gdk.KEY_P)):
            self._move_selection(-1)
            return True
        if event.keyval in (Gdk.KEY_Page_Down, Gdk.KEY_KP_Page_Down):
            self._move_selection(6)
            return True
        if event.keyval in (Gdk.KEY_Page_Up, Gdk.KEY_KP_Page_Up):
            self._move_selection(-6)
            return True
        if ctrl and event.keyval in (Gdk.KEY_Home, Gdk.KEY_KP_Home):
            self._move_selection(0, absolute=0)
            return True
        if ctrl and event.keyval in (Gdk.KEY_End, Gdk.KEY_KP_End):
            self._move_selection(0, absolute=10**6)
            return True
        return False

    def _on_key(self, _win, event):
        ctrl = bool(event.state & Gdk.ModifierType.CONTROL_MASK)
        shift = bool(event.state & Gdk.ModifierType.SHIFT_MASK)
        if event.keyval == Gdk.KEY_Escape:
            if self.confirm_bar.get_visible():
                self._show_confirm(False)
            elif self.search.get_text():
                self.search.set_text("")
            else:
                self.get_application().quit()
            return True
        if self.confirm_bar.get_visible() and event.keyval in (Gdk.KEY_Left, Gdk.KEY_Right, Gdk.KEY_KP_Left, Gdk.KEY_KP_Right):
            target = self.confirm_ok if self.get_focus() is self.confirm_cancel else self.confirm_cancel
            target.grab_focus()
            return True
        if shift and event.keyval in (Gdk.KEY_Return, Gdk.KEY_KP_Enter):
            self._activate_selected(auto_paste=False)
            return True
        if ctrl and Gdk.KEY_1 <= event.keyval <= Gdk.KEY_9:
            visible = [r for r in self.rows if self._matches(r)]
            idx = event.keyval - Gdk.KEY_1
            if idx < len(visible):
                self._pick(visible[idx])
            return True
        if event.keyval in (Gdk.KEY_Delete, Gdk.KEY_KP_Delete) and (shift or not self.search.has_focus()):
            row = self.listbox.get_selected_row()
            if row is not None and self._matches(row):
                self._delete_row(row)
                return True
        return False


class ClipboardApp(Gtk.Application):
    def __init__(self, confirm_clear: bool = False):
        super().__init__(application_id="org.selandia.Clipboard",
                         flags=Gio.ApplicationFlags.NON_UNIQUE)
        self.confirm_clear = confirm_clear
        self.window = None

    def do_activate(self):
        if self.window is not None:
            return
        self.window = ConfirmClearWindow(self) if self.confirm_clear else ClipboardWindow(self)
        self.window.show_all()
        self.window.present()


def main(argv=None) -> int:
    args = sys.argv[1:] if argv is None else argv
    if args and args[0] == "--paste-now":
        use_shift = "--shift" in args[1:]
        return 0 if trigger_paste_now(shift=use_shift) else 1
    confirm_clear = args == ["--confirm-clear"]
    if args and not confirm_clear:
        print("Usage: clipboard_menu.py [--confirm-clear|--paste-now [--shift]]", file=sys.stderr)
        return 2
    if not Gtk.init_check()[0]:
        print(tr("A running Wayland session is required.", "需要正在运行的 Wayland 会话。"), file=sys.stderr)
        return 1
    return ClipboardApp(confirm_clear=confirm_clear).run([])


if __name__ == "__main__":
    raise SystemExit(main())
