#!/usr/bin/env python3
"""Standard WebKitGTK 4.1 Steam Community sign-in dialog (QR code / Steam Guard)."""
from __future__ import annotations

import os
import re

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk

from i18n import tr
import steam_workshop

LOGIN_URL = "https://steamcommunity.com/login/home/?goto=app%2F431960%2Fworkshop%2F"


def webkit_available() -> bool:
    try:
        gi.require_version("WebKit2", "4.1")
        from gi.repository import WebKit2  # noqa: F401
        return True
    except (ImportError, ValueError):
        return False


def open_steam_login_dialog(parent, on_authenticated) -> None:
    """Present Valve's official Steam Community login page inside a modal WebKitGTK dialog.

    As soon as Valve issues the standard ``steamLoginSecure`` + ``sessionid`` cookies
    on ``steamcommunity.com``, the session is persisted (mode 0600), ``on_authenticated``
    is invoked, and the dialog closes automatically.
    """
    if not webkit_available():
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
        return

    gi.require_version("WebKit2", "4.1")
    from gi.repository import WebKit2

    data_root = steam_workshop.webkit_data_dir()
    data_root.mkdir(mode=0o700, parents=True, exist_ok=True)
    os.chmod(data_root, 0o700)
    data_mgr = WebKit2.WebsiteDataManager(
        base_data_directory=str(data_root / "data"),
        base_cache_directory=str(data_root / "cache"),
    )
    context = WebKit2.WebContext.new_with_website_data_manager(data_mgr)
    cookie_mgr = context.get_cookie_manager()
    cookie_mgr.set_persistent_storage(
        str(data_root / "cookies.sqlite"),
        WebKit2.CookiePersistentStorage.SQLITE,
    )
    cookie_mgr.set_accept_policy(WebKit2.CookieAcceptPolicy.ALWAYS)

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

    state = {"done": False, "timer": None}

    def finish_check(mgr, result):
        if state["done"]:
            return
        try:
            cookies = mgr.get_cookies_finish(result)
        except Exception:
            return
        jar: dict[str, str] = {}
        for c in cookies or []:
            try:
                jar[c.get_name()] = c.get_value()
            except Exception:
                pass
        secure = jar.get("steamLoginSecure", "")
        steamid = steam_workshop.extract_steamid_from_cookie(secure)
        if secure and steamid:
            state["done"] = True
            if state["timer"]:
                GLib.source_remove(state["timer"])
                state["timer"] = None
            title = webview.get_title() or ""
            persona = ""
            m = re.search(r"Steam Community :: (.+)$", title)
            if m and "Workshop" not in m.group(1):
                persona = m.group(1).strip()
            session = steam_workshop.save_session(jar, steamid=steamid, persona=persona)
            dialog.destroy()
            if on_authenticated:
                on_authenticated(session)

    def probe_cookies(*_):
        if state["done"]:
            return False
        cookie_mgr.get_cookies("https://steamcommunity.com", None, finish_check)
        return True

    def on_load_changed(_view, event):
        if event == WebKit2.LoadEvent.FINISHED:
            status_lbl.set_text(tr("Ready — scan QR code or enter credentials.", "就绪 — 请扫码或输入 Steam 账号登录。"))
            probe_cookies()

    webview.connect("load-changed", on_load_changed)
    webview.load_uri(LOGIN_URL)
    state["timer"] = GLib.timeout_add(1200, probe_cookies)

    def on_destroy(*_):
        state["done"] = True
        if state["timer"]:
            GLib.source_remove(state["timer"])
            state["timer"] = None

    dialog.connect("destroy", on_destroy)
    dialog.connect("response", lambda dlg, _resp: dlg.destroy())
    dialog.show_all()
