#!/usr/bin/env python3
"""Wallpaper Engine Discover shelves, Steam Workshop browser & Comments panel."""
from __future__ import annotations

import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
gi.require_version("GdkPixbuf", "2.0")
gi.require_version("Pango", "1.0")
from gi.repository import Gdk, GdkPixbuf, Gtk, Pango

from _panel_runtime import (
    clear_container,
    is_steam_auth_sentinel,
    run_steam_auth_call,
    widget_alive,
)
from control_widgets import pack, style
from i18n import tr
import steam_workshop as sw
from system_controls import button, text

CARD_W, CARD_H = 204, 115


def _kind_badge(kind: str) -> tuple[str, str]:
    mapping = {
        "scene": (tr("SCENE", "场景"), "wp-badge-scene"),
        "video": (tr("VIDEO", "视频"), "wp-badge-video"),
        "web": (tr("WEB", "网页"), "wp-badge-web"),
        "image": (tr("IMG", "图片"), "wp-badge-image"),
    }
    return mapping.get(kind, (tr("ITEM", "项目"), "wp-badge-other"))


def _pixbuf_from_file(path, width: int, height: int):
    return GdkPixbuf.Pixbuf.new_from_file_at_scale(str(path), width, height, True)


def build_remote_card(item: dict, on_select, on_activate=None) -> tuple[Gtk.Widget, Gtk.Image, Gtk.Label]:
    """Create a Wallpaper Engine-style cover tile with type & status badges."""
    overlay = Gtk.Overlay()
    overlay.set_size_request(CARD_W, CARD_H)
    img = Gtk.Image()
    img.set_size_request(CARD_W, CARD_H)
    img.set_from_icon_name("image-x-generic-symbolic", Gtk.IconSize.DIALOG)
    overlay.add(img)

    kind_text, kind_cls = _kind_badge(item.get("type", ""))
    badge = Gtk.Label(label=kind_text)
    style(badge, "wp-badge")
    style(badge, kind_cls)
    badge.set_halign(Gtk.Align.END)
    badge.set_valign(Gtk.Align.START)
    badge.set_margin_top(5)
    badge.set_margin_end(5)
    overlay.add_overlay(badge)

    status_lbl = Gtk.Label(label="")
    style(status_lbl, "wp-badge")
    style(status_lbl, "wp-badge-status")
    status_lbl.set_halign(Gtk.Align.START)
    status_lbl.set_valign(Gtk.Align.START)
    status_lbl.set_margin_top(5)
    status_lbl.set_margin_start(5)
    _update_card_status_label(status_lbl, item)
    overlay.add_overlay(status_lbl)

    title = Gtk.Label(label=item.get("title") or item.get("id", ""), xalign=0)
    title.set_ellipsize(Pango.EllipsizeMode.END)
    title.set_max_width_chars(22)
    style(title, "wp-card-title")

    meta_parts = []
    if item.get("subscriptions"):
        meta_parts.append(f"★ {item['subscriptions']:,}")
    if item.get("file_size"):
        meta_parts.append(sw.format_size(item["file_size"]))
    meta = Gtk.Label(label=" · ".join(meta_parts) or item.get("id", ""), xalign=0)
    meta.set_ellipsize(Pango.EllipsizeMode.END)
    meta.set_max_width_chars(24)
    style(meta, "wp-card-meta")

    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
    pack(box, overlay)
    pack(box, title)
    pack(box, meta)

    btn = Gtk.Button()
    style(btn, "wp-remote-card")
    btn.add(box)
    btn.set_tooltip_text(item.get("title") or "")
    btn.connect("clicked", lambda _b, it=item: on_select(it))
    if on_activate is not None:
        def _on_press(_w, event, it=item):
            if event.type == Gdk.EventType._2BUTTON_PRESS:
                on_activate(it)
        btn.connect("button-press-event", _on_press)
    return btn, img, status_lbl


def _update_card_status_label(lbl: Gtk.Label, item: dict) -> None:
    ctx = lbl.get_style_context()
    for cls in ("installed", "downloading", "subscribed"):
        ctx.remove_class(cls)
    if item.get("installed"):
        lbl.set_text(tr("✓ INSTALLED", "✓ 已安装"))
        ctx.add_class("installed")
        lbl.set_no_show_all(False)
        lbl.show()
    elif item.get("downloading"):
        lbl.set_text(tr("↓ DOWNLOADING", "↓ 下载中"))
        ctx.add_class("downloading")
        lbl.set_no_show_all(False)
        lbl.show()
    elif item.get("subscribed"):
        lbl.set_text(tr("✓ SUBSCRIBED", "✓ 已订阅"))
        ctx.add_class("subscribed")
        lbl.set_no_show_all(False)
        lbl.show()
    else:
        lbl.set_text("")
        lbl.set_no_show_all(True)
        lbl.hide()


class CommentsPanel(Gtk.Box):
    """Native Steam Workshop comments feed + composer inside the right-hand inspector."""

    def __init__(self, owner):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self.owner = owner
        self.wid = ""
        self.creator = ""
        self.total = 0
        self.loaded_count = 0
        self.serial = 0

        head = pack(self, Gtk.Box(spacing=6))
        self.header_lbl = pack(head, text(tr("Workshop Comments", "创意工坊评论"), "section-title"), True)
        self.refresh_btn = pack(head, button(tr("Refresh", "刷新"), lambda: self.load(self.wid, self.creator, reset=True)))
        style(self.refresh_btn, "small-button")

        self.status_lbl = pack(self, text(tr("Select a Steam Workshop wallpaper to view comments.",
                                             "选择任意创意工坊壁纸以查看社区评论。"), "hint"))
        self.status_lbl.set_line_wrap(True)

        self.list_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        scroll = pack(self, Gtk.ScrolledWindow(), True)
        scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        scroll.set_shadow_type(Gtk.ShadowType.NONE)
        scroll.set_propagate_natural_width(False)
        scroll.set_propagate_natural_height(False)
        scroll.set_min_content_height(80)
        scroll.set_vexpand(True)
        scroll.add(self.list_box)

        self.more_btn = pack(self, button(tr("Load more comments", "加载更多评论"), self.load_more))
        style(self.more_btn, "small-button")
        self.more_btn.set_no_show_all(True)
        self.more_btn.hide()

        composer = pack(self, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
        style(composer, "wp-comment-composer")
        self.entry = pack(composer, Gtk.Entry())
        self.entry.set_placeholder_text(tr("Write a Steam Workshop comment…", "输入评论内容（回车或点击发布）…"))
        self.entry.set_max_length(1000)
        self.entry.connect("activate", lambda *_: self.submit())
        row = pack(composer, Gtk.Box(spacing=6))
        self.post_btn = pack(row, button(tr("Post comment", "发表评论"), self.submit), True)
        style(self.post_btn, "accent-button")
        self._set_enabled(False)

    def _set_enabled(self, enabled: bool) -> None:
        self.entry.set_sensitive(enabled)
        self.post_btn.set_sensitive(enabled)
        self.refresh_btn.set_sensitive(enabled)

    def clear_for_local(self) -> None:
        self.serial += 1
        self.wid = ""
        self.creator = ""
        self.total = 0
        self.loaded_count = 0
        clear_container(self.list_box)
        self.more_btn.hide()
        self.header_lbl.set_text(tr("Workshop Comments", "创意工坊评论"))
        self.status_lbl.set_text(tr("This is a local file without a Steam Workshop page.",
                                    "当前为本地文件，无关联的 Steam 创意工坊评论区。"))
        self.status_lbl.show()
        self._set_enabled(False)

    def load(self, wid: str, creator: str = "", *, reset: bool = True) -> None:
        wid = str(wid or "").strip()
        if not wid.isdigit():
            self.clear_for_local()
            return
        self.wid = wid
        self.creator = creator or ""
        self._set_enabled(True)
        if reset:
            self.loaded_count = 0
            clear_container(self.list_box)
            self.more_btn.hide()
        else:
            self.more_btn.set_sensitive(False)
        self.serial += 1
        serial = self.serial
        self.status_lbl.set_text(tr("Loading comments from Steam…", "正在从 Steam 拉取评论…"))
        self.status_lbl.show()

        start = 0 if reset else self.loaded_count

        def work():
            return sw.fetch_comments(wid, self.creator, start=start, count=15)

        def done(res):
            if serial != self.serial or not widget_alive(self, self.owner.panel):
                return
            self.more_btn.set_sensitive(True)
            self.creator = res.get("creator") or self.creator
            self.total = int(res.get("total") or 0)
            comments = res.get("comments") or []
            self.header_lbl.set_text(tr(f"Comments ({self.total})", f"评论 ({self.total})"))
            self._append_comments(comments)
            self.loaded_count += len(comments)
            if self.loaded_count == 0:
                self.status_lbl.set_text(tr("No comments yet.", "暂无社区评论。"))
                self.status_lbl.show()
            else:
                self.status_lbl.hide()
            if self.loaded_count < self.total:
                self.more_btn.set_no_show_all(False)
                self.more_btn.show()
            else:
                self.more_btn.hide()

        def failed(err):
            if serial != self.serial or not widget_alive(self, self.owner.panel):
                return
            self.more_btn.set_sensitive(True)
            self.status_lbl.set_text(tr("Failed to load comments: ", "评论加载失败：") + str(err))
            self.status_lbl.show()

        self.owner.panel.work(work, done, failed)

    def load_more(self) -> None:
        if self.wid:
            self.load(self.wid, self.creator, reset=False)

    def _append_comments(self, comments: list[dict]) -> None:
        for c in comments:
            card = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=3)
            style(card, "wp-comment-card")
            top = pack(card, Gtk.Box(spacing=6))
            author = pack(top, Gtk.Label(label=c.get("author") or "Steam", xalign=0), True)
            style(author, "wp-comment-author")
            author.set_ellipsize(Pango.EllipsizeMode.END)
            if c.get("timestamp"):
                ts = pack(top, Gtk.Label(label=c["timestamp"], xalign=1))
                style(ts, "wp-comment-time")
            body = pack(card, Gtk.Label(label=c.get("text") or "", xalign=0))
            body.set_line_wrap(True)
            body.set_line_wrap_mode(Pango.WrapMode.WORD_CHAR)
            body.set_selectable(True)
            style(body, "wp-comment-body")
            pack(self.list_box, card)
        self.list_box.show_all()

    def submit(self) -> None:
        body = self.entry.get_text().strip()
        if not self.wid or not body or not self.post_btn.get_sensitive():
            return
        if not sw.load_session().get("authenticated"):
            self.owner.prompt_steam_login(after=self.submit)
            return
        self.post_btn.set_sensitive(False)
        self.entry.set_sensitive(False)
        self.status_lbl.set_text(tr("Posting comment…", "正在发表评论…"))
        self.status_lbl.show()
        wid, creator = self.wid, self.creator

        def work():
            return run_steam_auth_call(lambda: sw.post_comment(wid, creator, body), sw)

        def done(res):
            if not widget_alive(self, self.owner.panel):
                return
            self.post_btn.set_sensitive(bool(self.wid))
            self.entry.set_sensitive(bool(self.wid))
            if is_steam_auth_sentinel(res):
                self.owner.prompt_steam_login(after=self.submit)
                return
            self.entry.set_text("")
            if self.wid == wid:
                self.serial += 1
                clear_container(self.list_box)
                self.total = int(res.get("total") or 0)
                comments = res.get("comments") or []
                self.loaded_count = len(comments)
                self.header_lbl.set_text(tr(f"Comments ({self.total})", f"评论 ({self.total})"))
                self._append_comments(comments)
                if self.loaded_count < self.total:
                    self.more_btn.set_no_show_all(False)
                    self.more_btn.show()
                else:
                    self.more_btn.hide()
                self.status_lbl.hide()
            self.owner.notice.set_text(tr("Comment posted to Steam Workshop!", "评论已成功发布到 Steam 创意工坊！"))

        def failed(err):
            if not widget_alive(self, self.owner.panel):
                return
            self.post_btn.set_sensitive(bool(self.wid))
            self.entry.set_sensitive(bool(self.wid))
            if isinstance(err, sw.SteamAuthRequiredError):
                self.owner.prompt_steam_login(after=self.submit)
                return
            self.status_lbl.set_text(str(err))
            self.status_lbl.show()

        self.owner.panel.work(work, done, failed, commit=True)


class WorkshopBrowser:
    """Manages Discover shelves & Steam Workshop multi-filter browsing views."""

    def __init__(self, owner):
        self.owner = owner
        self.discover_loaded = False
        self.workshop_loaded = False
        self.discover_serial = 0
        self.workshop_serial = 0
        self.page = 1
        self.has_more = False
        self.card_registry: dict[str, list[tuple[Gtk.Label, dict]]] = {}
        self._discover_thumb_serial = 0
        self._workshop_thumb_serial = 0

        self.discover_view = self._build_discover_view()
        self.workshop_view = self._build_workshop_view()

    def _include_mature(self) -> bool:
        prefs = getattr(self.owner, "preferences", None)
        if prefs is not None:
            return bool(prefs.filters.get("mature"))
        try:
            import wallpaper as backend
            return bool(backend.load_settings()["rating_filter"].get("mature"))
        except (ImportError, KeyError, OSError, ValueError):
            return False

    def _build_discover_view(self) -> Gtk.Widget:
        root = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        bar = pack(root, Gtk.Box(spacing=8))
        title_lbl = pack(bar, text(tr("DISCOVER · STEAM WORKSHOP SPOTLIGHT", "发现 · Steam 创意工坊精选"), "section-title"), True)
        title_lbl.set_line_wrap(False)
        title_lbl.set_ellipsize(Pango.EllipsizeMode.END)
        self.discover_status = pack(bar, text("", "hint"))
        self.discover_status.set_line_wrap(False)
        self.discover_status.set_ellipsize(Pango.EllipsizeMode.END)
        self.discover_steam_slot = pack(bar, Gtk.Box(spacing=4))
        ref = pack(bar, button(tr("Refresh", "刷新"), lambda: self.load_discover(force=True)))
        style(ref, "small-button")

        self.discover_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        sc = pack(root, Gtk.ScrolledWindow(), True)
        sc.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        sc.set_shadow_type(Gtk.ShadowType.NONE)
        sc.set_propagate_natural_width(False)
        sc.set_propagate_natural_height(False)
        sc.set_min_content_height(96)
        sc.set_vexpand(True)
        sc.add(self.discover_box)
        return root

    def _build_workshop_view(self) -> Gtk.Widget:
        root = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)

        # Steam account strip (moved out of Installed top bar into Workshop where it belongs)
        acc_bar = pack(root, Gtk.Box(spacing=8))
        style(acc_bar, "wp-ws-account-bar")
        pack(acc_bar, text(tr("STEAM WORKSHOP", "Steam 创意工坊"), "section-title"))
        self.ws_status = pack(acc_bar, text(tr("Sign in to subscribe and comment", "登录 Steam 可解锁完整分级、订阅与评论"), "hint"), True)
        self.ws_status.set_halign(Gtk.Align.START)
        self.ws_status.set_ellipsize(Pango.EllipsizeMode.END)
        self.ws_steam_slot = pack(acc_bar, Gtk.Box(spacing=4))

        # Row 1: Search + Sort + Period
        row1 = pack(root, Gtk.Box(spacing=6))
        self.ws_search = pack(row1, Gtk.SearchEntry(), True)
        self.ws_search.set_placeholder_text(tr("Search Steam Workshop (Enter to search)…", "搜索 Steam 创意工坊（按回车搜索）…"))
        self.ws_search.connect("activate", lambda *_: self.load_workshop(page=1))

        self.ws_sort = pack(row1, Gtk.ComboBoxText())
        for key, en, zh in sw.WORKSHOP_SORTS:
            self.ws_sort.append(key, tr(en, zh))
        self.ws_sort.set_active_id("trend")
        self.ws_sort.connect("changed", lambda *_: self.load_workshop(page=1) if self.workshop_loaded else None)

        self.ws_period = pack(row1, Gtk.ComboBoxText())
        for days, en, zh in sw.WORKSHOP_PERIODS:
            self.ws_period.append(str(days), tr(en, zh))
        self.ws_period.set_active_id("7")
        self.ws_period.connect("changed", lambda *_: self.load_workshop(page=1) if self.workshop_loaded else None)

        search_btn = pack(row1, button(tr("Search", "搜索"), lambda: self.load_workshop(page=1)))
        style(search_btn, "accent-button")

        # Row 2: Type + Genre + Resolution + Rating
        row2 = pack(root, Gtk.Box(spacing=6))
        self.ws_type = pack(row2, Gtk.ComboBoxText())
        for key, en, zh in sw.WORKSHOP_TYPES:
            self.ws_type.append(key, tr(en, zh))
        self.ws_type.set_active_id("all")
        self.ws_type.connect("changed", lambda *_: self.load_workshop(page=1) if self.workshop_loaded else None)

        self.ws_genre = pack(row2, Gtk.ComboBoxText())
        for key, en, zh in sw.WORKSHOP_GENRES:
            self.ws_genre.append(key, tr(en, zh))
        self.ws_genre.set_active_id("")
        self.ws_genre.connect("changed", lambda *_: self.load_workshop(page=1) if self.workshop_loaded else None)

        self.ws_res = pack(row2, Gtk.ComboBoxText())
        for key, en, zh in sw.WORKSHOP_RESOLUTIONS:
            self.ws_res.append(key, tr(en, zh))
        self.ws_res.set_active_id("")
        self.ws_res.connect("changed", lambda *_: self.load_workshop(page=1) if self.workshop_loaded else None)

        self.ws_rating = pack(row2, Gtk.ComboBoxText())
        for key, title in (
            ("Everyone", tr("Everyone", "全年龄")),
            ("Questionable", tr("Questionable (PG-13)", "敏感 / 青少年")),
            ("Mature", tr("Mature (18+)", "成人 (18+)")),
            ("all", tr("All Ratings", "全部分级")),
        ):
            self.ws_rating.append(key, title)
        self.ws_rating.set_active_id("all" if self._include_mature() else "Everyone")
        self.ws_rating.connect("changed", lambda *_: self.load_workshop(page=1) if self.workshop_loaded else None)

        # Grid area
        self.ws_flow = Gtk.FlowBox()
        style(self.ws_flow, "wallpaper-grid")
        self.ws_flow.set_selection_mode(Gtk.SelectionMode.NONE)
        self.ws_flow.set_min_children_per_line(2)
        self.ws_flow.set_max_children_per_line(6)
        self.ws_flow.set_column_spacing(8)
        self.ws_flow.set_row_spacing(8)
        self.ws_flow.set_homogeneous(True)

        sc = pack(root, Gtk.ScrolledWindow(), True)
        sc.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        sc.set_shadow_type(Gtk.ShadowType.NONE)
        sc.set_propagate_natural_width(False)
        sc.set_propagate_natural_height(False)
        sc.set_min_content_height(96)
        sc.set_vexpand(True)
        sc.add(self.ws_flow)

        # Pagination footer
        pager = pack(root, Gtk.Box(spacing=8))
        self.ws_prev = pack(pager, button(tr("◀ Previous", "◀ 上一页"), lambda: self.load_workshop(page=max(1, self.page - 1))))
        style(self.ws_prev, "small-button")
        self.ws_page_lbl = pack(pager, text(tr("Page 1", "第 1 页"), "hint"), True)
        self.ws_page_lbl.set_halign(Gtk.Align.CENTER)
        self.ws_next = pack(pager, button(tr("Next ▶", "下一页 ▶"), lambda: self.load_workshop(page=self.page + 1)))
        style(self.ws_next, "small-button")
        return root

    def _prune_card_registry(self) -> None:
        for wid, entries in list(self.card_registry.items()):
            alive = [(lbl, item) for lbl, item in entries if lbl.get_parent() is not None and not lbl.in_destruction()]
            if alive:
                self.card_registry[wid] = alive
            else:
                self.card_registry.pop(wid, None)

    def _register_card(self, wid: str, status_lbl: Gtk.Label, item: dict) -> None:
        self.card_registry.setdefault(wid, []).append((status_lbl, item))

    def _queue_remote_thumb(self, url: str, img_widget: Gtk.Image, serial: int, *, scope: str) -> None:
        if not url:
            return

        def fetch():
            path = sw.download_preview_image(url)
            return _pixbuf_from_file(path, CARD_W, CARD_H) if path else None

        def done(pb):
            cur = self._discover_thumb_serial if scope == "discover" else self._workshop_thumb_serial
            if pb is not None and serial == cur and img_widget.get_parent() is not None and widget_alive(img_widget, self.owner.panel):
                img_widget.set_from_pixbuf(pb)

        self.owner.panel.work(fetch, done, lambda _e: None)

    def load_discover(self, *, force: bool = False) -> None:
        if self.discover_loaded and not force:
            return
        self.discover_serial += 1
        self._discover_thumb_serial += 1
        serial = self.discover_serial
        t_serial = self._discover_thumb_serial
        self.discover_status.set_text(tr("Loading Workshop spotlight…", "正在拉取 Steam 精选榜单…"))
        include_mature = self._include_mature()

        def work():
            return sw.fetch_discover(include_mature=include_mature)

        def done(shelves):
            if serial != self.discover_serial:
                return
            self.discover_loaded = True
            clear_container(self.discover_box)
            self._prune_card_registry()
            total = 0
            for shelf in shelves:
                sec = pack(self.discover_box, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6))
                hdr = pack(sec, Gtk.Box(spacing=8))
                pack(hdr, text(shelf["title"], "section-title"), True)
                if shelf["error"]:
                    pack(hdr, text(shelf["error"][:60], "hint"))
                row = Gtk.Box(spacing=10)
                for item in shelf["items"]:
                    total += 1
                    card, img, status_lbl = build_remote_card(
                        item,
                        on_select=self.owner.select_remote_item,
                        on_activate=self.owner.activate_remote_item,
                    )
                    self._register_card(item["id"], status_lbl, item)
                    pack(row, card)
                    self._queue_remote_thumb(item.get("preview_url", ""), img, t_serial, scope="discover")
                hscroll = pack(sec, Gtk.ScrolledWindow())
                hscroll.set_policy(Gtk.PolicyType.AUTOMATIC, Gtk.PolicyType.NEVER)
                hscroll.set_shadow_type(Gtk.ShadowType.NONE)
                hscroll.set_propagate_natural_width(False)
                hscroll.set_propagate_natural_height(False)
                hscroll.set_min_content_height(CARD_H + 54)
                hscroll.add(row)
            self.discover_box.show_all()
            self.discover_status.set_text(tr(f"{total} spotlight wallpapers loaded", f"已加载 {total} 张精选壁纸"))

        def failed(err):
            if serial != self.discover_serial:
                return
            self.discover_status.set_text(tr("Network error: ", "加载失败：") + str(err))

        self.owner.panel.work(work, done, failed)

    def load_workshop(self, *, page: int = 1, force: bool = False) -> None:
        self.page = max(1, int(page))
        self.workshop_serial += 1
        self._workshop_thumb_serial += 1
        serial = self.workshop_serial
        t_serial = self._workshop_thumb_serial
        query = self.ws_search.get_text().strip()
        sort = self.ws_sort.get_active_id() or "trend"
        days = int(self.ws_period.get_active_id() or "7")
        kind = self.ws_type.get_active_id() or "all"
        genre = self.ws_genre.get_active_id() or ""
        resolution = self.ws_res.get_active_id() or ""
        rating = self.ws_rating.get_active_id() or "Everyone"
        include_mature = self._include_mature() or rating in ("Mature", "all")

        self.ws_status.set_text(tr("Searching Steam Workshop…", "正在检索 Steam 创意工坊…"))
        self.ws_prev.set_sensitive(False)
        self.ws_next.set_sensitive(False)

        def work():
            return sw.browse_workshop(
                query=query, sort=sort, days=days, kind=kind, rating=rating,
                genre=genre, resolution=resolution, page=self.page, include_mature=include_mature,
            )

        def done(res):
            if serial != self.workshop_serial:
                return
            self.workshop_loaded = True
            self.has_more = bool(res.get("has_more"))
            items = res.get("items") or []
            clear_container(self.ws_flow)
            self._prune_card_registry()
            for item in items:
                card, img, status_lbl = build_remote_card(
                    item,
                    on_select=self.owner.select_remote_item,
                    on_activate=self.owner.activate_remote_item,
                )
                self._register_card(item["id"], status_lbl, item)
                self.ws_flow.add(card)
                self._queue_remote_thumb(item.get("preview_url", ""), img, t_serial, scope="workshop")
            self.ws_flow.show_all()
            self.ws_page_lbl.set_text(tr(f"Page {self.page} · {len(items)} results", f"第 {self.page} 页 · {len(items)} 项"))
            self.ws_status.set_text(
                tr("Signed in · Mature enabled" if res.get("authenticated") and include_mature else
                   ("Signed in" if res.get("authenticated") else "Guest browse"),
                   "已登录 Steam" if res.get("authenticated") else "访客浏览（登录可解锁完整分级/订阅）")
            )
            self.ws_prev.set_sensitive(self.page > 1)
            self.ws_next.set_sensitive(self.has_more)

        def failed(err):
            if serial != self.workshop_serial:
                return
            self.ws_status.set_text(tr("Search failed: ", "检索失败：") + str(err))
            self.ws_prev.set_sensitive(self.page > 1)
            self.ws_next.set_sensitive(self.has_more)

        self.owner.panel.work(work, done, failed)

    def sync_local_statuses(self, local_state: dict) -> None:
        """Refresh installed / subscribed / downloading badges on all live Workshop cards."""
        installed = local_state.get("installed", {})
        subscribed = local_state.get("subscribed", set())
        downloading = local_state.get("downloading", set())
        for wid, entries in list(self.card_registry.items()):
            alive = []
            inst = installed.get(wid)
            for lbl, item in entries:
                if lbl.get_parent() is None:
                    continue
                item["installed"] = bool(inst and inst.get("path"))
                item["local_path"] = inst["path"] if inst else ""
                item["subscribed"] = wid in subscribed
                item["downloading"] = wid in downloading and not item["installed"]
                _update_card_status_label(lbl, item)
                alive.append((lbl, item))
            if alive:
                self.card_registry[wid] = alive
            else:
                self.card_registry.pop(wid, None)
