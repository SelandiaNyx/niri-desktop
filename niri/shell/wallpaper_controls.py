"""Linux-native Wallpaper Engine browser and playback controller embedded in Selandia Control Center.

Layout mirrors Wallpaper Engine directly (with Windows-only features stripped):
- Top bar: ← Control Center | Installed / Discover / Workshop / Settings | Displays / Open / Pause / Steam Auth
- Installed view: Collapsible Left FilterSidebar | Center Cover Wall (overlay titles, ★ favorites,
  card size S/M/L, right-click menu) | Right Inspector (animated GIF preview, alignment, audio/speed,
  dynamic Scene custom properties, clickable tags, Steam Workshop comments)
- Bottom collapsible Playlist Filmstrip: fixed-height horizontal real-thumbnail strip + settings popover
"""
from __future__ import annotations

from collections import deque
import logging
from pathlib import Path
import shutil
import subprocess

import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
gi.require_version("GdkPixbuf", "2.0")
gi.require_version("Pango", "1.0")
from gi.repository import Gdk, GdkPixbuf, GLib, Gtk, Pango

from _panel_runtime import guarded, widget_alive
from _panel_wallpaper_actions import _WallpaperActionsMixin
from _panel_wallpaper_playlist import FILM_H, FILM_W, _WallpaperPlaylistMixin
from control_widgets import pack, style
from i18n import tr
import steam_auth_dialog
import steam_workshop as sw
from system_controls import button, text
import wallpaper as backend
from wallpaper_filters_ui import FilterSidebar
from wallpaper_inspector_ui import WallpaperInspectorPanel
import wallpaper_options
from wallpaper_preferences import Preferences
from wallpaper_settings_ui import WallpaperDisplaysView, WallpaperSettingsView
from wallpaper_workshop_ui import CommentsPanel, WorkshopBrowser, _kind_badge

_LOG = logging.getLogger(__name__)
CARD_SIZES = {"small": (160, 90), "medium": (208, 117), "large": (264, 148)}
PREVIEW_W, PREVIEW_H = 296, 166
_MAX_GIF_BYTES = 64 * 1024 * 1024


def _load_preview_visual(path, width: int, height: int):
    """Return ('anim', PixbufAnimation) scaled to fit (width, height) for animated GIFs, else ('pixbuf', Pixbuf)."""
    p = Path(path)
    if p.suffix.lower() == ".gif":
        try:
            if p.stat().st_size <= _MAX_GIF_BYTES:
                loader = GdkPixbuf.PixbufLoader()

                def _on_size(ldr, orig_w, orig_h):
                    if orig_w > 0 and orig_h > 0 and (orig_w > width or orig_h > height):
                        scale = min(width / orig_w, height / orig_h)
                        ldr.set_size(max(1, round(orig_w * scale)), max(1, round(orig_h * scale)))

                loader.connect("size-prepared", _on_size)
                loader.write(p.read_bytes())
                loader.close()
                anim = loader.get_animation()
                if anim and not anim.is_static_image():
                    return "anim", anim
        except (GLib.Error, OSError) as exc:
            _LOG.debug("GIF animation load fell back to static pixbuf for %s: %s", p, exc)
    return "pixbuf", backend.pixbuf(p, width, height)


class WallpaperControls(_WallpaperPlaylistMixin, _WallpaperActionsMixin, Gtk.Box):
    def __init__(self, panel):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        self.panel = panel
        self.busy = self.loaded = False
        self._page_visible = False
        self._current_refresh_pending = False
        self._selected_preview_pending = False
        self._folder_refresh_pending = False
        self.selected = None
        self.selected_remote = None
        self.active_path = ""
        self.serial = 0
        self.current_serial = 0
        self.props_serial = 0
        self.film_serial = 0
        self.catalog: dict = {}
        self.items: dict = {}
        self.thumbnail_queue: deque = deque()
        self.thumbnail_lru: list[str] = []
        self.max_thumbnails = 72
        self.thumbnail_running = 0
        self.thumbnail_source: int | None = None
        self._download_watch_source: int | None = None
        self._unsub_refresh_source: int | None = None
        self._download_poll_busy = False
        self._pending_downloads: set[str] = set()
        self._audio_timer: int | None = None
        self._scene_prop_widgets: dict[str, tuple[str, Gtk.Widget]] = {}
        self.generation = 0
        self.selecting = False
        self._programmatic_select = False
        self.stage_mode = "installed"
        self.sort_mode = "title"
        self.sort_desc = False
        self.card_size_key = "medium"
        self.single_click_apply = False
        self._active_filter_snap = None
        initial_settings = backend.load_settings()
        self.favorites: set[str] = set(initial_settings.get("favorites") or [])
        self.paused: bool = bool(initial_settings.get("paused", False))
        self.current_preview_size = (56, 32)

        self._build_header()
        self._build_stage_and_inspector(initial_settings)
        self._build_library_toolbar()
        self._build_library_views()
        self._build_inspector_body(initial_settings)
        self._build_playlist_and_filmstrip(initial_settings)

        self.set_stage("installed")
        self.set_inspector_tab("properties")
        self.render_playlist()
        self._refresh_steam_auth_ui()
        self.availability()
        self.connect("map", lambda *_: self.refresh() if not self.loaded else None)
        self.connect("destroy", self.cleanup)
        self.refresh_current()

    # ------------------------------------------------------------------
    # Section Builders
    # ------------------------------------------------------------------
    def _build_header(self) -> None:
        header = pack(self, Gtk.Box(spacing=8))
        header.set_vexpand(False)
        style(header, "wp-studio-header")

        back_btn = pack(header, button(tr("← Control", "← 控制中心"), self._exit_to_control))
        style(back_btn, "small-button")

        nav_seg = pack(header, Gtk.Box(spacing=2))
        style(nav_seg, "omni-segmented")
        self.stage_buttons: dict[str, Gtk.ToggleButton] = {}
        for key, label_txt in (
            ("installed", tr("Installed", "已安装")),
            ("discover", tr("Discover", "发现")),
            ("workshop", tr("Workshop", "创意工坊")),
            ("settings", tr("Settings", "设置")),
        ):
            tb = pack(nav_seg, Gtk.ToggleButton(label=label_txt))
            tb.connect("clicked", lambda _b, k=key: self.set_stage(k))
            self.stage_buttons[key] = tb

        now_box = pack(header, Gtk.Box(spacing=6), True)
        style(now_box, "wp-now-pill")
        self.current_thumbnail = pack(now_box, Gtk.Image())
        self.current_thumbnail.set_size_request(*self.current_preview_size)
        self.current_description = pack(now_box, Gtk.Label(label=tr("Reading…", "读取中…"), xalign=0), True)
        self.current_description.set_line_wrap(False)
        self.current_description.set_ellipsize(Pango.EllipsizeMode.END)
        self.current_description.set_max_width_chars(24)

        tools_box = pack(header, Gtk.Box(spacing=4))
        self.displays_btn = pack(tools_box, Gtk.ToggleButton(label=tr("Displays", "显示器")))
        style(self.displays_btn, "small-button")
        self.displays_btn.connect("clicked", lambda b: self.set_stage("displays" if b.get_active() else "installed"))
        open_btn = pack(tools_box, button(tr("Open", "打开壁纸"), lambda: self.choose(False)))
        style(open_btn, "small-button")
        self.pause_btn = pack(tools_box, button(self._pause_label(), self.toggle_pause))
        style(self.pause_btn, "small-button")
        self.steam_auth_btn = pack(tools_box, button(tr("Sign in Steam", "登录 Steam"), self.on_steam_auth_clicked))
        style(self.steam_auth_btn, "wp-steam-btn")
        self.steam_logout_btn = pack(tools_box, button(tr("Out", "退出"), self.on_steam_signout))
        style(self.steam_logout_btn, "small-button")
        self.steam_logout_btn.set_no_show_all(True)
        self.steam_logout_btn.hide()

    def _build_stage_and_inspector(self, initial_settings: dict) -> None:
        self.installed_shell = Gtk.Box(spacing=8)
        self.filter_sidebar = FilterSidebar(self)
        pack(self.installed_shell, self.filter_sidebar)
        self.library = pack(self.installed_shell, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6), True)

        self.workshop_browser = WorkshopBrowser(self)
        self.settings_view = WallpaperSettingsView(self)
        self.displays_view = WallpaperDisplaysView(self)

        self.stage_stack = Gtk.Stack()
        self.stage_stack.set_transition_type(Gtk.StackTransitionType.CROSSFADE)
        self.stage_stack.set_transition_duration(100)
        self.stage_stack.add_named(self.installed_shell, "installed")
        self.stage_stack.add_named(self.workshop_browser.discover_view, "discover")
        self.stage_stack.add_named(self.workshop_browser.workshop_view, "workshop")
        self.stage_stack.add_named(self.settings_view, "settings")
        self.stage_stack.add_named(self.displays_view, "displays")

        self.inspector_root = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        self.inspector_root.set_size_request(336, -1)
        style(self.inspector_root, "wp-inspector")
        self.playback = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10)
        self.playlist_page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self.playlist_page.set_border_width(12)
        self.comments_panel = CommentsPanel(self)

        preview_frame = pack(self.inspector_root, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4))
        style(preview_frame, "wp-preview-frame")
        self.image = pack(preview_frame, Gtk.Image())
        self.image.set_size_request(PREVIEW_W, PREVIEW_H)

        title_row = pack(preview_frame, Gtk.Box(spacing=6))
        self.description = pack(title_row, Gtk.Label(label=tr("Select a wallpaper", "点击壁纸查看预览与属性"), xalign=0), True)
        self.description.set_line_wrap(True)
        self.description.set_max_width_chars(28)
        style(self.description, "wp-card-title")
        self.insp_fav_btn = pack(title_row, button("☆", self.on_inspector_favorite))
        self.insp_fav_btn.set_valign(Gtk.Align.START)
        style(self.insp_fav_btn, "wp-fav-btn")

        self.inspector_meta = pack(preview_frame, Gtk.Label(label="", xalign=0))
        self.inspector_meta.set_line_wrap(True)
        self.inspector_meta.set_max_width_chars(34)
        style(self.inspector_meta, "wp-card-meta")

        act_row1 = pack(self.inspector_root, Gtk.Box(spacing=6))
        self.live_button = pack(act_row1, button(tr("Apply wallpaper", "立即应用"), self.on_primary_action), True)
        style(self.live_button, "accent-button")
        self.preview_button = pack(act_row1, button(tr("Static", "静态"), lambda: self.apply("preview")))
        style(self.preview_button, "small-button")

        act_row2 = pack(self.inspector_root, Gtk.Box(spacing=4))
        self.open_folder_btn = pack(act_row2, button(tr("Open folder", "打开目录"), self.on_open_folder), True)
        style(self.open_folder_btn, "small-button")
        self.open_ws_page_btn = pack(act_row2, button(tr("Workshop ↗", "工坊页 ↗"), self.on_open_workshop_page), True)
        style(self.open_ws_page_btn, "small-button")
        self.unsub_btn = pack(act_row2, button(tr("Unsub", "退订"), self.on_unsubscribe_clicked))
        style(self.unsub_btn, "small-button")
        style(self.unsub_btn, "power-button")
        self.unsub_btn.set_no_show_all(True)
        self.unsub_btn.hide()

        insp_tabs = pack(self.inspector_root, Gtk.Box(spacing=2))
        style(insp_tabs, "omni-segmented")
        self.inspector_tab_btns: dict[str, Gtk.ToggleButton] = {}
        for key, title_txt in (
            ("properties", tr("Properties & Details", "属性与详情")),
            ("comments", tr("Comments", "社区评论")),
        ):
            tb = pack(insp_tabs, Gtk.ToggleButton(label=title_txt), True)
            tb.connect("clicked", lambda _b, k=key: self.set_inspector_tab(k))
            self.inspector_tab_btns[key] = tb

        prop_scroll = Gtk.ScrolledWindow()
        prop_scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        prop_scroll.set_shadow_type(Gtk.ShadowType.NONE)
        prop_scroll.set_propagate_natural_width(False)
        prop_scroll.add(self.playback)

        self.inspector_stack = Gtk.Stack()
        self.inspector_stack.set_transition_type(Gtk.StackTransitionType.CROSSFADE)
        self.inspector_stack.set_transition_duration(80)
        self.inspector_stack.add_named(prop_scroll, "properties")
        self.inspector_stack.add_named(self.comments_panel, "comments")
        pack(self.inspector_root, self.inspector_stack, True)

        self.details = self.inspector_root
        self.details_scroll = prop_scroll

        body_row = pack(self, Gtk.Box(spacing=8), True)
        pack(body_row, self.stage_stack, True)
        pack(body_row, self.inspector_root)

    def _build_library_toolbar(self) -> None:
        toolbar = pack(self.library, Gtk.Box(spacing=6))
        self.filter_toggle_btn = pack(toolbar, Gtk.ToggleButton(label=tr("☰ Filters", "☰ 筛选")))
        self.filter_toggle_btn.set_active(True)
        style(self.filter_toggle_btn, "small-button")
        self.filter_toggle_btn.connect("toggled", self._on_filter_sidebar_toggled)

        self.search = pack(toolbar, Gtk.SearchEntry(), True)
        self.search.set_placeholder_text(tr("Search installed wallpapers…", "搜索已安装壁纸、标签或 ID…"))
        self.search.connect("search-changed", self.filter_changed)

        self.sort_combo = pack(toolbar, Gtk.ComboBoxText())
        for k, label_txt in (
            ("title", tr("Name", "名称")),
            ("newest", tr("Recently Added", "最新添加")),
            ("size", tr("File Size", "文件大小")),
            ("type", tr("Type", "类型")),
        ):
            self.sort_combo.append(k, label_txt)
        self.sort_combo.set_active_id("title")
        self.sort_combo.connect("changed", self._on_sort_changed)

        self.sort_dir_btn = pack(toolbar, button("↑", self._toggle_sort_dir))
        style(self.sort_dir_btn, "small-button")
        self.sort_dir_btn.set_tooltip_text(tr("Ascending / Descending", "切换升序 / 降序"))

        self.size_combo = pack(toolbar, Gtk.ComboBoxText())
        for k, label_txt in (
            ("small", tr("Small", "小封面")),
            ("medium", tr("Medium", "中封面")),
            ("large", tr("Large", "大封面")),
        ):
            self.size_combo.append(k, label_txt)
        self.size_combo.set_active_id("medium")
        self.size_combo.connect("changed", self._on_card_size_changed)

        views = pack(toolbar, Gtk.Box(spacing=2))
        style(views, "omni-segmented")
        self.view_buttons = {}
        self.view_mode = "grid"
        for mode, title_txt in (("grid", tr("Grid", "网格")), ("list", tr("List", "列表"))):
            toggle = pack(views, Gtk.ToggleButton(label=title_txt))
            self.view_buttons[mode] = toggle
            toggle.connect("clicked", lambda _button, value=mode: self.set_view(value))

        sub_bar = pack(self.library, Gtk.Box(spacing=8))
        self.single_click_check = pack(sub_bar, Gtk.CheckButton(label=tr("Single-click applies", "单击即应用")))
        self.single_click_check.connect("toggled", lambda w: setattr(self, "single_click_apply", w.get_active()))
        self.lib_count_lbl = pack(sub_bar, Gtk.Label(label="", xalign=0), True)
        self.lib_count_lbl.set_line_wrap(False)
        style(self.lib_count_lbl, "hint")
        for title_txt, cb in ((tr("+ Folder", "+ 目录"), lambda: self.choose(True)), (tr("Rescan", "重新扫描"), self.refresh)):
            b = pack(sub_bar, button(title_txt, cb))
            style(b, "small-button")

    def _build_library_views(self) -> None:
        self.list = Gtk.ListBox()
        style(self.list, "wallpaper-list")
        self.list.set_selection_mode(Gtk.SelectionMode.SINGLE)
        self.list.set_activate_on_single_click(False)
        self.list.set_filter_func(lambda row: self.matches(row))
        self.list.connect("row-selected", self.select)
        self.list.connect("row-activated", lambda _lb, row: self._activate_item(row))

        self.grid = Gtk.FlowBox()
        style(self.grid, "wallpaper-grid")
        self.grid.set_selection_mode(Gtk.SelectionMode.SINGLE)
        self.grid.set_activate_on_single_click(False)
        self.grid.set_min_children_per_line(2)
        self.grid.set_max_children_per_line(7)
        self.grid.set_column_spacing(8)
        self.grid.set_row_spacing(8)
        self.grid.set_homogeneous(True)
        self.grid.set_filter_func(lambda child: self.matches(child))
        self.grid.connect("selected-children-changed", lambda grid: self.select(grid, next(iter(grid.get_selected_children()), None)))
        self.grid.connect("child-activated", lambda _grid, child: self._activate_item(child))

        self.views = Gtk.Stack()
        self.views.set_hhomogeneous(False)
        self.views.set_vhomogeneous(False)
        self.views.add_named(self.list, "list")
        self.views.add_named(self.grid, "grid")
        scroll = pack(self.library, Gtk.ScrolledWindow(), True)
        self.scroll = scroll
        scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        scroll.set_overlay_scrolling(False)
        scroll.set_shadow_type(Gtk.ShadowType.NONE)
        scroll.set_min_content_height(180)
        scroll.set_vexpand(True)
        scroll.set_propagate_natural_height(False)
        scroll.add(self.views)
        scroll.get_vadjustment().connect("value-changed", lambda *_: self.request_thumbnails())
        self.grid.connect("size-allocate", lambda *_: self.request_thumbnails())
        self.list.connect("size-allocate", lambda *_: self.request_thumbnails())
        self.grid.connect("map", lambda *_: self.request_thumbnails())
        self.list.connect("map", lambda *_: self.request_thumbnails())
        self.set_view("grid")

    def _build_inspector_body(self, initial_settings: dict) -> None:
        self.inspector_panel = pack(self.playback, WallpaperInspectorPanel(self, initial_settings), True)
        self.audio_mute = self.inspector_panel.audio_mute
        self.audio_volume = self.inspector_panel.audio_volume
        self.scene_props_box = self.inspector_panel.scene_props_box
        self.audio_notice = text("", "hint")

        self.assets = Gtk.Entry()
        self.assets.set_no_show_all(True)
        self.assets.hide()
        pack(self.playback, self.assets)
        self.installation_help = pack(self.playback, text("", "hint"))
        self.installation_help.set_selectable(True)
        self.installation_help.set_no_show_all(True)

    def _build_playlist_and_filmstrip(self, initial_settings: dict) -> None:
        self.build_playlist(initial_settings["playlist"])
        self.preferences = Preferences(self)
        self.settings_view.attach_transition_controls(self.preferences)

        self.playlist_popover = Gtk.Popover()
        style(self.playlist_popover, "control-popover")
        self.playlist_popover.add(self.playlist_page)

        self.film_wrap = pack(self, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4))
        self.film_wrap.set_vexpand(False)
        style(self.film_wrap, "wp-filmstrip")

        film_top = pack(self.film_wrap, Gtk.Box(spacing=6))
        film_top.set_size_request(-1, 30)
        self.film_collapse_btn = pack(film_top, Gtk.ToggleButton(label=tr("▾ Playlist", "▾ 播放集")))
        self.film_collapse_btn.set_active(True)
        style(self.film_collapse_btn, "small-button")
        self.film_collapse_btn.connect("toggled", self._on_film_toggled)

        self.film_rotate_check = pack(film_top, Gtk.CheckButton(label=tr("Rotate", "自动轮播")))
        self.film_rotate_check.set_active(bool(initial_settings["playlist"].get("enabled", False)))
        self.film_rotate_check.connect("toggled", self._on_quick_rotate_toggled)

        for lbl_txt, tip, cb in (
            ("◀", tr("Previous wallpaper in playlist", "切换至播放集上一张壁纸"), lambda: self.playlist_step(-1)),
            ("▶", tr("Next wallpaper in playlist", "切换至播放集下一张壁纸"), lambda: self.playlist_step(1)),
            (tr("+ Add", "+ 加入"), tr("Add selected wallpaper to playlist and save", "将当前选中壁纸加入播放集并保存"), lambda: self.playlist_add(auto_save=True)),
        ):
            b = pack(film_top, button(lbl_txt, cb))
            b.set_tooltip_text(tip)
            style(b, "small-button")
            self.playlist_buttons.append(b)

        self.film_add_all_btn = pack(film_top, button(tr("+ Add All", "+ 全选加入"), lambda: self.playlist_add_all(auto_save=True)))
        self.film_add_all_btn.set_tooltip_text(tr("Add all currently listed wallpapers to playlist and save", "将当前列表中的全部壁纸一键加入播放集并保存"))
        style(self.film_add_all_btn, "small-button")
        self.playlist_buttons.append(self.film_add_all_btn)

        self.film_clear_btn = pack(film_top, button(tr("Clear All", "清空全部"), lambda: self.playlist_clear(auto_save=True)))
        self.film_clear_btn.set_tooltip_text(tr("Remove all wallpapers from this playlist and save", "一键移除当前播放集中的全部壁纸并保存"))
        style(self.film_clear_btn, "small-button")
        self.playlist_buttons.append(self.film_clear_btn)

        self.film_cfg_btn = pack(film_top, button(tr("⚙ Settings", "⚙ 播放集设置"), self._open_playlist_popover))
        self.film_cfg_btn.set_tooltip_text(tr("Configure rotation schedule, playlist profiles and entry order", "配置轮播间隔、管理多个播放集及调整条目顺序"))
        style(self.film_cfg_btn, "small-button")
        self.playlist_popover.set_relative_to(self.film_cfg_btn)

        self.notice = pack(film_top, Gtk.Label(label="", xalign=1), True)
        self.notice.set_line_wrap(False)
        self.notice.set_ellipsize(Pango.EllipsizeMode.END)
        self.notice.set_max_width_chars(44)
        style(self.notice, "hint")

        self.film_items_box = Gtk.Box(spacing=6)
        self.film_items_box.set_valign(Gtk.Align.CENTER)
        self.film_scroll = pack(self.film_wrap, Gtk.ScrolledWindow())
        self.film_scroll.set_policy(Gtk.PolicyType.AUTOMATIC, Gtk.PolicyType.NEVER)
        self.film_scroll.set_shadow_type(Gtk.ShadowType.NONE)
        self.film_scroll.set_propagate_natural_width(False)
        self.film_scroll.set_propagate_natural_height(False)
        self.film_scroll.set_size_request(-1, FILM_H + 28)
        self.film_scroll.set_min_content_height(FILM_H + 26)
        self.film_scroll.add(self.film_items_box)

    # ------------------------------------------------------------------
    # Navigation, Pause, Filter Sidebar & Steam Auth
    # ------------------------------------------------------------------
    def _exit_to_control(self) -> None:
        if hasattr(self.panel, "select_control_tab"):
            self.panel.select_control_tab("quick")

    def _pause_label(self) -> str:
        return tr("▶ Resume", "▶ 恢复壁纸") if self.paused else tr("⏸ Pause", "⏸ 暂停壁纸")

    def toggle_pause(self) -> None:
        if self.busy:
            return
        target = not self.paused
        self.busy = True
        self.availability()

        def done(val):
            self.paused = bool(val)
            self.busy = False
            self.pause_btn.set_label(self._pause_label())
            self.availability()
            self.notice.set_text(tr("Wallpaper paused.", "壁纸已暂停。") if self.paused else tr("Wallpaper resumed.", "壁纸已恢复播放。"))

        self.panel.work(lambda: backend.set_paused(target), done, self.failed, commit=True)

    def _on_filter_sidebar_toggled(self, btn: Gtk.ToggleButton) -> None:
        show = btn.get_active()
        self.filter_sidebar.set_no_show_all(not show)
        self.filter_sidebar.set_visible(show)

    def _on_film_toggled(self, btn: Gtk.ToggleButton) -> None:
        show = btn.get_active()
        self.film_scroll.set_no_show_all(not show)
        self.film_scroll.set_visible(show)
        n = len(getattr(self, "playlist_items", ()))
        btn.set_label(tr(f"▾ Playlist ({n})", f"▾ 播放集 ({n})") if show else tr(f"▸ Playlist ({n})", f"▸ 播放集 ({n})"))

    def _open_playlist_popover(self, tab: str = "settings") -> None:
        if getattr(self, "playlist_stack", None) is not None and tab in ("settings", "items"):
            self.playlist_stack.set_visible_child_name(tab)
        self.playlist_popover.show_all()
        self.playlist_popover.popup()

    def _on_quick_rotate_toggled(self, check: Gtk.CheckButton) -> None:
        if getattr(self, "_pl_sync_guard", False):
            return
        self.playlist_enabled.set_active(check.get_active())
        self.save_playlist()

    def set_stage(self, key: str) -> None:
        if getattr(self, "_stage_guard", False):
            return
        with guarded(self, "_stage_guard"):
            self.stage_mode = key
            for k, btn in self.stage_buttons.items():
                btn.set_active(k == key)
                ctx = btn.get_style_context()
                (ctx.add_class if k == key else ctx.remove_class)("active")
            self.displays_btn.set_active(key == "displays")
            self.stage_stack.set_visible_child_name(key)
            show_inspector = key in ("installed", "discover", "workshop")
            self.inspector_root.set_no_show_all(not show_inspector)
            self.inspector_root.set_visible(show_inspector)
            self.film_wrap.set_no_show_all(not show_inspector)
            self.film_wrap.set_visible(show_inspector)
        if key == "discover":
            self.workshop_browser.load_discover()
        elif key == "workshop" and not self.workshop_browser.workshop_loaded:
            self.workshop_browser.load_workshop(page=1)
        elif key == "displays":
            self.displays_view.refresh_outputs()

    def set_inspector_tab(self, key: str) -> None:
        if getattr(self, "_insp_guard", False):
            return
        with guarded(self, "_insp_guard"):
            for k, btn in self.inspector_tab_btns.items():
                btn.set_active(k == key)
                ctx = btn.get_style_context()
                (ctx.add_class if k == key else ctx.remove_class)("active")
            self.inspector_stack.set_visible_child_name(key)
        if key == "comments":
            wid, creator = self._current_workshop_identity()
            if wid and self.comments_panel.wid != wid:
                self.comments_panel.load(wid, creator, reset=True)

    def _refresh_steam_auth_ui(self) -> None:
        sess = sw.load_session()
        if sess.get("authenticated"):
            who = sess.get("persona") or str(sess.get("steamid") or "")[-6:]
            self.steam_auth_btn.set_label(f"● {who}")
            style(self.steam_auth_btn, "connected")
            self.steam_logout_btn.set_no_show_all(False)
            self.steam_logout_btn.show()
        else:
            local = sw.read_local_steam_account()
            hint = f" ({local['persona']})" if local.get("persona") else ""
            self.steam_auth_btn.set_label(tr(f"Sign in Steam{hint}", f"登录 Steam{hint}"))
            self.steam_auth_btn.get_style_context().remove_class("connected")
            self.steam_logout_btn.hide()

    def prompt_steam_login(self, after=None) -> None:
        def on_ok(session):
            self._refresh_steam_auth_ui()
            who = session.get("persona") or session.get("steamid")
            self.notice.set_text(tr(f"Signed in as {who}.", f"已登录 Steam：{who}"))
            if self.workshop_browser.discover_loaded:
                self.workshop_browser.load_discover(force=True)
            if self.workshop_browser.workshop_loaded:
                self.workshop_browser.load_workshop(page=self.workshop_browser.page, force=True)
            if after:
                after()

        steam_auth_dialog.open_steam_login_dialog(self.panel, on_ok)

    def on_steam_auth_clicked(self) -> None:
        self.prompt_steam_login()

    def on_steam_signout(self) -> None:
        sw.clear_session()
        self._refresh_steam_auth_ui()
        self.notice.set_text(tr("Signed out of Steam Community.", "已退出 Steam 社区会话。"))

    # ------------------------------------------------------------------
    # Engine Config & Favorites
    # ------------------------------------------------------------------
    def apply_engine_config(self, cfg: dict) -> None:
        if self.busy:
            return
        self.busy = True
        self.availability()

        def done(_res):
            self.busy = False
            self.availability()
            self.notice.set_text(tr("Performance settings applied!", "性能与引擎设置已实时生效！"))

        self.panel.work(lambda: backend.configure_engine(cfg), done, self.failed, commit=True)

    def _toggle_favorite_path(self, path: str) -> None:
        def done(res):
            if not widget_alive(self, self.panel):
                return
            self.favorites = set(res.get("favorites") or [])
            entry = self.items.get(path)
            if entry and entry.get("fav_btn") is not None:
                self._style_fav_button(entry["fav_btn"], path in self.favorites)
            if self.selected and self.selected["path"] == path:
                self._style_fav_button(self.insp_fav_btn, path in self.favorites)
            if self.filter_sidebar.only_favorites.get_active():
                self.filter_changed()
            self.notice.set_text(
                tr("Added to favorites ★", "已加入收藏 ★")
                if res.get("favorite") else tr("Removed from favorites.", "已取消收藏。")
            )

        self.panel.work(lambda: backend.toggle_favorite(path), done, self.failed, commit=True)

    @staticmethod
    def _style_fav_button(btn: Gtk.Button, active: bool) -> None:
        btn.set_label("★" if active else "☆")
        ctx = btn.get_style_context()
        (ctx.add_class if active else ctx.remove_class)("favorited")

    def on_inspector_favorite(self) -> None:
        if self.selected is not None:
            self._toggle_favorite_path(self.selected["path"])
        elif self.selected_remote and self.selected_remote.get("local_path"):
            self._toggle_favorite_path(self.selected_remote["local_path"])

    def _filter_by_tag(self, tag: str) -> None:
        if self.stage_mode == "installed":
            self.filter_sidebar.select_genre_tag(tag)
        else:
            self.set_stage("workshop")
            self.workshop_browser.ws_search.set_text(tag)
            self.workshop_browser.load_workshop(page=1)

    # ------------------------------------------------------------------
    # Current Active Wallpaper Header & Lifecycle
    # ------------------------------------------------------------------
    def refresh_current(self, *, force: bool = False) -> None:
        if not force and not getattr(self, "_page_visible", False):
            self._current_refresh_pending = True
            return
        self._current_refresh_pending = False
        self.current_serial += 1
        serial = self.current_serial

        def read():
            st = backend.load_settings()
            selection = st.get("selection")
            if not selection:
                return None, backend.pixbuf(backend.current_image(), *self.current_preview_size), st
            try:
                item = backend.describe(selection["path"])
                image = backend.pixbuf(backend.preview_image(item), *self.current_preview_size)
            except (OSError, ValueError, backend.subprocess.SubprocessError):
                item = {"title": backend.Path(selection["path"]).name, "type": "unavailable", "path": selection["path"]}
                image = backend.pixbuf(backend.current_image(), *self.current_preview_size)
            return (item, selection.get("mode", "live")), image, st

        def done(result):
            if serial != self.current_serial or not widget_alive(self, self.panel):
                return
            info, image, st = result
            self.paused = bool(st.get("paused", False))
            self.pause_btn.set_label(self._pause_label())
            self.favorites = set(st.get("favorites") or [])
            self.current_thumbnail.set_from_pixbuf(image)
            if not info:
                self.active_path = ""
                self.current_description.set_text(tr("Default wallpaper", "默认壁纸"))
            else:
                item, _mode = info
                self.active_path = item.get("path", "")
                kinds = {
                    "image": tr("Image", "图片"),
                    "video": tr("Video", "视频"),
                    "scene": tr("Scene", "场景"),
                    "web": tr("Web", "网页"),
                }
                self.current_description.set_text(f"{item['title']} · {kinds.get(item.get('type'), '')}")
            self.current_description.set_tooltip_text(self.current_description.get_text())
            self._update_active_badges()

        self.panel.work(read, done, lambda error: self.current_description.set_text(str(error)))

    def _update_active_badges(self) -> None:
        for path, entry in self.items.items():
            badge = entry.get("active_badge")
            if badge is not None:
                is_active = bool(self.active_path and path == self.active_path)
                badge.set_no_show_all(not is_active)
                (badge.show if is_active else badge.hide)()

    def _activate_item(self, row) -> None:
        if row is not None:
            self.select(None, row)
            if self.live_button.get_sensitive():
                self.apply("live")
            elif self.preview_button.get_sensitive():
                self.apply("preview")

    def _evict_thumbnails(self, *, keep: int = 0) -> None:
        while len(self.thumbnail_lru) > keep:
            path = self.thumbnail_lru.pop(0)
            entry = self.items.get(path)
            if entry is None:
                continue
            entry["loaded"] = False
            entry["grid_image"].clear()
            entry["list_image"].clear()

    def suspend(self) -> None:
        self._page_visible = False
        self._thumbnail_suspended = True
        if self.thumbnail_source is not None:
            if self.thumbnail_source in self.panel.pending:
                GLib.source_remove(self.thumbnail_source)
            self.panel.pending.discard(self.thumbnail_source)
            self.thumbnail_source = None
        for attr in ("_download_watch_source", "_unsub_refresh_source", "_audio_timer"):
            src = getattr(self, attr, None)
            setattr(self, attr, None)
            if src is not None:
                GLib.source_remove(src)
        for entry in self.thumbnail_queue:
            if not entry["loaded"]:
                entry["queued"] = False
        self.generation += 1
        self.thumbnail_queue.clear()
        self._evict_thumbnails(keep=0)

    def resume(self) -> None:
        self._page_visible = True
        self._thumbnail_suspended = False
        self._refresh_steam_auth_ui()
        if self._current_refresh_pending:
            self.refresh_current(force=True)
        if self._selected_preview_pending and self.selected is not None:
            self._selected_preview_pending = False
            self._load_selected_preview(self.selected, self.serial)
        if self._folder_refresh_pending or not self.loaded:
            self._folder_refresh_pending = False
            self.refresh()
        if self.loaded:
            self.request_thumbnails()
        if self._pending_downloads:
            self._ensure_download_watcher()

    def cleanup(self, *_) -> None:
        self.suspend()
        self.current_serial += 1
        self.film_serial += 1

    # ------------------------------------------------------------------
    # View Mode, Sorting, Filtering & Right-Click Context Menu
    # ------------------------------------------------------------------
    def set_view(self, mode: str) -> None:
        if getattr(self, "changing_view", False):
            return
        with guarded(self, "changing_view"):
            self.view_mode = mode
            for value, toggle in self.view_buttons.items():
                toggle.set_active(value == mode)
                ctx = toggle.get_style_context()
                (ctx.add_class if value == mode else ctx.remove_class)("active")
            self.views.set_visible_child_name(mode)
        self.request_thumbnails()

    def _on_sort_changed(self, combo) -> None:
        self.sort_mode = combo.get_active_id() or "title"
        if self.loaded and self.catalog.get("items"):
            self._repopulate_items(self.catalog["items"])

    def _toggle_sort_dir(self) -> None:
        self.sort_desc = not self.sort_desc
        self.sort_dir_btn.set_label("↓" if self.sort_desc else "↑")
        if self.loaded and self.catalog.get("items"):
            self._repopulate_items(self.catalog["items"])

    def _on_card_size_changed(self, combo) -> None:
        key = combo.get_active_id() or "medium"
        if key == self.card_size_key:
            return
        self.card_size_key = key
        if self.loaded and self.catalog.get("items"):
            self._repopulate_items(self.catalog["items"])

    def _filter_snapshot(self):
        preferences = getattr(self, "preferences", None)
        settings = {"ratings": preferences.ratings, "rating_filter": preferences.filters} if preferences else {}
        sidebar_snap = self.filter_sidebar.snapshot()
        needle = self.search.get_text().casefold()
        return settings, sidebar_snap, needle, self.favorites

    def _matches_with(self, widget, snap) -> bool:
        settings, sidebar_snap, needle, favorites = snap
        item = widget.item
        if not self.filter_sidebar.matches_snapshot(item, favorites, sidebar_snap):
            return False
        return (needle in widget.search_text and wallpaper_options.allowed(settings, item["path"], item=item))

    def matches(self, widget) -> bool:
        snap = self._active_filter_snap if self._active_filter_snap is not None else self._filter_snapshot()
        return self._matches_with(widget, snap)

    def filter_changed(self, *_) -> None:
        snap = self._filter_snapshot()
        self._active_filter_snap = snap
        try:
            self.list.invalidate_filter()
            self.grid.invalidate_filter()
            if (self.selected and self.selected["path"] in self.items
                    and not self._matches_with(self.items[self.selected["path"]]["list"], snap)):
                self.select(self.list, None)
            visible_n = sum(1 for e in self.items.values() if self._matches_with(e["list"], snap))
        finally:
            self._active_filter_snap = None
        self.lib_count_lbl.set_text(
            tr(f"{visible_n} / {len(self.items)} wallpapers", f"显示 {visible_n} / {len(self.items)} 张壁纸")
        )
        self.request_thumbnails()

    def request_thumbnails(self) -> None:
        if getattr(self, "_thumbnail_suspended", False) or self.thumbnail_source is not None:
            return

        def queue_visible():
            self.panel.pending.discard(self.thumbnail_source)
            self.thumbnail_source = None
            if not widget_alive(self, self.panel):
                return GLib.SOURCE_REMOVE
            adjustment = self.scroll.get_vadjustment()
            top = adjustment.get_value()
            bottom = top + max(adjustment.get_page_size(), 200) + 180
            for entry in self.items.values():
                widget = entry[self.view_mode]
                allocation = widget.get_allocation()
                if (not entry["loaded"] and not entry["queued"] and widget.get_mapped()
                        and allocation.height > 8 and allocation.y + allocation.height >= top - 180
                        and allocation.y <= bottom):
                    entry["queued"] = True
                    self.thumbnail_queue.append(entry)
            self.load_thumbnails()
            return GLib.SOURCE_REMOVE

        self.thumbnail_source = GLib.idle_add(queue_visible)
        self.panel.pending.add(self.thumbnail_source)

    def load_thumbnails(self) -> None:
        cw, ch = CARD_SIZES.get(self.card_size_key, CARD_SIZES["medium"])
        while self.thumbnail_queue and self.thumbnail_running < 3:
            entry = self.thumbnail_queue.popleft()
            entry["generating"] = True
            self.thumbnail_running += 1
            generation = self.generation

            def finish(image, entry=entry, generation=generation, item=entry["item"]):
                self.thumbnail_running = max(0, self.thumbnail_running - 1)
                entry["generating"] = False
                valid = (
                    widget_alive(self, self.panel)
                    and self.generation == generation
                    and entry["item"] is item
                    and self.items.get(item["path"]) is entry
                )
                entry["queued"] = False
                if valid:
                    entry["loaded"] = True
                    path = item["path"]
                    if path in self.thumbnail_lru:
                        self.thumbnail_lru.remove(path)
                    self.thumbnail_lru.append(path)
                    if image is None:
                        entry["grid_image"].set_from_icon_name("image-missing-symbolic", Gtk.IconSize.DIALOG)
                        entry["list_image"].set_from_icon_name("image-missing-symbolic", Gtk.IconSize.DIALOG)
                    else:
                        entry["grid_image"].set_from_pixbuf(image)
                        scale = min(96 / image.get_width(), 54 / image.get_height())
                        entry["list_image"].set_from_pixbuf(image.scale_simple(
                            max(1, round(image.get_width() * scale)),
                            max(1, round(image.get_height() * scale)),
                            GdkPixbuf.InterpType.BILINEAR,
                        ))
                    self._evict_thumbnails(keep=self.max_thumbnails)
                elif widget_alive(self, self.panel) and not getattr(self, "_thumbnail_suspended", False):
                    self.request_thumbnails()
                if widget_alive(self, self.panel):
                    self.load_thumbnails()

            self.panel.work(
                lambda entry=entry, w=cw, h=ch: backend.pixbuf(backend.preview_image(entry["item"]), w, h),
                finish,
                lambda _error, finish=finish: finish(None),
            )

    def _open_item_context_menu(self, item: dict, event) -> bool:
        menu = Gtk.Menu()
        path = item["path"]
        is_fav = path in self.favorites
        wid = item.get("workshop_id") or sw.workshop_id_from_path(path)
        entries = [
            (tr("Apply wallpaper", "立即应用壁纸"), lambda: self._select_and_apply(path, "live")),
            (tr("Use static wallpaper", "设为静态壁纸"), lambda: self._select_and_apply(path, "preview")),
            (tr("Remove from favorites", "取消收藏 ☆") if is_fav else tr("Add to favorites ★", "加入收藏 ★"), lambda: self._toggle_favorite_path(path)),
            (tr("Add to playlist", "加入当前播放集"), lambda: self.playlist_add(item, auto_save=True)),
            (tr("Open folder in file manager", "在文件管理器中打开目录"), lambda: self._open_path_folder(path)),
        ]
        if wid:
            entries.extend([
                (tr("Open Steam Workshop page ↗", "在 Steam 创意工坊中查看 ↗"), lambda: sw.open_in_steam(wid)),
                (tr("Copy Workshop link", "复制创意工坊链接"), lambda: self._copy_text(f"https://steamcommunity.com/sharedfiles/filedetails/?id={wid}")),
                (tr("Unsubscribe from Steam", "取消订阅 (Steam)"), lambda: self._select_and_unsub(path)),
            ])
        for label_txt, cb in entries:
            mi = Gtk.MenuItem(label=label_txt)
            mi.connect("activate", lambda _m, fn=cb: fn())
            menu.append(mi)
        menu.show_all()
        menu.popup_at_pointer(event)
        return True

    def _select_and_apply(self, path: str, mode: str) -> None:
        entry = self.items.get(path)
        if entry is not None:
            self.select(None, entry["list"])
            self.apply(mode)

    def _select_and_unsub(self, path: str) -> None:
        entry = self.items.get(path)
        if entry is not None:
            self.select(None, entry["list"])
            self.on_unsubscribe_clicked()

    def _copy_text(self, value: str) -> None:
        clip = Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD)
        clip.set_text(value, -1)
        self.notice.set_text(tr("Copied link to clipboard.", "已复制创意工坊链接到剪贴板。"))

    def _open_path_folder(self, path: str) -> None:
        p = Path(path)
        target = p if p.is_dir() else p.parent
        if target.exists() and shutil.which("xdg-open"):
            try:
                subprocess.Popen(
                    ["xdg-open", str(target)],
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    start_new_session=True,
                )
            except OSError as exc:
                self.notice.set_text(str(exc))

    # ------------------------------------------------------------------
    # Availability, Population & Selection
    # ------------------------------------------------------------------
    def _current_workshop_identity(self) -> tuple[str, str]:
        if self.selected_remote is not None:
            return str(self.selected_remote.get("id") or ""), str(self.selected_remote.get("creator") or "")
        if self.selected is not None:
            wid = self.selected.get("workshop_id") or sw.workshop_id_from_path(self.selected["path"])
            return str(wid or ""), ""
        return "", ""

    def availability(self) -> None:
        remote = self.selected_remote
        item = self.selected
        capabilities = self.catalog.get("backends", {})

        if remote is not None:
            wid = remote.get("id", "")
            installed = bool(remote.get("installed") and remote.get("local_path"))
            downloading = bool(remote.get("downloading")) or (wid in self._pending_downloads and not installed)
            subscribed = bool(remote.get("subscribed")) or (wid in self._pending_downloads)
            if installed:
                self.live_button.set_label(tr("Apply wallpaper", "立即应用"))
                self.live_button.set_sensitive(not self.busy)
            elif downloading:
                self.live_button.set_label(tr("Downloading…", "Steam 下载中…"))
                self.live_button.set_sensitive(False)
            else:
                self.live_button.set_label(tr("Subscribe", "订阅并下载"))
                self.live_button.set_sensitive(not self.busy)
            self.preview_button.set_sensitive(False)
            self.open_folder_btn.set_sensitive(installed)
            self.open_ws_page_btn.set_sensitive(True)
            self.insp_fav_btn.set_sensitive(installed)
            self._style_fav_button(self.insp_fav_btn, bool(installed and remote["local_path"] in self.favorites))
            self.unsub_btn.set_no_show_all(not subscribed)
            (self.unsub_btn.show if subscribed else self.unsub_btn.hide)()
            self.unsub_btn.set_sensitive(subscribed and not self.busy)
        else:
            kind = item.get("type", "") if item else ""
            can_live = (
                kind == "image"
                or (kind == "video" and capabilities.get("mpvpaper"))
                or (kind in ("scene", "web") and capabilities.get("linux-wallpaperengine"))
            )
            self.live_button.set_label(
                tr("Play Web wallpaper", "播放网页壁纸") if kind == "web" else tr("Apply wallpaper", "立即应用")
            )
            self.live_button.set_sensitive(bool(can_live) and not self.busy)
            self.preview_button.set_sensitive(bool(item and (item.get("preview") or kind in ("image", "video"))) and not self.busy)
            self.insp_fav_btn.set_sensitive(bool(item))
            self._style_fav_button(self.insp_fav_btn, bool(item and item["path"] in self.favorites))
            wid, _ = self._current_workshop_identity()
            self.open_folder_btn.set_sensitive(bool(item))
            self.open_ws_page_btn.set_sensitive(bool(wid))
            self.unsub_btn.set_no_show_all(not wid)
            (self.unsub_btn.show if wid else self.unsub_btn.hide)()
            self.unsub_btn.set_sensitive(bool(wid) and not self.busy)
            program = "mpvpaper" if kind == "video" else "linux-wallpaperengine" if kind in ("scene", "web") else None
            hint = backend.installation_hint(program) if program and not capabilities.get(program) else ""
            self.installation_help.set_text(hint)
            self.installation_help.set_visible(bool(hint))

        for widget in self.playlist_buttons:
            widget.set_sensitive(not self.busy)
        if getattr(self, "film_clear_btn", None) is not None:
            self.film_clear_btn.set_sensitive(bool(self.playlist_items) and not self.busy)
        if getattr(self, "preferences", None):
            self.preferences.names.set_sensitive(not self.busy)
            self.preferences.entries.set_sensitive(not self.busy)
            self.preferences.update_notice()

    def _sorted_items(self, items: list[dict]) -> list[dict]:
        if self.sort_mode == "newest":
            return sorted(items, key=lambda x: (int(x.get("mtime") or 0), x["title"].casefold()), reverse=not self.sort_desc)
        if self.sort_mode == "size":
            return sorted(items, key=lambda x: (int(x.get("size") or 0), x["title"].casefold()), reverse=not self.sort_desc)
        if self.sort_mode == "type":
            return sorted(items, key=lambda x: (x.get("type", ""), x["title"].casefold()), reverse=self.sort_desc)
        return sorted(items, key=lambda x: x["title"].casefold(), reverse=self.sort_desc)

    def _repopulate_items(self, raw_items: list[dict]) -> None:
        selected = self.selected["path"] if self.selected else None
        self.generation += 1
        self.thumbnail_queue.clear()
        self.thumbnail_lru.clear()
        for child in self.list.get_children():
            self.list.remove(child)
            child.destroy()
        for child in self.grid.get_children():
            self.grid.remove(child)
            child.destroy()
        self.items.clear()
        for item in self._sorted_items(raw_items):
            self.add_item(item, _queue_thumbs=False)
        self.list.show_all()
        self.grid.show_all()
        self._update_active_badges()
        self.set_view(self.view_mode)
        with guarded(self, "_programmatic_select"):
            if selected in self.items:
                self.list.select_row(self.items[selected]["list"])
            elif self.selected:
                self.select(self.list, None)
        self.filter_changed()
        self.request_thumbnails()

    def refresh(self) -> None:
        if not getattr(self, "_page_visible", False):
            self._folder_refresh_pending = True
            return
        if self.busy:
            return
        self.busy = True
        self.availability()
        self.notice.set_text(tr("Scanning library…", "正在扫描壁纸库…"))

        def done(catalog):
            self.loaded, self.busy = True, False
            self.catalog = catalog
            self.assets.set_text(catalog.get("assets", ""))
            items = catalog.get("items") or []
            self.stage_buttons["installed"].set_label(tr(f"Installed ({len(items)})", f"已安装 ({len(items)})"))
            self._repopulate_items(items)
            self.notice.set_text(tr(f"Ready · {len(items)} wallpapers", f"就绪 · 共 {len(items)} 张壁纸"))
            self.availability()
            self.render_playlist()
            self.refresh_current()

        self.panel.work(backend.discover, done, self.failed)
        if not self.loaded:
            def preview(res):
                if widget_alive(self, self.panel) and self.selected is None and self.selected_remote is None:
                    kind, obj = res
                    (self.image.set_from_animation if kind == "anim" else self.image.set_from_pixbuf)(obj)

            self.panel.work(lambda: _load_preview_visual(backend.current_image(), PREVIEW_W, PREVIEW_H), preview, lambda _: None)

    def _build_list_row(self, item: dict, search_str: str, k_txt: str, k_cls: str) -> tuple[Gtk.ListBoxRow, Gtk.Image, Gtk.Label]:
        row = Gtk.ListBoxRow()
        row.item = item
        row.search_text = search_str
        lbl = Gtk.Label(label=item["title"], xalign=0)
        lbl.set_ellipsize(Pango.EllipsizeMode.END)
        lbl.set_max_width_chars(38)
        content = Gtk.Box(spacing=10)
        list_image = pack(content, Gtk.Image())
        list_image.set_size_request(96, 54)
        pack(content, lbl, True)
        list_badge = pack(content, Gtk.Label(label=k_txt))
        style(list_badge, "wp-badge")
        style(list_badge, k_cls)
        list_badge.set_valign(Gtk.Align.CENTER)
        row.add(content)
        row.set_tooltip_text(item["title"])
        row.connect("button-press-event", lambda _w, ev, it=item: self._open_item_context_menu(it, ev) if ev.button == 3 else False)
        return row, list_image, lbl

    def _build_grid_tile(self, item: dict, search_str: str, k_txt: str, k_cls: str, cw: int, ch: int):
        child = Gtk.FlowBoxChild()
        child.item, child.search_text = item, search_str
        style(child, "wallpaper-tile")
        style(child, "wp-cover-tile")

        ev_box = Gtk.EventBox()
        ev_box.set_visible_window(False)
        ev_box.connect("button-press-event", lambda _w, ev, it=item: self._open_item_context_menu(it, ev) if ev.button == 3 else False)

        overlay = Gtk.Overlay()
        overlay.set_size_request(cw, ch)
        grid_image = Gtk.Image()
        grid_image.set_size_request(cw, ch)
        overlay.add(grid_image)

        path = item["path"]
        fav_btn = button("★" if path in self.favorites else "☆", lambda p=path: self._toggle_favorite_path(p))
        style(fav_btn, "wp-fav-overlay")
        if path in self.favorites:
            style(fav_btn, "favorited")
        fav_btn.set_halign(Gtk.Align.START)
        fav_btn.set_valign(Gtk.Align.START)
        fav_btn.set_margin_top(4)
        fav_btn.set_margin_start(4)
        overlay.add_overlay(fav_btn)

        badge = Gtk.Label(label=k_txt)
        style(badge, "wp-badge")
        style(badge, k_cls)
        badge.set_halign(Gtk.Align.END)
        badge.set_valign(Gtk.Align.START)
        badge.set_margin_top(4)
        badge.set_margin_end(4)
        overlay.add_overlay(badge)

        title_strip = Gtk.Box(spacing=4)
        style(title_strip, "wp-cover-titlebar")
        title_strip.set_halign(Gtk.Align.FILL)
        title_strip.set_valign(Gtk.Align.END)
        active_badge = Gtk.Label(label="●")
        style(active_badge, "wp-active-dot")
        is_active = bool(self.active_path and path == self.active_path)
        active_badge.set_no_show_all(not is_active)
        if not is_active:
            active_badge.hide()
        pack(title_strip, active_badge)
        title = pack(title_strip, Gtk.Label(label=item["title"], xalign=0), True)
        title.set_ellipsize(Pango.EllipsizeMode.END)
        title.set_max_width_chars(20)
        style(title, "wp-cover-title")
        overlay.add_overlay(title_strip)

        ev_box.add(overlay)
        child.add(ev_box)
        child.set_tooltip_text(item["title"])
        return child, grid_image, title, active_badge, fav_btn

    def add_item(self, item: dict, *, _queue_thumbs: bool = True) -> Gtk.ListBoxRow:
        path = item["path"]
        if path in self.items:
            entry = self.items[path]
            if entry["item"] == item:
                return entry["list"]
            del self.items[path]
            self.thumbnail_queue = deque(queued for queued in self.thumbnail_queue if queued is not entry)
            for mode in ("list", "grid"):
                getattr(self, mode).remove(entry[mode])
                entry[mode].destroy()
        cw, ch = CARD_SIZES.get(self.card_size_key, CARD_SIZES["medium"])
        tags_str = " ".join(item.get("tags") or [])
        search_str = f"{item['title']} {item['type']} {tags_str} {item.get('workshop_id', '')}".casefold()
        k_txt, k_cls = _kind_badge(item["type"])

        row, list_image, lbl = self._build_list_row(item, search_str, k_txt, k_cls)
        self.list.add(row)
        child, grid_image, title, active_badge, fav_btn = self._build_grid_tile(item, search_str, k_txt, k_cls, cw, ch)
        self.grid.add(child)

        self.items[path] = dict(
            item=item, list=row, grid=child, list_image=list_image,
            grid_image=grid_image, list_label=lbl, grid_label=title,
            active_badge=active_badge, fav_btn=fav_btn, loaded=False, queued=False, generating=False,
        )
        if _queue_thumbs:
            self.request_thumbnails()
        return row

    def select(self, _, row) -> None:
        if self.selecting:
            return
        with guarded(self, "selecting"):
            self.selected_remote = None
            entry = self.items.get(row.item["path"]) if row else None
            self.list.select_row(entry["list"] if entry else None)
            if entry:
                self.grid.select_child(entry["grid"])
            else:
                self.grid.unselect_all()
        self.serial += 1
        serial = self.serial
        self.selected = row.item if row else None
        self.image.clear()
        self.availability()
        if not row:
            self._selected_preview_pending = False
            self.inspector_panel.clear()
            self.comments_panel.clear_for_local()
            if getattr(self, "preferences", None):
                self.preferences.update_rating(None)
            return
        item = row.item
        if getattr(self, "preferences", None):
            self.preferences.update_rating(item)
        kinds = {"image": tr("Image", "图片"), "video": tr("Video", "视频"),
                 "scene": tr("Scene", "场景"), "web": tr("Web", "网页")}
        self.description.set_text(item["title"])
        wid = item.get("workshop_id") or sw.workshop_id_from_path(item["path"])
        meta = [kinds.get(item.get("type"), tr("Static", "静态"))]
        if item.get("size"):
            meta.append(sw.format_size(item["size"]))
        if getattr(self, "preferences", None):
            r_info = wallpaper_options.rating_info(
                {"ratings": self.preferences.ratings, "rating_filter": self.preferences.filters},
                item["path"],
                item=item,
            )
            r_map = {"everyone": "Everyone", "questionable": "PG-13", "mature": "Mature", "unrated": tr("Unrated", "未分级")}
            meta.append(r_map.get(r_info.get("rating"), ""))
        if wid:
            meta.append(f"#{wid}")
        self.inspector_meta.set_text(" · ".join(m for m in meta if m))
        self.inspector_panel.load_for_item(item)

        if wid:
            if self.inspector_stack.get_visible_child_name() == "comments":
                self.comments_panel.load(wid, "", reset=True)
            else:
                self.comments_panel.wid = ""
        else:
            self.comments_panel.clear_for_local()

        if not getattr(self, "_page_visible", False):
            self._selected_preview_pending = True
            return
        self._load_selected_preview(item, serial)
        if (self.single_click_apply and not self._programmatic_select and _ is not None
                and not self.busy and self.live_button.get_sensitive()):
            self.apply("live")

    def select_remote_item(self, item: dict) -> None:
        self.serial += 1
        serial = self.serial
        self.selected = None
        self.selected_remote = item
        self.image.clear()
        wid = item.get("id", "")
        self.description.set_text(item.get("title") or wid)
        meta_parts = [item.get("type", "").upper()]
        if item.get("subscriptions"):
            meta_parts.append(f"★ {item['subscriptions']:,}")
        if item.get("file_size"):
            meta_parts.append(sw.format_size(item["file_size"]))
        meta_parts.append(f"#{wid}")
        self.inspector_meta.set_text(" · ".join(p for p in meta_parts if p))
        local_path = item.get("local_path") or ""
        if item.get("installed") and local_path and local_path in self.items:
            self.inspector_panel.load_for_item(self.items[local_path]["item"])
            self.inspector_panel.render_tags(item.get("tags") or [], item.get("description") or "")
        else:
            self.inspector_panel.clear()
            self.inspector_panel.render_tags(item.get("tags") or [], item.get("description") or "")
        self.availability()

        if self.inspector_stack.get_visible_child_name() == "comments":
            self.comments_panel.load(wid, item.get("creator", ""), reset=True)
        else:
            self.comments_panel.wid = ""

        url = item.get("preview_url") or ""
        if url:
            def fetch():
                cached = sw.download_preview_image(url)
                return _load_preview_visual(cached, PREVIEW_W, PREVIEW_H) if cached else None

            def done(res):
                if serial == self.serial and res is not None and widget_alive(self, self.panel):
                    kind, obj = res
                    (self.image.set_from_animation if kind == "anim" else self.image.set_from_pixbuf)(obj)

            self.panel.work(fetch, done, lambda _e: None)

    def activate_remote_item(self, item: dict) -> None:
        self.select_remote_item(item)
        if item.get("installed") and item.get("local_path"):
            self.on_primary_action()

    def _load_selected_preview(self, item: dict, serial: int) -> None:
        def done(res):
            if self.serial == serial and widget_alive(self, self.panel):
                kind, obj = res
                (self.image.set_from_animation if kind == "anim" else self.image.set_from_pixbuf)(obj)

        def failed(_):
            if self.serial == serial and widget_alive(self, self.panel):
                self.image.set_from_icon_name("image-missing-symbolic", Gtk.IconSize.DIALOG)

        self.panel.work(lambda: _load_preview_visual(backend.preview_image(item), PREVIEW_W, PREVIEW_H), done, failed)
