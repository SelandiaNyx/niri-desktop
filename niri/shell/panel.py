#!/usr/bin/env python3
"""Selandia Niri — Native GTK3 Control Center & Layer-Shell Panels."""
from __future__ import annotations

import datetime
import importlib
import logging
import os
import platform
import subprocess
import sys
import threading
import time
from types import SimpleNamespace

import gi
from _ui_runtime import resolve_display_id, rgba_visual_or_none, safe_source_remove, widget_alive
from drawers import BoundedCanvas
from panel_motion import PanelMotion, animations_enabled, configure_stack
from page_host import PageEntry, PageHost, PageMap, PageSpec
from background_tasks import READ_POOL
from surface_registry import CONTROL_MODES, DRAWER_SIDES, SURFACE_COPY, SURFACE_KEYS
from i18n import tr, tr_legacy
from navigation_catalog import PAGE_BY_KEY, PAGE_KEYS, PAGE_SUBTITLES, PAGES, resolve_route
from settings_navigation import SettingsNavigation
from command_palette import CommandPalette
from control_widgets import icon, prepare_icon_theme, style
from scroll_guard import protect as protect_scroll, handle as handle_scroll
from panel_support import (
    BASE,
    DESKTOP,
    ENV,
    capture,
    probe,
    power_runtime_state,
    bluetooth_state,
    set_bluetooth,
    panel_monitor,
    label,
    box,
    button,
    pack,
    scroller,
)
from panel_audio import AudioPage
from panel_system import SystemPage
from panel_appearance import AppearancePage
from panel_quick import QuickControlsPage
from panel_ai import AiPage

gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
gi.require_version("GtkLayerShell", "0.1")
from gi.repository import Gdk, Gio, GLib, Gtk, GtkLayerShell, Pango

_LOG = logging.getLogger(__name__)
_MAX_NAV_HISTORY = 64
_FALLBACK_MONITOR_GEOMETRY = SimpleNamespace(width=1280, height=800)

_SETTINGS_PAGE_SPECS: dict[str, tuple[str, str]] = {
    "performance": ("panel_performance", "PerformancePage"),
    "gaming": ("panel_gaming", "GamingPage"),
    "network": ("panel_network", "NetworkPage"),
    "bluetooth": ("panel_bluetooth", "BluetoothPage"),
    "remote": ("panel_remote", "RemotePage"),
    "input": ("desktop_controls", "InputSettings"),
    "storage": ("panel_storage", "StoragePage"),
    "desktop": ("desktop_controls", "DesktopSettings"),
    "capture": ("panel_capture", "CapturePage"),
    "services": ("panel_services", "ServicesPage"),
    "logs": ("panel_logs", "LogsPage"),
    "packages": ("panel_packages", "PackagesPage"),
    "backup": ("panel_backup", "BackupPage"),
    "configs": ("panel_configs", "ConfigsPage"),
    "virtualization": ("panel_virtualization", "VirtualizationPage"),
    "security": ("panel_security", "SecurityPage"),
    "power": ("system_controls", "PowerSettings"),
    "notifications": ("system_controls", "NotificationSettings"),
    "preferences": ("panel_preferences", "PreferencesPage"),
}


def _release_live_inflight(panel_obj) -> None:
    """Release any in-flight LIVE probe locks tied to a destroyed panel without eager imports."""
    mod = sys.modules.get("omni_ui")
    live = getattr(mod, "LIVE", None) if mod is not None else None
    release = getattr(live, "release_panel", None)
    if callable(release):
        try:
            release(panel_obj)
        except Exception as exc:
            _LOG.debug("Unable to release live probe state on destroy: %s", exc)


def _fallback_geometry(widget: Gtk.Widget):
    screen = widget.get_screen() if widget is not None else None
    if screen is not None:
        try:
            sw = int(screen.get_width())
            sh = int(screen.get_height())
            if sw >= 320 and sh >= 240:
                return SimpleNamespace(width=sw, height=sh)
        except (AttributeError, TypeError, ValueError):
            pass
    return _FALLBACK_MONITOR_GEOMETRY


def _notify_island_perf(perf_backend, st: dict | None = None) -> None:
    try:
        import island
        island.send("perf", **perf_backend.bar_payload(st))
    except (ImportError, OSError, RuntimeError, ValueError) as exc:
        _LOG.debug("Unable to push perf state to island: %s", exc)


class Tasks:
    """Application-level lifetime for work that must not be truncated."""

    def __init__(self, application):
        self.application = application
        self.lock = threading.Lock()
        self.active = 0
        self.finish_requested = False

    def begin(self):
        with self.lock:
            self.active += 1
        self.application.hold()

    def end(self):
        with self.lock:
            self.active = max(0, self.active - 1)
            quit_now = self.finish_requested and not self.active
        self.application.release()
        if quit_now:
            self.application.quit()

    def request_finish(self):
        """Return True when nothing is left to commit and the app may quit."""
        with self.lock:
            self.finish_requested = True
            return not self.active

    def resume(self):
        with self.lock:
            self.finish_requested = False


class Panel(AudioPage, SystemPage, AppearancePage, QuickControlsPage, AiPage, Gtk.ApplicationWindow):
    def __init__(self, app, mode: str):
        requested_tab, requested_subtab = resolve_route(mode) if mode in CONTROL_MODES and mode != "control" else ("quick", None)
        mode = "control" if mode in CONTROL_MODES else mode
        super().__init__(application=app, title=f"Selandia · {mode}")
        self.mode = mode
        self.alive = True
        self._destroyed = False
        self.closing = False
        self._close_callback = None
        self._nav_history: list[tuple[str, str | None]] = []
        self._nav_index = -1
        self._shortcut_timer: int | None = None
        self._shortcut_category = "all"
        self._perf_epoch = 0
        self.command_palette = None
        self.header_avatar_image = None
        self.header_perf_btn = None
        self.drawer_side = DRAWER_SIDES.get(mode)
        app.tasks.resume()
        from appearance import load_settings
        preferences = load_settings()
        self.reduced_motion = bool(preferences.get("reduced_motion", False))
        gtk_settings = self.get_settings()
        if gtk_settings is not None:
            gtk_settings.set_property("gtk-application-prefer-dark-theme", preferences.get("color_mode", "dark") == "dark")
        self.active_popover = None
        self.pending: set[int] = set()
        self.quick_tick_source: int | None = None
        self.audio_tick_source: int | None = None
        self.metrics_tick_source: int | None = None
        self.page_host: PageHost | None = None
        self.connect("destroy", self.on_destroy)
        self.connect("unmap", self.on_unmap)
        self.connect("key-press-event", self.on_key)
        self.add_events(Gdk.EventMask.BUTTON_PRESS_MASK)
        self.connect("button-press-event", self.on_button)

        width, height = self._configure_window(mode, preferences)
        self._build_surface_shell(mode, width, height)
        self._build_header(mode)

        self.content = pack(self.surface, box(spacing=12, css="panel-content"), True)
        self.status = label("", "status", wrap=True)
        self.status.set_no_show_all(True)
        self.status.set_margin_start(22)
        self.status.set_margin_end(22)
        self.status.set_margin_bottom(14)
        pack(self.surface, self.status)
        if mode == "control":
            self.build_control()
            self.command_palette = CommandPalette(self)
            self.shell.add_overlay(self.command_palette)
            self.protect_scroll_controls(self.content)
            self.control_stack.show_all()
            self.select_control_tab(requested_tab, subtab=requested_subtab)
        elif mode == "shortcuts":
            self.build_shortcuts()
        elif mode == "calendar":
            self.build_calendar()
        else:
            self.build_ai()

    def _schedule_idle(self, callback) -> int | None:
        """Schedule a one-shot GLib idle callback tracked in ``self.pending``."""
        if not self.alive:
            return None
        source_box: list[int | None] = [None]

        def _run() -> bool:
            sid = source_box[0]
            if sid is not None:
                self.pending.discard(sid)
            if self.alive:
                callback()
            return GLib.SOURCE_REMOVE

        sid = GLib.idle_add(_run)
        source_box[0] = sid
        self.pending.add(sid)
        return sid

    def _configure_window(self, mode: str, preferences: dict) -> tuple[int, int]:
        self.set_decorated(False)
        self.set_resizable(False)
        self.set_app_paintable(True)
        visual = rgba_visual_or_none(self)
        if visual is not None:
            self.set_visual(visual)
        ctx = self.get_style_context()
        ctx.add_class("glass-window")
        ctx.add_class(f"{mode}-window")
        if not animations_enabled(self, not self.reduced_motion):
            ctx.add_class("reduce-motion")
        if mode == "control":
            ctx.add_class("control-center-window")

        display = Gdk.Display.get_default()
        monitor = panel_monitor(display)
        geometry = monitor.get_geometry() if monitor is not None else _fallback_geometry(self)
        font_size = preferences.get("font_size", 16)
        from panel_geometry import dimensions, drawer_geometry
        if self.drawer_side:
            width, height, drawer_top = drawer_geometry(
                self.drawer_side, geometry.width, geometry.height, font_size)
        else:
            width, height = dimensions(mode, geometry.width, geometry.height)
            drawer_top = None
        self.panel_width = width
        self.available_height = height if self.drawer_side else max(240, geometry.height - 82)
        self.drawer_top = drawer_top
        self.drawer_travel = (-width if self.drawer_side == "left" else width) if self.drawer_side else 0
        self.set_default_size(width, height)
        self.set_size_request(
            width,
            -1 if self.drawer_side else (height if mode in ("shortcuts", "control") else -1),
        )
        if mode != "control" and GtkLayerShell.is_supported():
            GtkLayerShell.init_for_window(self)
            GtkLayerShell.set_namespace(self, f"selandia-{mode}")
            GtkLayerShell.set_layer(self, GtkLayerShell.Layer.OVERLAY)
            GtkLayerShell.set_keyboard_mode(self, GtkLayerShell.KeyboardMode.ON_DEMAND)
            GtkLayerShell.set_exclusive_zone(self, -1)
            if monitor is not None:
                GtkLayerShell.set_monitor(self, monitor)
            if self.drawer_side:
                edge = (GtkLayerShell.Edge.LEFT if self.drawer_side == "left"
                        else GtkLayerShell.Edge.RIGHT)
                GtkLayerShell.set_anchor(self, edge, True)
                GtkLayerShell.set_anchor(self, GtkLayerShell.Edge.TOP, True)
                GtkLayerShell.set_anchor(self, GtkLayerShell.Edge.BOTTOM, True)
                GtkLayerShell.set_margin(self, edge, 16)
                GtkLayerShell.set_margin(self, GtkLayerShell.Edge.TOP, drawer_top)
                GtkLayerShell.set_margin(self, GtkLayerShell.Edge.BOTTOM, 16)
        else:
            self.set_position(Gtk.WindowPosition.CENTER)
        return width, height

    def _build_surface_shell(self, mode: str, width: int, height: int) -> None:
        self.surface = box(spacing=0, css="glass-surface")
        self.drawer_host = None
        if self.drawer_side:
            self.drawer_host = BoundedCanvas(width, height)
            self.add(self.drawer_host)
            self.surface.set_size_request(width, height)
            self.drawer_host.set_child(self.surface)
        elif mode == "control":
            self.shell = Gtk.Overlay()
            self.add(self.shell)
            self.shell.add(self.surface)
            self.frame = Gtk.Box()
            self.frame.set_halign(Gtk.Align.FILL)
            self.frame.set_valign(Gtk.Align.FILL)
            self.frame.set_hexpand(True)
            self.frame.set_vexpand(True)
            self.frame.set_can_focus(False)
            self.frame.get_style_context().add_class("panel-frame")
            self.shell.add_overlay(self.frame)
            try:
                Gtk.Overlay.set_overlay_pass_through(self.shell, self.frame, True)
            except AttributeError:
                pass
        else:
            self.add(self.surface)
        offset_setter = self.drawer_host.move_child if self.drawer_host is not None else None
        self.motion = PanelMotion(
            self.surface,
            enabled=lambda: not self.reduced_motion,
            offset_setter=offset_setter,
            travel=self.drawer_travel,
        )
        if self.drawer_host is not None:
            self.surface.set_opacity(0.0)
            self.drawer_host.move_child(self.drawer_travel)
        self.connect("map", self.on_map)

    def _build_header(self, mode: str) -> None:
        header = pack(self.surface, box(False, 10, "panel-header"))
        if mode == "control":
            header.get_style_context().add_class("control-header")
        elif mode in ("ai", "calendar"):
            try:
                import domain_art
                gi.require_version("GdkPixbuf", "2.0")
                from gi.repository import GdkPixbuf
                art_path = domain_art.surface(mode)
                if art_path.is_file():
                    scale = max(1, self.get_scale_factor())
                    pix = GdkPixbuf.Pixbuf.new_from_file_at_scale(str(art_path), 48 * scale, 48 * scale, True)
                    art_frame = box(spacing=0, css="surface-art-frame")
                    art_frame.set_valign(Gtk.Align.CENTER)
                    img = Gtk.Image.new_from_surface(Gdk.cairo_surface_create_from_pixbuf(pix, scale, None))
                    pack(art_frame, img)
                    pack(header, art_frame)
            except (ImportError, GLib.Error, OSError, ValueError) as exc:
                _LOG.debug("Unable to load header artwork for %s: %s", mode, exc)
        titles = pack(header, box(spacing=2), True)
        if mode == "control":
            titles.set_valign(Gtk.Align.CENTER)
            titles.set_margin_bottom(6)
            titles.set_margin_top(2)
            pack(titles, label(tr("Selandia Control Center", "Selandia 控制中心"), "control-heading"))
            kernel_ver = platform.release().split("-")[0]
            spec_lbl = label(f"{platform.node()} · Arch Linux {kernel_ver} · Niri", "control-caption", localize=False)
            spec_lbl.set_ellipsize(Pango.EllipsizeMode.END)
            pack(titles, spec_lbl)
            self._build_control_header_actions(header)
        else:
            copy = SURFACE_COPY[mode]
            title, subtitle = tr(copy[0], copy[1]), tr(copy[2], copy[3])
            pack(titles, label("SELANDIA DESKTOP", "eyebrow", localize=False))
            pack(titles, label(title, "panel-title"))
            pack(titles, label(subtitle, "subtitle"))
        close = pack(header, button("×", self.request_close, "close-button", tr("Close (Esc)", "关闭（Esc）")))
        close.set_valign(Gtk.Align.CENTER)

    def _build_control_header_actions(self, header: Gtk.Box) -> None:
        # Quick performance switcher pill right inside the Control Center header
        perf_pill = style(Gtk.Button(label=tr("⚖ Balanced", "⚖ 平衡模式")), "header-perf-btn")
        perf_pill.set_valign(Gtk.Align.CENTER)
        perf_pill.set_tooltip_text(tr("Click to cycle performance mode · Right-click to open Performance",
                                      "左键切换性能模式 · 右键打开性能页面"))
        perf_pill.connect("clicked", lambda _: self.cycle_header_perf())
        perf_pill.connect("button-press-event", self._on_header_perf_button)
        pack(header, perf_pill)
        self.header_perf_btn = perf_pill
        self._init_header_perf()

        defaults_pill = style(Gtk.Button(label=tr("↺ Defaults", "↺ 默认配置")), "header-defaults-btn")
        defaults_pill.set_valign(Gtk.Align.CENTER)
        defaults_pill.set_tooltip_text(tr("System configuration check and safe default restore",
                                          "系统配置检查与一键恢复默认配置"))
        defaults_pill.connect("clicked", lambda _: self.select_control_tab("backup", subtab="recovery"))
        pack(header, defaults_pill)
        self.header_defaults_btn = defaults_pill

        nav_back = pack(header, button("‹", self.nav_back, "close-button", tr("Back (Alt+Left)", "后退（Alt+左）")))
        nav_back.set_valign(Gtk.Align.CENTER)
        self.nav_back_btn = nav_back
        nav_fwd = pack(header, button("›", self.nav_forward, "close-button", tr("Forward (Alt+Right)", "前进（Alt+右）")))
        nav_fwd.set_valign(Gtk.Align.CENTER)
        self.nav_fwd_btn = nav_fwd
        palette_btn = pack(header, button(tr("⌘ Search Ctrl+K", "⌘ 搜索 Ctrl+K"),
                                          self.open_command_palette, "header-search-btn",
                                          tr("Search pages, settings, and quick actions (Ctrl+K)",
                                             "搜索页面、设置项与快捷操作（Ctrl+K）")))
        palette_btn.set_valign(Gtk.Align.CENTER)
        self.live_badge = pack(header, label(tr("●  LIVE", "●  实时"), "live-badge"))
        self.live_badge.set_valign(Gtk.Align.CENTER)
        self.live_badge.set_no_show_all(True)
        help_button = pack(header, button("?", lambda: self.show_keyboard_help(help_button),
                                          "close-button", tr("Keyboard help (F1)", "键盘操作帮助（F1）")))
        self.help_button = help_button
        help_button.set_valign(Gtk.Align.CENTER)

    def _next_perf_epoch(self) -> int:
        epoch = getattr(self, "_perf_epoch", 0) + 1
        self._perf_epoch = epoch
        return epoch

    def _init_header_perf(self):
        import performance_backend as perf_backend
        epoch = self._next_perf_epoch()
        self.work(
            perf_backend.read_state,
            lambda st, ep=epoch: self.sync_header_perf(st) if ep == getattr(self, "_perf_epoch", ep) else None,
        )

    def sync_header_perf(self, st: dict):
        btn = getattr(self, "header_perf_btn", None)
        if not widget_alive(btn) or not self.alive:
            return
        mode = st.get("mode", "balanced")
        auto_suffix = " · AUTO" if st.get("auto_dynamic", True) else ""
        btn.set_label(f"{st.get('glyph', '⚡')}  {st.get('label', mode)}{auto_suffix}")
        ctx = btn.get_style_context()
        for cls in ("perf-eco", "perf-balanced", "perf-performance", "perf-gaming"):
            ctx.remove_class(cls)
        ctx.add_class(f"perf-{mode}")
        strip = getattr(self, "quick_perf_strip", None)
        if widget_alive(strip) and hasattr(strip, "apply_state"):
            strip.apply_state(st)

    def cycle_header_perf(self):
        import performance_backend as perf_backend
        epoch = self._next_perf_epoch()

        def op():
            st = perf_backend.cycle_mode(1)
            _notify_island_perf(perf_backend, st)
            return st

        def done(st):
            if ep_match := (epoch == getattr(self, "_perf_epoch", epoch)):
                self.sync_header_perf(st)
            if ep_match:
                self.feedback(tr(f"Performance mode: {st['label']}", f"已切换性能模式：{st['label']}"))

        self.work(op, done, commit=True)

    def _on_header_perf_button(self, _widget, event):
        if event.button == Gdk.BUTTON_SECONDARY:
            self.select_control_tab("performance", focus=False)
            return True
        return False

    def execute_palette_action(self, action_id: str):
        if action_id == "perf:toggle-auto":
            import performance_backend as perf_backend
            epoch = self._next_perf_epoch()

            def op_auto():
                st = perf_backend.toggle_auto()
                _notify_island_perf(perf_backend, st)
                return st

            def done_auto(st):
                if epoch == getattr(self, "_perf_epoch", epoch):
                    self.sync_header_perf(st)
                    self.feedback(tr("Dynamic auto-switching: ON" if st.get("auto_dynamic") else "Dynamic auto-switching: OFF",
                                     "动态性能自动切换：已开启" if st.get("auto_dynamic") else "动态性能自动切换：已关闭"))

            self.work(op_auto, done_auto, commit=True)
            return
        if action_id == "audit:run":
            self.select_control_tab("backup", subtab="recovery")
            return
        if action_id == "defaults:restore":
            self.select_control_tab("backup", subtab="recovery")
            entry = self.page_host.entries.get("backup") if self.page_host else None
            if entry is not None and hasattr(entry.content, "_ask_load_defaults"):
                content = entry.content
                self._schedule_idle(lambda c=content: c._ask_load_defaults() if widget_alive(c) else None)
            return
        if action_id.startswith("perf:"):
            target = action_id.split(":", 1)[1]
            import performance_backend as perf_backend
            epoch = self._next_perf_epoch()

            def op():
                st = perf_backend.set_mode(target)
                _notify_island_perf(perf_backend, st)
                return st

            def done_mode(st):
                if epoch == getattr(self, "_perf_epoch", epoch):
                    self.sync_header_perf(st)
                    self.feedback(tr(f"Performance mode: {st['label']}",
                                     f"已切换性能模式：{st['label']}"))

            self.work(op, done_mode, commit=True)
            return
        if action_id.startswith("suite:"):
            suite_id = action_id.split(":", 1)[1]
            import software_deps

            def probe_suite():
                st = software_deps.suite_status(suite_id)
                if st["all_installed"]:
                    return st, None
                cmd = software_deps.run_terminal_install(st["missing_repo"], st["missing_aur"], title=st["title"])
                return st, cmd

            def done_suite(payload):
                st, cmd = payload
                if cmd is None:
                    self.feedback(tr("All packages in this suite are already installed.",
                                     "该套件中的软件包已全部安装完成。"))
                    return
                self.launch_external(cmd)
                self.feedback(tr(f"Launched terminal installer for {st['title']}",
                                 f"已打开终端安装：{st['title']}"))

            self.work(probe_suite, done_suite, lambda err: self.feedback(str(err), True), commit=True)

    def build_calendar(self):
        from calendar_widget import LocalizedCalendar, date_caption
        from i18n import get_language
        self.content.get_style_context().add_class("calendar-page")
        if self.panel_width < 360:
            self.content.get_style_context().add_class("calendar-narrow")
        body = box(spacing=12, css="calendar-body")
        pack(self.content, scroller(body), True)
        calendar_card = box(spacing=0, css="card")
        calendar_card.get_style_context().add_class("calendar-card")
        pack(body, calendar_card)
        self.calendar = LocalizedCalendar()
        self.calendar.set_hexpand(True)
        pack(calendar_card, self.calendar)
        footer = pack(body, box(spacing=10, css="card"))
        footer.get_style_context().add_class("calendar-footer")
        date_row = pack(footer, box(False, 13))
        self.calendar_day_numeral = pack(date_row, label("", "calendar-hero-day", localize=False))
        self.calendar_day_numeral.set_valign(Gtk.Align.CENTER)
        meta_col = pack(date_row, box(spacing=3), True)
        meta_col.set_valign(Gtk.Align.CENTER)
        self.calendar_date = pack(meta_col, label("", "calendar-date"))
        self.calendar_date.set_ellipsize(Pango.EllipsizeMode.END)
        self.calendar_date.set_max_width_chars(14)
        self.calendar_lunar = pack(meta_col, label("", "lunar-label", localize=False))
        self.calendar_lunar.set_xalign(0.0)
        self.calendar_lunar.set_ellipsize(Pango.EllipsizeMode.END)

        def get_formatted_date():
            year, month, day = self.calendar.get_date()
            return f"{year:04d}-{month+1:02d}-{day:02d}"

        def selected(*_):
            year, month, day = self.calendar.get_date()
            self.calendar_day_numeral.set_text(f"{day:02d}")
            self.calendar_date.set_text(f"{year:04d}-{month+1:02d}-{day:02d}")
            show_lunar = True
            try:
                import frontend_state
                show_lunar = bool(frontend_state.get("prefs.show_lunar", True))
            except (ImportError, OSError, ValueError) as exc:
                _LOG.debug("Unable to read prefs.show_lunar: %s", exc)
            self.calendar_lunar.set_text(
                date_caption(year, month + 1, day, get_language() == "zh_CN") if show_lunar else ""
            )

        def today():
            date = datetime.date.today()
            self.calendar.select_month(date.month - 1, date.year)
            self.calendar.select_day(date.day)

        def copy_date():
            date_str = get_formatted_date()
            def write_clip():
                try:
                    subprocess.run(["wl-copy"], input=date_str, text=True,
                                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True, timeout=4)
                    return True
                except (OSError, subprocess.SubprocessError):
                    return False
            def copied(ok):
                if not ok:
                    clipboard = Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD)
                    clipboard.set_text(date_str, -1)
                    clipboard.store()
                self.feedback(tr(f"Copied {date_str} to clipboard", f"已复制 {date_str} 到剪贴板"))
            self.work(write_clip, copied, commit=True)

        self._calendar_today = today
        self._calendar_copy = copy_date
        self.calendar.connect("day-selected", selected)
        actions = pack(footer, box(self.panel_width < 360, 8, "calendar-actions"), True)
        for title, callback, css in (
                (tr("Today", "今天"), today, "calendar-primary"),
                (tr("Copy Date", "复制日期"), copy_date, "calendar-secondary")):
            pack(actions, button(title, callback, css), True)
        pack(footer, label(tr("Arrows: Day · Alt+←/→: Month · T: Today · Ctrl+C: Copy",
                              "方向键选日 · Alt+←/→ 切月 · T 跳今天 · Ctrl+C 复制"), "hint", wrap=True))
        selected()

    def on_destroy(self, *_):
        if getattr(self, "_destroyed", False):
            return
        self._destroyed = True
        self.alive = False
        self.closing = False
        self._close_callback = None
        ai_req = getattr(self, "ai_request", None)
        if ai_req is not None:
            self.ai_request = None
            try:
                ai_req.cancel()
            except Exception as exc:
                _LOG.debug("Failed to cancel AI request on destroy: %s", exc)
        popover = getattr(self, "active_popover", None)
        if popover is not None:
            self.active_popover = None
            popover.popdown()
            if not popover.in_destruction():
                popover.destroy()
        host = getattr(self, "page_host", None)
        if host is not None:
            host.dispose()
            self.page_host = None
        changes = getattr(self, 'audio_changes', None)
        if changes is not None:
            self.audio_changes = None
            changes.close()
            thread = changes.thread
            if thread.ident is not None:
                self.work(lambda: thread.join(3), commit=True)
        for source in tuple(self.pending):
            safe_source_remove(source, glib=GLib)
        self.pending.clear()
        self._shortcut_timer = None
        self.quick_tick_source = None
        self.audio_tick_source = None
        self.metrics_tick_source = None
        _release_live_inflight(self)
        app = self.get_application()
        if app is not None and not getattr(self, "rebuilding", False):
            app.request_finish()

    def request_close(self, on_finished=None):
        if not self.alive or getattr(self, "closing", False):
            return
        popover = getattr(self, "active_popover", None)
        if popover is not None:
            popover.popdown()
            self.active_popover = None
        self.closing = True

        def finished():
            if not self.alive:
                return
            self._close_callback = None
            if on_finished is not None:
                on_finished()
            self.destroy()

        self._close_callback = finished
        self.motion.dismiss(finished)

    def reopen(self):
        if not self.alive:
            return False
        self._close_callback = None
        self.closing = False
        self.motion.reveal()
        if not self.get_visible():
            self.show_all()
        self.present()
        self._refresh_drawer()
        return True

    def _refresh_drawer(self):
        if self.mode == "calendar" and getattr(self, "calendar", None) is not None:
            self.calendar.refresh_today()
        elif self.mode == "ai" and getattr(self, "input", None) is not None:
            if self.get_focus() is None:
                self._schedule_idle(
                    lambda: self.input.grab_focus() if widget_alive(getattr(self, "input", None)) else None
                )

    def on_unmap(self, *_):
        if self.mode == "control" and self.alive and self.page_host is not None:
            name = self.control_stack.get_visible_child_name()
            if name is not None:
                self._page_hidden(name)

    def on_map(self, *_):
        if not self.alive:
            return
        self.motion.reveal()
        if self.mode == "control":
            self.focus_control_tab()
            name = self.control_stack.get_visible_child_name()
            if self.page_host is not None and name in self.page_host.entries:
                self._page_shown(name)
            else:
                self.refresh_visible_page()
        else:
            self._refresh_drawer()

    def focus_control_tab(self):
        self.navigation.focus_current()

    def show_popover(self, anchor, content):
        if self.active_popover:
            self.active_popover.popdown()
        popover = Gtk.Popover.new(anchor)
        popover.get_style_context().add_class("control-popover")
        content.set_border_width(14)
        popover.add(content)
        self.active_popover = popover
        def closed(*_):
            if self.active_popover is popover:
                self.active_popover = None
            if self.alive and widget_alive(anchor):
                anchor.grab_focus()
            if self.alive:
                self._schedule_idle(lambda p=popover: p.destroy() if widget_alive(p) else None)
            elif widget_alive(popover):
                popover.destroy()
        popover.connect("closed", closed)
        popover.show_all()
        popover.popup()
        content.child_focus(Gtk.DirectionType.TAB_FORWARD)

    def refresh_header_avatar(self, skin: str | None = None):
        """Header is purely typographic; forward skin changes to the sidebar plate."""
        nav = getattr(self, "navigation", None)
        if nav is not None and hasattr(nav, "refresh_mascot"):
            nav.refresh_mascot(skin)

    def open_command_palette(self):
        if self.command_palette is not None:
            self.command_palette.open()

    def nav_back(self):
        if self._nav_index > 0:
            self._nav_index -= 1
            tab, subtab = self._nav_history[self._nav_index]
            self.select_control_tab(tab, subtab=subtab, _record=False)

    def nav_forward(self):
        if 0 <= self._nav_index < len(self._nav_history) - 1:
            self._nav_index += 1
            tab, subtab = self._nav_history[self._nav_index]
            self.select_control_tab(tab, subtab=subtab, _record=False)

    def _update_nav_buttons(self):
        if hasattr(self, "nav_back_btn"):
            self.nav_back_btn.set_sensitive(self._nav_index > 0)
        if hasattr(self, "nav_fwd_btn"):
            self.nav_fwd_btn.set_sensitive(0 <= self._nav_index < len(self._nav_history) - 1)

    def open_unit_logs(self, scope: str, unit: str):
        self.select_control_tab("logs")
        entry = self.page_host.entries.get("logs") if self.page_host else None
        if entry is not None and hasattr(entry.content, "inspect_unit"):
            entry.content.inspect_unit(scope, unit)

    def desktop_script(self) -> str:
        return DESKTOP

    def launch_external(self, command):
        """Launch an auxiliary app or terminal WITHOUT destroying Control Center."""
        def start():
            subprocess.Popen(command, start_new_session=True,
                             stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                             stderr=subprocess.DEVNULL)
        self.work(start, None, lambda err: self.feedback(str(err), True), commit=True)

    def show_keyboard_help(self, anchor):
        content = box(spacing=6)
        pack(content, label(tr("Keyboard & mouse shortcuts", "键盘与鼠标快捷键"), "section-title"))
        for instruction in (
            tr("Ctrl+K  Search pages, settings & quick actions", "Ctrl+K  搜索页面、设置项与快捷操作"),
            tr(f"Ctrl+F / /  Filter {len(PAGE_KEYS)} pages in sidebar",
               f"Ctrl+F 或 /  筛选侧栏 {len(PAGE_KEYS)} 个页面"),
            tr("F6  Switch focus between sidebar and page", "F6  在侧栏与页面内容间切换焦点"),
            tr("Alt+1…8  Jump to category group", "Alt+1…8  跳转到 8 个功能分组"),
            tr("Ctrl+1…9  Select page", "Ctrl+1…9  切换到前 9 个页面"),
            tr("Ctrl+PageUp / PageDown  Cycle subtabs or pages", "Ctrl+PageUp/PageDown  切换子标签页或相邻页面"),
            tr("Alt+← / →  or Mouse Back/Forward  History", "Alt+←/→ 或鼠标侧键  后退 / 前进"),
            tr("Alt+Home  Jump to Overview", "Alt+Home  返回系统概览"),
            tr("Mod+Ctrl+P  Cycle performance mode globally", "Mod+Ctrl+P  全局切换性能模式"),
            tr("Ctrl+S  Apply current page", "Ctrl+S  应用当前页面更改"),
            tr("F5 / Ctrl+R  Refresh current page", "F5 / Ctrl+R  刷新当前页面"),
            tr("Top bar  Click or scroll performance pill", "顶栏性能按钮  点击或滚轮切换性能模式"),
            tr("Esc  Cancel, return to Overview, or close", "Esc  取消、返回系统概览或关闭"),
        ):
            pack(content, label(instruction, "hint"))
        self.show_popover(anchor, content)

    def on_button(self, _widget, event):
        if event.button not in (8, 9):
            return False
        if self.mode == "control":
            if event.button == 8:
                self.nav_back()
            else:
                self.nav_forward()
            return True
        if self.mode == "calendar" and getattr(self, "calendar", None) is not None:
            self.calendar._navigate_month(-1 if event.button == 8 else 1)
            return True
        return False

    def protect_scroll_controls(self, widget):
        protect_scroll(widget)

    def on_control_scroll(self, widget, event):
        return handle_scroll(widget, event)

    def show_connection_details(self, key, anchor):
        self.select_control_tab("bluetooth" if key == "bluetooth" else "network", focus=True)

    @staticmethod
    def _is_text_input(widget) -> bool:
        return isinstance(widget, (Gtk.Editable, Gtk.TextView, Gtk.SpinButton))

    def _toggle_pane_focus(self):
        focused = self.get_focus()
        in_sidebar = focused is not None and (focused is self.navigation or focused.is_ancestor(self.navigation))
        if in_sidebar:
            visible = self.control_stack.get_visible_child()
            if visible is not None and visible.child_focus(Gtk.DirectionType.TAB_FORWARD):
                return
        self.focus_control_tab()

    def _step_page_or_subtab(self, direction: int):
        cur = self.control_stack.get_visible_child_name()
        entry = self.page_host.entries.get(cur) if self.page_host else None
        if entry is not None and hasattr(entry.content, "cycle_subtab"):
            entry.content.cycle_subtab(direction)
            return
        if cur in self.control_pages:
            index = self.control_pages.index(cur)
            self.select_control_tab(self.control_pages[(index + direction) % len(self.control_pages)], focus=True)

    def _on_control_key(self, kv: int, ctrl: bool, alt: bool, shift: bool) -> bool:
        if kv == Gdk.KEY_F1:
            self.show_keyboard_help(self.help_button)
            return True
        if kv == Gdk.KEY_F6 and not ctrl and not alt:
            self._toggle_pane_focus()
            return True
        if kv == Gdk.KEY_F5 or (ctrl and kv in (Gdk.KEY_r, Gdk.KEY_R)):
            self.refresh_visible_page()
            return True
        if ctrl and kv in (Gdk.KEY_k, Gdk.KEY_K):
            if self.command_palette is not None:
                self.command_palette.close() if self.command_palette.is_open() else self.command_palette.open()
            return True
        if ctrl and kv in (Gdk.KEY_w, Gdk.KEY_W):
            self.request_close()
            return True
        if ctrl and kv in (Gdk.KEY_s, Gdk.KEY_S):
            self._apply_current_page()
            return True
        if alt and kv == Gdk.KEY_Left:
            self.nav_back()
            return True
        if alt and kv == Gdk.KEY_Right:
            self.nav_forward()
            return True
        if alt and kv in (Gdk.KEY_Home, Gdk.KEY_KP_Home):
            self.select_control_tab("quick", focus=True)
            return True
        if alt and Gdk.KEY_1 <= kv <= Gdk.KEY_8:
            idx = kv - Gdk.KEY_1
            groups = getattr(self.navigation, "group_first_keys", ())
            if idx < len(groups):
                self.select_control_tab(groups[idx], focus=True)
            return True
        if not ctrl and not alt and kv in (Gdk.KEY_slash, Gdk.KEY_KP_Divide):
            if not (self.command_palette and self.command_palette.is_open()) and not self._is_text_input(self.get_focus()):
                self.navigation.search.grab_focus()
                return True
        if ctrl:
            if kv in (Gdk.KEY_f, Gdk.KEY_F):
                self.navigation.search.grab_focus()
                return True
            if Gdk.KEY_1 <= kv <= Gdk.KEY_9:
                idx = kv - Gdk.KEY_1
                if idx < len(self.control_pages):
                    self.select_control_tab(self.control_pages[idx], focus=True)
                return True
            if kv in (Gdk.KEY_Page_Up, Gdk.KEY_KP_Page_Up):
                self._step_page_or_subtab(-1)
                return True
            if kv in (Gdk.KEY_Page_Down, Gdk.KEY_KP_Page_Down):
                self._step_page_or_subtab(1)
                return True
            if kv in (Gdk.KEY_Tab, Gdk.KEY_ISO_Left_Tab):
                direction = -1 if shift else 1
                cur_name = self.control_stack.get_visible_child_name()
                index = self.control_pages.index(cur_name) if cur_name in self.control_pages else 0
                self.select_control_tab(self.control_pages[(index + direction) % len(self.control_pages)], focus=True)
                return True
        return False

    def _on_calendar_key(self, kv: int, ctrl: bool, alt: bool) -> bool:
        if alt and kv == Gdk.KEY_Left:
            self.calendar._navigate_month(-1)
            return True
        if alt and kv == Gdk.KEY_Right:
            self.calendar._navigate_month(1)
            return True
        if ctrl and kv in (Gdk.KEY_c, Gdk.KEY_C):
            self._calendar_copy()
            return True
        if not ctrl and not alt and kv in (Gdk.KEY_t, Gdk.KEY_T):
            self._calendar_today()
            return True
        return False

    def _on_ai_key(self, kv: int, shift: bool) -> bool:
        if kv in (Gdk.KEY_period, Gdk.KEY_KP_Decimal):
            self.stop_chat()
            return True
        if kv in (Gdk.KEY_n, Gdk.KEY_N):
            self.new_ai_chat()
            return True
        if shift and kv in (Gdk.KEY_c, Gdk.KEY_C):
            self.copy_reply()
            return True
        if kv == Gdk.KEY_comma:
            self.toggle_settings()
            return True
        if kv in (Gdk.KEY_Page_Up, Gdk.KEY_KP_Page_Up, Gdk.KEY_Page_Down, Gdk.KEY_KP_Page_Down):
            adj = self.chat_scroll.get_vadjustment()
            step = max(80.0, adj.get_page_size() * 0.8)
            delta = -step if kv in (Gdk.KEY_Page_Up, Gdk.KEY_KP_Page_Up) else step
            high = max(adj.get_lower(), adj.get_upper() - adj.get_page_size())
            adj.set_value(min(high, max(adj.get_lower(), adj.get_value() + delta)))
            return True
        return False

    def _on_escape_key(self) -> bool:
        if self.mode == "control" and self.command_palette is not None and self.command_palette.is_open():
            self.command_palette.close()
            return True
        if self.active_popover:
            self.active_popover.popdown()
            return True
        if self.mode == "shortcuts" and getattr(self, "shortcut_search", None) is not None and self.shortcut_search.get_text():
            self.shortcut_search.set_text("")
            return True
        focused = self.get_focus()
        if isinstance(focused, Gtk.SearchEntry) and focused is not getattr(getattr(self, "navigation", None), "search", None) and focused.get_text():
            focused.set_text("")
            return True
        if self.mode == "control" and self.page_host is not None:
            cur = self.control_stack.get_visible_child_name()
            entry = self.page_host.entries.get(cur)
            if cur == "displays" and entry is not None and getattr(entry.content, "token", None):
                entry.content.revert()
                return True
        if self.mode == "control" and self.navigation.search.get_text():
            self.navigation.search.set_text("")
            self.focus_control_tab()
        elif self.mode == "control" and self.control_stack.get_visible_child_name() != "quick":
            self.select_control_tab("quick", focus=True)
        elif self.mode == "control" and getattr(self, "quick_details_button", None) is not None and self.quick_details_button.get_active():
            self.quick_details_button.set_active(False)
            self.quick_details_button.grab_focus()
        else:
            self.request_close()
        return True

    def on_key(self, _widget, event):
        kv = event.keyval
        ctrl = bool(event.state & Gdk.ModifierType.CONTROL_MASK)
        alt = bool(event.state & Gdk.ModifierType.MOD1_MASK)
        shift = bool(event.state & Gdk.ModifierType.SHIFT_MASK)
        if self.mode == "control" and Panel._on_control_key(self, kv, ctrl, alt, shift):
            return True
        if self.mode == "calendar" and getattr(self, "calendar", None) is not None:
            if Panel._on_calendar_key(self, kv, ctrl, alt):
                return True
        if self.mode == "ai" and ctrl and Panel._on_ai_key(self, kv, shift):
            return True
        if kv == Gdk.KEY_Escape:
            return Panel._on_escape_key(self)
        return False

    def _apply_current_page(self):
        name = self.control_stack.get_visible_child_name()
        if name == "appearance":
            self.apply_appearance()
            return
        entry = self.page_host.entries.get(name) if self.page_host else None
        if entry is not None and hasattr(entry.content, "apply"):
            entry.content.apply()

    def feedback(self, text="", error=False):
        if not self.alive:
            return
        self.status.set_text(tr_legacy(text))
        context = self.status.get_style_context()
        (context.add_class if error else context.remove_class)("error")
        self.status.set_visible(bool(text))

    def work(self, task, done=None, error=None, *, commit: bool = False):
        app = self.get_application()
        if app is None:
            return
        registry = app.tasks
        if commit:
            registry.begin()
        finished = False

        def finish(result, failed, message):
            nonlocal finished
            if not finished:
                finished = True
                if commit:
                    registry.end()
            if not self.alive:
                return GLib.SOURCE_REMOVE
            if failed:
                if error:
                    error(message)
                else:
                    self.feedback(tr("Could not complete: ", "操作失败：") + str(message), True)
            elif done:
                done(result)
            return GLib.SOURCE_REMOVE

        def run():
            scheduled = False
            try:
                result = task()
            except Exception as exception:
                msg = str(exception) or type(exception).__name__
                GLib.idle_add(finish, None, True, msg)
                scheduled = True
            except BaseException as exception:
                msg = str(exception) or type(exception).__name__
                GLib.idle_add(finish, None, True, msg)
                scheduled = True
                raise
            else:
                GLib.idle_add(finish, result, False, None)
                scheduled = True
            finally:
                if commit and not scheduled:
                    GLib.idle_add(finish, None, True, "Task aborted")

        if commit:
            try:
                threading.Thread(target=run, daemon=True).start()
            except RuntimeError as exception:
                GLib.idle_add(finish, None, True, str(exception) or type(exception).__name__)
            except BaseException as exception:
                GLib.idle_add(finish, None, True, str(exception) or type(exception).__name__)
                raise
        else:
            try:
                READ_POOL.submit(run, valid=lambda: self.alive)
            except RuntimeError as exception:
                GLib.idle_add(finish, None, True, str(exception) or type(exception).__name__)

    def action(self, command):
        self.feedback(tr("Applying…", "正在应用…"))
        def failed(error):
            self.feedback(tr("Could not complete: ", "操作失败：") + str(error), True)
            self.refresh_control()
        self.work(command if callable(command) else lambda: capture(command, timeout=12),
                  lambda _: (self.feedback(tr("Updated", "已更新")), self.refresh_control()), failed, commit=True)

    def launch(self, command):
        self.hide()

        def failed(error):
            self.show()
            self.feedback(error, True)

        def start():
            self.pending.discard(source)
            self.work(lambda: subprocess.Popen(command, start_new_session=True,
                                                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                                stderr=subprocess.DEVNULL),
                      lambda _: self.destroy(), failed, commit=True)
            return GLib.SOURCE_REMOVE
        source = GLib.timeout_add(120, start)
        self.pending.add(source)

    def desktop(self, *args):
        self.launch([DESKTOP, *args])

    def card(self, parent, title=None):
        card = pack(parent, box(spacing=10, css="card"))
        if title:
            pack(card, label(title, "section-title"))
        return card

    def build_control(self):
        self.refreshing = False
        self.manual_control_refresh = False
        self.state = {}
        self.updating_tiles = False
        self.updating_scales = False
        self.scale_timers = {}
        self.dragging_scales = set()
        self.brightness_busy = False
        self.brightness_target = None
        self.brightness_devices = {}
        self.control_stack = Gtk.Stack()
        configure_stack(self.control_stack, enabled=lambda: not self.reduced_motion)
        self.control_stack.set_hhomogeneous(False)
        self.control_stack.set_vhomogeneous(False)
        self.control_pages = PAGE_KEYS
        narrow = self.panel_width < 650
        columns = pack(self.content, box(narrow, 4 if narrow else 13), True)
        self.navigation = SettingsNavigation(self)
        if narrow:
            self.navigation.set_hexpand(True)
            self.navigation.set_halign(Gtk.Align.FILL)
            self.navigation.set_size_request(-1, 110)
            if getattr(self.navigation, "mascot_box", None) is not None:
                self.navigation.mascot_box.set_no_show_all(True)
                self.navigation.mascot_box.hide()
        else:
            self.navigation.set_hexpand(False)
            self.navigation.set_halign(Gtk.Align.START)
        self.control_switcher = self.navigation.list
        columns.pack_start(self.navigation, False, False, 0)

        pages = pack(columns, box(spacing=8 if narrow else 13), True)
        pages.set_hexpand(True)
        from drafting_widgets import DraftingHero
        compact_hero = self.available_height < 738 or self.panel_width < 900
        self.drafting_hero = pack(pages, DraftingHero("quick", compact=compact_hero))
        self.page_hero_bar = self.drafting_hero
        self.page_heading = self.drafting_hero.title_label
        self.page_subtitle = self.drafting_hero.subtitle_label
        self.page_hero_icon = None
        pack(pages, self.control_stack, True)

        self.quick_sampler = None
        titles = {key: tr(english, chinese) for key, english, chinese, *_ in PAGES}
        specs = [PageSpec(key, titles[key], lambda k=key: self._page_factory(k))
                 for key in PAGE_KEYS]
        self.page_host = PageHost(self, self.control_stack, specs)
        settings_keys = tuple(key for key in PAGE_KEYS
                              if key not in ("quick", "sound", "displays", "appearance",
                                             "wallpapers", "monitor"))
        self.settings_pages = PageMap(self.page_host, settings_keys)

    def _page_factory(self, key):
        if key == "quick":
            return self._build_quick()
        if key == "sound":
            return self._build_sound()
        if key in ("monitor", "system"):
            return self._build_system()
        if key == "displays":
            return self._build_displays()
        if key == "appearance":
            return self._build_appearance()
        if key == "wallpapers":
            return self._build_wallpapers()
        return self._build_settings_page(key)

    def _build_quick(self):
        from metrics import MetricsSampler
        from quick_controls import build_overview
        self.quick_sampler = MetricsSampler(detailed=False, enable_nvidia=False)
        self.work(self.quick_sampler.prime)
        body = build_overview(self)
        revealer = getattr(self, "quick_details_revealer", None)
        if revealer is not None:
            revealer.set_transition_duration(
                160 if animations_enabled(self.surface, not self.reduced_motion) else 0)
        return PageEntry(body, scroller(body))

    def build_sound(self):
        if self.page_host is not None:
            return self.page_host.ensure("sound").content
        return self._build_sound().content

    def build_system(self):
        if self.page_host is not None:
            return self.page_host.ensure("monitor").content
        return self._build_system().content

    def build_appearance(self):
        if self.page_host is not None:
            return self.page_host.ensure("appearance").content
        return self._build_appearance().content

    def _build_displays(self):
        from display_controls import DisplaySettings
        page = DisplaySettings(self)
        return PageEntry(page, scroller(page))

    def _build_wallpapers(self):
        from wallpaper_controls import WallpaperControls
        page = WallpaperControls(self)
        return PageEntry(page, page)

    def _build_settings_page(self, key: str) -> PageEntry:
        mod_name, cls_name = _SETTINGS_PAGE_SPECS[key]
        factory = getattr(importlib.import_module(mod_name), cls_name)
        page = factory(self)
        return PageEntry(page, scroller(page))

    @property
    def display_settings(self):
        return self.page_host.page("displays")

    @property
    def wallpaper_controls(self):
        return self.page_host.page("wallpapers")

    def page_visible(self, name):
        return (self.alive and self.mode == 'control' and self.get_mapped()
                and self.control_stack.get_visible_child_name() == name)

    def _refresh_page(self, name):
        try:
            import omni_ui
            live = getattr(omni_ui, "LIVE", None)
            if live is not None and hasattr(live, "refresh_visible"):
                live.refresh_visible()
        except Exception as exc:
            _LOG.debug("Live visible refresh failed: %s", exc)
        if self.page_visible("quick"):
            self.refresh_control()
            media = getattr(self, "media_controls", None)
            if media is not None and hasattr(media, "refresh"):
                media.refresh()
        elif self.page_visible("sound"):
            self.refresh_audio()
        elif self.page_visible("monitor") or self.page_visible("system"):
            self.refresh_system_info()
            self.refresh_metrics(prime=True)
        elif self.page_host is not None and name in self.page_host.entries:
            content = self.page_host.entries[name].content
            if hasattr(content, "refresh"):
                content.refresh()

    def refresh_visible_page(self, *_):
        name = self.control_stack.get_visible_child_name()
        if name is None:
            return
        refresh = getattr(self, "_refresh_page", None)
        if refresh is not None:
            refresh(name)
            return
        if self.page_visible("quick"):
            self.refresh_control()
            self.media_controls.refresh()
        elif self.page_visible("sound"):
            self.refresh_audio()
        elif self.page_visible("monitor") or self.page_visible("system"):
            self.refresh_system_info()
            self.refresh_metrics(prime=True)

    def _page_shown(self, name):
        if not self.page_visible(name):
            return
        if getattr(self, "live_badge", None) is not None:
            self.live_badge.set_visible(name in ("quick", "monitor", "performance"))
        if name == "quick":
            self.refresh_control()
            media = getattr(self, "media_controls", None)
            if media is not None and hasattr(media, "resume"):
                media.resume()
            self.start_quick_tick()
        elif name == "sound":
            self.refresh_audio()
            self.start_audio_tick()
        elif name == "monitor":
            self.refresh_system_info()
            self.refresh_metrics(prime=True)
            self.start_metrics_tick()
        elif name == "wallpapers" and self.page_host is not None:
            entry = self.page_host.entries.get("wallpapers")
            if entry is not None:
                entry.content.resume()
        elif self.page_host is not None and name in self.page_host.entries:
            content = self.page_host.entries[name].content
            if hasattr(content, "resume"):
                content.resume()
            if hasattr(content, "refresh"):
                content.refresh()

    def _page_hidden(self, name):
        if name == "quick":
            self.stop_quick_tick()
            media = getattr(self, "media_controls", None)
            if media is not None and hasattr(media, "suspend"):
                media.suspend()
        elif name == "sound":
            self.stop_audio_tick()
            changes = getattr(self, "audio_changes", None)
            if changes is not None:
                self.audio_changes = None
                changes.close()
                thread = changes.thread
                if thread.ident is not None:
                    self.work(lambda: thread.join(3), commit=True)
        elif name == "monitor":
            self.metrics_generation = getattr(self, "metrics_generation", 0) + 1
            self.stop_metrics_tick()
        elif self.page_host is not None and name in self.page_host.entries:
            content = self.page_host.entries[name].content
            if hasattr(content, "suspend"):
                content.suspend()

    def _page_dispose(self, name: str) -> None:
        self._page_hidden(name)
        if name == "quick":
            media = getattr(self, "media_controls", None)
            if media is not None and hasattr(media, "dispose"):
                media.dispose()
            return
        entry = self.page_host.entries.get(name) if self.page_host is not None else None
        if entry is None:
            return
        content = entry.content
        if hasattr(content, "dispose"):
            content.dispose()
        elif hasattr(content, "cleanup"):
            content.cleanup()

    def start_quick_tick(self):
        if self.quick_tick_source is None and self.alive:
            self.quick_tick_source = GLib.timeout_add_seconds(10, self.refresh_control)
            self.pending.add(self.quick_tick_source)

    def stop_quick_tick(self):
        source = self.quick_tick_source
        self.quick_tick_source = None
        if source is not None:
            self.pending.discard(source)
            safe_source_remove(source, glib=GLib)

    def select_control_tab(self, tab, focus=False, subtab=None, _record=True):
        tab, alias_subtab = resolve_route(tab)
        subtab = subtab or alias_subtab
        if self.mode == "control" and tab in self.control_pages:
            configure_stack(self.control_stack, enabled=lambda: not self.reduced_motion)
            if self.page_host is not None:
                entry = self.page_host.ensure(tab)
                if subtab and hasattr(entry.content, "select_subtab"):
                    entry.content.select_subtab(subtab)
            self.control_stack.set_visible_child_name(tab)
            self.navigation.select(tab, focus=focus)
            try:
                import omni_ui
                live = getattr(omni_ui, "LIVE", None)
                if live is not None and hasattr(live, "refresh_page"):
                    live.refresh_page(tab)
            except Exception as exc:
                _LOG.debug("Live page refresh failed for %s: %s", tab, exc)
            hero = getattr(self, "drafting_hero", None)
            if hero is not None:
                hero.set_page(tab)
            else:
                spec = PAGE_BY_KEY[tab]
                self.page_heading.set_text(tr(spec[1], spec[2]))
                sub_pair = PAGE_SUBTITLES.get(tab)
                if getattr(self, "page_subtitle", None) is not None:
                    self.page_subtitle.set_text(tr(*sub_pair) if sub_pair else "")
            immersive = tab == "wallpapers"
            if getattr(self, "navigation", None) is not None:
                self.navigation.set_no_show_all(immersive)
                if immersive:
                    self.navigation.hide()
                else:
                    self.navigation.show_all()
            if getattr(self, "page_hero_bar", None) is not None:
                self.page_hero_bar.set_no_show_all(immersive)
                if immersive:
                    self.page_hero_bar.hide()
                else:
                    self.page_hero_bar.show_all()
            if getattr(self, "live_badge", None) is not None:
                self.live_badge.set_visible(tab in ("quick", "monitor", "performance"))
            if _record:
                rec = (tab, subtab)
                if self._nav_index < 0 or self._nav_history[self._nav_index] != rec:
                    history = self._nav_history[:self._nav_index + 1] + [rec]
                    if len(history) > _MAX_NAV_HISTORY:
                        history = history[-_MAX_NAV_HISTORY:]
                    self._nav_history = history
                    self._nav_index = len(self._nav_history) - 1
            self._update_nav_buttons()
            if focus:
                self.focus_control_tab()

    def language_changed(self, *_):
        app = self.get_application()
        tab = self.control_stack.get_visible_child_name()
        def update():
            from ui_assets import write
            write()
            try:
                capture([DESKTOP, "reload"], timeout=20)
            except (OSError, subprocess.SubprocessError, RuntimeError) as error:
                return str(error)
            return None
        def done(error):
            app.rebuild_control(tab)
            if error:
                app.window.feedback(tr("Language saved; some components could not reload: ",
                                       "语言已保存，部分组件未能重载：") + error, True)
        self.work(update, done, commit=True)

    def compact_label(self, text="", css="hint"):
        widget = label(text, css, wrap=True)
        widget.set_max_width_chars(34)
        return widget

    def build_shortcuts(self):
        from shortcuts import load_shortcuts
        self.shortcuts = load_shortcuts()
        self._shortcut_category = "all"
        search = Gtk.SearchEntry()
        search.set_placeholder_text(tr("Search keys or actions…", "搜索按键或功能…"))
        search.connect("search-changed", self.filter_shortcuts)
        self.shortcut_search = search
        pack(self.content, search)
        cat_flow = Gtk.FlowBox()
        cat_flow.set_selection_mode(Gtk.SelectionMode.NONE)
        cat_flow.set_column_spacing(6)
        cat_flow.set_row_spacing(6)
        cat_flow.set_max_children_per_line(10)
        self._shortcut_cat_buttons = {}
        categories = [("all", (tr("All", "全部"), tr("All", "全部")))]
        seen_cats = set()
        for item in self.shortcuts:
            cat = item["category"]
            if cat not in seen_cats:
                seen_cats.add(cat)
                categories.append((cat, cat))
        for cat_key, cat_pair in categories:
            lbl = tr("All", "全部") if cat_key == "all" else tr(*cat_pair)
            btn = Gtk.ToggleButton(label=lbl)
            btn.get_style_context().add_class("small-button")
            btn.set_active(cat_key == "all")
            btn.connect("toggled", self._select_shortcut_category, cat_key)
            self._shortcut_cat_buttons[cat_key] = btn
            cat_flow.add(btn)
        pack(self.content, cat_flow)
        self.shortcut_summary = pack(self.content, label("", "subtitle"))
        self.shortcut_body = box(spacing=14)
        pack(self.content, scroller(self.shortcut_body), True)
        footer = pack(self.content, box(False, 8))
        pack(footer, label(tr("Mod = Super / Windows  ·  Esc = Clear search / Close", "Mod = Super / Windows  ·  Esc = 清空搜索或关闭"), "hint"), True)
        self.render_shortcuts("")
        self._schedule_idle(lambda s=search: s.grab_focus() if widget_alive(s) else None)

    def _select_shortcut_category(self, toggle, category_key):
        if getattr(self, "_updating_shortcut_cats", False):
            return
        if not toggle.get_active():
            if self._shortcut_category == category_key:
                self._updating_shortcut_cats = True
                toggle.set_active(True)
                self._updating_shortcut_cats = False
            return
        self._updating_shortcut_cats = True
        try:
            self._shortcut_category = category_key
            for key, btn in self._shortcut_cat_buttons.items():
                btn.set_active(key == category_key)
        finally:
            self._updating_shortcut_cats = False
        self.render_shortcuts(self.shortcut_search.get_text().strip().casefold())

    def filter_shortcuts(self, search):
        if self._shortcut_timer is not None:
            self.pending.discard(self._shortcut_timer)
            safe_source_remove(self._shortcut_timer, glib=GLib)
            self._shortcut_timer = None
        query = search.get_text().strip().casefold()
        def run():
            if self._shortcut_timer is not None:
                self.pending.discard(self._shortcut_timer)
                self._shortcut_timer = None
            if self.alive:
                self.render_shortcuts(query)
            return GLib.SOURCE_REMOVE
        self._shortcut_timer = GLib.timeout_add(120, run)
        self.pending.add(self._shortcut_timer)

    def render_shortcuts(self, query):
        for child in self.shortcut_body.get_children():
            child.destroy()
        groups = {}
        count = 0
        active_cat = getattr(self, "_shortcut_category", "all")
        for item in self.shortcuts:
            if active_cat != "all" and item["category"] != active_cat:
                continue
            if query and query not in item["search"]:
                continue
            groups.setdefault(item["category"], []).append(item)
            count += 1
        for category, items in groups.items():
            section = self.card(self.shortcut_body, tr(*category))
            for item in items:
                narrow = self.panel_width < 650
                row = pack(section, box(narrow, 7 if narrow else 14, "shortcut-row"))
                keys = pack(row, label(item["keys"], "keycap"))
                if not narrow:
                    keys.set_size_request(245, -1)
                keys.set_line_wrap(True)
                pack(row, label(tr(*item["description"]), "shortcut-description", wrap=True, localize=False), True)
        if not count:
            pack(self.shortcut_body, label(tr("No matching shortcuts", "未找到匹配的快捷键"), "empty-state"))
        self.shortcut_summary.set_text(tr(f"{count} shortcuts · From your configuration", f"{count} 个快捷键 · 根据配置生成"))
        self.shortcut_body.show_all()


class Shell(Gtk.Application):
    def __init__(self, mode: str):
        GLib.set_prgname("org.selandia.Glass")
        display_id = resolve_display_id()
        identity = "control" if mode in CONTROL_MODES else mode
        super().__init__(application_id=f"org.selandia.Glass.{identity}.d{display_id}",
                         flags=Gio.ApplicationFlags.HANDLES_COMMAND_LINE)
        self.mode = mode
        self.window = None
        self.theme_providers: list[Gtk.CssProvider] = []
        self.tasks = Tasks(self)

    def request_finish(self):
        if self.tasks.request_finish():
            self.quit()

    def reload_theme(self):
        prepare_icon_theme()
        screen = Gdk.Screen.get_default()
        if screen is None:
            return
        providers = []
        for index, path in enumerate((BASE / "shell" / "style.css", BASE / "theme" / "panel.css",
                                      BASE / "shell" / "control_center.css")):
            if index and not path.exists():
                continue
            provider = Gtk.CssProvider()
            provider.load_from_path(str(path))
            providers.append(provider)
        for provider in self.theme_providers:
            Gtk.StyleContext.remove_provider_for_screen(screen, provider)
        self.theme_providers = providers
        for provider in providers:
            Gtk.StyleContext.add_provider_for_screen(screen, provider,
                                                     Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)

    def _live_window(self):
        if self.window is not None and not self.window.alive:
            self.window = None
        return self.window

    def do_command_line(self, command_line):
        args = command_line.get_arguments()
        requested = args[1] if len(args) > 1 else self.mode
        if requested not in SURFACE_KEYS:
            return 2
        window = self._live_window()
        if window is not None and window.mode == "control" and requested in CONTROL_MODES and requested != "control":
            target_tab, target_sub = resolve_route(requested)
            was_closing = window.closing
            if was_closing:
                window.reopen()
            if window.control_stack.get_visible_child_name() == target_tab and not target_sub and not was_closing:
                window.request_close()
            else:
                window.select_control_tab(target_tab, subtab=target_sub)
                if not window.is_active():
                    window.hide()
                    window.show_all()
                window.present()
        else:
            self.mode = requested
            self.activate()
        return 0

    def rebuild_control(self, tab):
        old = self.window
        self.hold()
        try:
            if old is not None:
                old.rebuilding = True
                old.destroy()
            self.reload_theme()
            self.window = Panel(self, tab)
            self.window.show_all()
        finally:
            self.release()

    def do_activate(self):
        window = self._live_window()
        if window is not None:
            if window.closing:
                window.reopen()
            else:
                window.request_close()
            return
        self.reload_theme()
        self.window = Panel(self, self.mode)
        self.window.show_all()
        self.window.present()


def main():
    if len(sys.argv) != 2 or sys.argv[1] not in SURFACE_KEYS:
        print(f"Usage: panel.py {{{'|'.join(SURFACE_KEYS)}}}", file=sys.stderr)
        return 2
    return Shell(sys.argv[1]).run(sys.argv)


if __name__ == "__main__":
    raise SystemExit(main())
