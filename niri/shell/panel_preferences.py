"""Preferences page: Default Apps, Language, Date/Time & Startup."""
from __future__ import annotations

import datetime

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk

from _panel_runtime import widget_alive
from control_widgets import pack, wrap_label
import frontend_state
from i18n import get_language, tr
from language_controls import LanguageSettings
from omni_ui import (
    SubtabBar,
    bento_card,
    omni_switch,
)
from system_controls import ApplicationsSettings, StartupSettings, TimeSettings

_WEEKDAYS_EN = ("Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday")
_WEEKDAYS_ZH = ("星期一", "星期二", "星期三", "星期四", "星期五", "星期六", "星期日")


class PreferencesPage(Gtk.Box):
    SUBTABS = (
        ("applications", "Default apps", "默认应用"),
        ("language", "Language & region", "语言与地区"),
        ("time", "Date & time", "日期与时间"),
        ("startup", "Startup apps", "开机自启"),
    )

    def __init__(self, panel):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self.panel = panel
        self._clock_source = None
        self._last_time_text: str | None = None
        self._last_date_text: str | None = None

        # Missing packages are auto-detected inline inside each feature card.

        self.subtabs = SubtabBar(self.SUBTABS, self._on_subtab)
        self._buttons = self.subtabs.buttons
        pack(self, self.subtabs)

        self.stack = Gtk.Stack()
        self.stack.set_hhomogeneous(False)
        self.stack.set_vhomogeneous(False)
        self.stack.set_transition_type(Gtk.StackTransitionType.CROSSFADE)
        self.stack.set_transition_duration(120)

        self.subpages = {
            "applications": ApplicationsSettings(panel),
            "language": LanguageSettings(panel),
            "time": self._wrap_time(TimeSettings(panel)),
            "startup": StartupSettings(panel),
        }
        for key, widget in self.subpages.items():
            self.stack.add_named(widget, key)
        pack(self, self.stack, True)

        self.connect("destroy", lambda *_: self.suspend())
        self.select_subtab("applications")

    def _wrap_time(self, time_page: TimeSettings) -> Gtk.Box:
        wrapper = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        clock_card = bento_card(tr("SYSTEM CLOCK & CALENDAR", "系统时钟与农历显示"),
                                tr("Syncs 24-hour time in the top status island and lunar dates in the calendar drawer",
                                   "同步顶栏信息岛的 24 小时制时钟与日历抽屉的农历显示"),
                                icon_name="preferences-system-time-symbolic", live=True)
        self._live_time = pack(clock_card, wrap_label("", "clock"))
        self._live_date = pack(clock_card, wrap_label("", "hint"))
        pack(clock_card, omni_switch(self.panel, "prefs.clock_24h", tr("24-hour time format", "使用 24 小时制"),
                                     on_change=lambda _v: self._tick_clock())[0])
        pack(clock_card, omni_switch(self.panel, "prefs.show_lunar", tr("Show Chinese lunar calendar in drawer", "日历抽屉显示农历与节气"))[0])
        pack(wrapper, clock_card)
        pack(wrapper, time_page, True)
        wrapper._inner = time_page
        self._tick_clock()
        return wrapper

    def _tick_clock(self):
        if not widget_alive(self, self.panel) or getattr(self, "_live_time", None) is None:
            self._clock_source = None
            return GLib.SOURCE_REMOVE
        now = datetime.datetime.now()
        zh = get_language() == "zh_CN"
        if frontend_state.get("prefs.clock_24h", True):
            time_text = now.strftime("%H:%M:%S")
        else:
            hour12 = now.hour % 12 or 12
            period = ("上午" if now.hour < 12 else "下午") if zh else ("AM" if now.hour < 12 else "PM")
            time_text = f"{hour12:02d}:{now.minute:02d}:{now.second:02d} {period}"
        weekday = (_WEEKDAYS_ZH if zh else _WEEKDAYS_EN)[now.weekday()]
        date_text = f"{now:%Y-%m-%d}  {weekday}"
        if time_text != getattr(self, "_last_time_text", None):
            self._last_time_text = time_text
            self._live_time.set_text(time_text)
        if date_text != getattr(self, "_last_date_text", None):
            self._last_date_text = date_text
            self._live_date.set_text(date_text)
        return GLib.SOURCE_CONTINUE

    def resume(self):
        if self._clock_source is None and self.panel.alive:
            self._tick_clock()
            self._clock_source = GLib.timeout_add_seconds(1, self._tick_clock)

    def suspend(self):
        src = self._clock_source
        self._clock_source = None
        if src is not None:
            GLib.source_remove(src)

    def _on_subtab(self, key: str):
        self.stack.set_visible_child_name(key)
        page = self.subpages[key]
        inner = getattr(page, "_inner", page)
        if hasattr(inner, "refresh") and not getattr(inner, "busy", False):
            inner.refresh()

    def select_subtab(self, key: str | None):
        target = key if key in self.subpages else "applications"
        self.subtabs.select(target, notify=True)
        self.resume()

    def cycle_subtab(self, delta: int):
        subtabs = getattr(self, "subtabs", None)
        if subtabs is not None:
            subtabs.cycle(delta)
            self.resume()
            return
        keys = [item[0] for item in self.SUBTABS]
        current = self.stack.get_visible_child_name() or keys[0]
        idx = keys.index(current) if current in keys else 0
        self.select_subtab(keys[(idx + delta) % len(keys)])

    def refresh(self):
        active = self.stack.get_visible_child_name() or "applications"
        page = self.subpages.get(active)
        inner = getattr(page, "_inner", page)
        if hasattr(inner, "refresh") and not getattr(inner, "busy", False):
            inner.refresh()
        self.resume()
