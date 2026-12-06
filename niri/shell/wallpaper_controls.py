"""Linux-native 1:1 Wallpaper Engine browser and playback controller embedded in Selandia Control Center.

Exact Wallpaper Engine desktop anatomy (with Windows-only features stripped):
- Clean Top Tab & Utility Bar: ← Control | Installed (N) / Discover / Workshop || Displays | Open ▾ | Settings
- Main 2-pane bounded workspace (zero viewport overflow at 1280×720 and 1440×900):
  * Left/Center pane: collapsible FilterSidebar + browser toolbar + active removable filter chips +
    hidden-wallpapers explanation banner + wallpaper grid/list (or clear empty state) + docked bottom
    Playlist filmstrip with inline ←/→ reorder and quick profile switcher.
  * Right scrollable Inspector: target monitor strip, 16:9 preview with live playing/paused overlay,
    title & favorite star, compatibility badge, primary Apply + Static actions, compact row, and
    3 sub-tabs (Properties / Audio & Compat / Comments).
- Bottom Global Status & Confirmation Bar: mini active thumbnail, status badge (Playing / Manual Paused /
  Game Mode Paused), quick Pause & Mute toggles, playlist status, notice, Cancel & OK buttons.
"""
from __future__ import annotations

from collections import deque
import logging
from pathlib import Path
import random
import shutil
import subprocess

import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
gi.require_version("GdkPixbuf", "2.0")
gi.require_version("Pango", "1.0")
from gi.repository import Gdk, GdkPixbuf, GLib, Gtk, Pango

from _panel_runtime import clear_container, guarded, widget_alive
from _panel_wallpaper_actions import _WallpaperActionsMixin
from _panel_wallpaper_playlist import FILM_H, FILM_W, _WallpaperPlaylistMixin
from control_widgets import pack, style
from i18n import tr
import steam_auth_dialog
import steam_workshop as sw
from system_controls import button, text
import wallpaper as backend
from wallpaper_filters_ui import ALL_RATINGS_TRUE, FilterSidebar, is_item_compatible
from wallpaper_inspector_ui import WallpaperInspectorPanel
import wallpaper_options
from wallpaper_preferences import Preferences
from wallpaper_settings_ui import WallpaperDisplaysView, WallpaperSettingsView
from wallpaper_workshop_ui import CommentsPanel, WorkshopBrowser, _kind_badge

_LOG = logging.getLogger(__name__)
CARD_SIZES = {"small": (144, 81), "medium": (184, 104), "large": (240, 135)}
PREVIEW_W, PREVIEW_H = 276, 155
_MAX_GIF_BYTES = 64 * 1024 * 1024
_RATING_ORDER = {"everyone": 0, "questionable": 1, "mature": 2, "unrated": 3}


def format_pause_status(settings: dict) -> tuple[str, bool]:
    """Return localized (badge_text, is_paused) reading optional pause-reason fields via safe .get()."""
    paused = bool(settings.get("paused", False))
    manual = bool(settings.get("manual_paused", False))
    raw_reasons = settings.get("auto_pause_reasons") or settings.get("pause_reasons") or ()
    reasons = [str(r).casefold() for r in raw_reasons] if isinstance(raw_reasons, (list, tuple, set)) else []
    gamemode_flag = bool(settings.get("auto_paused_by_gamemode", False))

    if not paused and not manual and not reasons and not gamemode_flag:
        return tr("● Playing", "● 播放中"), False
    if manual:
        return tr("⏸ Manual paused", "⏸ 已手动暂停"), True
    if gamemode_flag or any("game" in r for r in reasons):
        return tr("⏸ Game mode paused", "⏸ 游戏模式已暂停"), True
    if any("full" in r for r in reasons):
        return tr("⏸ Fullscreen paused", "⏸ 全屏已暂停"), True
    if any("eco" in r or "batt" in r for r in reasons):
        return tr("⏸ Eco mode paused", "⏸ 节能模式已暂停"), True
    if reasons:
        return tr("⏸ Auto-paused", "⏸ 自动暂停"), True
    return tr("⏸ Paused", "⏸ 已暂停"), True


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
        self.outputs: list[dict] = []
        self.target_monitor: str = ""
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
        self._random_order: dict[str, float] = {}
        self._last_rating_counts: dict[str, int] = {}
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
        self._last_settings: dict = initial_settings
        self.mon_cfg: dict = dict(initial_settings.get("monitors") or wallpaper_options.MONITORS)
        self._preset_paths: set[str] = set((initial_settings.get("presets") or {}).keys())
        self.favorites: set[str] = set(initial_settings.get("favorites") or [])
        self.paused: bool = bool(initial_settings.get("paused", False))
        self.current_preview_size = (44, 25)
        self.set_vexpand(True)
        self.set_hexpand(True)

        self._build_header()
        self._build_stage_and_inspector(initial_settings)
        self._build_library_toolbar()
        self._build_library_views()
        self._build_inspector_body(initial_settings)
        self._build_playlist_and_filmstrip(initial_settings)
        self._build_footer(initial_settings)
        self._mount_steam_auth_widgets()
        self._build_header_popovers()

        self.set_stage("installed")
        self.set_inspector_tab("properties")
        self.render_playlist()
        self._refresh_steam_auth_ui()
        self._sync_monitor_ui()
        self._sync_footer_mute_btn()
        self._update_pause_ui(initial_settings)
        self.availability()

        self.add_events(Gdk.EventMask.KEY_PRESS_MASK)
        self.connect("key-press-event", self._on_key_press)
        self.connect("map", lambda *_: self.refresh() if not self.loaded else None)
        self.connect("destroy", self.cleanup)
        self.refresh_current()

    # ------------------------------------------------------------------
    # Section Builders (Exact 1:1 Wallpaper Engine Anatomy)
    # ------------------------------------------------------------------
    def _build_header(self) -> None:
        self.header_bar = pack(self, Gtk.Box(spacing=8))
        self.header_bar.set_vexpand(False)
        style(self.header_bar, "wp-studio-header")

        back_btn = pack(self.header_bar, button(tr("← Control Center", "← 控制中心"), self._exit_to_control))
        style(back_btn, "small-button")

        # Left: 3 primary Wallpaper Engine navigation tabs
        nav_seg = pack(self.header_bar, Gtk.Box(spacing=2))
        style(nav_seg, "omni-segmented")
        self.stage_buttons: dict[str, Gtk.ToggleButton] = {}
        for key, label_txt in (
            ("installed", tr("Installed", "已安装")),
            ("discover", tr("Discover", "发现")),
            ("workshop", tr("Workshop", "创意工坊")),
        ):
            tb = pack(nav_seg, Gtk.ToggleButton(label=label_txt))
            tb.connect("clicked", lambda _b, k=key: self.set_stage(k))
            self.stage_buttons[key] = tb

        # Flexible spacer keeps top bar clean & uncrowded
        spacer = pack(self.header_bar, Gtk.Box(), True)
        spacer.set_hexpand(True)

        # Right: Wallpaper Engine utility buttons (Displays / Open Wallpaper / Settings)
        tools_box = pack(self.header_bar, Gtk.Box(spacing=6))
        self.displays_btn = pack(tools_box, Gtk.ToggleButton(label=tr("Displays", "显示器")))
        style(self.displays_btn, "small-button")
        self.displays_btn.set_tooltip_text(tr("Choose target monitor & multi-monitor layout", "选择目标显示器与多屏壁纸布局"))
        self.displays_btn.connect("clicked", self._on_displays_btn_clicked)

        self.open_menu_btn = pack(tools_box, button(tr("Open Wallpaper ▾", "打开壁纸 ▾"), self._open_file_menu))
        style(self.open_menu_btn, "small-button")
        self.open_menu_btn.set_tooltip_text(tr("Open local wallpaper file, add folder, or rescan", "打开本地文件、添加扫描目录或重新扫描"))

        settings_btn = pack(tools_box, Gtk.ToggleButton(label=tr("Settings", "设置")))
        style(settings_btn, "small-button")
        settings_btn.connect("clicked", lambda b: self.set_stage("settings" if b.get_active() else "installed"))
        self.stage_buttons["settings"] = settings_btn

    def _build_header_popovers(self) -> None:
        # Open Wallpaper popover menu
        self.open_popover = Gtk.Popover()
        style(self.open_popover, "control-popover")
        self.open_popover.set_relative_to(self.open_menu_btn)
        obox = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
        for side in ("top", "bottom", "start", "end"):
            getattr(obox, f"set_margin_{side}")(8)
        for label_txt, fn in (
            (tr("Open local file…", "打开本地文件…"), lambda: (self.open_popover.popdown(), self.choose(False))),
            (tr("Add wallpaper folder…", "添加壁纸目录…"), lambda: (self.open_popover.popdown(), self.choose(True))),
            (tr("Rescan library", "重新扫描壁纸库"), lambda: (self.open_popover.popdown(), self.refresh())),
        ):
            b = pack(obox, button(label_txt, fn))
            b.set_halign(Gtk.Align.FILL)
            style(b, "small-button")
        self.open_popover.add(obox)

        # Quick Multi-Monitor Chooser popover
        self.displays_popover = Gtk.Popover()
        style(self.displays_popover, "control-popover")
        self.displays_popover.set_relative_to(self.displays_btn)
        self.displays_popover.connect("closed", self._on_displays_popover_closed)
        dbox = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        dbox.set_size_request(300, -1)
        for side in ("top", "bottom", "start", "end"):
            getattr(dbox, f"set_margin_{side}")(10)
        pack(dbox, text(tr("CHOOSE DISPLAY", "选择显示器"), "section-title"))

        mode_row = pack(dbox, Gtk.Box(spacing=6))
        pack(mode_row, Gtk.Label(label=tr("Layout", "模式"), xalign=0))
        self.pop_layout_combo = pack(mode_row, Gtk.ComboBoxText(), True)
        for key, label_txt in (
            ("clone", tr("Clone (all monitors)", "克隆相同壁纸")),
            ("per-monitor", tr("Independent per monitor", "每屏独立壁纸")),
            ("span", tr("Span across monitors", "跨屏拼接拉伸")),
        ):
            self.pop_layout_combo.append(key, label_txt)
        self.pop_layout_combo.set_active_id(self.mon_cfg.get("layout", "clone"))
        self.pop_layout_combo.connect("changed", self._on_pop_layout_changed)

        self.pop_monitors_box = pack(dbox, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4))

        quick_row = pack(dbox, Gtk.Box(spacing=6))
        self.pop_pause_btn = pack(quick_row, button(self._pause_label(), self.toggle_pause), True)
        style(self.pop_pause_btn, "small-button")
        self.pop_mute_btn = pack(quick_row, button(tr("Mute", "静音"), self.toggle_mute), True)
        style(self.pop_mute_btn, "small-button")

        full_btn = pack(
            dbox,
            button(tr("Open display topology…", "打开完整多屏布局视图…"),
                   lambda: (self.displays_popover.popdown(), self.set_stage("displays"))),
        )
        style(full_btn, "accent-button")
        self.displays_popover.add(dbox)

    def _mount_steam_auth_widgets(self) -> None:
        """Place Steam sign-in/out neatly inside Workshop & Discover headers (not Installed header!)."""
        self.steam_auth_btn = pack(
            self.workshop_browser.ws_steam_slot,
            button(tr("Sign in Steam", "登录 Steam"), self.on_steam_auth_clicked),
        )
        style(self.steam_auth_btn, "wp-steam-btn")
        self.steam_logout_btn = pack(
            self.workshop_browser.ws_steam_slot,
            button(tr("Out", "退出"), self.on_steam_signout),
        )
        style(self.steam_logout_btn, "small-button")
        self.steam_logout_btn.set_no_show_all(True)
        self.steam_logout_btn.hide()

        self._discover_steam_btn = pack(
            self.workshop_browser.discover_steam_slot,
            button(tr("Sign in Steam", "登录 Steam"), self.on_steam_auth_clicked),
        )
        style(self._discover_steam_btn, "wp-steam-btn")

    def _build_stage_and_inspector(self, initial_settings: dict) -> None:
        self.installed_shell = Gtk.Box(spacing=8)
        self.installed_shell.set_vexpand(True)
        self.filter_sidebar = FilterSidebar(self)
        pack(self.installed_shell, self.filter_sidebar)
        self.library = pack(self.installed_shell, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=5), True)
        self.library.set_vexpand(True)

        self.workshop_browser = WorkshopBrowser(self)
        self.settings_view = WallpaperSettingsView(self)
        self.displays_view = WallpaperDisplaysView(self)

        self.stage_stack = Gtk.Stack()
        self.stage_stack.set_vhomogeneous(False)
        self.stage_stack.set_hhomogeneous(False)
        self.stage_stack.set_vexpand(True)
        self.stage_stack.set_transition_type(Gtk.StackTransitionType.CROSSFADE)
        self.stage_stack.set_transition_duration(90)
        self.stage_stack.add_named(self.installed_shell, "installed")
        self.stage_stack.add_named(self.workshop_browser.discover_view, "discover")
        self.stage_stack.add_named(self.workshop_browser.workshop_view, "workshop")
        self.stage_stack.add_named(self.settings_view, "settings")
        self.stage_stack.add_named(self.displays_view, "displays")

        # Left/Center main pane hosts stage_stack + docked bottom Playlist bar (exact WE layout!)
        self.main_pane = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        self.main_pane.set_hexpand(True)
        self.main_pane.set_vexpand(True)
        pack(self.main_pane, self.stage_stack, True)

        # Right scrollable Inspector (bounded height — ZERO overflow at 1280×720 or 1440×900!)
        self.inspector_root = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=0)
        self.inspector_root.set_size_request(304, -1)
        self.inspector_root.set_hexpand(False)
        self.inspector_root.set_vexpand(True)
        style(self.inspector_root, "wp-inspector")

        inspector_inner = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        self.inspector_scroll = Gtk.ScrolledWindow()
        self.inspector_scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        self.inspector_scroll.set_shadow_type(Gtk.ShadowType.NONE)
        self.inspector_scroll.set_propagate_natural_width(False)
        self.inspector_scroll.set_propagate_natural_height(False)
        self.inspector_scroll.set_min_content_height(120)
        self.inspector_scroll.set_vexpand(True)
        self.inspector_scroll.add(inspector_inner)
        pack(self.inspector_root, self.inspector_scroll, True)

        self.playback = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self.playlist_page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self.playlist_page.set_border_width(10)
        self.comments_panel = CommentsPanel(self)

        # Target monitor strip
        target_bar = pack(inspector_inner, Gtk.Box(spacing=6))
        style(target_bar, "wp-target-bar")
        self.target_monitor_lbl = pack(target_bar, Gtk.Label(label=tr("Target: All displays", "目标显示器: 全部"), xalign=0), True)
        self.target_monitor_lbl.set_ellipsize(Pango.EllipsizeMode.END)
        style(self.target_monitor_lbl, "wp-card-meta")
        switch_mon_btn = pack(target_bar, button(tr("Switch", "切换"), self._open_displays_popover))
        style(switch_mon_btn, "small-button")

        # 16:9 Preview thumbnail with overlay live status & type pills
        preview_frame = pack(inspector_inner, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4))
        style(preview_frame, "wp-preview-frame")
        preview_overlay = Gtk.Overlay()
        preview_overlay.set_size_request(PREVIEW_W, PREVIEW_H)
        self.image = Gtk.Image()
        self.image.set_size_request(PREVIEW_W, PREVIEW_H)
        preview_overlay.add(self.image)

        self.preview_status_pill = Gtk.Label(label="")
        style(self.preview_status_pill, "wp-playing-pill")
        self.preview_status_pill.set_halign(Gtk.Align.START)
        self.preview_status_pill.set_valign(Gtk.Align.START)
        self.preview_status_pill.set_margin_top(6)
        self.preview_status_pill.set_margin_start(6)
        self.preview_status_pill.set_no_show_all(True)
        self.preview_status_pill.hide()
        preview_overlay.add_overlay(self.preview_status_pill)

        self.preview_kind_badge = Gtk.Label(label="")
        style(self.preview_kind_badge, "wp-badge")
        self.preview_kind_badge.set_halign(Gtk.Align.END)
        self.preview_kind_badge.set_valign(Gtk.Align.START)
        self.preview_kind_badge.set_margin_top(6)
        self.preview_kind_badge.set_margin_end(6)
        self.preview_kind_badge.set_no_show_all(True)
        self.preview_kind_badge.hide()
        preview_overlay.add_overlay(self.preview_kind_badge)
        pack(preview_frame, preview_overlay)

        title_row = pack(preview_frame, Gtk.Box(spacing=6))
        self.description = pack(title_row, Gtk.Label(label=tr("Select a wallpaper to preview", "点击左侧壁纸查看预览与属性"), xalign=0), True)
        self.description.set_line_wrap(True)
        self.description.set_lines(2)
        self.description.set_ellipsize(Pango.EllipsizeMode.END)
        self.description.set_max_width_chars(28)
        self.description.set_selectable(True)
        style(self.description, "wp-card-title")
        self.insp_fav_btn = pack(title_row, button("☆", self.on_inspector_favorite))
        self.insp_fav_btn.set_valign(Gtk.Align.START)
        self.insp_fav_btn.set_tooltip_text(tr("Toggle favorite (F)", "收藏或取消收藏 (F)"))
        style(self.insp_fav_btn, "wp-fav-btn")

        meta_row = pack(preview_frame, Gtk.Box(spacing=6))
        self.inspector_meta = pack(meta_row, Gtk.Label(label="", xalign=0), True)
        self.inspector_meta.set_line_wrap(True)
        self.inspector_meta.set_max_width_chars(30)
        style(self.inspector_meta, "wp-card-meta")
        self.insp_compat_badge = pack(meta_row, Gtk.Label(label=""))
        style(self.insp_compat_badge, "wp-badge")
        self.insp_compat_badge.set_valign(Gtk.Align.CENTER)
        self.insp_compat_badge.set_no_show_all(True)
        self.insp_compat_badge.hide()

        # Primary Actions (exact WE order)
        act_row1 = pack(inspector_inner, Gtk.Box(spacing=6))
        self.live_button = pack(act_row1, button(tr("Apply wallpaper", "应用壁纸"), self.on_primary_action), True)
        style(self.live_button, "accent-button")
        style(self.live_button, "suggested-action")
        self.preview_button = pack(act_row1, button(tr("Static", "静态"), lambda: self.apply("preview")))
        style(self.preview_button, "small-button")
        self.preview_button.set_tooltip_text(tr("Apply preview image as static wallpaper", "以静态图片模式应用当前壁纸"))

        act_row2 = pack(inspector_inner, Gtk.Box(spacing=4))
        self.open_folder_btn = pack(act_row2, button(tr("Folder", "打开目录"), self.on_open_folder), True)
        style(self.open_folder_btn, "small-button")
        self.open_ws_page_btn = pack(act_row2, button(tr("Workshop", "工坊页"), self.on_open_workshop_page), True)
        style(self.open_ws_page_btn, "small-button")
        self.insp_add_pl_btn = pack(act_row2, button(tr("+ Queue", "加入列表"), lambda: self.playlist_add(auto_save=True)), True)
        style(self.insp_add_pl_btn, "small-button")
        self.unsub_btn = pack(act_row2, button(tr("Unsub", "退订"), self.on_unsubscribe_clicked))
        style(self.unsub_btn, "small-button")
        style(self.unsub_btn, "power-button")
        self.unsub_btn.set_no_show_all(True)
        self.unsub_btn.hide()

        # 3 clean sub-tabs: Properties | Audio & Compat | Comments
        insp_tabs = pack(inspector_inner, Gtk.Box(spacing=2))
        style(insp_tabs, "omni-segmented")
        self.inspector_tab_btns: dict[str, Gtk.ToggleButton] = {}
        for key, title_txt, tip_txt in (
            ("properties", tr("Properties", "属性"), tr("Presets, alignment, video & scene properties", "预设、对齐方式、视频与场景属性")),
            ("compat", tr("Audio", "音频与兼容"), tr("Audio, playback tuning, compatibility & rating", "音频、播放参数、后端兼容与分级")),
            ("comments", tr("Comments", "社区评论"), tr("Steam Workshop community comments", "Steam 创意工坊社区评论")),
        ):
            tb = pack(insp_tabs, Gtk.ToggleButton(label=title_txt), True)
            tb.set_tooltip_text(tip_txt)
            tb.connect("clicked", lambda _b, k=key: self.set_inspector_tab(k))
            self.inspector_tab_btns[key] = tb

        self.inspector_stack = Gtk.Stack()
        self.inspector_stack.set_vhomogeneous(False)
        self.inspector_stack.set_hhomogeneous(False)
        self.inspector_stack.set_transition_type(Gtk.StackTransitionType.CROSSFADE)
        self.inspector_stack.set_transition_duration(80)
        self.inspector_stack.add_named(self.playback, "properties")
        self._compat_slot = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        self.inspector_stack.add_named(self._compat_slot, "compat")
        self.inspector_stack.add_named(self.comments_panel, "comments")
        pack(inspector_inner, self.inspector_stack, True)

        self.details = self.inspector_root
        self.details_scroll = self.inspector_scroll

        body_row = pack(self, Gtk.Box(spacing=8), True)
        body_row.set_vexpand(True)
        pack(body_row, self.main_pane, True)
        pack(body_row, self.inspector_root)

    def _build_library_toolbar(self) -> None:
        # Compact toolbar inside overlay horizontal scroll so extreme DPI/font themes never clip window width
        tb_scroll = pack(self.library, Gtk.ScrolledWindow())
        tb_scroll.set_policy(Gtk.PolicyType.AUTOMATIC, Gtk.PolicyType.NEVER)
        tb_scroll.set_overlay_scrolling(True)
        tb_scroll.set_shadow_type(Gtk.ShadowType.NONE)
        tb_scroll.set_propagate_natural_width(False)
        tb_scroll.set_propagate_natural_height(True)
        toolbar = Gtk.Box(spacing=5)
        tb_scroll.add(toolbar)
        self.filter_toggle_btn = pack(toolbar, Gtk.ToggleButton(label=tr("☰ Filters", "☰ 筛选")))
        self.filter_toggle_btn.set_active(True)
        style(self.filter_toggle_btn, "small-button")
        self.filter_toggle_btn.connect("toggled", self._on_filter_sidebar_toggled)

        self.search = pack(toolbar, Gtk.SearchEntry(), True)
        self.search.set_width_chars(5)
        self.search.set_placeholder_text(tr("Search title, tag, author or ID…", "搜索标题、标签、作者或 ID…"))
        self.search.set_tooltip_text(tr("Shortcut: / or Ctrl+F", "快捷键：/ 或 Ctrl+F"))
        self.search.connect("search-changed", self.filter_changed)

        self.sort_combo = pack(toolbar, Gtk.ComboBoxText())
        for k, label_txt in (
            ("title", tr("Name", "名称")),
            ("favorite", tr("Favorites", "收藏")),
            ("rating", tr("Rating", "分级")),
            ("newest", tr("Modified", "修改时间")),
            ("size", tr("Size", "大小")),
            ("type", tr("Type", "类型")),
            ("random", tr("Random", "随机")),
        ):
            self.sort_combo.append(k, label_txt)
        self.sort_combo.set_active_id("title")
        self.sort_combo.connect("changed", self._on_sort_changed)

        self.sort_dir_btn = pack(toolbar, button("↑", self._toggle_sort_dir))
        style(self.sort_dir_btn, "small-button")
        self.sort_dir_btn.set_tooltip_text(tr("Ascending / Descending (re-shuffles in Random)", "切换升序或降序（随机模式下重新洗牌）"))

        self.size_combo = pack(toolbar, Gtk.ComboBoxText())
        for k, label_txt in (
            ("small", tr("S", "小")),
            ("medium", tr("M", "中")),
            ("large", tr("L", "大")),
        ):
            self.size_combo.append(k, label_txt)
        self.size_combo.set_active_id("medium")
        self.size_combo.set_tooltip_text(tr("Cover size: Small / Medium / Large", "封面大小：小 / 中 / 大"))
        self.size_combo.connect("changed", self._on_card_size_changed)

        views = pack(toolbar, Gtk.Box(spacing=2))
        style(views, "omni-segmented")
        self.view_buttons = {}
        self.view_mode = "grid"
        for mode, title_txt, tip_txt in (
            ("grid", "⊞", tr("Grid view", "网格视图")),
            ("list", "☰", tr("List view", "列表视图")),
        ):
            toggle = pack(views, Gtk.ToggleButton(label=title_txt))
            toggle.set_tooltip_text(tip_txt)
            self.view_buttons[mode] = toggle
            toggle.connect("clicked", lambda _button, value=mode: self.set_view(value))

        self.refresh_btn = pack(toolbar, button("↻", self.refresh))
        style(self.refresh_btn, "small-button")
        self.refresh_btn.set_tooltip_text(tr("Rescan installed wallpapers", "刷新并重新扫描壁纸库"))

        # Filter-Chip & Mode Strip
        sub_bar = pack(self.library, Gtk.Box(spacing=6))
        style(sub_bar, "wp-chips-bar")
        self.lib_count_lbl = pack(sub_bar, Gtk.Label(label="", xalign=0))
        self.lib_count_lbl.set_line_wrap(False)
        style(self.lib_count_lbl, "hint")

        self.chips_box = Gtk.Box(spacing=4)
        chips_scroll = pack(sub_bar, Gtk.ScrolledWindow(), True)
        chips_scroll.set_policy(Gtk.PolicyType.AUTOMATIC, Gtk.PolicyType.NEVER)
        chips_scroll.set_shadow_type(Gtk.ShadowType.NONE)
        chips_scroll.set_propagate_natural_width(False)
        chips_scroll.set_propagate_natural_height(False)
        chips_scroll.set_size_request(-1, 26)
        chips_scroll.add(self.chips_box)

        self.single_click_check = pack(sub_bar, Gtk.CheckButton(label=tr("Single-click applies", "单击即应用")))
        self.single_click_check.set_tooltip_text(
            tr("Off: single-click previews, double-click applies. On: single-click applies immediately.",
               "关闭时单击预览、双击应用；开启时单击立即应用到目标显示器。")
        )
        self.single_click_check.connect("toggled", lambda w: setattr(self, "single_click_apply", w.get_active()))

        # Prominent Hidden-Wallpapers Explanation Banner (solves silent 38/579 filtering!)
        self.hidden_banner = pack(self.library, Gtk.Box(spacing=6))
        style(self.hidden_banner, "wp-hidden-banner")
        self.hidden_banner_lbl = pack(self.hidden_banner, Gtk.Label(label="", xalign=0), True)
        self.hidden_banner_lbl.set_ellipsize(Pango.EllipsizeMode.END)
        self.hidden_banner_lbl.set_max_width_chars(32)
        style(self.hidden_banner_lbl, "wp-hidden-banner-text")
        self.banner_non_mature_btn = pack(
            self.hidden_banner,
            button(tr("+ PG-13", "含敏感/未分级"), self._show_non_mature_ratings),
        )
        self.banner_non_mature_btn.set_tooltip_text(
            tr("Include Questionable (PG-13) and Unrated wallpapers", "同时显示敏感/青少年与未分级壁纸")
        )
        style(self.banner_non_mature_btn, "small-button")
        self.banner_show_all_btn = pack(
            self.hidden_banner,
            button(tr("Show All", "显示全部"), self._show_all_ratings),
        )
        style(self.banner_show_all_btn, "small-button")
        self.hidden_banner.set_no_show_all(True)
        self.hidden_banner.hide()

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
        self.grid.set_max_children_per_line(8)
        self.grid.set_column_spacing(8)
        self.grid.set_row_spacing(8)
        self.grid.set_homogeneous(True)
        self.grid.set_filter_func(lambda child: self.matches(child))
        self.grid.connect("selected-children-changed", lambda grid: self.select(grid, next(iter(grid.get_selected_children()), None)))
        self.grid.connect("child-activated", lambda _grid, child: self._activate_item(child))

        # Distinct Empty State panel (filtered empty vs library empty)
        self.empty_state = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10)
        self.empty_state.set_valign(Gtk.Align.CENTER)
        self.empty_state.set_halign(Gtk.Align.CENTER)
        self.empty_state.set_margin_top(24)
        style(self.empty_state, "wp-empty-state")
        self.empty_title_lbl = pack(self.empty_state, Gtk.Label(label="", xalign=0.5))
        style(self.empty_title_lbl, "wp-card-title")
        self.empty_hint_lbl = pack(self.empty_state, Gtk.Label(label="", xalign=0.5))
        self.empty_hint_lbl.set_line_wrap(True)
        self.empty_hint_lbl.set_max_width_chars(44)
        style(self.empty_hint_lbl, "hint")
        self.empty_actions_box = pack(self.empty_state, Gtk.Box(spacing=8))
        self.empty_actions_box.set_halign(Gtk.Align.CENTER)

        self.views = Gtk.Stack()
        self.views.set_hhomogeneous(False)
        self.views.set_vhomogeneous(False)
        self.views.add_named(self.list, "list")
        self.views.add_named(self.grid, "grid")
        self.views.add_named(self.empty_state, "empty")

        scroll = pack(self.library, Gtk.ScrolledWindow(), True)
        self.scroll = scroll
        scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        scroll.set_overlay_scrolling(False)
        scroll.set_shadow_type(Gtk.ShadowType.NONE)
        scroll.set_min_content_height(110)
        scroll.set_vexpand(True)
        scroll.set_propagate_natural_width(False)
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
        pack(self._compat_slot, self.inspector_panel.compat_panel, True)
        self.audio_mute = self.inspector_panel.audio_mute
        self.audio_volume = self.inspector_panel.audio_volume
        self.scene_props_box = self.inspector_panel.scene_props_box
        self.audio_notice = text("", "hint")

        self.assets = Gtk.Entry()
        self.assets.set_no_show_all(True)
        self.assets.hide()
        pack(self.playback, self.assets)
        self.installation_help = pack(self._compat_slot, text("", "hint"))
        self.installation_help.set_selectable(True)
        self.installation_help.set_no_show_all(True)
        self.installation_help.hide()

    def _build_playlist_and_filmstrip(self, initial_settings: dict) -> None:
        self.build_playlist(initial_settings["playlist"])
        self.preferences = Preferences(self)
        self.settings_view.attach_transition_controls(self.preferences)

        self.playlist_popover = Gtk.Popover()
        style(self.playlist_popover, "control-popover")
        self.playlist_popover.add(self.playlist_page)

        # Docked directly under the center browser stack (beside the right inspector!)
        self.film_wrap = pack(self.main_pane, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4))
        self.film_wrap.set_vexpand(False)
        style(self.film_wrap, "wp-filmstrip")

        self.film_top_scroll = pack(self.film_wrap, Gtk.ScrolledWindow())
        self.film_top_scroll.set_policy(Gtk.PolicyType.AUTOMATIC, Gtk.PolicyType.NEVER)
        self.film_top_scroll.set_overlay_scrolling(True)
        self.film_top_scroll.set_shadow_type(Gtk.ShadowType.NONE)
        self.film_top_scroll.set_propagate_natural_width(False)
        self.film_top_scroll.set_propagate_natural_height(True)
        film_top = Gtk.Box(spacing=4)
        film_top.set_size_request(-1, 28)
        self.film_top_scroll.add(film_top)
        self.film_collapse_btn = pack(film_top, Gtk.ToggleButton(label=tr("▾ Playlist", "▾ 播放列表")))
        self.film_collapse_btn.set_active(True)
        style(self.film_collapse_btn, "small-button")
        self.film_collapse_btn.connect("toggled", self._on_film_toggled)

        for lbl_txt, tip, cb in (
            ("◀", tr("Previous wallpaper in playlist", "上一张壁纸"), lambda: self.playlist_step(-1)),
        ):
            b = pack(film_top, button(lbl_txt, cb))
            b.set_tooltip_text(tip)
            style(b, "small-button")
            self.playlist_buttons.append(b)

        self.film_play_btn = pack(film_top, button("▶" if self.paused else "⏸", self.toggle_pause))
        self.film_play_btn.set_tooltip_text(tr("Pause / Resume playback (Space)", "暂停或恢复播放 (Space)"))
        style(self.film_play_btn, "small-button")

        nxt_btn = pack(film_top, button("▶", lambda: self.playlist_step(1)))
        nxt_btn.set_tooltip_text(tr("Next wallpaper in playlist", "下一张壁纸"))
        style(nxt_btn, "small-button")
        self.playlist_buttons.append(nxt_btn)

        add_btn = pack(film_top, button(tr("+ Add", "+ 添加"), lambda: self.playlist_add(auto_save=True)))
        add_btn.set_tooltip_text(tr("Add selected wallpaper to playlist and save", "将当前选中壁纸加入播放列表并保存"))
        style(add_btn, "small-button")
        self.playlist_buttons.append(add_btn)

        self.film_add_all_btn = pack(film_top, button(tr("+All", "+全部"), lambda: self.playlist_add_all(auto_save=True)))
        self.film_add_all_btn.set_tooltip_text(tr("Add all currently listed wallpapers to playlist", "将当前筛选结果全部加入播放列表"))
        style(self.film_add_all_btn, "small-button")
        self.playlist_buttons.append(self.film_add_all_btn)

        self.film_clear_btn = pack(film_top, button(tr("Clear", "清空"), lambda: self.playlist_clear(auto_save=True)))
        self.film_clear_btn.set_tooltip_text(tr("Clear all wallpapers from this playlist", "清空当前播放列表"))
        style(self.film_clear_btn, "small-button")
        self.playlist_buttons.append(self.film_clear_btn)

        pack(film_top, Gtk.Box(), True)

        self.film_rotate_check = pack(film_top, Gtk.CheckButton(label=tr("Auto", "轮播")))
        self.film_rotate_check.set_tooltip_text(tr("Automatic playlist rotation", "开启或关闭自动轮播"))
        self.film_rotate_check.set_active(bool(initial_settings["playlist"].get("enabled", False)))
        self.film_rotate_check.connect("toggled", self._on_quick_rotate_toggled)

        self.film_profile_combo = pack(film_top, Gtk.ComboBoxText())
        self.film_profile_combo.set_size_request(52, -1)
        self.film_profile_combo.set_tooltip_text(tr("Load / switch playlist profile", "加载或切换播放列表"))
        self.film_profile_combo.connect("changed", self._on_film_profile_changed)

        self.film_save_btn = pack(film_top, button(tr("Save", "保存"), self.save_playlist))
        self.film_save_btn.set_tooltip_text(tr("Save current playlist changes", "保存当前播放列表修改"))
        style(self.film_save_btn, "small-button")
        self.playlist_buttons.append(self.film_save_btn)

        self.film_cfg_btn = pack(film_top, button(tr("Config", "配置"), self._open_playlist_popover))
        self.film_cfg_btn.set_tooltip_text(tr("Configure rotation schedule, playlist profiles & order", "配置轮播模式、间隔、多列表与排序"))
        style(self.film_cfg_btn, "small-button")
        self.playlist_popover.set_relative_to(self.film_cfg_btn)

        self.film_items_box = Gtk.Box(spacing=6)
        self.film_items_box.set_valign(Gtk.Align.CENTER)
        self.film_scroll = pack(self.film_wrap, Gtk.ScrolledWindow())
        self.film_scroll.set_policy(Gtk.PolicyType.AUTOMATIC, Gtk.PolicyType.NEVER)
        self.film_scroll.set_shadow_type(Gtk.ShadowType.NONE)
        self.film_scroll.set_propagate_natural_width(False)
        self.film_scroll.set_propagate_natural_height(False)
        self.film_scroll.set_size_request(-1, FILM_H + 24)
        self.film_scroll.set_min_content_height(FILM_H + 22)
        self.film_scroll.add(self.film_items_box)

    def _build_footer(self, initial_settings: dict) -> None:
        """Wallpaper Engine bottom global playback status & OK / Cancel bar."""
        self.footer_bar = pack(self, Gtk.Box(spacing=8))
        self.footer_bar.set_vexpand(False)
        style(self.footer_bar, "wp-footer-bar")

        now_box = pack(self.footer_bar, Gtk.Box(spacing=6))
        style(now_box, "wp-now-pill")
        self.current_thumbnail = pack(now_box, Gtk.Image())
        self.current_thumbnail.set_size_request(*self.current_preview_size)
        self.current_description = pack(now_box, Gtk.Label(label=tr("Reading…", "读取中…"), xalign=0))
        self.current_description.set_line_wrap(False)
        self.current_description.set_ellipsize(Pango.EllipsizeMode.END)
        self.current_description.set_max_width_chars(20)

        self.footer_status_pill = pack(self.footer_bar, Gtk.Label(label=""))
        style(self.footer_status_pill, "wp-status-pill")

        self.pause_btn = pack(self.footer_bar, button(self._pause_label(), self.toggle_pause))
        style(self.pause_btn, "small-button")
        self.pause_btn.set_tooltip_text(tr("Pause / Resume active wallpaper (Space)", "暂停或恢复当前壁纸 (Space)"))

        self.footer_mute_btn = pack(self.footer_bar, button("🔊", self.toggle_mute))
        style(self.footer_mute_btn, "small-button")
        self.footer_mute_btn.set_tooltip_text(tr("Toggle wallpaper audio mute", "快速静音或取消静音壁纸音频"))

        self.footer_pl_lbl = pack(self.footer_bar, Gtk.Label(label="", xalign=0))
        self.footer_pl_lbl.set_line_wrap(False)
        style(self.footer_pl_lbl, "hint")

        self.notice = pack(self.footer_bar, Gtk.Label(label="", xalign=0.5), True)
        self.notice.set_line_wrap(False)
        self.notice.set_ellipsize(Pango.EllipsizeMode.END)
        self.notice.set_max_width_chars(36)
        style(self.notice, "hint")

        self.cancel_btn = pack(self.footer_bar, button(tr("Cancel", "取消"), self._exit_to_control))
        style(self.cancel_btn, "small-button")
        self.ok_btn = pack(self.footer_bar, button(tr("OK", "确定"), self.on_ok_clicked))
        style(self.ok_btn, "accent-button")
        style(self.ok_btn, "suggested-action")
        self.ok_btn.set_tooltip_text(tr("Apply selected wallpaper (if changed) and return", "应用当前选中的壁纸（如有变更）并返回控制中心"))

    # ------------------------------------------------------------------
    # Popovers, Monitor Targeting & Navigation
    # ------------------------------------------------------------------
    def _open_file_menu(self) -> None:
        self.open_popover.show_all()
        self.open_popover.popup()

    def _on_displays_btn_clicked(self, btn: Gtk.ToggleButton) -> None:
        if getattr(self, "_stage_guard", False) or getattr(self, "_mon_guard", False):
            return
        if self.stage_mode == "displays":
            self.set_stage("installed")
            return
        if btn.get_active():
            self._open_displays_popover()
        else:
            self.displays_popover.popdown()

    def _open_displays_popover(self) -> None:
        self._rebuild_displays_popover()
        self.displays_popover.show_all()
        self.displays_popover.popup()
        with guarded(self, "_mon_guard"):
            self.displays_btn.set_active(True)

    def _on_displays_popover_closed(self, _pop) -> None:
        if self.stage_mode != "displays":
            with guarded(self, "_mon_guard"):
                self.displays_btn.set_active(False)

    def _on_pop_layout_changed(self, combo: Gtk.ComboBoxText) -> None:
        if getattr(self, "_mon_guard", False):
            return
        layout = combo.get_active_id() or "clone"
        self.displays_view.set_layout_mode(layout)

    def _on_monitors_updated(self, outputs: list[dict], mon_cfg: dict, selected_output: str) -> None:
        self.outputs = list(outputs or [])
        self.mon_cfg = dict(mon_cfg or wallpaper_options.MONITORS)
        if selected_output and selected_output in {o["name"] for o in self.outputs}:
            self.target_monitor = selected_output
        elif self.outputs and self.target_monitor not in {o["name"] for o in self.outputs}:
            self.target_monitor = self.outputs[0]["name"]
        elif not self.outputs:
            self.target_monitor = ""
        self._sync_monitor_ui()
        self._update_active_badges()

    def _select_target_monitor(self, name: str) -> None:
        self.target_monitor = name
        self.displays_view.selected_output = name
        self.displays_view._render_topology()
        self._sync_monitor_ui()
        self._rebuild_displays_popover()

    def _sync_monitor_ui(self) -> None:
        layout = self.mon_cfg.get("layout", "clone")
        displays_btn = getattr(self, "displays_btn", None)
        if displays_btn is not None:
            if self.target_monitor and (len(self.outputs) > 1 or layout == "per-monitor"):
                displays_btn.set_label(tr(f"Displays ({self.target_monitor})", f"显示器 ({self.target_monitor})"))
            elif self.target_monitor:
                displays_btn.set_label(tr(f"Display ({self.target_monitor})", f"显示器 ({self.target_monitor})"))
            else:
                displays_btn.set_label(tr("Displays", "显示器"))

        target_lbl = getattr(self, "target_monitor_lbl", None)
        if target_lbl is not None:
            if layout == "per-monitor" and self.target_monitor:
                target_lbl.set_text(
                    tr(f"Target: {self.target_monitor} (independent)", f"目标显示器: {self.target_monitor}（独立）")
                )
            elif layout == "span":
                target_lbl.set_text(tr("Target: All displays (span)", "目标显示器: 全部（拼接）"))
            elif self.target_monitor:
                target_lbl.set_text(
                    tr(f"Target: {self.target_monitor} (clone)", f"目标显示器: {self.target_monitor}（克隆）")
                )
            else:
                target_lbl.set_text(tr("Target: All displays (clone)", "目标显示器: 全部（克隆）"))

        pop_combo = getattr(self, "pop_layout_combo", None)
        if pop_combo is not None:
            with guarded(self, "_mon_guard"):
                pop_combo.set_active_id(layout)

    def _rebuild_displays_popover(self) -> None:
        clear_container(self.pop_monitors_box)
        assigns = self.mon_cfg.get("assignments") or {}
        if not self.outputs:
            pack(self.pop_monitors_box, text(tr("No active Niri displays detected.", "未检测到活动显示器（默认应用到全局）。"), "hint"))
        else:
            for o in self.outputs:
                name = o["name"]
                assigned = assigns.get(name)
                if assigned:
                    p = assigned["path"]
                    wp_name = self.items[p]["item"]["title"] if p in self.items else Path(p).name
                else:
                    wp_name = tr("Global wallpaper", "跟随全局主壁纸")
                prefix = "● " if name == self.target_monitor else "○ "
                lbl = f"{prefix}{name}  ({o['width']}×{o['height']}) · {wp_name}"
                b = Gtk.Button(label=lbl)
                ch = b.get_child()
                if isinstance(ch, Gtk.Label):
                    ch.set_xalign(0)
                    ch.set_ellipsize(Pango.EllipsizeMode.END)
                    ch.set_max_width_chars(34)
                style(b, "small-button")
                if name == self.target_monitor:
                    style(b, "active")
                b.connect("clicked", lambda _b, n=name: self._select_target_monitor(n))
                pack(self.pop_monitors_box, b)
        self.pop_pause_btn.set_label(self._pause_label())
        muted = self.audio_mute.get_active()
        self.pop_mute_btn.set_label(tr("Unmute", "取消静音") if muted else tr("Mute", "静音"))

    def _exit_to_control(self) -> None:
        if hasattr(self.panel, "select_control_tab"):
            self.panel.select_control_tab("quick")

    def _pause_label(self) -> str:
        return tr("▶ Resume", "▶ 恢复") if self.paused else tr("⏸ Pause", "⏸ 暂停")

    def _update_pause_ui(self, settings: dict | None = None) -> None:
        st = settings if settings is not None else {**self._last_settings, "paused": self.paused}
        badge_txt, is_paused = format_pause_status(st)
        self.paused = is_paused
        self.pause_btn.set_label(self._pause_label())
        if hasattr(self, "film_play_btn"):
            self.film_play_btn.set_label("▶" if is_paused else "⏸")
        if hasattr(self, "pop_pause_btn"):
            self.pop_pause_btn.set_label(self._pause_label())
        self.footer_status_pill.set_text(badge_txt)
        ctx = self.footer_status_pill.get_style_context()
        (ctx.add_class if is_paused else ctx.remove_class)("paused")
        self._update_active_badges()
        self._update_preview_overlay()

    def _sync_footer_mute_btn(self) -> None:
        muted = bool(self.audio_mute.get_active()) if hasattr(self, "audio_mute") else False
        vol = int(round(self.audio_volume.get_value())) if hasattr(self, "audio_volume") else 100
        if hasattr(self, "footer_mute_btn"):
            self.footer_mute_btn.set_label("🔇" if muted or vol == 0 else "🔊")
            self.footer_mute_btn.set_tooltip_text(
                tr("Unmute wallpaper audio", "取消静音壁纸音频")
                if muted else tr(f"Mute wallpaper audio ({vol}%)", f"静音壁纸音频（当前 {vol}%）")
            )
        if hasattr(self, "pop_mute_btn"):
            self.pop_mute_btn.set_label(tr("Unmute", "取消静音") if muted else tr("Mute", "静音"))

    def _update_footer_playlist_pill(self) -> None:
        if not hasattr(self, "footer_pl_lbl"):
            return
        n = len(getattr(self, "playlist_items", ()))
        rot = bool(self.playlist_enabled.get_active()) if hasattr(self, "playlist_enabled") else False
        if n == 0:
            self.footer_pl_lbl.set_text("")
        elif rot:
            self.footer_pl_lbl.set_text(tr(f"Playlist: {n} (auto)", f"轮播: {n} 项"))
        else:
            self.footer_pl_lbl.set_text(tr(f"Playlist: {n}", f"列表: {n} 项"))

    def toggle_pause(self) -> None:
        if self.busy:
            return
        target = not self.paused
        self.busy = True
        self.availability()

        def done(val):
            self.paused = bool(val)
            self._last_settings = {
                **self._last_settings,
                "paused": self.paused,
                "manual_paused": self.paused,
                "auto_pause_reasons": [] if not self.paused else self._last_settings.get("auto_pause_reasons", []),
            }
            self.busy = False
            self._update_pause_ui(self._last_settings)
            self.availability()
            self.notice.set_text(tr("Wallpaper paused.", "壁纸已手动暂停。") if self.paused else tr("Wallpaper resumed.", "壁纸已恢复播放。"))

        self.panel.work(lambda: backend.set_paused(target), done, self.failed, commit=True)

    def _on_filter_sidebar_toggled(self, btn: Gtk.ToggleButton) -> None:
        show = btn.get_active()
        self.filter_sidebar.set_no_show_all(not show)
        self.filter_sidebar.set_visible(show)

    def _on_film_toggled(self, btn: Gtk.ToggleButton) -> None:
        show = btn.get_active()
        self.film_scroll.set_no_show_all(not show)
        self.film_scroll.set_visible(show)
        self._update_film_header_label()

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
            ctx_d = self.displays_btn.get_style_context()
            (ctx_d.add_class if key == "displays" else ctx_d.remove_class)("active")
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
        if key not in self.inspector_tab_btns:
            key = "properties"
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
            lbl = f"● {who}"
            self.steam_auth_btn.set_label(lbl)
            style(self.steam_auth_btn, "connected")
            self.steam_logout_btn.set_no_show_all(False)
            self.steam_logout_btn.show()
            if hasattr(self, "_discover_steam_btn"):
                self._discover_steam_btn.set_label(lbl)
                style(self._discover_steam_btn, "connected")
            self.settings_view.update_steam_status(authenticated=True, label=tr(f"Signed in as {who}", f"已登录：{who}"))
        else:
            local = sw.read_local_steam_account()
            hint = f" ({local['persona']})" if local.get("persona") else ""
            lbl = tr(f"Sign in Steam{hint}", f"登录 Steam{hint}")
            self.steam_auth_btn.set_label(lbl)
            self.steam_auth_btn.get_style_context().remove_class("connected")
            self.steam_logout_btn.set_no_show_all(True)
            self.steam_logout_btn.hide()
            if hasattr(self, "_discover_steam_btn"):
                self._discover_steam_btn.set_label(lbl)
                self._discover_steam_btn.get_style_context().remove_class("connected")
            self.settings_view.update_steam_status(authenticated=False, label=tr("Not signed in", "未登录"))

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
    # Engine Config, Favorites & Keyboard Navigation
    # ------------------------------------------------------------------
    def apply_engine_config(self, cfg: dict) -> None:
        if self.busy:
            return
        self.busy = True
        self.availability()

        def done(saved):
            self.busy = False
            eff = saved if isinstance(saved, dict) else cfg
            self.settings_view.sync_engine_widgets(eff)
            self.inspector_panel.sync_engine_widgets(eff)
            self.availability()
            self.notice.set_text(tr("Performance settings applied!", "性能与引擎设置已实时生效！"))

        self.panel.work(lambda: backend.configure_engine(cfg), done, self.failed, commit=True)

    def _toggle_favorite_path(self, path: str) -> None:
        def done(res):
            if not widget_alive(self, self.panel):
                return
            self.favorites = set(res.get("favorites") or [])
            entry = self.items.get(path)
            if entry:
                for btn_key in ("fav_btn", "list_fav_btn"):
                    if entry.get(btn_key) is not None:
                        self._style_fav_button(entry[btn_key], path in self.favorites)
            if self.selected and self.selected["path"] == path:
                self._style_fav_button(self.insp_fav_btn, path in self.favorites)
            self._refresh_sidebar_counts()
            if self.filter_sidebar.only_favorites.get_active() or self.sort_mode == "favorite":
                if self.sort_mode == "favorite" and self.catalog.get("items"):
                    self._repopulate_items(self.catalog["items"])
                else:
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

    def _visible_ordered_paths(self) -> list[str]:
        snap = self._filter_snapshot()
        return [
            row.item["path"]
            for row in self.list.get_children()
            if hasattr(row, "item") and self._matches_with(row, snap)
        ]

    def _estimate_grid_columns(self) -> int:
        if self.view_mode != "grid":
            return 1
        alloc_w = self.grid.get_allocated_width()
        cw, _ = CARD_SIZES.get(self.card_size_key, CARD_SIZES["medium"])
        if alloc_w <= cw:
            return 2
        return max(1, (alloc_w + 8) // (cw + 18))

    def move_selection(self, delta: int) -> bool:
        """Move grid/list selection across currently visible items by delta steps."""
        paths = self._visible_ordered_paths()
        if not paths:
            return False
        cur = self.selected["path"] if self.selected else ""
        if cur in paths:
            idx = max(0, min(len(paths) - 1, paths.index(cur) + delta))
        else:
            idx = 0 if delta >= 0 else len(paths) - 1
        entry = self.items.get(paths[idx])
        if entry is None:
            return False
        with guarded(self, "_programmatic_select"):
            self.select(self.list, entry["list"])
        target_w = entry[self.view_mode]
        alloc = target_w.get_allocation()
        adj = self.scroll.get_vadjustment()
        if alloc.height > 0 and adj.get_page_size() > 0:
            if alloc.y < adj.get_value():
                adj.set_value(alloc.y)
            elif alloc.y + alloc.height > adj.get_value() + adj.get_page_size():
                adj.set_value(alloc.y + alloc.height - adj.get_page_size())
        return True

    def _on_key_press(self, _widget, event) -> bool:
        if self.stage_mode != "installed":
            return False
        keyval = event.keyval
        state = event.state & Gtk.accelerator_get_default_mod_mask()
        toplevel = self.get_toplevel()
        focused = toplevel.get_focus() if isinstance(toplevel, Gtk.Window) else None
        in_text = isinstance(focused, (Gtk.Entry, Gtk.TextView, Gtk.SpinButton))

        if (state & Gdk.ModifierType.CONTROL_MASK) and keyval in (Gdk.KEY_f, Gdk.KEY_F):
            self.search.grab_focus()
            self.search.select_region(0, -1)
            return True
        if keyval == Gdk.KEY_slash and not in_text and not state:
            self.search.grab_focus()
            return True
        if keyval == Gdk.KEY_Escape and focused is self.search and self.search.get_text():
            self.search.set_text("")
            return True
        if in_text:
            return False
        if keyval in (Gdk.KEY_f, Gdk.KEY_F) and not state and self.selected is not None:
            self._toggle_favorite_path(self.selected["path"])
            return True
        if keyval == Gdk.KEY_space and not state and not isinstance(focused, (Gtk.Button, Gtk.Switch)):
            self.toggle_pause()
            return True
        if keyval in (Gdk.KEY_Return, Gdk.KEY_KP_Enter) and not state and not isinstance(focused, Gtk.Button):
            if self.selected is not None and self.live_button.get_sensitive():
                self.apply("live")
                return True
        if not state and keyval in (Gdk.KEY_Left, Gdk.KEY_Right, Gdk.KEY_Up, Gdk.KEY_Down):
            cols = self._estimate_grid_columns()
            step = {Gdk.KEY_Left: -1, Gdk.KEY_Right: 1, Gdk.KEY_Up: -cols, Gdk.KEY_Down: cols}[keyval]
            return self.move_selection(step)
        return False

    # ------------------------------------------------------------------
    # Active Wallpaper Status, Badges & Lifecycle
    # ------------------------------------------------------------------
    def _monitor_labels_for_path(self, path: str) -> list[str]:
        if not path:
            return []
        assigns = self.mon_cfg.get("assignments") or {}
        if self.mon_cfg.get("layout") == "per-monitor":
            return [m for m, info in assigns.items() if isinstance(info, dict) and info.get("path") == path]
        return []

    def _update_preview_overlay(self) -> None:
        item = self.selected
        remote = self.selected_remote
        path = item["path"] if item else (remote.get("local_path", "") if remote and remote.get("installed") else "")
        mons = self._monitor_labels_for_path(path)
        is_active = bool(path and (path == self.active_path or mons))
        if is_active:
            mon_suffix = f" · {','.join(mons[:2])}" if mons else ""
            lbl = (tr("⏸ PAUSED", "⏸ 已暂停") if self.paused else tr("● PLAYING", "● 播放中")) + mon_suffix
            self.preview_status_pill.set_text(lbl)
            ctx = self.preview_status_pill.get_style_context()
            (ctx.add_class if self.paused else ctx.remove_class)("paused")
            self.preview_status_pill.set_no_show_all(False)
            self.preview_status_pill.show()
        else:
            self.preview_status_pill.set_no_show_all(True)
            self.preview_status_pill.hide()

        kind = item.get("type", "") if item else (remote.get("type", "") if remote else "")
        if kind:
            k_txt, k_cls = _kind_badge(kind)
            ctx = self.preview_kind_badge.get_style_context()
            for c in ("wp-badge-scene", "wp-badge-video", "wp-badge-web", "wp-badge-image", "wp-badge-other"):
                ctx.remove_class(c)
            ctx.add_class(k_cls)
            self.preview_kind_badge.set_text(k_txt)
            self.preview_kind_badge.set_no_show_all(False)
            self.preview_kind_badge.show()
        else:
            self.preview_kind_badge.set_no_show_all(True)
            self.preview_kind_badge.hide()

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
            self._last_settings = st
            self.mon_cfg = dict(st.get("monitors") or wallpaper_options.MONITORS)
            self._preset_paths = set((st.get("presets") or {}).keys())
            self.favorites = set(st.get("favorites") or [])
            self.current_thumbnail.set_from_pixbuf(image)
            if not info:
                self.active_path = ""
                self.current_description.set_text(tr("Default wallpaper", "默认壁纸"))
            else:
                item, _mode = info
                self.active_path = item.get("path", "")
                kinds = {
                    "image": tr("Image", "图片"), "video": tr("Video", "视频"),
                    "scene": tr("Scene", "场景"), "web": tr("Web", "网页"),
                }
                k = kinds.get(item.get("type"), "")
                self.current_description.set_text(f"{item['title']} · {k}" if k else item["title"])
            self.current_description.set_tooltip_text(self.current_description.get_text())
            self._sync_monitor_ui()
            self._update_pause_ui(st)
            if self.loaded and self.selected is None and self.selected_remote is None and self.active_path in self.items:
                entry = self.items[self.active_path]
                if self.matches(entry["list"]):
                    with guarded(self, "_programmatic_select"):
                        self.select(self.list, entry["list"])
            self.render_playlist()

        self.panel.work(read, done, lambda error: self.current_description.set_text(str(error)))

    def _update_active_badges(self) -> None:
        for path, entry in self.items.items():
            mons = self._monitor_labels_for_path(path)
            is_active = bool((self.active_path and path == self.active_path) or mons)
            mon_txt = f" {mons[0]}" if mons else ""
            pill_txt = (tr("⏸ Paused", "⏸ 已暂停") if self.paused else tr("● Playing", "● 播放中")) + mon_txt
            for key in ("active_badge", "list_active_badge"):
                badge = entry.get(key)
                if badge is not None:
                    badge.set_text(pill_txt)
                    ctx = badge.get_style_context()
                    (ctx.add_class if self.paused else ctx.remove_class)("paused")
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
    # View Mode, Sorting, Filtering, Chips, Hidden Banner & Empty State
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
            if self.views.get_visible_child_name() != "empty":
                self.views.set_visible_child_name(mode)
        self.request_thumbnails()

    def _on_sort_changed(self, combo) -> None:
        self.sort_mode = combo.get_active_id() or "title"
        if self.sort_mode == "random":
            self._reshuffle_random()
        if self.loaded and self.catalog.get("items"):
            self._repopulate_items(self.catalog["items"])

    def _reshuffle_random(self) -> None:
        rng = random.Random()
        self._random_order = {it["path"]: rng.random() for it in (self.catalog.get("items") or ())}

    def _toggle_sort_dir(self) -> None:
        if self.sort_mode == "random":
            self._reshuffle_random()
        else:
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

    def _show_non_mature_ratings(self) -> None:
        cur = dict(self.preferences.filters) if getattr(self, "preferences", None) else {}
        cur.update({"everyone": True, "questionable": True, "unrated": True})
        self.filter_sidebar.apply_rating_filter(cur)

    def _show_all_ratings(self) -> None:
        self.filter_sidebar.apply_rating_filter(dict(ALL_RATINGS_TRUE))

    def _refresh_sidebar_counts(self) -> None:
        raw_items = [e["item"] for e in self.items.values()]
        prefs = getattr(self, "preferences", None)
        ratings_map = prefs.ratings if prefs is not None else {}
        pl_paths = {it["path"] for it in getattr(self, "playlist_items", ())}
        self._last_rating_counts = self.filter_sidebar.update_counts(
            raw_items,
            ratings_map=ratings_map,
            favorites=self.favorites,
            capabilities=self.catalog.get("backends") or {},
            preset_paths=self._preset_paths,
            playlist_paths=pl_paths,
        )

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

    def _render_filter_chips_and_banner(self, visible_n: int, total_n: int) -> None:
        chips = self.filter_sidebar.active_chips(self.search.get_text())
        n_chips = len(chips)
        self.filter_toggle_btn.set_label(
            tr(f"☰ Filters ({n_chips})", f"☰ 筛选 ({n_chips})") if n_chips else tr("☰ Filters", "☰ 筛选")
        )

        clear_container(self.chips_box)
        for _cid, kind, label_txt, clear_cb in chips:
            chip = button(f"× {label_txt}", clear_cb)
            style(chip, "wp-filter-chip")
            if kind == "rating":
                style(chip, "rating")
            chip.set_tooltip_text(tr("Click to clear this filter", "点击移除此筛选条件"))
            pack(self.chips_box, chip)
        has_non_rating = any(kind != "rating" for _, kind, _, _ in chips)
        if has_non_rating and len(chips) >= 2:
            clr_all = button(tr("Reset all", "重置全部"), self.filter_sidebar.reset_filters)
            style(clr_all, "small-button")
            pack(self.chips_box, clr_all)
        self.chips_box.show_all()

        # Hidden-wallpapers warning banner when age rating silently conceals items
        prefs = getattr(self, "preferences", None)
        r_filter = prefs.filters if prefs is not None else {}
        rc = self._last_rating_counts
        hidden_by_rating = sum(rc.get(k, 0) for k in ("everyone", "questionable", "mature", "unrated") if not r_filter.get(k))
        if total_n > 0 and hidden_by_rating > 0:
            parts = []
            for k, en, zh in (
                ("everyone", "Everyone", "全年龄"),
                ("questionable", "PG-13", "敏感"),
                ("mature", "Mature", "成人"),
                ("unrated", "Unrated", "未分级"),
            ):
                if not r_filter.get(k) and rc.get(k, 0) > 0:
                    parts.append(f"{tr(en, zh)} {rc[k]}")
            detail = f"（{' · '.join(parts)}）" if parts else ""
            detail_en = f" ({' · '.join(parts)})" if parts else ""
            self.hidden_banner_lbl.set_text(
                tr(f"Hidden {hidden_by_rating} / {total_n} wallpapers by age rating{detail_en}",
                   f"当前年龄分级已隐藏 {hidden_by_rating} / {total_n} 张壁纸{detail}")
            )
            has_hidden_non_mature = (
                (not r_filter.get("questionable") and rc.get("questionable", 0) > 0)
                or (not r_filter.get("unrated") and rc.get("unrated", 0) > 0)
            )
            self.banner_non_mature_btn.set_no_show_all(not has_hidden_non_mature)
            self.banner_non_mature_btn.set_visible(has_hidden_non_mature)
            self.hidden_banner.set_no_show_all(False)
            self.hidden_banner.show_all()
            if not has_hidden_non_mature:
                self.banner_non_mature_btn.hide()
        else:
            self.hidden_banner.set_no_show_all(True)
            self.hidden_banner.hide()

        # Distinct Empty State
        if self.loaded and visible_n == 0:
            clear_container(self.empty_actions_box)
            if total_n == 0:
                self.empty_title_lbl.set_text(tr("Your wallpaper library is empty", "壁纸库为空"))
                self.empty_hint_lbl.set_text(
                    tr("Add a local folder of images/videos or subscribe to wallpapers in Steam Workshop.",
                       "可以添加本地图片或视频目录，或前往 Steam 创意工坊订阅喜欢的壁纸。")
                )
                b1 = pack(self.empty_actions_box, button(tr("Add folder…", "添加壁纸目录…"), lambda: self.choose(True)))
                style(b1, "accent-button")
                b2 = pack(self.empty_actions_box, button(tr("Open Workshop", "打开创意工坊"), lambda: self.set_stage("workshop")))
                style(b2, "small-button")
            else:
                self.empty_title_lbl.set_text(tr("No matching wallpapers", "无匹配筛选结果"))
                self.empty_hint_lbl.set_text(
                    tr(f"All {total_n} installed wallpapers are hidden by active filters or age ratings.",
                       f"全部 {total_n} 张已安装壁纸均被当前筛选条件或年龄分级隐藏。")
                )
                if has_non_rating:
                    b1 = pack(self.empty_actions_box, button(tr("Reset filters", "重置筛选"), self.filter_sidebar.reset_filters))
                    style(b1, "accent-button")
                if hidden_by_rating > 0:
                    b2 = pack(self.empty_actions_box, button(tr("Show all ratings", "显示全部分级"), self._show_all_ratings))
                    style(b2, "small-button" if has_non_rating else "accent-button")
            self.empty_state.show_all()
            self.views.set_visible_child_name("empty")
        else:
            self.views.set_visible_child_name(self.view_mode)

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
        total_n = len(self.items)
        self.lib_count_lbl.set_text(
            tr(f"{visible_n} / {total_n}", f"显示 {visible_n} / {total_n} 张")
        )
        self._render_filter_chips_and_banner(visible_n, total_n)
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
                        scale = min(88 / image.get_width(), 50 / image.get_height())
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

    def _build_item_context_menu(self, item: dict) -> Gtk.Menu:
        """Build complete Wallpaper Engine right-click context menu for an item."""
        menu = Gtk.Menu()
        path = item["path"]
        is_fav = path in self.favorites
        wid = item.get("workshop_id") or sw.workshop_id_from_path(path)

        def add_action(label_txt: str, cb) -> None:
            mi = Gtk.MenuItem(label=label_txt)
            mi.connect("activate", lambda _m, fn=cb: fn())
            menu.append(mi)

        add_action(tr("Apply wallpaper", "应用壁纸"), lambda: self._select_and_apply(path, "live"))
        add_action(tr("Apply as static image", "以静态图应用"), lambda: self._select_and_apply(path, "preview"))
        add_action(
            tr("▶ Resume playback", "▶ 恢复播放") if self.paused else tr("⏸ Pause playback", "⏸ 暂停播放"),
            self.toggle_pause,
        )
        menu.append(Gtk.SeparatorMenuItem())
        add_action(
            tr("☆ Remove from favorites", "☆ 取消收藏") if is_fav else tr("★ Add to favorites", "★ 收藏壁纸"),
            lambda: self._toggle_favorite_path(path),
        )
        add_action(tr("+ Add to playlist", "+ 加入播放列表"), lambda: self.playlist_add(item, auto_save=True))

        # Assign to display ▸ submenu
        mon_mi = Gtk.MenuItem(label=tr("Assign to display", "分配到显示器"))
        sub = Gtk.Menu()
        if self.outputs:
            for o in self.outputs:
                oname = o["name"]
                oi = Gtk.MenuItem(label=f"{oname} ({o['width']}×{o['height']})")
                oi.connect("activate", lambda _m, n=oname, p=path: self.displays_view.assign_path_to_output(n, p, "live"))
                sub.append(oi)
        else:
            none_i = Gtk.MenuItem(label=tr("Open display layout…", "打开多屏布局…"))
            none_i.connect("activate", lambda _m: self.set_stage("displays"))
            sub.append(none_i)
        mon_mi.set_submenu(sub)
        menu.append(mon_mi)

        menu.append(Gtk.SeparatorMenuItem())
        add_action(tr("Open in file manager", "在文件管理器中打开"), lambda: self._open_path_folder(path))
        if wid:
            add_action(tr("Open Workshop page ↗", "打开创意工坊页面 ↗"), lambda: sw.open_in_steam(wid))
            add_action(
                tr("Copy wallpaper ID", "复制壁纸 ID"),
                lambda: self._copy_text(str(wid), tr(f"Copied ID #{wid}.", f"已复制壁纸 ID：{wid}")),
            )
            add_action(
                tr("Copy Workshop link", "复制创意工坊链接"),
                lambda: self._copy_text(f"https://steamcommunity.com/sharedfiles/filedetails/?id={wid}"),
            )
            menu.append(Gtk.SeparatorMenuItem())
            add_action(tr("Unsubscribe (Steam)", "取消订阅 / 移除"), lambda: self._select_and_unsub(path))
        else:
            add_action(
                tr("Copy file path", "复制文件路径"),
                lambda: self._copy_text(path, tr("Copied file path.", "已复制壁纸路径。")),
            )
        menu.show_all()
        return menu

    def _open_item_context_menu(self, item: dict, event) -> bool:
        menu = self._build_item_context_menu(item)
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

    def _copy_text(self, value: str, msg: str | None = None) -> None:
        clip = Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD)
        clip.set_text(value, -1)
        self.notice.set_text(msg or tr("Copied link to clipboard.", "已复制创意工坊链接到剪贴板。"))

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
                self.live_button.set_label(tr("Apply wallpaper", "应用壁纸"))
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
            self.insp_add_pl_btn.set_sensitive(installed and not self.busy)
            self.insp_fav_btn.set_sensitive(installed)
            self._style_fav_button(self.insp_fav_btn, bool(installed and remote["local_path"] in self.favorites))
            self.unsub_btn.set_no_show_all(not subscribed)
            (self.unsub_btn.show if subscribed else self.unsub_btn.hide)()
            self.unsub_btn.set_sensitive(subscribed and not self.busy)
            self.insp_compat_badge.set_no_show_all(True)
            self.insp_compat_badge.hide()
        else:
            kind = item.get("type", "") if item else ""
            can_live = is_item_compatible(item, capabilities) if item else False
            self.live_button.set_label(
                tr("Play Web wallpaper", "播放网页壁纸") if kind == "web" else tr("Apply wallpaper", "应用壁纸")
            )
            self.live_button.set_sensitive(bool(can_live) and not self.busy)
            self.preview_button.set_sensitive(bool(item and (item.get("preview") or kind in ("image", "video"))) and not self.busy)
            self.insp_add_pl_btn.set_sensitive(bool(item) and not self.busy)
            self.insp_fav_btn.set_sensitive(bool(item))
            self._style_fav_button(self.insp_fav_btn, bool(item and item["path"] in self.favorites))
            wid, _ = self._current_workshop_identity()
            self.open_folder_btn.set_sensitive(bool(item))
            self.open_ws_page_btn.set_sensitive(bool(wid))
            self.unsub_btn.set_no_show_all(not wid)
            (self.unsub_btn.show if wid else self.unsub_btn.hide)()
            self.unsub_btn.set_sensitive(bool(wid) and not self.busy)
            if item:
                self.insp_compat_badge.set_text(tr("COMPATIBLE", "兼容就绪") if can_live else tr("NEEDS BACKEND", "缺少后端"))
                ctx = self.insp_compat_badge.get_style_context()
                ctx.remove_class("wp-badge-scene")
                ctx.remove_class("wp-badge-video")
                ctx.add_class("wp-badge-scene" if can_live else "wp-badge-video")
                self.insp_compat_badge.set_no_show_all(False)
                self.insp_compat_badge.show()
            else:
                self.insp_compat_badge.set_no_show_all(True)
                self.insp_compat_badge.hide()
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
        if hasattr(self, "ok_btn"):
            self.ok_btn.set_sensitive(not self.busy)

    def _item_rating_key(self, item: dict) -> str:
        prefs = getattr(self, "preferences", None)
        st = {"ratings": prefs.ratings} if prefs is not None else {}
        return wallpaper_options.rating_info(st, item["path"], item=item).get("rating", "unrated")

    def _sorted_items(self, items: list[dict]) -> list[dict]:
        if self.sort_mode == "newest":
            return sorted(items, key=lambda x: (int(x.get("mtime") or 0), x["title"].casefold()), reverse=not self.sort_desc)
        if self.sort_mode == "size":
            return sorted(items, key=lambda x: (int(x.get("size") or 0), x["title"].casefold()), reverse=not self.sort_desc)
        if self.sort_mode == "type":
            return sorted(items, key=lambda x: (x.get("type", ""), x["title"].casefold()), reverse=self.sort_desc)
        if self.sort_mode == "favorite":
            return sorted(items, key=lambda x: (0 if x["path"] in self.favorites else 1, x["title"].casefold()), reverse=self.sort_desc)
        if self.sort_mode == "rating":
            return sorted(items, key=lambda x: (_RATING_ORDER.get(self._item_rating_key(x), 9), x["title"].casefold()), reverse=self.sort_desc)
        if self.sort_mode == "random":
            return sorted(items, key=lambda x: self._random_order.get(x["path"], 0.5))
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
        self._refresh_sidebar_counts()
        self._update_active_badges()
        self.set_view(self.view_mode)
        with guarded(self, "_programmatic_select"):
            if selected in self.items:
                self.list.select_row(self.items[selected]["list"])
            elif self.active_path and self.active_path in self.items and self.matches(self.items[self.active_path]["list"]):
                self.list.select_row(self.items[self.active_path]["list"])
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
            if self.sort_mode == "random":
                self._reshuffle_random()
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

    def _item_tooltip(self, item: dict, rating_key: str) -> str:
        kinds = {"image": tr("Image", "图片"), "video": tr("Video", "视频"), "scene": tr("Scene", "场景"), "web": tr("Web", "网页")}
        rmap = {"everyone": tr("Everyone", "全年龄"), "questionable": tr("PG-13", "敏感"), "mature": tr("Mature 18+", "成人 18+"), "unrated": tr("Unrated", "未分级")}
        meta = [kinds.get(item.get("type"), item.get("type", ""))]
        if item.get("resolution") and item["resolution"] != "other":
            meta.append(item["resolution"].upper())
        if item.get("size"):
            meta.append(sw.format_size(item["size"]))
        meta.append(rmap.get(rating_key, ""))
        if item.get("workshop_id"):
            meta.append(f"#{item['workshop_id']}")
        lines = [item["title"], " · ".join(m for m in meta if m)]
        if item.get("tags"):
            lines.append(" ".join(f"#{t}" for t in item["tags"][:6]))
        return "\n".join(lines)

    def _build_list_row(self, item: dict, search_str: str, k_txt: str, k_cls: str, rating_key: str, tip: str):
        row = Gtk.ListBoxRow()
        row.item = item
        row.search_text = search_str
        path = item["path"]
        content = Gtk.Box(spacing=8)
        content.set_margin_top(2)
        content.set_margin_bottom(2)
        list_image = pack(content, Gtk.Image())
        list_image.set_size_request(88, 50)

        list_fav_btn = pack(content, button("★" if path in self.favorites else "☆", lambda p=path: self._toggle_favorite_path(p)))
        list_fav_btn.set_valign(Gtk.Align.CENTER)
        style(list_fav_btn, "wp-fav-btn")
        if path in self.favorites:
            style(list_fav_btn, "favorited")

        text_col = pack(content, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2), True)
        text_col.set_valign(Gtk.Align.CENTER)
        lbl = pack(text_col, Gtk.Label(label=item["title"], xalign=0))
        lbl.set_ellipsize(Pango.EllipsizeMode.END)
        lbl.set_max_width_chars(34)
        style(lbl, "wp-card-title")
        sub_parts = []
        if item.get("resolution") and item["resolution"] != "other":
            sub_parts.append(item["resolution"].upper())
        if item.get("size"):
            sub_parts.append(sw.format_size(item["size"]))
        if rating_key in ("questionable", "mature", "unrated"):
            sub_parts.append({"questionable": "PG-13", "mature": "18+", "unrated": tr("Unrated", "未分级")}[rating_key])
        if item.get("tags"):
            sub_parts.append(", ".join(item["tags"][:3]))
        sub_lbl = pack(text_col, Gtk.Label(label=" · ".join(sub_parts), xalign=0))
        sub_lbl.set_ellipsize(Pango.EllipsizeMode.END)
        sub_lbl.set_max_width_chars(38)
        style(sub_lbl, "wp-card-meta")

        list_active_badge = pack(content, Gtk.Label(label=tr("● Playing", "● 播放中")))
        style(list_active_badge, "wp-playing-pill")
        list_active_badge.set_valign(Gtk.Align.CENTER)
        list_active_badge.set_no_show_all(True)
        list_active_badge.hide()

        list_badge = pack(content, Gtk.Label(label=k_txt))
        style(list_badge, "wp-badge")
        style(list_badge, k_cls)
        list_badge.set_valign(Gtk.Align.CENTER)
        row.add(content)
        row.set_tooltip_text(tip)
        row.connect("button-press-event", lambda _w, ev, it=item: self._open_item_context_menu(it, ev) if ev.button == 3 else False)
        return row, list_image, lbl, list_active_badge, list_fav_btn

    def _build_grid_tile(self, item: dict, search_str: str, k_txt: str, k_cls: str, cw: int, ch: int, rating_key: str, tip: str):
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

        # Top-right: optional rating pill + type badge
        tr_box = Gtk.Box(spacing=3)
        tr_box.set_halign(Gtk.Align.END)
        tr_box.set_valign(Gtk.Align.START)
        tr_box.set_margin_top(4)
        tr_box.set_margin_end(4)
        if rating_key in ("questionable", "mature"):
            rp = Gtk.Label(label="18+" if rating_key == "mature" else "PG-13")
            style(rp, "wp-rating-pill")
            if rating_key == "mature":
                style(rp, "mature")
            pack(tr_box, rp)
        badge = Gtk.Label(label=k_txt)
        style(badge, "wp-badge")
        style(badge, k_cls)
        pack(tr_box, badge)
        overlay.add_overlay(tr_box)

        # Bottom gradient title bar + playing/paused pill
        bottom_col = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
        bottom_col.set_halign(Gtk.Align.FILL)
        bottom_col.set_valign(Gtk.Align.END)
        active_badge = Gtk.Label(label=tr("● Playing", "● 播放中"))
        style(active_badge, "wp-playing-pill")
        active_badge.set_halign(Gtk.Align.START)
        active_badge.set_margin_start(4)
        is_active = bool(self.active_path and path == self.active_path)
        active_badge.set_no_show_all(not is_active)
        if not is_active:
            active_badge.hide()
        pack(bottom_col, active_badge)

        title_strip = Gtk.Box(spacing=4)
        style(title_strip, "wp-cover-titlebar")
        title = pack(title_strip, Gtk.Label(label=item["title"], xalign=0), True)
        title.set_ellipsize(Pango.EllipsizeMode.END)
        title.set_max_width_chars(19)
        style(title, "wp-cover-title")
        pack(bottom_col, title_strip)
        overlay.add_overlay(bottom_col)

        ev_box.add(overlay)
        child.add(ev_box)
        child.set_tooltip_text(tip)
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
        author_str = str(item.get("author") or item.get("creator") or "")
        search_str = f"{item['title']} {item['type']} {tags_str} {author_str} {item.get('workshop_id', '')}".casefold()
        k_txt, k_cls = _kind_badge(item["type"])
        rating_key = self._item_rating_key(item)
        tip = self._item_tooltip(item, rating_key)

        row, list_image, lbl, list_active_badge, list_fav_btn = self._build_list_row(
            item, search_str, k_txt, k_cls, rating_key, tip,
        )
        self.list.add(row)
        child, grid_image, title, active_badge, fav_btn = self._build_grid_tile(
            item, search_str, k_txt, k_cls, cw, ch, rating_key, tip,
        )
        self.grid.add(child)

        self.items[path] = dict(
            item=item, list=row, grid=child, list_image=list_image,
            grid_image=grid_image, list_label=lbl, grid_label=title,
            active_badge=active_badge, list_active_badge=list_active_badge,
            fav_btn=fav_btn, list_fav_btn=list_fav_btn,
            loaded=False, queued=False, generating=False,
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
        self._update_preview_overlay()
        if not row:
            self._selected_preview_pending = False
            self.description.set_text(tr("Select a wallpaper to preview", "点击左侧壁纸查看预览与属性"))
            self.inspector_meta.set_text("")
            self.inspector_panel.clear()
            self.comments_panel.clear_for_local()
            if getattr(self, "preferences", None):
                self.preferences.update_rating(None)
            return
        item = row.item
        if getattr(self, "preferences", None):
            self.preferences.update_rating(item)
            self.preferences.update_notice()
        kinds = {"image": tr("Image", "图片"), "video": tr("Video", "视频"),
                 "scene": tr("Scene", "场景"), "web": tr("Web", "网页")}
        self.description.set_text(item["title"])
        wid = item.get("workshop_id") or sw.workshop_id_from_path(item["path"])
        meta = [kinds.get(item.get("type"), tr("Static", "静态"))]
        if item.get("resolution") and item["resolution"] != "other":
            meta.append(item["resolution"].upper())
        if item.get("size"):
            meta.append(sw.format_size(item["size"]))
        if getattr(self, "preferences", None):
            r_info = wallpaper_options.rating_info(
                {"ratings": self.preferences.ratings, "rating_filter": self.preferences.filters},
                item["path"],
                item=item,
            )
            r_map = {
                "everyone": tr("Everyone", "全年龄"),
                "questionable": "PG-13",
                "mature": tr("Mature 18+", "成人 18+"),
                "unrated": tr("Unrated", "未分级"),
            }
            meta.append(r_map.get(r_info.get("rating"), ""))
        if item.get("author"):
            meta.append(str(item["author"]))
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
        self._update_preview_overlay()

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
