"""Notification focus modes, history policy, and searchable feed (re-exported by ``system_controls``)."""
from __future__ import annotations

import datetime

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk, Pango

from _panel_runtime import TimerBag, clear_container, widget_alive
from control_widgets import icon, pack, style
from i18n import tr


def _format_notification_time(ts: object) -> str:
    if not isinstance(ts, (int, float)) or isinstance(ts, bool) or ts <= 0:
        return ""
    try:
        dt = datetime.datetime.fromtimestamp(ts)
        now = datetime.datetime.now()
        diff = (now - dt).total_seconds()
        if diff < 60:
            return tr("Just now", "刚刚")
        if diff < 3600:
            return tr(f"{int(diff // 60)}m ago", f"{int(diff // 60)} 分钟前")
        if diff < 86400 and dt.date() == now.date():
            return dt.strftime("%H:%M")
        return dt.strftime("%Y-%m-%d %H:%M")
    except (OSError, OverflowError, ValueError):
        return ""


def make_notification_settings_class(base_cls, text_fn, button_fn, combo_fn):
    """Build ``NotificationSettings`` bound to ``system_controls.SettingsPage``."""

    class NotificationSettings(base_cls):
        HISTORY_PAGE_SIZE = 30

        def __init__(self, panel):
            super().__init__(panel)
            import notification_history
            from omni_ui import bento_card, omni_segmented, omni_slider, omni_switch
            self.history_module = notification_history
            self.saved_history_settings: dict = {}
            self.history_items: list[dict] = []
            self.history_visible_count = self.HISTORY_PAGE_SIZE
            self._timers = TimerBag(getattr(panel, "pending", None))
            self.connect("destroy", lambda *_: self._timers.cancel_all())

            # 0. Focus Modes & Notification Behavior Card (live via SwayNC & island.py)
            focus_card = bento_card(
                tr("FOCUS MODES & NOTIFICATIONS", "专注模式与通知行为"),
                tr("Configures SwayNC Do Not Disturb mode, notification timeout, and status island previews",
                   "配置 SwayNC 勿扰模式、通知弹窗超时与顶部状态岛预览"),
                icon_name="notifications-disabled-symbolic", live=True, requires=("swaync",),
            )
            pack(focus_card, omni_segmented(panel, "notif.focus_mode", tr("Notification focus mode", "通知专注模式"), [
                ("off", tr("All Alerts", "全部接收")),
                ("work", tr("Work", "工作勿扰")),
                ("gaming", tr("Gaming", "游戏免打扰")),
                ("sleep", tr("Sleep", "夜间勿扰")),
            ])[0])
            pack(focus_card, omni_slider(panel, "notif.toast_timeout", tr("Auto-dismiss timeout", "通知自动消失时长"), 2, 15, 1, unit="s")[0])
            pack(focus_card, omni_switch(panel, "notif.island_preview", tr("Show notification preview in Dynamic Island", "在顶部灵动岛显示通知预览"))[0])
            pack(self, focus_card)

            # 1. History Settings Card
            settings_card = self.card(tr("Notification history settings", "通知历史记录设置"))
            self.enabled_check = Gtk.CheckButton(label=tr("Record notification history", "保存通知历史记录"))
            pack(settings_card, self.enabled_check)

            pack(settings_card, text_fn(tr("Maximum history entries", "历史条数上限"), "control-label"))
            self.limit_combo = pack(settings_card, combo_fn())
            for count in (20, 50, 100, 200, 500, 0):
                lbl = tr("Unlimited", "不限制") if count == 0 else (
                    tr(f"{count} entries (Default)", f"{count} 条（默认）") if count == 100 else tr(f"{count} entries", f"{count} 条")
                )
                self.limit_combo.append(str(count), lbl)

            pack(settings_card, text_fn(tr("History expiration time", "历史过期时间"), "control-label"))
            self.expire_combo = pack(settings_card, combo_fn())
            for days in (1, 3, 7, 14, 30, 0):
                lbl = tr("Never expire", "永久保留（不过期）") if days == 0 else (
                    tr(f"{days} days (Default)", f"{days} 天（默认）") if days == 7 else tr(f"{days} days", f"{days} 天")
                )
                self.expire_combo.append(str(days), lbl)

            btn_box = pack(settings_card, Gtk.Box(spacing=8))
            pack(btn_box, button_fn(tr("Apply settings", "应用设置"), self.apply_settings))
            pack(settings_card, text_fn(
                tr("Notifications exceeding the limit or expiration time are cleaned up automatically.",
                   "超出条数上限或过期时间的历史通知会在保存或接收新通知时自动清理。"),
                "hint",
            ))

            # 2. Notification History Card
            self.history_card = self.card(tr("Notification history", "历史通知记录"))
            self.history_actions = pack(self.history_card, Gtk.Stack())
            self.history_actions.set_hhomogeneous(False)
            self.history_actions.set_vhomogeneous(False)
            action_row = Gtk.Box(spacing=8)
            self.clear_history_button = pack(action_row, button_fn(tr("Clear all history…", "清空所有记录…"), self.clear_history))
            pack(action_row, button_fn(tr("Refresh", "刷新"), self.refresh))
            self.history_actions.add_named(action_row, "actions")

            confirmation = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
            pack(confirmation, text_fn(
                tr("Delete all saved notification history? This cannot be undone.",
                   "清空已保存的全部通知记录？此操作无法撤销。"),
                "control-label",
            ))
            answers = pack(confirmation, Gtk.Box(spacing=8))
            self.cancel_history_button = pack(answers, button_fn(tr("Cancel", "取消"), self.cancel_clear_history))
            self.cancel_history_button.connect_after("size-allocate", self.reveal_history_confirmation)
            pack(answers, button_fn(tr("Clear all history", "清空全部记录"), self.confirm_clear_history))
            self.history_actions.add_named(confirmation, "confirm")
            self.history_actions.set_visible_child_name("actions")

            self.history_search = pack(self.history_card, Gtk.SearchEntry())
            self.history_search.set_placeholder_text(tr("Search application, title or message", "搜索应用、标题或正文"))
            self.history_search.connect("search-changed", self.history_search_changed)
            self.history_count = pack(self.history_card, text_fn("", "hint"))
            self.history_container = pack(self.history_card, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8))
            self.history_more = pack(self.history_card, button_fn("", self.show_more_history))
            self.history_more.set_no_show_all(True)

            # 3. Notification service controls (never destroy Control Center!)
            service_card = self.card(tr("Notification controls", "通知服务与控制"))
            svc_row = pack(service_card, Gtk.Box(spacing=8))
            open_nc = button_fn(
                tr("Open notification center", "打开通知中心"),
                lambda: (panel.launch_external if hasattr(panel, "launch_external") else panel.launch)(["swaync-client", "--skip-wait", "-t"]),
            )
            dnd_btn = button_fn(
                tr("Toggle Do Not Disturb", "切换勿扰模式"),
                lambda: (panel.action if hasattr(panel, "action") else panel.launch)(["swaync-client", "--skip-wait", "-d"]),
            )
            pack(svc_row, open_nc, True)
            pack(svc_row, dnd_btn, True)

        def suspend(self):
            self._timers.cancel_all()

        def draft_settings(self):
            expiry = float(self.expire_combo.get_active_id() or "7")
            return {
                "enabled": self.enabled_check.get_active(),
                "limit": int(self.limit_combo.get_active_id() or "100"),
                "expire_days": int(expiry) if expiry.is_integer() else expiry,
            }

        def refresh(self, *, applied=False):
            draft = self.draft_settings() if self.loaded else None
            preserve = draft is not None and not applied and draft != self.saved_history_settings

            def query():
                settings = self.history_module.load_settings()
                history = self.history_module.load_history()
                return {"settings": settings, "history": history}

            def ready(state):
                cfg = state.get("settings") or {}
                self.saved_history_settings = dict(cfg)
                if not preserve:
                    self.enabled_check.set_active(bool(cfg.get("enabled", True)))
                    for widget, key, default in (
                        (self.limit_combo, "limit", 100),
                        (self.expire_combo, "expire_days", 7),
                    ):
                        value = str(cfg.get(key, default))
                        if not widget.set_active_id(value):
                            title = (
                                tr(f"{value} entries", f"{value} 条")
                                if key == "limit"
                                else tr(f"{value} days", f"{value} 天")
                            )
                            widget.append(value, title)
                            widget.set_active_id(value)

                self.history_items = list(state.get("history") or [])
                self.render_history()

            self.load(query, ready)

        def history_search_changed(self, *_args):
            self.history_visible_count = self.HISTORY_PAGE_SIZE
            self.render_history()

        def show_more_history(self):
            if not self.busy:
                self.history_visible_count += self.HISTORY_PAGE_SIZE
                self.render_history()

        def render_history(self):
            query = self.history_search.get_text().strip().casefold()
            matching = [
                item for item in self.history_items
                if not query or query in " ".join(
                    str(item.get(key) or "") for key in ("app_name", "summary", "body")
                ).casefold()
            ]
            shown = min(self.history_visible_count, len(matching))
            self.history_count.set_text(
                tr(f"Showing {shown} of {len(matching)} matching notifications",
                   f"显示 {shown} / {len(matching)} 条匹配通知")
                if query else
                tr(f"Showing {shown} of {len(matching)} notifications", f"显示 {shown} / {len(matching)} 条通知")
            )
            clear_container(self.history_container)
            if not matching:
                message = (
                    tr("No matching notification history.", "没有匹配的历史通知。")
                    if query else
                    tr("No notification history.", "暂无历史通知记录。")
                )
                pack(self.history_container, text_fn(message, "hint"))
            else:
                for item in matching[:shown]:
                    pack(self.history_container, self._build_history_row(item))
            self.history_container.show_all()
            remaining = len(matching) - shown
            more = min(self.HISTORY_PAGE_SIZE, remaining)
            self.history_more.set_label(tr(f"Show {more} more", f"再显示 {more} 条"))
            self.history_more.set_visible(remaining > 0)
            if hasattr(self.panel, "protect_scroll_controls"):
                self.panel.protect_scroll_controls(self.history_container)

        def apply_settings(self):
            settings = self.draft_settings()
            self.task(lambda: self.history_module.save_settings(settings), lambda _: self.refresh(applied=True))

        def clear_history(self):
            if not self.busy:
                self.history_actions.set_visible_child_name("confirm")
                self.cancel_history_button.grab_focus()
                self._timers.idle("reveal_confirm", self.reveal_history_confirmation)

        def reveal_history_confirmation(self, *_args):
            if (widget_alive(self, self.panel) and self.get_mapped()
                    and self.history_actions.get_visible_child_name() == "confirm"):
                scroll = self.get_ancestor(Gtk.ScrolledWindow)
                position = self.cancel_history_button.translate_coordinates(scroll, 0, 0) if scroll is not None else None
                if scroll is not None and position is not None:
                    adjustment = scroll.get_vadjustment()
                    top = adjustment.get_value() + position[1]
                    adjustment.clamp_page(top - 8, top + self.cancel_history_button.get_allocated_height() + 8)
            return GLib.SOURCE_REMOVE

        def cancel_clear_history(self):
            if not self.busy:
                self._timers.cancel("reveal_confirm")
                self.history_actions.set_visible_child_name("actions")
                self.clear_history_button.grab_focus()

        def confirm_clear_history(self):
            if self.busy or self.history_actions.get_visible_child_name() != "confirm":
                return

            def op():
                self.history_module.clear_history()

            def done(_result):
                self.history_actions.set_visible_child_name("actions")
                self.refresh()

            self.task(op, done)

        def delete_entry(self, entry_id):
            if entry_id is None:
                return
            self.task(lambda: self.history_module.delete_notification(entry_id))

        def _build_history_row(self, item):
            row_box = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4), "data-row")
            header = pack(row_box, Gtk.Box(spacing=8))
            app_icon = item.get("icon") or "preferences-system-notifications-symbolic"
            pack(header, icon(app_icon, 16))

            app_label = Gtk.Label(label=str(item.get("app_name") or tr("System", "系统")), xalign=0)
            app_label.get_style_context().add_class("control-label")
            pack(header, app_label)

            if item.get("urgency") == 2:
                urgency_tag = Gtk.Label(label=tr("Critical", "紧急"), xalign=0)
                urgency_tag.get_style_context().add_class("error")
                pack(header, urgency_tag)

            time_str = _format_notification_time(item.get("timestamp", 0))
            if time_str:
                time_label = Gtk.Label(label=time_str, xalign=0)
                time_label.get_style_context().add_class("hint")
                pack(header, time_label, True)
            else:
                pack(header, Gtk.Box(), True)

            entry_id = item.get("history_id") or item.get("id")
            del_btn = button_fn("×", lambda i=entry_id: self.delete_entry(i))
            del_btn.set_tooltip_text(tr("Delete this notification", "删除此条通知"))
            pack(header, del_btn)

            summary = item.get("summary") or ""
            if summary:
                summary_label = Gtk.Label(label=str(summary), xalign=0)
                summary_label.set_line_wrap(True)
                summary_label.set_line_wrap_mode(Pango.WrapMode.WORD_CHAR)
                pack(row_box, summary_label)

            body = item.get("body") or ""
            if body:
                body_label = Gtk.Label(label=str(body), xalign=0)
                body_label.set_line_wrap(True)
                body_label.set_line_wrap_mode(Pango.WrapMode.WORD_CHAR)
                body_label.get_style_context().add_class("hint")
                pack(row_box, body_label)

            return row_box

    NotificationSettings.__module__ = "system_controls"
    return NotificationSettings
