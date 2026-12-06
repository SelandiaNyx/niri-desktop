#!/usr/bin/env python3
"""Selandia Native System Agent: Polkit PAM authenticator + BlueZ Agent1.

Replaces heavy third-party desktop daemons (polkit-kde-agent ~178 MiB,
blueman-applet/tray ~127 MiB) with one ultra-lightweight GLib/D-Bus process
(~25-35 MiB RSS, 0% idle CPU) that speaks directly to:
  - ``polkitd`` via ``org.freedesktop.PolicyKit1.AuthenticationAgent`` and
    delegates 100% of PAM verification to the official setuid helper through
    ``PolkitAgent.Session`` (passwords are never stored, logged or persisted).
  - ``bluetoothd`` via ``org.bluez.Agent1`` for passkey/PIN pairing prompts.

Dialogs are created lazily on demand and inherit the active Selandia theme
stylesheet (dark/light, 18 palettes, eye-care mode, font scaling).
"""
from __future__ import annotations

import ctypes
import os
from pathlib import Path
import pwd
import re
import resource
import signal
import subprocess
import sys
import threading

import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
gi.require_version("GdkPixbuf", "2.0")
gi.require_version("GtkLayerShell", "0.1")
gi.require_version("Polkit", "1.0")
gi.require_version("PolkitAgent", "1.0")
from gi.repository import Gdk, GdkPixbuf, Gio, GLib, Gtk, GtkLayerShell, Pango, Polkit, PolkitAgent

_HERE = str(Path(__file__).resolve().parent)
BASE = Path(__file__).resolve().parent.parent
if _HERE not in sys.path:
    sys.path.insert(0, _HERE)

from _ui_runtime import rgba_visual_or_none, safe_source_remove, sanitize_untrusted_text, widget_alive
from appearance import load_settings
from control_widgets import icon, pack, prepare_icon_theme, style
import domain_art
from i18n import tr

POLKIT_OBJECT_PATH = "/org/selandia/PolicyKit1/AuthenticationAgent"
BLUEZ_OBJECT_PATH = "/org/selandia/BluezAgent"
MAX_AUTH_ATTEMPTS = 5

POLKIT_AGENT_XML = """
<node>
  <interface name="org.freedesktop.PolicyKit1.AuthenticationAgent">
    <method name="BeginAuthentication">
      <arg name="action_id" type="s" direction="in"/>
      <arg name="message" type="s" direction="in"/>
      <arg name="icon_name" type="s" direction="in"/>
      <arg name="details" type="a{ss}" direction="in"/>
      <arg name="cookie" type="s" direction="in"/>
      <arg name="identities" type="a(sa{sv})" direction="in"/>
    </method>
    <method name="CancelAuthentication">
      <arg name="cookie" type="s" direction="in"/>
    </method>
  </interface>
</node>
"""

BLUEZ_AGENT_XML = """
<node>
  <interface name="org.bluez.Agent1">
    <method name="Release"/>
    <method name="RequestPinCode">
      <arg name="device" type="o" direction="in"/>
      <arg name="pincode" type="s" direction="out"/>
    </method>
    <method name="DisplayPinCode">
      <arg name="device" type="o" direction="in"/>
      <arg name="pincode" type="s" direction="in"/>
    </method>
    <method name="RequestPasskey">
      <arg name="device" type="o" direction="in"/>
      <arg name="passkey" type="u" direction="out"/>
    </method>
    <method name="DisplayPasskey">
      <arg name="device" type="o" direction="in"/>
      <arg name="passkey" type="u" direction="in"/>
      <arg name="entered" type="q" direction="in"/>
    </method>
    <method name="RequestConfirmation">
      <arg name="device" type="o" direction="in"/>
      <arg name="passkey" type="u" direction="in"/>
    </method>
    <method name="RequestAuthorization">
      <arg name="device" type="o" direction="in"/>
    </method>
    <method name="AuthorizeService">
      <arg name="device" type="o" direction="in"/>
      <arg name="uuid" type="s" direction="in"/>
    </method>
    <method name="Cancel"/>
  </interface>
</node>
"""

_THEME_PROVIDERS: list[Gtk.CssProvider] = []


_PASSKEY_RE = re.compile(r"^[0-9]{1,6}$")


def _harden_process_memory() -> None:
    """Prevent core dumps and ptrace inspection of PAM/PIN memory."""
    try:
        resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    except (OSError, ValueError):
        pass
    try:
        libc = ctypes.CDLL(None, use_errno=True)
        prctl = libc.prctl
        prctl.argtypes = [ctypes.c_int, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong]
        prctl.restype = ctypes.c_int
        prctl(4, 0, 0, 0, 0)  # PR_SET_DUMPABLE = 4
    except (OSError, AttributeError):
        pass


def reload_theme() -> dict:
    """Reload the active theme CSS before showing any auth modal."""
    prepare_icon_theme()
    prefs = load_settings()
    settings = Gtk.Settings.get_default()
    if settings is not None:
        settings.set_property("gtk-application-prefer-dark-theme", prefs.get("color_mode", "dark") == "dark")
    screen = Gdk.Screen.get_default()
    if screen is not None:
        for old in _THEME_PROVIDERS:
            Gtk.StyleContext.remove_provider_for_screen(screen, old)
        _THEME_PROVIDERS.clear()
        for path in (BASE / "shell/style.css", BASE / "theme/panel.css", BASE / "shell/control_center.css"):
            if not path.is_file():
                continue
            provider = Gtk.CssProvider()
            try:
                provider.load_from_path(str(path))
            except (GLib.Error, OSError, ValueError) as err:
                print(f"Skipping invalid theme CSS {path}: {err}", file=sys.stderr, flush=True)
                continue
            Gtk.StyleContext.add_provider_for_screen(screen, provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
            _THEME_PROVIDERS.append(provider)
    return prefs


def parse_identities(raw_identities: list[tuple[str, dict]]) -> list[dict]:
    """Resolve Polkit D-Bus identity structs into displayable entries + Polkit.Identity."""
    items: list[dict] = []
    current_uid = os.getuid()
    for kind, attrs in raw_identities:
        if kind == "unix-user" and "uid" in attrs:
            uid = int(attrs["uid"])
            try:
                pw = pwd.getpwuid(uid)
                username = pw.pw_name
                gecos = pw.pw_gecos.split(",", 1)[0].strip()
                label = f"{gecos} ({username})" if gecos and gecos != username else username
            except KeyError:
                username = f"uid:{uid}"
                label = username
            items.append({
                "kind": kind,
                "uid": uid,
                "username": username,
                "label": label,
                "identity": Polkit.UnixUser.new(uid),
            })
        elif kind == "unix-group" and "gid" in attrs:
            gid = int(attrs["gid"])
            items.append({
                "kind": kind,
                "uid": -1,
                "username": f"gid:{gid}",
                "label": f"Group {gid}",
                "identity": Polkit.UnixGroup.new(gid),
            })
    # Prefer the current desktop user first when present.
    items.sort(key=lambda item: (0 if item["uid"] == current_uid else 1, item["uid"]))
    return items


def format_passkey(passkey: int) -> str:
    """Format a 6-digit Bluetooth passkey cleanly as '123 456'."""
    digits = f"{int(passkey):06d}"
    return f"{digits[:3]} {digits[3:]}"


def _build_modal_shell(title_text: str, subtitle_text: str, *, avatar_skin: str = "obsidian",
                       namespace: str = "selandia-polkit", width: int = 420) -> tuple[Gtk.Window, Gtk.Box, Gtk.Button]:
    """Create a centered 420px Layer-Shell modal with dedicated ``miku-surface-polkit.png``."""
    prefs = reload_theme()
    reduced = bool(prefs.get("reduced_motion", False))
    win = Gtk.Window(type=Gtk.WindowType.TOPLEVEL)
    win.set_title(f"Selandia · {title_text}")
    win.set_decorated(False)
    win.set_resizable(False)
    win.set_app_paintable(True)
    win.set_default_size(width, -1)
    win.set_size_request(width, -1)
    visual = rgba_visual_or_none(win)
    if visual is not None:
        win.set_visual(visual)

    ctx = win.get_style_context()
    ctx.add_class("glass-window")
    ctx.add_class("polkit-window")
    if reduced:
        ctx.add_class("reduce-motion")

    if GtkLayerShell.is_supported():
        GtkLayerShell.init_for_window(win)
        GtkLayerShell.set_namespace(win, namespace)
        GtkLayerShell.set_layer(win, GtkLayerShell.Layer.OVERLAY)
        GtkLayerShell.set_keyboard_mode(win, GtkLayerShell.KeyboardMode.EXCLUSIVE)
        GtkLayerShell.set_exclusive_zone(win, -1)
    else:
        win.set_position(Gtk.WindowPosition.CENTER)

    surface = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=0), "glass-surface")
    win.add(surface)

    header = pack(surface, style(Gtk.Box(spacing=13), "panel-header"))
    header.set_size_request(-1, 96)
    art_path = domain_art.surface("polkit")
    if art_path.is_file():
        try:
            scale = max(1, win.get_scale_factor())
            pix = GdkPixbuf.Pixbuf.new_from_file_at_scale(str(art_path), 64 * scale, 64 * scale, True)
            frame = style(Gtk.Box(), "polkit-header-art")
            frame.set_valign(Gtk.Align.CENTER)
            pack(frame, Gtk.Image.new_from_surface(Gdk.cairo_surface_create_from_pixbuf(pix, scale, None)))
            pack(header, frame)
        except (GLib.Error, OSError):
            pass
    titles = pack(header, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=3), True)
    titles.set_valign(Gtk.Align.CENTER)
    pack(titles, style(Gtk.Label(label=title_text, xalign=0), "control-heading"))
    cap = style(Gtk.Label(label=subtitle_text, xalign=0), "control-caption")
    cap.set_ellipsize(Pango.EllipsizeMode.END)
    pack(titles, cap)

    close_btn = style(Gtk.Button(label="×"), "close-button")
    close_btn.set_valign(Gtk.Align.START)
    close_btn.set_tooltip_text(tr("Cancel · Esc", "取消 · Esc"))
    pack(header, close_btn)

    body = pack(surface, style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12), "panel-content"))
    return win, body, close_btn


class PolkitAuthDialog:
    """Interactive Polkit PAM modal backed strictly by ``PolkitAgent.Session``."""

    def __init__(self, *, action_id: str, message: str, details: dict[str, str],
                 cookie: str, identities: list[dict], on_done, preview: bool = False):
        self.action_id = action_id
        self.cookie = cookie
        self.identities = identities
        self.on_done = on_done
        self.preview = preview
        self.session: PolkitAgent.Session | None = None
        self._finished = False
        self._authenticating = False
        self._awaiting_response = bool(preview)
        self._attempts = 0
        self._last_error = ""
        self._focus_idle: int | None = None

        safe_action = sanitize_untrusted_text(action_id, max_len=200)
        self.window, body, close_btn = _build_modal_shell(
            tr("Authentication required", "需要管理员身份验证"),
            safe_action or tr("System Polkit PAM authentication", "系统 Polkit 身份验证"),
            namespace="selandia-polkit",
            width=420,
        )
        close_btn.connect("clicked", lambda _: self.cancel())
        self.window.connect("delete-event", lambda *_: (self.cancel(), True)[1])
        self.window.connect("key-press-event", self._on_key)

        self._build_message_card(body, message, details, safe_action)
        self._build_identity_section(body, identities)
        self._build_password_section(body)

        actions = pack(body, Gtk.Box(spacing=8))
        actions.set_halign(Gtk.Align.END)
        self.cancel_btn = pack(actions, style(Gtk.Button(label=tr("Cancel", "取消")), "text-button"))
        self.cancel_btn.connect("clicked", lambda _: self.cancel())
        self.auth_btn = pack(actions, style(Gtk.Button(label=tr("Authenticate", "授权验证")), "accent-button"))
        self.auth_btn.connect("clicked", lambda _: self.submit())

        self.window.show_all()
        self.window.present()
        self._focus_idle = GLib.idle_add(self._focus_entry)

        if not self.preview:
            self.entry.set_sensitive(False)
            self.auth_btn.set_sensitive(False)
            self._start_session()

    def _focus_entry(self) -> bool:
        self._focus_idle = None
        if not self._finished and widget_alive(self.entry):
            self.entry.grab_focus()
        return GLib.SOURCE_REMOVE

    def _build_message_card(self, body: Gtk.Box, message: str, details: dict[str, str], safe_action: str) -> None:
        msg_card = pack(body, style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8), "card"))
        safe_msg = sanitize_untrusted_text(message, preserve_newlines=True, max_len=1000)
        msg_lbl = style(Gtk.Label(
            label=safe_msg or tr("Authentication is required to continue.", "继续执行此系统操作需要管理员授权。"),
            xalign=0,
        ), "auth-message")
        msg_lbl.set_line_wrap(True)
        msg_lbl.set_line_wrap_mode(Pango.WrapMode.WORD_CHAR)
        msg_lbl.set_max_width_chars(44)
        pack(msg_card, msg_lbl)

        cmd_lines: list[str] = []
        for field in ("command_line", "program", "unit", "path"):
            val = sanitize_untrusted_text(details.get(field), preserve_newlines=True, max_len=600)
            if val and val not in cmd_lines:
                cmd_lines.append(val)
        if not cmd_lines and safe_action:
            cmd_lines.append(safe_action)
        if cmd_lines:
            cmd_lbl = style(Gtk.Label(label="\n".join(cmd_lines), xalign=0), "polkit-cmd-block")
            cmd_lbl.set_line_wrap(True)
            cmd_lbl.set_line_wrap_mode(Pango.WrapMode.CHAR)
            cmd_lbl.set_selectable(True)
            cmd_lbl.set_max_width_chars(46)
            pack(msg_card, cmd_lbl)

    def _build_identity_section(self, body: Gtk.Box, identities: list[dict]) -> None:
        self.identity_combo = None
        if len(identities) > 1:
            id_row = pack(body, Gtk.Box(spacing=10))
            pack(id_row, style(Gtk.Label(label=tr("Identity", "授权账户"), xalign=0), "control-label"))
            self.identity_combo = Gtk.ComboBoxText()
            for idx, item in enumerate(identities):
                self.identity_combo.append(str(idx), sanitize_untrusted_text(item["label"], max_len=120))
            self.identity_combo.set_active(0)
            self.identity_combo.connect("changed", self._on_identity_changed)
            pack(id_row, self.identity_combo, True)
        elif identities:
            id_chip = pack(body, style(Gtk.Box(spacing=8), "data-row"))
            pack(id_chip, icon("avatar-default-symbolic", 16))
            pack(id_chip, style(Gtk.Label(label=sanitize_untrusted_text(identities[0]["label"], max_len=120), xalign=0), "control-label"), True)
            pack(id_chip, style(Gtk.Label(label=tr("Polkit", "系统鉴权")), "status-badge"))

    def _build_password_section(self, body: Gtk.Box) -> None:
        self.prompt_label = pack(body, style(Gtk.Label(label=tr("Password", "请输入密码"), xalign=0), "auth-prompt"))
        pw_row = pack(body, Gtk.Box(spacing=8))
        self.entry = style(Gtk.Entry(), "polkit-entry")
        self.entry.set_visibility(False)
        self.entry.set_input_purpose(Gtk.InputPurpose.PASSWORD)
        self.entry.set_placeholder_text(tr("Enter password…", "输入管理员密码…"))
        self.entry.connect("activate", lambda _: self.submit())
        pack(pw_row, self.entry, True)

        self.reveal_btn = style(Gtk.ToggleButton(), "small-button")
        self.reveal_btn.set_image(icon("view-reveal-symbolic", 16))
        self.reveal_btn.set_tooltip_text(tr("Show / hide password (Alt+S)", "显示或隐藏密码（Alt+S）"))
        self.reveal_btn.connect("toggled", lambda b: self.entry.set_visibility(b.get_active()))
        pack(pw_row, self.reveal_btn)

        self.info_label = pack(body, style(Gtk.Label(label="", xalign=0), "hint"))
        self.info_label.set_line_wrap(True)
        self.info_label.set_no_show_all(True)

        self.error_label = pack(body, style(Gtk.Label(label="", xalign=0), "auth-error"))
        self.error_label.set_line_wrap(True)
        self.error_label.set_no_show_all(True)

    def _selected_identity(self):
        if not self.identities:
            return None
        if self.identity_combo is not None:
            idx = self.identity_combo.get_active()
            if 0 <= idx < len(self.identities):
                return self.identities[idx]["identity"]
        return self.identities[0]["identity"]

    def _on_identity_changed(self, *_):
        if self.preview or self._finished:
            return
        self._cancel_session_only()
        # Keep cumulative _attempts across identity switches to prevent resetting the retry cap.
        self._last_error = ""
        self._set_error("")
        self._set_info("")
        self.reveal_btn.set_active(False)
        self.entry.set_text("")
        self._start_session()

    def _cancel_session_only(self):
        if self.session is not None:
            sess, self.session = self.session, None
            try:
                sess.cancel()
            except GLib.Error as err:
                print(f"Polkit session cancel failed: {err}", file=sys.stderr, flush=True)

    def _start_session(self):
        identity = self._selected_identity()
        if identity is None:
            self._finish(False, cancelled=False, error="No valid authentication identity")
            return
        self._authenticating = False
        self._awaiting_response = False
        self.entry.set_sensitive(False)
        self.auth_btn.set_sensitive(False)
        sess = PolkitAgent.Session.new(identity, self.cookie)
        sess.connect("request", self._on_request)
        sess.connect("show-info", self._on_show_info)
        sess.connect("show-error", self._on_show_error)
        sess.connect("completed", self._on_completed)
        self.session = sess
        sess.initiate()

    def _on_request(self, sess, request_text, echo_on):
        if sess is not self.session or self._finished:
            return
        # Multi-step PAM / 2FA conversations emit additional requests within the
        # same session; unlock submission so the next factor can be sent.
        self._authenticating = False
        self._awaiting_response = True
        cleaned = (request_text or "").strip().rstrip(":")
        if cleaned.lower() == "password":
            cleaned = tr("Password", "请输入密码")
        self.prompt_label.set_text(cleaned or tr("Password", "请输入密码"))
        self.entry.set_text("")
        if not echo_on and self.reveal_btn.get_active():
            self.reveal_btn.set_active(False)
        self.entry.set_visibility(bool(echo_on) or self.reveal_btn.get_active())
        self.entry.set_sensitive(True)
        self.auth_btn.set_sensitive(True)
        self.entry.grab_focus()

    def _on_show_info(self, sess, text):
        if sess is not self.session or self._finished:
            return
        self._set_info(text or "")

    def _on_show_error(self, sess, text):
        if sess is not self.session or self._finished:
            return
        detail = (text or "").strip()
        if detail:
            self._last_error = detail
        self._set_error(detail)

    def _on_completed(self, sess, gained_authorization):
        if sess is not self.session or self._finished:
            return
        self.session = None
        self._authenticating = False
        self._awaiting_response = False
        self.reveal_btn.set_active(False)
        self.entry.set_text("")
        if gained_authorization:
            self._finish(True, cancelled=False)
        else:
            self._attempts += 1
            detail = self._last_error or tr(
                "Authentication failed. Please check your password and try again.",
                "验证失败，请检查密码后重试。",
            )
            self._last_error = ""
            if self._attempts >= MAX_AUTH_ATTEMPTS:
                self._finish(False, cancelled=False, error=detail)
                return
            self._set_error(detail)
            self._start_session()

    def _set_info(self, text: str):
        self.info_label.set_text(text)
        self.info_label.set_visible(bool(text))

    def _set_error(self, text: str):
        self.error_label.set_text(text)
        self.error_label.set_visible(bool(text))

    def submit(self):
        if self._finished or self._authenticating:
            return
        if self.preview:
            self.cancel()
            return
        if self.session is None or not getattr(self, "_awaiting_response", True):
            return
        password = self.entry.get_text()
        # Wipe entry immediately so password never lingers in UI memory.
        self.entry.set_text("")
        self._last_error = ""
        self._set_error("")
        self._authenticating = True
        self._awaiting_response = False
        self.entry.set_sensitive(False)
        self.auth_btn.set_sensitive(False)
        try:
            self.session.response(password)
        except GLib.Error as err:
            self._authenticating = False
            self._awaiting_response = True
            self.entry.set_sensitive(True)
            self.auth_btn.set_sensitive(True)
            self._set_error(sanitize_untrusted_text(err, max_len=240))
        finally:
            password = ""

    def _on_key(self, _win, event):
        alt = bool(event.state & Gdk.ModifierType.MOD1_MASK)
        if event.keyval == Gdk.KEY_Escape:
            self.cancel()
            return True
        if event.keyval == Gdk.KEY_F2 or (alt and event.keyval in (Gdk.KEY_s, Gdk.KEY_S)):
            self.reveal_btn.set_active(not self.reveal_btn.get_active())
            return True
        if event.keyval in (Gdk.KEY_Left, Gdk.KEY_Right) and self.window.get_focus() in (self.cancel_btn, self.auth_btn):
            target = self.auth_btn if self.window.get_focus() is self.cancel_btn else self.cancel_btn
            target.grab_focus()
            return True
        return False

    def cancel(self, *, remote: bool = False):
        if self._finished:
            return
        self.entry.set_text("")
        self._cancel_session_only()
        self._finish(False, cancelled=True, remote=remote)

    def _finish(self, ok: bool, *, cancelled: bool, remote: bool = False, error: str = ""):
        if self._finished:
            return
        self._finished = True
        focus_idle = getattr(self, "_focus_idle", None)
        if focus_idle is not None:
            safe_source_remove(focus_idle)
            self._focus_idle = None
        if widget_alive(self.entry):
            self.entry.set_text("")
        if widget_alive(self.window):
            self.window.destroy()
        self.on_done(ok, cancelled, remote, error)


class BluezPromptDialog:
    """Modal dialog for BlueZ pairing confirmation, PIN, and passkey."""

    def __init__(self, *, mode: str, device_name: str, device_addr: str,
                 passkey_text: str = "", service_uuid: str = "", on_result):
        self.mode = mode
        self.on_result = on_result
        self._done = False
        self._focus_idle: int | None = None

        safe_name = sanitize_untrusted_text(device_name, max_len=120)
        safe_addr = sanitize_untrusted_text(device_addr, max_len=64)
        self.window, body, close_btn = _build_modal_shell(
            tr("Bluetooth Pairing", "蓝牙设备配对"),
            f"{safe_name} · {safe_addr}" if safe_addr else safe_name,
            namespace="selandia-polkit",
            width=420,
        )
        close_btn.connect("clicked", lambda _: self.reject())
        self.window.connect("delete-event", lambda *_: (self.reject(), True)[1])
        self.window.connect("key-press-event", self._on_key)

        card = pack(body, style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8), "card"))
        self.entry = None
        if mode == "confirm":
            lbl = style(Gtk.Label(label=tr("Confirm that this pairing code matches the device:",
                                           "请确认对方设备上显示的配对码与下方一致："), xalign=0), "auth-message")
            lbl.set_line_wrap(True)
            pack(card, lbl)
            code = style(Gtk.Label(label=sanitize_untrusted_text(passkey_text, max_len=32)), "auth-passkey")
            code.set_halign(Gtk.Align.CENTER)
            pack(card, code)
        elif mode in ("pin", "passkey"):
            lbl = style(Gtk.Label(label=tr("Enter the pairing PIN / passkey for this Bluetooth device:",
                                           "请输入该蓝牙设备的配对 PIN 或数字配对码："), xalign=0), "auth-message")
            lbl.set_line_wrap(True)
            pack(card, lbl)
            self.entry = style(Gtk.Entry(), "polkit-entry")
            self.entry.set_max_length(6 if mode == "passkey" else 16)
            self.entry.set_placeholder_text("000000")
            self.entry.connect("activate", lambda _: self.accept())
            pack(card, self.entry)
        else:
            lbl = style(Gtk.Label(label=tr("Allow this Bluetooth device to connect and use services?",
                                           "是否允许此蓝牙设备建立配对与连接？"), xalign=0), "auth-message")
            lbl.set_line_wrap(True)
            pack(card, lbl)
            if service_uuid:
                uuid_lbl = style(Gtk.Label(label=sanitize_untrusted_text(service_uuid, max_len=128), xalign=0), "polkit-cmd-block")
                uuid_lbl.set_line_wrap(True)
                uuid_lbl.set_line_wrap_mode(Pango.WrapMode.CHAR)
                pack(card, uuid_lbl)

        self.error_label = pack(body, style(Gtk.Label(label="", xalign=0), "auth-error"))
        self.error_label.set_line_wrap(True)
        self.error_label.set_no_show_all(True)

        actions = pack(body, Gtk.Box(spacing=8))
        actions.set_halign(Gtk.Align.END)
        self.cancel_btn = pack(actions, style(Gtk.Button(label=tr("Reject", "拒绝")), "text-button"))
        self.cancel_btn.connect("clicked", lambda _: self.reject())
        self.ok_btn = pack(actions, style(Gtk.Button(label=tr("Confirm Pair", "确认配对")), "accent-button"))
        self.ok_btn.connect("clicked", lambda _: self.accept())

        self.window.show_all()
        self.window.present()
        self._focus_idle = GLib.idle_add(self._focus_initial)

    def _focus_initial(self) -> bool:
        self._focus_idle = None
        target = self.entry or self.ok_btn
        if not self._done and widget_alive(target):
            target.grab_focus()
        return GLib.SOURCE_REMOVE

    def _show_error(self, message: str) -> None:
        lbl = getattr(self, "error_label", None)
        if widget_alive(lbl):
            lbl.set_text(message)
            lbl.set_visible(bool(message))

    def _close_with_result(self, accepted: bool, value: str) -> None:
        if self._done:
            return
        self._done = True
        focus_idle = getattr(self, "_focus_idle", None)
        if focus_idle is not None:
            safe_source_remove(focus_idle)
            self._focus_idle = None
        if self.entry is not None and widget_alive(self.entry):
            self.entry.set_text("")
        if widget_alive(self.window):
            self.window.destroy()
        self.on_result(accepted, value)

    def _on_key(self, _win, event):
        if event.keyval == Gdk.KEY_Escape:
            self.reject()
            return True
        if event.keyval in (Gdk.KEY_Left, Gdk.KEY_Right) and (self.entry is None or not self.entry.has_focus()):
            target = self.ok_btn if self.window.get_focus() is self.cancel_btn else self.cancel_btn
            target.grab_focus()
            return True
        return False

    def accept(self):
        if self._done:
            return
        value = self.entry.get_text().strip() if self.entry is not None else ""
        if self.mode == "passkey" and not _PASSKEY_RE.fullmatch(value):
            self._show_error(tr("Enter a 1–6 digit numeric passkey.", "请输入 1 至 6 位数字配对码。"))
            return
        if self.mode == "pin":
            encoded = value.encode("utf-8")
            if not (1 <= len(encoded) <= 16):
                self._show_error(tr("Enter a PIN between 1 and 16 UTF-8 bytes.", "请输入 1 至 16 字节长度的 PIN 码。"))
                return
        self._close_with_result(True, value)

    def reject(self):
        self._close_with_result(False, "")


class NativeSystemAgent:
    """Single lightweight D-Bus daemon hosting Polkit Agent + BlueZ Agent1."""

    def __init__(self, loop: GLib.MainLoop):
        self.loop = loop
        self.bus = Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
        self.polkit_reg_id = 0
        self.polkit_registered = False
        self.polkit_subject = None
        self.active_polkit: dict[str, PolkitAuthDialog] = {}
        self.bluez_reg_id = 0
        self.bluez_registered = False
        self.active_bluez: BluezPromptDialog | None = None
        self._name_watch_id = 0
        self._name_watch_ids: list[int] = []
        self._polkit_owner = ""
        self._bluez_owner = ""
        self._notify_lock = threading.Lock()
        self._notify_pending: tuple[str, str] | None = None
        self._notify_running = False
        self._polkit_locale = (
            os.environ.get("LC_ALL")
            or os.environ.get("LC_MESSAGES")
            or os.environ.get("LANG")
            or "en_US.UTF-8"
        )

    def _get_name_owner(self, bus_name: str) -> str:
        bus = getattr(self, "bus", None)
        if bus is None:
            return ""
        try:
            res = bus.call_sync(
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "GetNameOwner",
                GLib.Variant("(s)", (bus_name,)),
                None,
                Gio.DBusCallFlags.NONE,
                2000,
                None,
            )
            return str(res.unpack()[0] or "")
        except GLib.Error:
            return ""

    def _verify_sender(self, sender: str | None, bus_name: str, attr: str) -> bool:
        if not sender:
            return True
        if getattr(self, "bus", None) is None:
            # Allow synthetic unit-test doubles without a system bus connection.
            return True
        expected = getattr(self, attr, "")
        if not expected:
            expected = self._get_name_owner(bus_name)
            if expected:
                setattr(self, attr, expected)
            else:
                # Fail closed when a real D-Bus connection cannot verify the daemon owner.
                return False
        if sender == expected:
            return True
        refreshed = self._get_name_owner(bus_name)
        setattr(self, attr, refreshed)
        return bool(refreshed) and sender == refreshed

    def _queue_pairing_notification(self, device_name: str, code: str) -> None:
        safe_name = GLib.markup_escape_text(device_name)
        safe_code = GLib.markup_escape_text(code)
        lock = getattr(self, "_notify_lock", None)
        if lock is None:
            lock = threading.Lock()
            self._notify_lock = lock
            self._notify_pending = None
            self._notify_running = False

        def _drain() -> None:
            while True:
                with lock:
                    item = self._notify_pending
                    self._notify_pending = None
                    if item is None:
                        self._notify_running = False
                        return
                title, body = item
                try:
                    subprocess.run(
                        [
                            "notify-send",
                            "-a", "Selandia Bluetooth",
                            "-h", "boolean:transient:true",
                            "-h", "string:x-canonical-private-synchronous:selandia-bt-pair",
                            "--",
                            title,
                            body,
                        ],
                        stdout=subprocess.DEVNULL,
                        stderr=subprocess.DEVNULL,
                        timeout=5,
                        check=False,
                    )
                except (OSError, subprocess.SubprocessError):
                    pass

        title = tr("Bluetooth Pairing Code", "蓝牙配对码")
        body = f"{safe_name}: {safe_code}"
        with lock:
            self._notify_pending = (title, body)
            if self._notify_running:
                return
            self._notify_running = True
        threading.Thread(target=_drain, daemon=True, name="selandia-bt-notify").start()

    def _resolve_session_id(self) -> str:
        try:
            subject = Polkit.UnixSession.new_for_process_sync(os.getpid(), None)
            if subject is not None:
                sid = subject.get_session_id()
                if sid:
                    return sid
        except GLib.Error:
            pass
        env_sid = os.environ.get("XDG_SESSION_ID", "").strip()
        if env_sid:
            return env_sid
        try:
            raw = Path("/proc/self/sessionid").read_text().strip()
            if raw and raw != "4294967295":
                return raw
        except OSError:
            pass
        raise RuntimeError("Could not determine active logind session ID for Polkit registration")

    def start(self):
        self._watch_daemon_restarts()
        self._start_polkit()
        self._start_bluez()

    def _watch_daemon_restarts(self):
        if self._name_watch_id or getattr(self, "_name_watch_ids", None):
            return
        ids: list[int] = []
        # Filter strictly to PolicyKit1 and BlueZ so unrelated bus traffic never wakes the agent.
        for bus_name in ("org.freedesktop.PolicyKit1", "org.bluez"):
            sub_id = self.bus.signal_subscribe(
                "org.freedesktop.DBus",
                "org.freedesktop.DBus",
                "NameOwnerChanged",
                "/org/freedesktop/DBus",
                bus_name,
                Gio.DBusSignalFlags.NONE,
                self._on_name_owner_changed,
            )
            if sub_id:
                ids.append(sub_id)
        self._name_watch_ids = ids
        self._name_watch_id = ids[0] if ids else 0

    def _on_name_owner_changed(self, _conn, _sender, _path, _iface, _signal, params):
        name, _old_owner, new_owner = params.unpack()
        if name == "org.freedesktop.PolicyKit1":
            self._polkit_owner = str(new_owner or "")
            if not new_owner:
                self.polkit_registered = False
                for dialog in list(self.active_polkit.values()):
                    dialog.cancel(remote=True)
            elif self.polkit_reg_id and self.polkit_subject is not None:
                try:
                    self._register_polkit_agent()
                    print("Re-registered Polkit agent after polkitd restart", file=sys.stderr, flush=True)
                except Exception as err:
                    print(f"Polkit re-registration failed: {err}", file=sys.stderr, flush=True)
        elif name == "org.bluez":
            self._bluez_owner = str(new_owner or "")
            if not new_owner:
                self.bluez_registered = False
                if self.active_bluez is not None:
                    self.active_bluez.reject()
            elif self.bluez_reg_id:
                self._register_bluez_agent()

    def _register_polkit_agent(self):
        self.bus.call_sync(
            "org.freedesktop.PolicyKit1",
            "/org/freedesktop/PolicyKit1/Authority",
            "org.freedesktop.PolicyKit1.Authority",
            "RegisterAuthenticationAgent",
            GLib.Variant("((sa{sv})ss)", (self.polkit_subject, self._polkit_locale, POLKIT_OBJECT_PATH)),
            None,
            Gio.DBusCallFlags.NONE,
            10000,
            None,
        )
        self._polkit_owner = self._get_name_owner("org.freedesktop.PolicyKit1")
        self.polkit_registered = True

    def _start_polkit(self):
        if not self.polkit_reg_id:
            node = Gio.DBusNodeInfo.new_for_xml(POLKIT_AGENT_XML)
            self.polkit_reg_id = self.bus.register_object(
                POLKIT_OBJECT_PATH,
                node.interfaces[0],
                self._on_polkit_call,
                None,
                None,
            )
        sid = self._resolve_session_id()
        self.polkit_subject = ("unix-session", {"session-id": GLib.Variant("s", sid)})
        self._register_polkit_agent()

    def _register_bluez_agent(self):
        try:
            self.bus.call_sync(
                "org.bluez",
                "/org/bluez",
                "org.bluez.AgentManager1",
                "RegisterAgent",
                GLib.Variant("(os)", (BLUEZ_OBJECT_PATH, "KeyboardDisplay")),
                None,
                Gio.DBusCallFlags.NONE,
                5000,
                None,
            )
            self.bus.call_sync(
                "org.bluez",
                "/org/bluez",
                "org.bluez.AgentManager1",
                "RequestDefaultAgent",
                GLib.Variant("(o)", (BLUEZ_OBJECT_PATH,)),
                None,
                Gio.DBusCallFlags.NONE,
                5000,
                None,
            )
            self._bluez_owner = self._get_name_owner("org.bluez")
            self.bluez_registered = True
        except Exception as err:
            self.bluez_registered = False
            # Bluetooth daemon may be disabled; never block Polkit agent startup.
            print(f"BlueZ agent registration skipped: {err}", file=sys.stderr, flush=True)

    def _start_bluez(self):
        if not self.bluez_reg_id:
            try:
                node = Gio.DBusNodeInfo.new_for_xml(BLUEZ_AGENT_XML)
                self.bluez_reg_id = self.bus.register_object(
                    BLUEZ_OBJECT_PATH,
                    node.interfaces[0],
                    self._on_bluez_call,
                    None,
                    None,
                )
            except Exception as err:
                print(f"BlueZ object export skipped: {err}", file=sys.stderr, flush=True)
                return
        self._register_bluez_agent()

    def _on_polkit_call(self, _conn, sender, _path, _iface, method, params, invocation):
        try:
            if not self._verify_sender(sender, "org.freedesktop.PolicyKit1", "_polkit_owner"):
                invocation.return_dbus_error(
                    "org.freedesktop.DBus.Error.AccessDenied",
                    "Caller is not org.freedesktop.PolicyKit1",
                )
                return

            if method == "BeginAuthentication":
                action_id, message, _icon_name, details, cookie, raw_ids = params.unpack()
                identities = parse_identities(raw_ids)
                if not identities:
                    invocation.return_dbus_error("org.freedesktop.PolicyKit1.Error.Failed",
                                                 "No eligible administrator identity")
                    return

                prev = self.active_polkit.get(cookie)
                if prev is not None:
                    prev.cancel(remote=True)

                dialog_ref: list[PolkitAuthDialog | None] = [None]

                def done(ok: bool, cancelled: bool, _remote: bool, error: str):
                    cur = dialog_ref[0]
                    if cur is not None and self.active_polkit.get(cookie) is cur:
                        del self.active_polkit[cookie]
                    if ok:
                        invocation.return_value(None)
                    elif cancelled:
                        invocation.return_dbus_error("org.freedesktop.PolicyKit1.Error.Cancelled",
                                                     "Authentication cancelled by user")
                    else:
                        invocation.return_dbus_error("org.freedesktop.PolicyKit1.Error.Failed",
                                                     error or "Authentication failed")

                dialog = PolkitAuthDialog(
                    action_id=action_id,
                    message=message,
                    details=details or {},
                    cookie=cookie,
                    identities=identities,
                    on_done=done,
                )
                dialog_ref[0] = dialog
                if not dialog._finished:
                    self.active_polkit[cookie] = dialog
                return

            if method == "CancelAuthentication":
                (cookie,) = params.unpack()
                dialog = self.active_polkit.get(cookie)
                if dialog is not None:
                    dialog.cancel(remote=True)
                invocation.return_value(None)
                return

            invocation.return_dbus_error("org.freedesktop.DBus.Error.UnknownMethod", method)
        except Exception as err:
            print(f"Polkit D-Bus handler error ({method}): {err}", file=sys.stderr, flush=True)
            invocation.return_dbus_error("org.freedesktop.PolicyKit1.Error.Failed", str(err) or "Internal agent error")

    def _bluez_device_info(self, device_path: str) -> tuple[str, str]:
        try:
            res = self.bus.call_sync(
                "org.bluez",
                device_path,
                "org.freedesktop.DBus.Properties",
                "GetAll",
                GLib.Variant("(s)", ("org.bluez.Device1",)),
                None,
                Gio.DBusCallFlags.NONE,
                2000,
                None,
            )
            props = res.unpack()[0]
            return str(props.get("Alias") or props.get("Name") or device_path.rsplit("/", 1)[-1]), str(props.get("Address") or "")
        except Exception:
            return device_path.rsplit("/", 1)[-1], ""

    def _launch_bluez_prompt(self, *, mode: str, name: str, addr: str, on_result,
                             passkey_text: str = "", service_uuid: str = "") -> None:
        dialog_ref: list[BluezPromptDialog | None] = [None]

        def _wrapped(ok: bool, val: str) -> None:
            if dialog_ref[0] is not None and self.active_bluez is dialog_ref[0]:
                self.active_bluez = None
            on_result(ok, val)

        dlg = BluezPromptDialog(
            mode=mode, device_name=name, device_addr=addr,
            passkey_text=passkey_text, service_uuid=service_uuid, on_result=_wrapped,
        )
        dialog_ref[0] = dlg
        if not dlg._done:
            self.active_bluez = dlg

    def _on_bluez_call(self, _conn, sender, _path, _iface, method, params, invocation):
        try:
            if not self._verify_sender(sender, "org.bluez", "_bluez_owner"):
                invocation.return_dbus_error("org.freedesktop.DBus.Error.AccessDenied", "Caller is not org.bluez")
                return
            if method == "Release":
                invocation.return_value(None)
                return
            if method == "Cancel":
                if self.active_bluez is not None:
                    self.active_bluez.reject()
                invocation.return_value(None)
                return
            if method in ("DisplayPasskey", "DisplayPinCode"):
                args = params.unpack()
                name, _addr = self._bluez_device_info(args[0])
                code = format_passkey(args[1]) if method == "DisplayPasskey" else str(args[1])
                self._queue_pairing_notification(name, code)
                invocation.return_value(None)
                return

            if self.active_bluez is not None:
                self.active_bluez.reject()

            args = params.unpack()
            name, addr = self._bluez_device_info(args[0])
            if method == "RequestConfirmation":
                self._launch_bluez_prompt(
                    mode="confirm", name=name, addr=addr, passkey_text=format_passkey(args[1]),
                    on_result=lambda ok, _v: (
                        invocation.return_value(None) if ok
                        else invocation.return_dbus_error("org.bluez.Error.Rejected", "Pairing rejected")
                    ),
                )
            elif method == "RequestPinCode":
                self._launch_bluez_prompt(
                    mode="pin", name=name, addr=addr,
                    on_result=lambda ok, val: (
                        invocation.return_value(GLib.Variant("(s)", (val,)))
                        if (ok and 1 <= len(val.encode("utf-8")) <= 16)
                        else invocation.return_dbus_error("org.bluez.Error.Rejected", "PIN entry cancelled")
                    ),
                )
            elif method == "RequestPasskey":
                self._launch_bluez_prompt(
                    mode="passkey", name=name, addr=addr,
                    on_result=lambda ok, val: (
                        invocation.return_value(GLib.Variant("(u)", (int(val),)))
                        if (ok and _PASSKEY_RE.fullmatch(val))
                        else invocation.return_dbus_error("org.bluez.Error.Rejected", "Passkey entry cancelled")
                    ),
                )
            elif method in ("RequestAuthorization", "AuthorizeService"):
                service_uuid = str(args[1]) if method == "AuthorizeService" and len(args) > 1 else ""
                self._launch_bluez_prompt(
                    mode="authorize", name=name, addr=addr, service_uuid=service_uuid,
                    on_result=lambda ok, _v: (
                        invocation.return_value(None) if ok
                        else invocation.return_dbus_error("org.bluez.Error.Rejected", "Authorization denied")
                    ),
                )
            else:
                invocation.return_dbus_error("org.freedesktop.DBus.Error.UnknownMethod", method)
        except Exception as err:
            print(f"BlueZ D-Bus handler error ({method}): {err}", file=sys.stderr, flush=True)
            invocation.return_dbus_error("org.bluez.Error.Rejected", str(err) or "Internal agent error")

    def stop(self):
        watch_ids = list(dict.fromkeys(
            sid for sid in (*getattr(self, "_name_watch_ids", ()), self._name_watch_id) if sid
        ))
        self._name_watch_ids = []
        self._name_watch_id = 0
        for sid in watch_ids:
            try:
                self.bus.signal_unsubscribe(sid)
            except GLib.Error:
                pass
        for dialog in list(self.active_polkit.values()):
            dialog.cancel(remote=True)
        if self.active_bluez is not None:
            self.active_bluez.reject()
        if self.polkit_registered and self.polkit_subject is not None:
            try:
                self.bus.call_sync(
                    "org.freedesktop.PolicyKit1",
                    "/org/freedesktop/PolicyKit1/Authority",
                    "org.freedesktop.PolicyKit1.Authority",
                    "UnregisterAuthenticationAgent",
                    GLib.Variant("((sa{sv})s)", (self.polkit_subject, POLKIT_OBJECT_PATH)),
                    None,
                    Gio.DBusCallFlags.NONE,
                    3000,
                    None,
                )
            except GLib.Error:
                pass
            self.polkit_registered = False
        if self.polkit_reg_id:
            self.bus.unregister_object(self.polkit_reg_id)
            self.polkit_reg_id = 0
        if self.bluez_registered:
            try:
                self.bus.call_sync(
                    "org.bluez",
                    "/org/bluez",
                    "org.bluez.AgentManager1",
                    "UnregisterAgent",
                    GLib.Variant("(o)", (BLUEZ_OBJECT_PATH,)),
                    None,
                    Gio.DBusCallFlags.NONE,
                    2000,
                    None,
                )
            except GLib.Error:
                pass
            self.bluez_registered = False
        if self.bluez_reg_id:
            self.bus.unregister_object(self.bluez_reg_id)
            self.bluez_reg_id = 0


def _add_unix_signal(sig: int, callback) -> None:
    try:
        gi.require_version("GLibUnix", "2.0")
        from gi.repository import GLibUnix
        GLibUnix.signal_add(GLib.PRIORITY_DEFAULT, sig, callback)
    except (ValueError, ImportError):
        GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, sig, callback)


def run_preview():
    """Render a safe local preview dialog (no D-Bus registration or PAM session)."""
    if not Gtk.init_check()[0]:
        return 1
    loop = GLib.MainLoop()
    user = pwd.getpwuid(os.getuid())
    PolkitAuthDialog(
        action_id="org.freedesktop.policykit.exec",
        message=tr("Authentication is required to run `/usr/bin/ufw status verbose` as the super user.",
                   "需要管理员授权才能运行系统防火墙配置（/usr/bin/ufw）。"),
        details={"command_line": "/usr/bin/ufw status verbose"},
        cookie="preview",
        identities=[{"kind": "unix-user", "uid": os.getuid(), "username": user.pw_name,
                     "label": user.pw_name, "identity": None}],
        on_done=lambda *_: loop.quit(),
        preview=True,
    )
    _add_unix_signal(signal.SIGTERM, lambda *_: (loop.quit(), False)[1])
    loop.run()
    return 0


def main(argv=None) -> int:
    _harden_process_memory()
    args = sys.argv[1:] if argv is None else argv
    if args == ["--preview"]:
        return run_preview()
    if args:
        print("Usage: polkit_agent.py [--preview]", file=sys.stderr)
        return 2
    if not Gtk.init_check()[0]:
        print("Wayland display required for Selandia Polkit Agent", file=sys.stderr)
        return 1

    loop = GLib.MainLoop()
    agent = NativeSystemAgent(loop)
    try:
        agent.start()
    except Exception as err:
        print(f"Failed to register native Polkit agent: {err}", file=sys.stderr, flush=True)
        agent.stop()
        return 1

    def shutdown(*_):
        agent.stop()
        loop.quit()
        return GLib.SOURCE_REMOVE

    for sig in (signal.SIGTERM, signal.SIGINT):
        _add_unix_signal(sig, shutdown)

    try:
        loop.run()
    finally:
        agent.stop()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
