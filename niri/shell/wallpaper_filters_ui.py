#!/usr/bin/env python3
"""1:1 Wallpaper Engine collapsible left Filter Sidebar for Installed & Workshop views."""
from __future__ import annotations

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk, Pango

from _panel_runtime import guarded, widget_alive
from control_widgets import pack, style
from i18n import tr
from system_controls import button
import wallpaper as backend
import wallpaper_options

TYPE_OPTIONS = (
    ("scene", "Scene", "场景"),
    ("video", "Video", "视频"),
    ("web", "Web", "网页"),
    ("image", "Image", "图片"),
)
RATING_OPTIONS = (
    ("everyone", "Everyone", "全年龄"),
    ("questionable", "Questionable", "敏感 / 青少年"),
    ("mature", "Mature (18+)", "成人 (18+)"),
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
UTILITY_OPTIONS = (
    ("rated", "Rated / labeled", "已分级标记"),
    ("has_preset", "Has saved preset", "有已保存预设"),
    ("in_playlist", "In current playlist", "在播放列表中"),
)
_AUDIO_TOKENS = (
    "audio", "audio responsive", "visualizer", "music", "equalizer",
    "sound", "spectrum", "rhythm", "音频", "音乐", "律动", "频谱",
)
ALL_RATINGS_TRUE = {"everyone": True, "questionable": True, "mature": True, "unrated": True}


def is_item_compatible(item: dict, capabilities: dict | None) -> bool:
    """Return True if the installed Linux backends can play this wallpaper item live or static."""
    kind = item.get("type", "")
    if kind == "image":
        return True
    if not capabilities:
        return kind in ("scene", "video", "web", "image")
    if kind == "video":
        return bool(capabilities.get("mpvpaper"))
    if kind in ("scene", "web"):
        return bool(capabilities.get("linux-wallpaperengine"))
    return False


def is_audio_reactive(item: dict) -> bool:
    """Detect audio-responsive wallpapers from already-scanned item metadata/tags (zero disk IO)."""
    if item.get("audio_responsive") or item.get("audioprocessing"):
        return True
    hay = " ".join([item.get("title", ""), *(item.get("tags") or [])]).casefold()
    return any(tok in hay for tok in _AUDIO_TOKENS)


class FilterSidebar(Gtk.Box):
    """Collapsible multi-dimensional filter sidebar matching Wallpaper Engine's left column."""

    def __init__(self, owner):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        self.owner = owner
        self._guard = False
        self._base_labels: dict[tuple[str, str], str] = {}
        self.set_size_request(204, -1)
        self.set_hexpand(False)
        self.set_vexpand(True)
        style(self, "wp-filter-sidebar")

        head = pack(self, Gtk.Box(spacing=6))
        lbl = pack(head, Gtk.Label(label=tr("FILTER RESULTS", "筛选结果"), xalign=0), True)
        style(lbl, "section-title")
        self.reset_btn = pack(head, button(tr("Reset", "重置筛选"), self.reset_filters))
        style(self.reset_btn, "small-button")

        inner = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        self.scroll = pack(self, Gtk.ScrolledWindow(), True)
        self.scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        self.scroll.set_shadow_type(Gtk.ShadowType.NONE)
        self.scroll.set_propagate_natural_width(False)
        self.scroll.set_propagate_natural_height(False)
        self.scroll.set_min_content_height(80)
        self.scroll.set_vexpand(True)
        self.scroll.add(inner)

        # Quick toggles
        quick_box = pack(inner, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2))
        self.only_favorites = self._make_check(tr("★ Favorites only", "★ 仅显示收藏"))
        pack(quick_box, self.only_favorites)
        self.only_favorites.connect("toggled", lambda *_: self._emit())

        self.only_compatible = self._make_check(tr("Compatible only", "仅显示可用/兼容"))
        self.only_compatible.set_tooltip_text(
            tr("Show only wallpapers playable with currently installed renderers",
               "仅显示当前已安装渲染后端支持直接播放的壁纸")
        )
        pack(quick_box, self.only_compatible)
        self.only_compatible.connect("toggled", lambda *_: self._emit())

        self.only_audio_reactive = self._make_check(tr("Audio responsive", "包含音频响应"))
        pack(quick_box, self.only_audio_reactive)
        self.only_audio_reactive.connect("toggled", lambda *_: self._emit())

        self._base_labels[("quick", "favorites")] = tr("★ Favorites only", "★ 仅显示收藏")
        self._base_labels[("quick", "compatible")] = tr("Compatible only", "仅显示可用/兼容")
        self._base_labels[("quick", "audio")] = tr("Audio responsive", "包含音频响应")

        # Accordions in exact Wallpaper Engine order
        self.type_checks = self._build_group(inner, "type", tr("Type", "类型"), TYPE_OPTIONS, expanded=True)
        self.rating_checks = self._build_group(
            inner, "rating", tr("Age Rating", "年龄分级"), RATING_OPTIONS,
            expanded=True, on_toggle=self._on_rating_toggled,
        )
        self.res_checks = self._build_group(inner, "res", tr("Resolution", "分辨率"), RESOLUTION_OPTIONS, expanded=False)
        self.genre_checks = self._build_group(inner, "genre", tr("Genre / Tags", "流派与标签"), GENRE_OPTIONS, expanded=False)
        self.source_checks = self._build_group(inner, "source", tr("Source", "来源"), SOURCE_OPTIONS, expanded=False)
        self.utility_checks = self._build_group(inner, "utility", tr("Utility", "实用筛选"), UTILITY_OPTIONS, expanded=False)

        self.sync_rating_filter(backend.load_settings()["rating_filter"])

    @staticmethod
    def _make_check(label_txt: str) -> Gtk.CheckButton:
        cb = Gtk.CheckButton(label=label_txt)
        child = cb.get_child()
        if isinstance(child, Gtk.Label):
            child.set_ellipsize(Pango.EllipsizeMode.END)
            child.set_max_width_chars(20)
            child.set_xalign(0)
        return cb

    def _build_group(
        self, parent, group_id: str, title: str, options, *, expanded: bool = True, on_toggle=None,
    ) -> dict[str, Gtk.CheckButton]:
        exp = pack(parent, Gtk.Expander(label=title))
        exp.set_expanded(expanded)
        style(exp, "wp-filter-group")
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
        box.set_margin_start(4)
        box.set_margin_top(2)
        checks: dict[str, Gtk.CheckButton] = {}
        for key, en, zh in options:
            base = tr(en, zh)
            self._base_labels[(group_id, key)] = base
            cb = self._make_check(base)
            pack(box, cb)
            cb.connect("toggled", (lambda w, k=key: on_toggle(k, w)) if on_toggle else (lambda *_: self._emit()))
            checks[key] = cb
        exp.add(box)
        return checks

    def sync_rating_filter(self, rating_filter: dict) -> None:
        with guarded(self, "_guard"):
            for key, cb in self.rating_checks.items():
                cb.set_active(bool(rating_filter.get(key, key == "everyone")))

    def apply_rating_filter(self, desired: dict[str, bool], *, toggled_key: str | None = None) -> None:
        """Persist a new age-rating filter map with explicit Mature confirmation and rollback."""
        prefs = getattr(self.owner, "preferences", None)
        if prefs is None:
            self.sync_rating_filter(desired)
            self._emit()
            return
        prev_filters = dict(prefs.filters)
        normalized = {
            k: bool(desired.get(k, prev_filters.get(k, k == "everyone")))
            for k in ("everyone", "questionable", "mature", "unrated")
        }
        confirm = False
        needs_mature_confirm = (
            normalized["mature"]
            and not prev_filters.get("mature")
            and (toggled_key is None or toggled_key == "mature")
        )
        if needs_mature_confirm:
            confirm = prefs.confirm(
                tr("Show Mature (18+) wallpapers in the library and allow them in playlists?",
                   "显示成人 (18+) 壁纸并允许在播放列表中轮播？")
            )
            if not confirm:
                self.sync_rating_filter(prev_filters)
                return
        self.sync_rating_filter(normalized)
        prefs.filters = normalized
        choice = wallpaper_options.filter_choice(normalized)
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
            lambda: backend.configure_rating_filter(normalized, confirm_mature=confirm),
            done,
            failed,
            commit=True,
        )

    def _on_rating_toggled(self, key: str, widget: Gtk.CheckButton) -> None:
        if self._guard:
            return
        desired = {k: cb.get_active() for k, cb in self.rating_checks.items()}
        self.apply_rating_filter(desired, toggled_key=key)

    def _emit(self) -> None:
        if not self._guard:
            self.owner.filter_changed()

    def update_counts(
        self,
        items: list[dict],
        *,
        ratings_map: dict | None = None,
        favorites: set[str] | None = None,
        capabilities: dict | None = None,
        preset_paths: set[str] | None = None,
        playlist_paths: set[str] | None = None,
    ) -> dict[str, int]:
        """Update inline option counts cheaply from already-scanned items (zero disk IO)."""
        favs = favorites or set()
        presets_set = preset_paths or set()
        pl_set = playlist_paths or set()
        settings = {"ratings": ratings_map or {}}

        type_cnt: dict[str, int] = {k: 0 for k in self.type_checks}
        rating_cnt: dict[str, int] = {k: 0 for k in self.rating_checks}
        res_cnt: dict[str, int] = {k: 0 for k in self.res_checks}
        src_cnt: dict[str, int] = {k: 0 for k in self.source_checks}
        genre_cnt: dict[str, int] = {k: 0 for k in self.genre_checks}
        util_cnt = {"rated": 0, "has_preset": 0, "in_playlist": 0}
        fav_n = compat_n = audio_n = 0

        for item in items:
            path = item["path"]
            if path in favs:
                fav_n += 1
            if is_item_compatible(item, capabilities):
                compat_n += 1
            if is_audio_reactive(item):
                audio_n += 1
            kind = item.get("type", "")
            if kind in type_cnt:
                type_cnt[kind] += 1
            r_info = wallpaper_options.rating_info(settings, path, item=item)
            r_key = r_info.get("rating", "unrated")
            if r_key in rating_cnt:
                rating_cnt[r_key] += 1
            if r_info.get("source") in ("project", "local-label") and r_key != "unrated":
                util_cnt["rated"] += 1
            res = item.get("resolution", "other")
            if res in res_cnt:
                res_cnt[res] += 1
            src = item.get("source", "local")
            if src in src_cnt:
                src_cnt[src] += 1
            if path in presets_set:
                util_cnt["has_preset"] += 1
            if path in pl_set:
                util_cnt["in_playlist"] += 1
            hay = " ".join([item.get("title", ""), *(item.get("tags") or [])]).casefold()
            for g in genre_cnt:
                if g in hay:
                    genre_cnt[g] += 1

        def _set(cb: Gtk.CheckButton, group_id: str, key: str, count: int) -> None:
            base = self._base_labels.get((group_id, key), key)
            cb.set_label(f"{base} ({count})" if items else base)

        with guarded(self, "_guard"):
            _set(self.only_favorites, "quick", "favorites", fav_n)
            _set(self.only_compatible, "quick", "compatible", compat_n)
            _set(self.only_audio_reactive, "quick", "audio", audio_n)
            for gid, checks, cmap in (
                ("type", self.type_checks, type_cnt),
                ("rating", self.rating_checks, rating_cnt),
                ("res", self.res_checks, res_cnt),
                ("genre", self.genre_checks, genre_cnt),
                ("source", self.source_checks, src_cnt),
                ("utility", self.utility_checks, util_cnt),
            ):
                for key, cb in checks.items():
                    _set(cb, gid, key, cmap.get(key, 0))
        return rating_cnt

    def active_chips(self, search_text: str = "") -> list[tuple[str, str, str, object]]:
        """Return active filter chips as (chip_id, kind, label, clear_callback)."""
        chips: list[tuple[str, str, str, object]] = []
        if search_text.strip():
            q = search_text.strip()
            short = q[:18] + ("…" if len(q) > 18 else "")
            chips.append(("search", "normal", tr(f"Search: {short}", f"搜索: {short}"),
                          lambda: self.owner.search.set_text("")))
        if self.only_favorites.get_active():
            chips.append(("fav", "normal", tr("★ Favorites", "★ 仅收藏"),
                          lambda: self.only_favorites.set_active(False)))
        if self.only_compatible.get_active():
            chips.append(("compat", "normal", tr("Compatible", "仅兼容"),
                          lambda: self.only_compatible.set_active(False)))
        if self.only_audio_reactive.get_active():
            chips.append(("audio", "normal", tr("Audio responsive", "音频响应"),
                          lambda: self.only_audio_reactive.set_active(False)))
        for gid, checks in (
            ("type", self.type_checks),
            ("res", self.res_checks),
            ("genre", self.genre_checks),
            ("source", self.source_checks),
            ("utility", self.utility_checks),
        ):
            for key, cb in checks.items():
                if cb.get_active():
                    lbl = self._base_labels.get((gid, key), key)
                    chips.append((f"{gid}:{key}", "normal", lbl, lambda w=cb: w.set_active(False)))
        active_ratings = [k for k, cb in self.rating_checks.items() if cb.get_active()]
        if len(active_ratings) < len(self.rating_checks):
            if not active_ratings:
                chips.append(("rating:none", "rating", tr("All ratings hidden", "已隐藏全部分级"),
                              lambda: self.apply_rating_filter(dict(ALL_RATINGS_TRUE))))
            else:
                names = " / ".join(self._base_labels.get(("rating", k), k) for k in active_ratings)
                chips.append(("rating:restricted", "rating", tr(f"Rating: {names}", f"仅分级: {names}"),
                              lambda: self.apply_rating_filter(dict(ALL_RATINGS_TRUE))))
        return chips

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
        """Clear all non-age-rating filters and search box."""
        with guarded(self, "_guard"):
            self.only_favorites.set_active(False)
            self.only_compatible.set_active(False)
            self.only_audio_reactive.set_active(False)
            for group in (self.type_checks, self.res_checks, self.genre_checks, self.source_checks, self.utility_checks):
                for cb in group.values():
                    cb.set_active(False)
        if hasattr(self.owner, "search"):
            self.owner.search.set_text("")
        self.owner.filter_changed()

    def _context_sets(self) -> tuple[dict, frozenset[str], frozenset[str], dict]:
        catalog = getattr(self.owner, "catalog", None) or {}
        capabilities = catalog.get("backends") or {}
        preset_paths = frozenset(getattr(self.owner, "_preset_paths", ()))
        pl_items = getattr(self.owner, "playlist_items", ()) or ()
        playlist_paths = frozenset(it["path"] for it in pl_items if isinstance(it, dict) and it.get("path"))
        prefs = getattr(self.owner, "preferences", None)
        ratings_map = prefs.ratings if prefs is not None and hasattr(prefs, "ratings") else {}
        return capabilities, preset_paths, playlist_paths, ratings_map

    def snapshot(self) -> tuple:
        """Capture active checkbox sets once before scanning many wallpaper items."""
        capabilities, preset_paths, playlist_paths, ratings_map = self._context_sets()
        return (
            bool(self.only_favorites.get_active()),
            frozenset(k for k, cb in self.type_checks.items() if cb.get_active()),
            frozenset(k for k, cb in self.res_checks.items() if cb.get_active()),
            frozenset(k for k, cb in self.source_checks.items() if cb.get_active()),
            tuple(k for k, cb in self.genre_checks.items() if cb.get_active()),
            bool(self.only_compatible.get_active()),
            bool(self.only_audio_reactive.get_active()),
            frozenset(k for k, cb in self.utility_checks.items() if cb.get_active()),
            capabilities,
            preset_paths,
            playlist_paths,
            ratings_map,
        )

    @staticmethod
    def matches_snapshot(item: dict, favorites: set[str], snap: tuple) -> bool:
        only_fav, active_types, active_res, active_src, active_genres = snap[:5]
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
        if len(snap) >= 12:
            only_compat, only_audio, active_util, capabilities, preset_paths, playlist_paths, ratings_map = snap[5:12]
            if only_compat and not is_item_compatible(item, capabilities):
                return False
            if only_audio and not is_audio_reactive(item):
                return False
            if active_util:
                path = item["path"]
                if "has_preset" in active_util and path not in preset_paths:
                    return False
                if "in_playlist" in active_util and path not in playlist_paths:
                    return False
                if "rated" in active_util:
                    r_info = wallpaper_options.rating_info({"ratings": ratings_map}, path, item=item)
                    if r_info.get("source") not in ("project", "local-label") or r_info.get("rating") == "unrated":
                        return False
        return True

    def matches(self, item: dict, favorites: set[str]) -> bool:
        return self.matches_snapshot(item, favorites, self.snapshot())
