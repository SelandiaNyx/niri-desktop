"""Playlist manager popover, docked WE filmstrip thumbnails, inline reorder, and CRUD mixin."""
from __future__ import annotations

import logging
import sys

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk, Pango

from _panel_runtime import clear_container, guarded, reload_app_theme, widget_alive
from control_widgets import pack, style
from i18n import tr
from system_controls import button, text
import wallpaper as _default_backend
import wallpaper_playlist as _wp_policy

_LOG = logging.getLogger(__name__)
FILM_W, FILM_H = 88, 50


def _backend():
    mod = sys.modules.get("wallpaper_controls")
    return getattr(mod, "backend", _default_backend) if mod is not None else _default_backend


class _WallpaperPlaylistMixin:
    """Docked Wallpaper Engine playlist bar & popover methods mixed into ``WallpaperControls``."""

    def build_playlist(self, playlist=None) -> None:
        backend = _backend()
        playlist = backend.load_settings()["playlist"] if playlist is None else playlist
        self.playlist_items = list(playlist.get("items") or [])
        self.playlist_buttons = []
        self.playlist_page.set_size_request(448, -1)

        self.playlist_header_row = pack(self.playlist_page, Gtk.Box(spacing=8))
        pack(self.playlist_header_row, text(tr("Playlist", "播放列表"), "section-title"))
        self.playlist_selector_slot = pack(self.playlist_header_row, Gtk.Box(spacing=6), True)

        self.playlist_stack = Gtk.Stack()
        self.playlist_stack.set_vhomogeneous(False)
        self.playlist_stack.set_transition_type(Gtk.StackTransitionType.NONE)
        switcher = Gtk.StackSwitcher()
        switcher.set_stack(self.playlist_stack)
        switcher.set_halign(Gtk.Align.FILL)
        pack(self.playlist_page, switcher)
        pack(self.playlist_page, self.playlist_stack, True)

        self.playlist_settings_tab = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self.playlist_stack.add_titled(self.playlist_settings_tab, "settings", tr("Rotation & Profiles", "轮播与配置"))
        self._build_playlist_rotation_card(playlist)

        self.playlist_profiles_box = pack(self.playlist_settings_tab, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        style(self.playlist_profiles_box, "wp-prop-card")

        batch_card = pack(self.playlist_settings_tab, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        style(batch_card, "wp-prop-card")
        pack(batch_card, text(tr("BATCH ACTIONS", "批量操作"), "section-title"))
        batch_row = pack(batch_card, Gtk.Box(spacing=6))
        for title, action in (
            (tr("Add All Listed", "全选加入壁纸"), lambda: self.playlist_add_all(auto_save=True)),
            (tr("Remove Selected", "移出选中"), lambda: self.playlist_remove(auto_save=True)),
            (tr("Clear All", "一键清空"), lambda: self.playlist_clear(auto_save=True)),
        ):
            b = pack(batch_row, button(title, action), True)
            style(b, "small-button")
            self.playlist_buttons.append(b)

        self.playlist_entries_tab = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self.playlist_stack.add_titled(self.playlist_entries_tab, "items", tr("Queue & Order", "队列排序"))

        footer = pack(self.playlist_page, Gtk.Box(spacing=8))
        self.playlist_summary = pack(footer, text("", "hint"), True)
        self.playlist_summary.set_line_wrap(False)
        self.playlist_summary.set_ellipsize(Pango.EllipsizeMode.END)
        self.playlist_summary.set_max_width_chars(30)
        self.playlist_save = pack(footer, button(tr("Save & Apply", "保存并应用"), self.save_playlist))
        style(self.playlist_save, "accent-button")
        self.playlist_buttons.append(self.playlist_save)

    def _build_playlist_rotation_card(self, playlist: dict) -> None:
        rot_card = pack(self.playlist_settings_tab, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        style(rot_card, "wp-prop-card")
        pack(rot_card, text(tr("ROTATION", "轮播规则"), "section-title"))
        self.playlist_enabled = pack(rot_card, Gtk.CheckButton(label=tr("Automatic wallpaper rotation", "自动轮播壁纸")))
        self.playlist_enabled.set_active(bool(playlist.get("enabled", False)))

        order_row = pack(rot_card, Gtk.Box(spacing=8))
        pack(order_row, Gtk.Label(label=tr("Order", "播放顺序"), xalign=0), True)
        self.playlist_order = pack(order_row, Gtk.ComboBoxText())
        for key, title in (
            ("sequential", tr("Sequential", "顺序")),
            ("random", tr("Random (weighted)", "随机（按权重）")),
            ("shuffle", tr("Shuffle without repeats", "洗牌不重复")),
        ):
            self.playlist_order.append(key, title)
        self.playlist_order.set_active_id(playlist.get("order") or "sequential")

        trig_row = pack(rot_card, Gtk.Box(spacing=8))
        pack(trig_row, Gtk.Label(label=tr("Switch when", "切换时机"), xalign=0), True)
        self.playlist_trigger = pack(trig_row, Gtk.ComboBoxText())
        for key, title in (
            ("timer", tr("Timed switching", "定时切换")),
            ("finished", tr("After playback ends", "播完切换")),
        ):
            self.playlist_trigger.append(key, title)
        trigger = playlist.get("trigger") or "timer"
        self.playlist_trigger.set_active_id(trigger)

        timer = pack(rot_card, Gtk.Box(spacing=6))
        pack(timer, Gtk.Label(label=tr("Interval", "切换间隔"), xalign=0), True)
        self.playlist_minutes = pack(timer, Gtk.SpinButton.new_with_range(1, 180, 1))
        self.playlist_minutes.set_value(int(playlist.get("minutes") or 15))
        self.playlist_unit = pack(timer, Gtk.ComboBoxText())
        self.playlist_unit.append("seconds", tr("Seconds", "秒"))
        self.playlist_unit.append("minutes", tr("Minutes", "分钟"))
        self.playlist_unit.set_active_id("minutes")
        self.playlist_unit.connect(
            "changed",
            lambda combo: self.playlist_minutes.set_range(1, 180 if combo.get_active_id() == "minutes" else 10800),
        )
        self.playlist_minutes.set_sensitive(trigger == "timer")
        self.playlist_trigger.connect(
            "changed",
            lambda combo: self.playlist_minutes.set_sensitive(combo.get_active_id() == "timer"),
        )
        self.playlist_scope_hint = pack(
            rot_card,
            text(tr("Applies pause-on-fullscreen rules from Settings → Performance.",
                    "自动遵循「设置 → 性能」中的全屏暂停与静音规则。"), "hint"),
        )

    def _current_playlist_title(self) -> str:
        prefs = getattr(self, "preferences", None)
        if prefs is not None and getattr(prefs, "registry", None):
            cur = _wp_policy.current(prefs.registry)
            return prefs.profile_title(cur)
        return tr("Default", "默认")

    def _sync_film_profile_combo(self) -> None:
        combo = getattr(self, "film_profile_combo", None)
        prefs = getattr(self, "preferences", None)
        if combo is None or prefs is None:
            return
        with guarded(self, "_pl_sync_guard"):
            combo.remove_all()
            for entry in prefs.registry.get("lists") or ():
                combo.append(entry["id"], prefs.profile_title(entry))
            combo.set_active_id(prefs.registry.get("active"))

    def _on_film_profile_changed(self, combo: Gtk.ComboBoxText) -> None:
        if getattr(self, "_pl_sync_guard", False):
            return
        prefs = getattr(self, "preferences", None)
        target_id = combo.get_active_id()
        if prefs is None or not target_id:
            return
        if prefs.names.get_active_id() != target_id:
            prefs.names.set_active_id(target_id)

    def _update_film_header_label(self) -> None:
        btn = getattr(self, "film_collapse_btn", None)
        if btn is None:
            return
        n = len(getattr(self, "playlist_items", ()))
        name = self._current_playlist_title()
        arrow = "▾" if btn.get_active() else "▸"
        btn.set_label(tr(f"{arrow} Playlist ({n})", f"{arrow} 播放列表 ({n})"))
        btn.set_tooltip_text(tr(f"Current playlist: {name} ({n} items)", f"当前播放列表：{name}（共 {n} 项）"))

    def render_playlist(self) -> None:
        backend = _backend()
        titles = [
            self.items[item["path"]]["item"]["title"] if item["path"] in self.items else backend.Path(item["path"]).name
            for item in self.playlist_items
        ]
        rot_on = self.playlist_enabled.get_active()
        if titles:
            rot_lbl = tr("rotation on", "轮播已开启") if rot_on else tr("rotation off", "未开启轮播")
            self.playlist_summary.set_text(tr(f"{len(titles)} items · {rot_lbl}", f"共 {len(titles)} 项 · {rot_lbl}"))
        else:
            self.playlist_summary.set_text(tr("Playlist empty", "播放列表为空"))
        if getattr(self, "preferences", None):
            self.preferences.render()
        if getattr(self, "film_clear_btn", None) is not None:
            self.film_clear_btn.set_sensitive(bool(self.playlist_items) and not self.busy)
        self._sync_film_profile_combo()
        update_footer = getattr(self, "_update_footer_playlist_pill", None)
        if callable(update_footer):
            update_footer()
        refresh_counts = getattr(self, "_refresh_sidebar_counts", None)
        if callable(refresh_counts) and getattr(self, "loaded", False):
            refresh_counts()
        if getattr(self, "film_items_box", None) is None:
            return
        with guarded(self, "_pl_sync_guard"):
            self.film_rotate_check.set_active(rot_on)
        self._update_film_header_label()
        self.film_serial += 1
        fserial = self.film_serial
        clear_container(self.film_items_box)
        if not self.playlist_items:
            empty = pack(
                self.film_items_box,
                Gtk.Label(
                    label=tr(
                        "Playlist empty — click '+ Add' or right-click any wallpaper to queue it here.",
                        "播放列表为空 — 点击「+ 添加选中」或右键任意壁纸即可加入轮播队列",
                    ),
                    xalign=0,
                ),
            )
            empty.set_line_wrap(False)
            style(empty, "hint")
            self.film_items_box.show_all()
            return

        shown_n = min(len(self.playlist_items), 24)
        film_targets = [
            self._build_film_tile(entry["path"], titles[idx], idx, len(self.playlist_items))
            for idx, entry in enumerate(self.playlist_items[:shown_n])
        ]
        overflow = len(self.playlist_items) - shown_n
        if overflow > 0:
            more_btn = pack(
                self.film_items_box,
                button(tr(f"+{overflow} more\nManage", f"其余 +{overflow} 项\n查看管理"), lambda: self._open_playlist_popover("items")),
            )
            more_btn.set_valign(Gtk.Align.CENTER)
            more_btn.set_size_request(88, FILM_H + 12)
            style(more_btn, "small-button")
        self.film_items_box.show_all()
        self._load_film_thumbnails(film_targets, fserial)

    def _move_playlist_item(self, index: int, delta: int) -> None:
        if self.busy:
            return
        new_idx = index + delta
        if not (0 <= index < len(self.playlist_items) and 0 <= new_idx < len(self.playlist_items)):
            return
        items = list(self.playlist_items)
        items[index], items[new_idx] = items[new_idx], items[index]
        self.playlist_items = items
        self.render_playlist()
        self.notice.set_text(tr("Playlist order updated. Click Save to persist.", "已调整播放列表顺序，点击「保存」即可生效。"))

    def _build_film_tile(self, path: str, name: str, idx: int, total: int) -> tuple[str, dict | None, Gtk.Image]:
        tile = Gtk.Overlay()
        tile.set_size_request(FILM_W + 6, FILM_H + 18)
        tile.set_valign(Gtk.Align.CENTER)
        inner = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=1)
        img = pack(inner, Gtk.Image())
        img.set_size_request(FILM_W, FILM_H)
        img.set_from_icon_name("image-x-generic-symbolic", Gtk.IconSize.LARGE_TOOLBAR)
        lbl = pack(inner, Gtk.Label(label=name, xalign=0.5))
        lbl.set_line_wrap(False)
        lbl.set_ellipsize(Pango.EllipsizeMode.END)
        lbl.set_max_width_chars(11)
        style(lbl, "wp-film-label")

        main_btn = Gtk.Button()
        style(main_btn, "wp-film-tile")
        if getattr(self, "active_path", "") and path == self.active_path:
            style(main_btn, "active")
        main_btn.add(inner)
        main_btn.set_tooltip_text(tr(f"#{idx + 1} {name} (click to play)", f"#{idx + 1} {name}（点击立即播放）"))
        main_btn.connect("clicked", lambda _b, p=path: self._quick_apply_path(p))
        tile.add(main_btn)

        # Inline reorder ← / → overlay on top-left
        move_box = Gtk.Box(spacing=1)
        move_box.set_halign(Gtk.Align.START)
        move_box.set_valign(Gtk.Align.START)
        if idx > 0:
            left_btn = button("←", lambda i=idx: self._move_playlist_item(i, -1))
            style(left_btn, "wp-film-move")
            left_btn.set_tooltip_text(tr("Move left", "向前移动一位"))
            pack(move_box, left_btn)
        if idx < total - 1:
            right_btn = button("→", lambda i=idx: self._move_playlist_item(i, 1))
            style(right_btn, "wp-film-move")
            right_btn.set_tooltip_text(tr("Move right", "向后移动一位"))
            pack(move_box, right_btn)
        tile.add_overlay(move_box)

        rm_btn = button("×", lambda p=path: self._remove_from_playlist(p, auto_save=True))
        style(rm_btn, "wp-film-rm")
        rm_btn.set_tooltip_text(tr("Remove from playlist", "从播放列表移除"))
        rm_btn.set_halign(Gtk.Align.END)
        rm_btn.set_valign(Gtk.Align.START)
        tile.add_overlay(rm_btn)
        pack(self.film_items_box, tile)
        return path, (self.items[path]["item"] if path in self.items else None), img

    def _load_film_thumbnails(self, film_targets: list[tuple[str, dict | None, Gtk.Image]], fserial: int) -> None:
        if not film_targets:
            return
        backend = _backend()
        targets = [(p, it) for p, it, _ in film_targets]
        widgets = [w for _, _, w in film_targets]

        def load_batch():
            out = []
            for p, it in targets:
                try:
                    desc = it if it is not None else backend.describe(p)
                    pb = backend.pixbuf(backend.preview_image(desc), FILM_W, FILM_H)
                except Exception as exc:
                    _LOG.debug("Filmstrip thumbnail failed for %s: %s", p, exc)
                    pb = None
                out.append(pb)
            return out

        def done_batch(pixbufs):
            if fserial != self.film_serial or not widget_alive(self, self.panel):
                return
            for pb, w_img in zip(pixbufs, widgets):
                if pb is not None and w_img.get_parent() is not None and not w_img.in_destruction():
                    w_img.set_from_pixbuf(pb)

        self.panel.work(load_batch, done_batch, lambda _e: None)

    def _remove_from_playlist(self, path: str, *, auto_save: bool = False) -> None:
        if self.busy:
            return
        self.playlist_items = [it for it in self.playlist_items if it["path"] != path]
        self.render_playlist()
        if auto_save:
            self.save_playlist(notice=tr("Removed from playlist and saved.", "已从播放列表移出并保存。"))

    def _quick_apply_path(self, path: str) -> None:
        if path in self.items:
            self.select(None, self.items[path]["list"])
            self.apply("live")
        else:
            self._apply_local_path(path)

    def playlist_entry(self, item: dict) -> dict:
        capabilities = self.catalog.get("backends", {})
        kind = item.get("type", "")
        live = (
            kind == "image"
            or (kind == "video" and capabilities.get("mpvpaper"))
            or (kind in ("scene", "web") and capabilities.get("linux-wallpaperengine"))
        )
        return {"path": item["path"], "mode": "live" if live else "preview", "enabled": True, "weight": 1}

    def playlist_add(self, item=None, *, auto_save: bool = False) -> None:
        target = item or self.selected
        if target is None and self.selected_remote and self.selected_remote.get("local_path"):
            lp = self.selected_remote["local_path"]
            if lp in self.items:
                target = self.items[lp]["item"]
        if target and not self.busy:
            entry = self.playlist_entry(target)
            already = any(i["path"] == entry["path"] for i in self.playlist_items)
            if not already:
                self.playlist_items.append(entry)
            self.render_playlist()
            if auto_save:
                if already:
                    self.notice.set_text(tr("Already in playlist.", "该壁纸已在播放列表中。"))
                else:
                    self.save_playlist(notice=tr("Added to playlist and saved.", "已加入播放列表并保存。"))
            else:
                self.notice.set_text(tr("Added to playlist.", "已加入播放列表。"))

    def playlist_add_all(self, *, auto_save: bool = False) -> None:
        if self.busy:
            return
        self._active_filter_snap = self._filter_snapshot()
        try:
            matching = [entry["item"] for entry in self.items.values() if self.matches(entry["list"])]
        finally:
            self._active_filter_snap = None
        if not matching:
            self.notice.set_text(tr("No matching wallpapers to add.", "当前列表没有可加入的壁纸。"))
            return
        existing = {it["path"] for it in self.playlist_items}
        added = 0
        capped = False
        for item in matching:
            if item["path"] not in existing:
                if len(self.playlist_items) >= 1000:
                    capped = True
                    break
                self.playlist_items.append(self.playlist_entry(item))
                existing.add(item["path"])
                added += 1
        self.render_playlist()
        if added == 0:
            self.notice.set_text(
                tr("Playlist reached the 1000-item limit.", "播放列表已达 1000 项上限。")
                if capped else
                tr("All listed wallpapers are already in the playlist.", "当前列表中的全部壁纸均已在播放列表中。")
            )
            return
        msg = tr(f"Added {added} wallpapers to playlist (total {len(self.playlist_items)}).",
                 f"已全选加入 {added} 张壁纸（播放列表共 {len(self.playlist_items)} 项）。")
        if capped:
            msg += tr(" Reached 1000-item limit.", " 已达 1000 项上限。")
        if auto_save:
            self.save_playlist(notice=msg)
        else:
            self.notice.set_text(msg)

    def playlist_remove(self, *, auto_save: bool = False) -> None:
        if self.selected and not self.busy:
            before = len(self.playlist_items)
            self.playlist_items = [item for item in self.playlist_items if item["path"] != self.selected["path"]]
            self.render_playlist()
            if auto_save and len(self.playlist_items) != before:
                self.save_playlist(notice=tr("Removed selected wallpaper and saved.", "已移出所选壁纸并保存。"))

    def playlist_filtered(self, *, auto_save: bool = False) -> None:
        if not self.busy:
            snap = self._filter_snapshot()
            self.playlist_items = [
                self.playlist_entry(entry["item"])
                for entry in self.items.values()
                if self._matches_with(entry["list"], snap)
            ]
            self.render_playlist()
            if auto_save:
                self.save_playlist(notice=tr(
                    f"Playlist updated with {len(self.playlist_items)} wallpapers.",
                    f"已将 {len(self.playlist_items)} 张壁纸保存至播放列表。",
                ))

    def playlist_clear(self, *, auto_save: bool = False) -> None:
        if not self.busy:
            was_empty = not self.playlist_items
            self.playlist_items = []
            self.render_playlist()
            if auto_save and not was_empty:
                self.save_playlist(notice=tr("Cleared all wallpapers from playlist.", "已一键清空播放列表并保存。"))
            elif was_empty:
                self.notice.set_text(tr("Playlist is already empty.", "播放列表已经是空的。"))

    def save_playlist(self, *, notice: str | None = None) -> None:
        if self.busy:
            return
        backend = _backend()
        self.preferences.store()
        value = self.preferences.snapshot()
        registry = backend.wallpaper_playlist.with_current(self.preferences.registry, value)
        expected_registry = self.preferences.saved_registry
        self.busy = True
        self.availability()

        def done(_playlist):
            self.preferences.registry = registry
            self.preferences.saved_registry = registry
            self.busy = False
            self.availability()
            self.notice.set_text(notice or tr("Playlist saved!", "播放列表已保存生效！"))
            self.refresh_current()

        self.panel.work(
            lambda: backend.configure_playlist(value, registry=registry, expected_registry=expected_registry),
            done,
            self.failed,
            commit=True,
        )

    def playlist_step(self, direction: int) -> None:
        if self.busy:
            return
        backend = _backend()
        self.busy = True
        self.availability()

        def done(result):
            self.busy = False
            self.availability()
            self.notice.set_text(tr("Wallpaper switched.", "壁纸已切换。") if result else tr("Playlist is empty.", "播放列表为空。"))
            if result:
                reload_app_theme(self.panel, logger=_LOG)
            self.refresh_current()

        self.panel.work(lambda: backend.playlist_step(direction), done, self.failed, commit=True)
