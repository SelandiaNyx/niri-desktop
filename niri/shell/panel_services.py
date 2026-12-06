"""Unified Services page: Desktop managed services + systemd user & system units."""
from __future__ import annotations

import os
from pathlib import Path
import subprocess

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk

from _panel_runtime import (
    AsyncGate,
    clear_container,
    set_widgets_sensitive,
    snapshot_changed,
    widget_alive,
)
from control_widgets import (
    data_row,
    inline_confirm_bar,
    pack,
    status_badge,
    style,
    wrap_label,
)
from i18n import tr
from omni_ui import SubtabBar
import system_settings as desktop_backend
import systemd_backend as sysd


class ServicesPage(Gtk.Box):
    SUBTABS = (
        ("desktop", "Desktop services", "桌面托管服务"),
        ("user", "User systemd", "用户服务 (--user)"),
        ("system", "System systemd", "系统服务 (root)"),
        ("timers", "Timers & Boot", "定时任务与开机耗时"),
    )

    def __init__(self, panel):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self.panel = panel
        self.scope = "desktop"
        self.state_filter = "all"
        self.busy = False
        self._search_timer = None
        self._gate = AsyncGate()
        self.connect("destroy", self._on_destroy)

        # Missing packages are auto-detected inline inside each feature card.

        # Top subtabs (uses shared omni_ui.SubtabBar so active tab cannot be un-toggled)
        self.subtabs = SubtabBar(self.SUBTABS, self._on_tab_selected)
        self._tab_buttons = self.subtabs.buttons
        pack(self, self.subtabs)

        self.notice = pack(self, wrap_label("", "hint"))
        self.notice.set_no_show_all(True)

        # Filter toolbar (used for user/system systemd tabs)
        self.toolbar = pack(self, Gtk.Box(spacing=8))
        self.search = pack(self.toolbar, Gtk.SearchEntry(), True)
        self.search.set_placeholder_text(tr("Filter units by name or description…", "按服务名或描述筛选…"))
        self.search.connect("search-changed", self._on_search)
        self.state_combo = Gtk.ComboBoxText()
        for k, t in (("all", tr("All states", "全部状态")), ("active", tr("Running", "运行中")),
                     ("failed", tr("Failed", "异常失败")), ("inactive", tr("Stopped", "已停止"))):
            self.state_combo.append(k, t)
        self.state_combo.set_active_id("all")
        self.state_combo.connect("changed", lambda _: self.refresh())
        pack(self.toolbar, self.state_combo)
        ref_btn = style(Gtk.Button(label=tr("Refresh", "刷新")), "small-button")
        ref_btn.connect("clicked", lambda _: self.refresh())
        pack(self.toolbar, ref_btn)

        self.confirm_slot = pack(self, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        self.confirm_slot.set_no_show_all(True)

        self.card_box = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8), "card")
        pack(self, self.card_box)

        self.subtabs.select("desktop", notify=True)

    def _set_notice(self, text: str):
        self.notice.set_text(text)
        self.notice.set_visible(bool(text))

    def _clear_confirm(self):
        clear_container(self.confirm_slot)
        self.confirm_slot.hide()

    def _on_tab_selected(self, key: str):
        self.scope = key
        self.toolbar.set_visible(key in ("user", "system"))
        self._clear_confirm()
        self.refresh()

    def select_subtab(self, key: str | None):
        if key:
            self.subtabs.select(key, notify=True)

    def cycle_subtab(self, delta: int):
        self.subtabs.cycle(delta)

    def suspend(self):
        self._gate.invalidate()
        self.busy = False
        if self._search_timer is not None:
            GLib.source_remove(self._search_timer)
            self._search_timer = None

    def _on_destroy(self, *_):
        self.suspend()

    def _on_search(self, *_):
        if self._search_timer is not None:
            GLib.source_remove(self._search_timer)
        self._search_timer = GLib.timeout_add(150, self._run_search)

    def _run_search(self):
        self._search_timer = None
        if not widget_alive(self, self.panel):
            return GLib.SOURCE_REMOVE
        self.refresh()
        return GLib.SOURCE_REMOVE

    def refresh(self):
        token = self._gate.next()
        self.busy = True
        scope = self.scope
        query = self.search.get_text().strip()
        flt = self.state_combo.get_active_id() or "all"
        self._set_notice(tr("Loading services…", "正在读取服务状态…"))

        def _guard_ok(fn):
            def _wrapped(payload):
                if not self._gate.is_current(token) or not widget_alive(self, self.panel):
                    return
                fn(payload)
            return _wrapped

        def _guard_fail(err):
            if not self._gate.is_current(token) or not widget_alive(self, self.panel):
                return
            self._failed(err)

        if scope == "desktop":
            self.panel.work(desktop_backend.service_state, _guard_ok(self._render_desktop), _guard_fail)
        elif scope == "timers":
            self.panel.work(self._read_timers_and_boot, _guard_ok(self._render_timers), _guard_fail)
        else:
            self.panel.work(
                lambda: sysd.list_units(scope, query=query, state_filter=flt),
                _guard_ok(lambda items: self._render_systemd(scope, items)),
                _guard_fail,
            )

    @staticmethod
    def _read_timers_and_boot() -> dict:
        boot_summary = ""
        blame: list[str] = []
        timers: list[str] = []
        try:
            r = subprocess.run(["systemd-analyze", "time"], capture_output=True, text=True, timeout=4)
            if r.returncode == 0:
                boot_summary = r.stdout.strip()
        except (OSError, subprocess.SubprocessError):
            pass
        try:
            r = subprocess.run(["systemd-analyze", "blame", "--no-pager"], capture_output=True, text=True, timeout=4)
            if r.returncode == 0:
                blame = [ln.strip() for ln in r.stdout.splitlines()[:10] if ln.strip()]
        except (OSError, subprocess.SubprocessError):
            pass
        try:
            r = subprocess.run(["systemctl", "list-timers", "--all", "--no-pager", "--no-legend"], capture_output=True, text=True, timeout=4)
            if r.returncode == 0:
                timers = [ln.strip() for ln in r.stdout.splitlines()[:16] if ln.strip()]
        except (OSError, subprocess.SubprocessError):
            pass
        return {"boot": boot_summary, "blame": blame, "timers": timers}

    def _render_timers(self, data: dict):
        self.busy = False
        self._set_notice("")
        safe = data if isinstance(data, dict) else {}
        boot = str(safe.get("boot") or "")
        blame = tuple(str(x) for x in (safe.get("blame") or []))
        timers = tuple(str(x) for x in (safe.get("timers") or []))
        if not snapshot_changed(self.card_box, ("timers", boot, blame, timers)):
            return
        clear_container(self.card_box)
        pack(self.card_box, wrap_label(tr("BOOT PERFORMANCE (SYSTEMD-ANALYZE)", "系统开机启动耗时分析"), "section-title"))
        pack(self.card_box, wrap_label(boot or tr("Boot timing unavailable", "无法读取启动耗时"), "control-label"))
        for ln in blame:
            pack(self.card_box, data_row(wrap_label(ln, "hint"), status_badge("BOOT", "info")))
        pack(self.card_box, wrap_label(tr("SCHEDULED SYSTEMD TIMERS", "系统定时任务（Timers）"), "section-title"))
        if not timers:
            pack(self.card_box, wrap_label(tr("No active timers found.", "未检测到活动定时任务。"), "hint"))
        for ln in timers:
            pack(self.card_box, data_row(wrap_label(ln, "hint"), status_badge("TIMER", "ok")))
        self.card_box.show_all()

    def _failed(self, err):
        self.busy = False
        self._set_notice(str(err))

    def _render_desktop(self, state: dict):
        self.busy = False
        self._set_notice("")
        safe = state if isinstance(state, dict) else {}
        keys = ("clipboard", "notifications", "bar")
        snap = (
            "desktop",
            tuple(
                (
                    k,
                    bool((safe.get(k) or {}).get("enabled", True)),
                    bool((safe.get(k) or {}).get("active", False)),
                )
                for k in keys
            ),
        )
        if not snapshot_changed(self.card_box, snap):
            return
        clear_container(self.card_box)
        pack(self.card_box, wrap_label(tr("SELANDIA DESKTOP SERVICES", "桌面托管常驻服务"), "section-title"))
        names = {
            "clipboard": (tr("Clipboard history (cliphist)", "剪贴板历史守护"), tr("Stores text and image history across copies", "后台记录文本与图片剪贴板历史")),
            "notifications": (tr("Notification daemon (SwayNC)", "通知中心服务（SwayNC）"), tr("Manages toast alerts and notification drawer", "接管桌面弹窗与右侧通知抽屉")),
            "bar": (tr("Top status bar & center island (Eww)", "顶栏与居中信息岛（Eww）"), tr("Workspace capsules, telemetry and expandable clock island", "工作区标签、硬件监控与可展开居中信息岛")),
        }
        for key, (title, sub) in names.items():
            info = safe.get(key) or {}
            enabled = bool(info.get("enabled", True))
            active = bool(info.get("active", False))
            col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
            col._row_expand = True
            pack(col, wrap_label(title, "control-label"))
            pack(col, wrap_label(sub, "hint"))
            badge = status_badge(tr("Running", "运行中") if active else tr("Stopped", "已停止"), "ok" if active else "warn")
            sw = Gtk.Switch()
            sw.set_active(enabled)
            sw.set_state(enabled)
            sw.set_valign(Gtk.Align.CENTER)
            sw.connect("state-set", lambda s, val, k=key: self._toggle_desktop(k, bool(val), s))
            pack(self.card_box, data_row(col, badge, sw))

        # Inline clipboard clear (no window destruction!)
        clip_row = Gtk.Box(spacing=8)
        clear_btn = style(Gtk.Button(label=tr("Clear clipboard history…", "清空剪贴板历史…")), "small-button")
        clear_btn.connect("clicked", lambda _: self._ask_clear_clipboard())
        ref_btn = style(Gtk.Button(label=tr("Refresh", "刷新")), "small-button")
        ref_btn.connect("clicked", lambda _: self.refresh())
        pack(clip_row, clear_btn)
        pack(clip_row, ref_btn)
        pack(self.card_box, clip_row)
        self.card_box.show_all()

    def _toggle_desktop(self, key: str, enabled: bool, switch: Gtk.Widget | None = None):
        self._gate.invalidate()
        set_widgets_sensitive((switch,), False)
        self._set_notice(tr("Applying desktop service change…", "正在切换桌面服务状态…"))

        def _reset_and_refresh(_=None):
            set_widgets_sensitive((switch,), True)
            # Clear cached snapshot so switch reverts visually even when backend state is unchanged.
            if hasattr(self.card_box, "_selandia_snapshot"):
                delattr(self.card_box, "_selandia_snapshot")
            self.refresh()

        self.panel.work(
            lambda: desktop_backend.set_service(key, enabled),
            _reset_and_refresh,
            lambda err: (self._set_notice(str(err)), _reset_and_refresh()),
            commit=True,
        )
        return True

    def _ask_clear_clipboard(self):
        self._clear_confirm()
        bar, cancel = inline_confirm_bar(
            tr("Delete all saved clipboard text and images?", "确认清空所有已保存的剪贴板文本和图片历史？"),
            tr("Clear clipboard", "确认清空"),
            self._do_clear_clipboard,
            self._clear_confirm,
        )
        self.confirm_slot.add(bar)
        self.confirm_slot.set_no_show_all(False)
        self.confirm_slot.show_all()
        self.confirm_slot.set_no_show_all(True)
        cancel.grab_focus()

    def _do_clear_clipboard(self):
        self._clear_confirm()
        def op():
            subprocess.run(["cliphist", "wipe"], capture_output=True, timeout=5, check=True)
            subprocess.run(["wl-copy", "--clear"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=5, check=False)
            thumb_dir = Path(os.environ.get("XDG_CACHE_HOME", str(Path.home() / ".cache"))) / "selandia-niri" / "cliphist-thumbs"
            if thumb_dir.is_dir():
                for thumb in thumb_dir.glob("*.png"):
                    thumb.unlink(missing_ok=True)
        self.panel.work(op, lambda _: self.panel.feedback(tr("Clipboard history cleared", "剪贴板历史已清空")),
                        lambda err: self._set_notice(str(err)), commit=True)

    def _render_systemd(self, scope: str, units: list[dict]):
        self.busy = False
        self._set_notice("")
        safe_units = [u for u in (units or []) if isinstance(u, dict)]
        snap = (
            "systemd",
            scope,
            tuple(
                (
                    str(u.get("unit") or ""),
                    str(u.get("description") or ""),
                    str(u.get("sub") or ""),
                    str(u.get("enabled") or ""),
                    str(u.get("active") or ""),
                )
                for u in safe_units
            ),
        )
        if not snapshot_changed(self.card_box, snap):
            return
        clear_container(self.card_box)
        heading = tr("USER SYSTEMD UNITS", "当前用户服务单元") if scope == "user" else tr("SYSTEM-WIDE UNITS", "系统级服务单元")
        pack(self.card_box, wrap_label(f"{heading} ({len(safe_units)})", "section-title"))
        if not safe_units:
            pack(self.card_box, wrap_label(tr("No matching systemd services.", "没有匹配的 systemd 服务。"), "hint"))
        for u_name, u_desc, u_sub, u_enabled, u_active in snap[2]:
            col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=1)
            col._row_expand = True
            pack(col, wrap_label(u_name, "control-label"))
            sub = u_desc or u_sub
            if u_enabled:
                sub = f"[{u_enabled}] {sub}"
            pack(col, wrap_label(sub, "hint"))

            kind = "ok" if u_active == "active" else ("err" if u_active == "failed" else "")
            badge = status_badge(u_active or "unknown", kind)
            acts = Gtk.Box(spacing=4)
            toggle_act = "stop" if u_active == "active" else "start"
            tbtn = style(Gtk.Button(label=tr("Stop", "停止") if toggle_act == "stop" else tr("Start", "启动")), "small-button")
            rbtn = style(Gtk.Button(label=tr("Restart", "重启")), "small-button")
            tbtn.connect("clicked", lambda _b, u=u_name, a=toggle_act, sc=scope, btns=(tbtn, rbtn): self._unit_op(sc, u, a, btns))
            rbtn.connect("clicked", lambda _b, u=u_name, sc=scope, btns=(tbtn, rbtn): self._unit_op(sc, u, "restart", btns))
            lbtn = style(Gtk.Button(label=tr("Logs", "日志")), "flat")
            lbtn.set_tooltip_text(tr("Inspect journal logs for this unit", "查看该服务的日志"))
            lbtn.connect("clicked", lambda _b, u=u_name, sc=scope: self.panel.open_unit_logs(sc, u))
            pack(acts, badge)
            pack(acts, tbtn)
            pack(acts, rbtn)
            pack(acts, lbtn)
            pack(self.card_box, data_row(col, acts))
        self.card_box.show_all()

    def _unit_op(self, scope: str, unit: str, action: str, buttons: tuple[Gtk.Widget, ...] = ()):
        if not unit:
            return
        self._gate.invalidate()
        set_widgets_sensitive(buttons, False)
        self._set_notice(tr(f"Running {action} on {unit}…", f"正在对 {unit} 执行 {action}…"))
        self.panel.work(
            lambda: sysd.control_unit(scope, unit, action),
            lambda _: (set_widgets_sensitive(buttons, True), self.panel.feedback(tr(f"{unit}: {action} completed", f"{unit} 已完成 {action}")), self.refresh()),
            lambda err: (set_widgets_sensitive(buttons, True), self._set_notice(str(err))),
            commit=True,
        )
