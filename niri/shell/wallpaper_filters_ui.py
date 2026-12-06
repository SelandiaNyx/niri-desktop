#!/usr/bin/env python3
"""1:1 Wallpaper Engine collapsible left Filter Sidebar for Installed & Workshop views."""
from __future__ import annotations

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk

from _panel_runtime import guarded, widget_alive
from control_widgets import pack, style
from i18n import tr
from system_controls import button
import wallpaper as backend
import wallpaper_options

TYPE_OPTIONS = (
    ("scene", "Scene", "场景 (Scene)"),
    ("video", "Video", "视频 (Video)"),
    ("web", "Web", "网页 (Web)"),
    ("image", "Image", "图片 (Image)"),
)
RATING_OPTIONS = (
    ("everyone", "Everyone", "Everyone · 全年龄"),
    ("questionable", "Questionable", "Questionable · 青少年"),
    ("mature", "Mature (18+)", "Mature · 成人"),
    ("unrated", "Unrated", "未分级"),
)
RESOLUTION_OPTIONS = (
    ("4k", "4K (3840×2160)", "4K 超清"),
    ("2k", "2K (2560×1440)", "2K 高清"),
    ("1080p", "1080p", "1080p"),
    ("ultrawide", "Ultrawide", "带鱼屏"),
    ("portrait", "Portrait", "竖屏"),
    ("other", "Other", "其他分辨率"),
)
GENRE_OPTIONS = (
    ("anime", "Anime", "动漫二次元"),
    ("game", "Game", "游戏"),
    ("cyberpunk", "Cyberpunk", "赛博朋克"),
    ("landscape", "Landscape", "风景"),
    ("sci-fi", "Sci-Fi", "科幻"),
    ("abstract", "Abstract", "抽象"),
    ("music", "Music", "音乐"),
    ("relaxing", "Relaxing", "治愈"),
    ("minimalist", "Minimalist", "极简"),
    ("pixel", "Pixel Art", "像素"),
    ("fantasy", "Fantasy", "奇幻"),
    ("mmd", "MMD", "MMD"),
)
SOURCE_OPTIONS = (
    ("workshop", "Steam Workshop", "Steam 创意工坊"),
    ("default", "Built-in Presets", "官方内置"),
    ("local", "Local Files", "本地文件"),
)


class FilterSidebar(Gtk.Box):
    """Collapsible multi-dimensional filter sidebar matching Wallpaper Engine's left column."""

    def __init__(self, owner):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        self.owner = owner
        self._guard = False
        self.set_size_request(228, -1)
        self.set_hexpand(False)
        style(self, "wp-filter-sidebar")

        head = pack(self, Gtk.Box(spacing=6))
        lbl = pack(head, Gtk.Label(label=tr("FILTER RESULTS", "筛选结果"), xalign=0), True)
        style(lbl, "section-title")
        reset_btn = pack(head, button(tr("Reset", "重置筛选"), self.reset_filters))
        style(reset_btn, "small-button")

        inner = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        scroll = pack(self, Gtk.ScrolledWindow(), True)
        scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        scroll.set_shadow_type(Gtk.ShadowType.NONE)
        scroll.set_propagate_natural_width(False)
        scroll.add(inner)

        # Quick toggles
        quick_box = pack(inner, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4))
        self.only_favorites = pack(quick_box, Gtk.CheckButton(label=tr("★ Favorites only", "★ 仅显示收藏")))
        self.only_favorites.connect("toggled", lambda *_: self._emit())

        # Type checkboxes
        self.type_checks = self._build_group(inner, tr("Type", "壁纸类型"), TYPE_OPTIONS, expanded=True)
        # Age Rating checkboxes (synced with persisted rating_filter!)
        self.rating_checks = self._build_group(
            inner, tr("Age Rating", "年龄分级"), RATING_OPTIONS, expanded=True, on_toggle=self._on_rating_toggled
        )
        # Resolution checkboxes
        self.res_checks = self._build_group(inner, tr("Resolution", "分辨率"), RESOLUTION_OPTIONS, expanded=False)
        # Genre / Tag checkboxes
        self.genre_checks = self._build_group(inner, tr("Genre / Tags", "流派与标签"), GENRE_OPTIONS, expanded=False)
        # Source checkboxes
        self.source_checks = self._build_group(inner, tr("Source", "壁纸来源"), SOURCE_OPTIONS, expanded=False)

        self.sync_rating_filter(backend.load_settings()["rating_filter"])

    def _build_group(self, parent, title: str, options, *, expanded: bool = True, on_toggle=None) -> dict[str, Gtk.CheckButton]:
        exp = pack(parent, Gtk.Expander(label=title))
        exp.set_expanded(expanded)
        style(exp, "wp-filter-group")
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
        box.set_margin_start(6)
        box.set_margin_top(4)
        checks: dict[str, Gtk.CheckButton] = {}
        for key, en, zh in options:
            cb = pack(box, Gtk.CheckButton(label=tr(en, zh)))
            cb.connect("toggled", (lambda w, k=key: on_toggle(k, w)) if on_toggle else (lambda *_: self._emit()))
            checks[key] = cb
        exp.add(box)
        return checks

    def sync_rating_filter(self, rating_filter: dict) -> None:
        with guarded(self, "_guard"):
            for key, cb in self.rating_checks.items():
                cb.set_active(bool(rating_filter.get(key, key == "everyone")))

    def _on_rating_toggled(self, key: str, widget: Gtk.CheckButton) -> None:
        if self._guard:
            return
        prefs = getattr(self.owner, "preferences", None)
        if prefs is None:
            self._emit()
            return
        prev_filters = dict(prefs.filters)
        desired = {k: cb.get_active() for k, cb in self.rating_checks.items()}
        confirm = False
        if key == "mature" and desired["mature"] and not prev_filters.get("mature"):
            confirm = prefs.confirm(
                tr("Show Mature (18+) wallpapers in the library and allow them in playlists?",
                   "显示 Mature (18+) 壁纸并允许在播放集中轮播？")
            )
            if not confirm:
                with guarded(self, "_guard"):
                    widget.set_active(False)
                return
        prefs.filters = desired
        choice = wallpaper_options.filter_choice(desired)
        if choice != "custom":
            with guarded(prefs, "guard"):
                prefs.rating_filter.set_active_id(choice)

        def done(result):
            if not widget_alive(self, self.owner.panel):
                return
            prefs.filters = result
            self.sync_rating_filter(result)
            self._emit()

        def failed(err):
            if not widget_alive(self, self.owner.panel):
                return
            prefs.filters = prev_filters
            prev_choice = wallpaper_options.filter_choice(prev_filters)
            if prev_choice != "custom":
                with guarded(prefs, "guard"):
                    prefs.rating_filter.set_active_id(prev_choice)
            self.sync_rating_filter(prev_filters)
            self.owner.notice.set_text(str(err))

        self.owner.panel.work(
            lambda: backend.configure_rating_filter(desired, confirm_mature=confirm),
            done,
            failed,
            commit=True,
        )

    def _emit(self) -> None:
        if not self._guard:
            self.owner.filter_changed()

    def select_genre_tag(self, tag: str) -> None:
        """Jump straight to filtering by a clicked genre/tag."""
        needle = str(tag or "").strip().casefold()
        matched = False
        with guarded(self, "_guard"):
            for key, cb in self.genre_checks.items():
                hit = key in needle or needle in key
                cb.set_active(hit)
                matched |= hit
        if not matched:
            self.owner.search.set_text(tag)
        self.owner.filter_changed()

    def reset_filters(self) -> None:
        with guarded(self, "_guard"):
            self.only_favorites.set_active(False)
            for group in (self.type_checks, self.res_checks, self.genre_checks, self.source_checks):
                for cb in group.values():
                    cb.set_active(False)
        self.owner.search.set_text("")
        self.owner.filter_changed()

    def snapshot(self) -> tuple[bool, frozenset[str], frozenset[str], frozenset[str], tuple[str, ...]]:
        """Capture active checkbox sets once before scanning many wallpaper items."""
        return (
            bool(self.only_favorites.get_active()),
            frozenset(k for k, cb in self.type_checks.items() if cb.get_active()),
            frozenset(k for k, cb in self.res_checks.items() if cb.get_active()),
            frozenset(k for k, cb in self.source_checks.items() if cb.get_active()),
            tuple(k for k, cb in self.genre_checks.items() if cb.get_active()),
        )

    @staticmethod
    def matches_snapshot(
        item: dict,
        favorites: set[str],
        snap: tuple[bool, frozenset[str], frozenset[str], frozenset[str], tuple[str, ...]],
    ) -> bool:
        only_fav, active_types, active_res, active_src, active_genres = snap
        if only_fav and item["path"] not in favorites:
            return False
        if active_types and item.get("type") not in active_types:
            return False
        if active_res and item.get("resolution", "other") not in active_res:
            return False
        if active_src and item.get("source", "local") not in active_src:
            return False
        if active_genres:
            hay = " ".join([item.get("title", ""), *(item.get("tags") or [])]).casefold()
            if not any(g in hay for g in active_genres):
                return False
        return True

    def matches(self, item: dict, favorites: set[str]) -> bool:
        return self.matches_snapshot(item, favorites, self.snapshot())
