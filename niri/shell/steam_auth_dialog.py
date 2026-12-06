#!/usr/bin/env python3
"""Standard WebKitGTK 4.1 Steam Community sign-in dialog (QR code / Steam Guard)."""
from __future__ import annotations

import logging
import os
import re

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gio, GLib, Gtk

from _ui_runtime import safe_source_remove, widget_alive
from i18n import tr
import steam_workshop

_LOG = logging.getLogger(__name__)
LOGIN_URL = "https://steamcommunity.com/login/home/?goto=app%2F431960%2Fworkshop%2F"
_STEAM_TITLE_RE = re.compile(r"Steam Community :: (.+)$")


def webkit_available() -> bool:
    try:
        gi.require_version("WebKit2", "4.1")
        from gi.repository import WebKit2  # noqa: F401
        return True
    except (ImportError, ValueError):
        return False


def _show_missing_webkit_dialog(parent) -> None:
    msg = Gtk.MessageDialog(
        transient_for=parent,
        modal=True,
        message_type=Gtk.MessageType.WARNING,
        buttons=Gtk.ButtonsType.OK,
        text=tr("webkit2gtk-4.1 is required for embedded Steam sign-in",
                "内置 Steam 社区登录需要安装 webkit2gtk-4.1"),
    )
    msg.format_secondary_text("sudo pacman -S --needed webkit2gtk-4.1")
    msg.run()
    msg.destroy()


def _create_webkit_context(webkit_mod):
    data_root = steam_workshop.webkit_data_dir()
    if data_root.is_symlink():
        raise OSError(f"Refusing symlinked WebKit data directory: {data_root}")
    data_root.mkdir(mode=0o700, parents=True, exist_ok=True)
    os.chmod(data_root, 0o700)
    data_mgr = webkit_mod.WebsiteDataManager(
        base_data_directory=str(data_root / "data"),
        base_cache_directory=str(data_root / "cache"),
    )
    context = webkit_mod.WebContext.new_with_website_data_manager(data_mgr)
    cookie_mgr = context.get_cookie_manager()
    cookie_mgr.set_persistent_storage(
        str(data_root / "cookies.sqlite"),
        webkit_mod.CookiePersistentStorage.SQLITE,
    )
    cookie_mgr.set_accept_policy(webkit_mod.CookieAcceptPolicy.ALWAYS)
    return context, cookie_mgr


def _extract_persona(title: str) -> str:
    match = _STEAM_TITLE_RE.search(title or "")
    if match and "Workshop" not in match.group(1):
        return match.group(1).strip()
    return ""


def open_steam_login_dialog(parent, on_authenticated) -> None:
    """Present Valve's official Steam Community login page inside a modal WebKitGTK dialog.

    As soon as Valve issues the standard ``steamLoginSecure`` + ``sessionid`` cookies
    on ``steamcommunity.com``, the session is persisted (mode 0600), ``on_authenticated``
    is invoked, and the dialog closes automatically.
    """
    if not webkit_available():
        _show_missing_webkit_dialog(parent)
        return

    gi.require_version("WebKit2", "4.1")
    from gi.repository import WebKit2

    context, cookie_mgr = _create_webkit_context(WebKit2)

    dialog = Gtk.Dialog(
        title=tr("Sign in to Steam Community", "登录 Steam 社区（支持手机令牌扫码）"),
        transient_for=parent,
        modal=True,
    )
    dialog.set_default_size(520, 680)
    dialog.add_button(tr("Cancel", "取消"), Gtk.ResponseType.CANCEL)

    area = dialog.get_content_area()
    area.set_spacing(6)
    hint = Gtk.Label(
        label=tr(
            "Sign in with Steam Mobile QR code or password to enable subscribing, unsubscribing and posting comments.",
            "使用 Steam 手机扫码或账号密码登录后，即可订阅、取消订阅与发表评论。",
        ),
        xalign=0,
    )
    hint.set_line_wrap(True)
    hint.set_margin_start(12)
    hint.set_margin_end(12)
    hint.set_margin_top(8)
    area.pack_start(hint, False, False, 0)

    status_lbl = Gtk.Label(label=tr("Loading Steam Community…", "正在加载 Steam 官方登录页…"), xalign=0)
    status_lbl.set_margin_start(12)
    status_lbl.set_margin_end(12)
    area.pack_start(status_lbl, False, False, 0)

    webview = WebKit2.WebView.new_with_context(context)
    webview.set_vexpand(True)
    webview.set_hexpand(True)
    area.pack_start(webview, True, True, 0)

    state: dict[str, object] = {"done": False, "timer": None, "cancellable": Gio.Cancellable()}

    def _stop_timer() -> None:
        sid = state["timer"]
        state["timer"] = None
        if isinstance(sid, int):
            safe_source_remove(sid)

    def finish_check(mgr, result) -> None:
        if state["done"] or not widget_alive(dialog):
            return
        try:
            cookies = mgr.get_cookies_finish(result)
        except (GLib.Error, RuntimeError) as exc:
            _LOG.debug("Steam cookie probe did not complete: %s", exc)
            return
        jar: dict[str, str] = {}
        try:
            for cookie in cookies or []:
                try:
                    jar[cookie.get_name()] = cookie.get_value()
                except (GLib.Error, AttributeError, TypeError) as exc:
                    _LOG.debug("Skipping unreadable WebKit cookie: %s", exc)
            secure = jar.get("steamLoginSecure", "")
            steamid = steam_workshop.extract_steamid_from_cookie(secure)
            if not (secure and steamid):
                return
            state["done"] = True
            _stop_timer()
            persona = _extract_persona(webview.get_title() if widget_alive(webview) else "")
            try:
                session = steam_workshop.save_session(jar, steamid=steamid, persona=persona)
            except (OSError, ValueError, RuntimeError) as exc:
                state["done"] = False
                if widget_alive(status_lbl):
                    status_lbl.set_text(
                        tr("Could not save Steam session: ", "无法保存 Steam 登录状态：") + str(exc)
                    )
                return
        finally:
            jar.clear()
        if widget_alive(dialog):
            dialog.destroy()
        if callable(on_authenticated):
            on_authenticated(session)

    def probe_cookies(*_args) -> bool:
        if state["done"] or not widget_alive(dialog):
            state["timer"] = None
            return False
        cookie_mgr.get_cookies("https://steamcommunity.com", state["cancellable"], finish_check)
        return True

    def on_load_changed(_view, event) -> None:
        if event == WebKit2.LoadEvent.FINISHED and widget_alive(status_lbl):
            status_lbl.set_text(tr("Ready — scan QR code or enter credentials.", "就绪 — 请扫码或输入 Steam 账号登录。"))
            probe_cookies()

    def on_destroy(*_args) -> None:
        state["done"] = True
        _stop_timer()
        cancellable = state["cancellable"]
        if isinstance(cancellable, Gio.Cancellable):
            cancellable.cancel()

    webview.connect("load-changed", on_load_changed)
    webview.load_uri(LOGIN_URL)
    state["timer"] = GLib.timeout_add(1200, probe_cookies)

    dialog.connect("destroy", on_destroy)
    dialog.connect("response", lambda dlg, _resp: dlg.destroy())
    dialog.show_all()
