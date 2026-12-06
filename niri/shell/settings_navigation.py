"""Searchable 8-group navigation sidebar with per-category artwork preview."""
from __future__ import annotations

import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk, GLib, Gtk, Pango

from _ui_runtime import safe_source_remove
from control_widgets import icon, pack, style
import domain_art
from drafting_widgets import PlateWidget
from i18n import tr
from navigation_catalog import GROUP_LABELS, PAGES, PAGE_KEYS, SETTING_INDEX  # re-exported API


class SettingsNavigation(Gtk.Box):
    def __init__(self, panel):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self.panel = panel
        self.rows = {}
        self.dep_badges: dict[str, Gtk.Label] = {}
        self.group_first_keys = []
        self.syncing = False
        self._reveal_source = None
        self._reveal_pending = False
        self._disposed = False
        self._active_page = "quick"
        self._active_domain = None
        self._skin = None
        self._cached_query: str | None = None
        self._cached_terms: tuple[str, ...] = ()
        style(self, "settings-sidebar")
        self.set_size_request(236, -1)
        self.set_hexpand(False)
        self.set_halign(Gtk.Align.START)

        search_row = pack(self, Gtk.Box(spacing=5))
        self.search = Gtk.SearchEntry()
        self.search.set_placeholder_text(tr("Search pages & settings…", "搜索页面与设置项…"))
        self.search.set_tooltip_text(tr("Filter pages & settings · / or Ctrl+F · Ctrl+K Global Search",
                                        "筛选页面与设置项 · / 或 Ctrl+F · Ctrl+K 全局搜索"))
        pack(search_row, self.search, True)

        self.list = Gtk.ListBox()
        self.list.set_selection_mode(Gtk.SelectionMode.SINGLE)
        style(self.list, "settings-navigation")
        scroll = Gtk.ScrolledWindow()
        scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        scroll.set_overlay_scrolling(False)
        scroll.set_shadow_type(Gtk.ShadowType.NONE)
        scroll.add(self.list)
        self.scroll = scroll
        pack(self, scroll, True)

        # Enrich each page's search index with all setting-level keywords targeting it.
        extra_keywords: dict[str, list[str]] = {}
        for en, zh, page_key, subtab, kw in SETTING_INDEX:
            extra_keywords.setdefault(page_key, []).append(" ".join((en, zh, str(subtab or ""), kw)))

        previous = None
        group_idx = 0
        for key, english, chinese, glyph, group, keywords in PAGES:
            if group != previous:
                group_idx += 1
                self.group_first_keys.append(key)
                heading = Gtk.ListBoxRow()
                heading.is_header = True
                style(heading, "nav-group-row")
                heading.set_selectable(False)
                heading.set_activatable(False)
                english_group, chinese_group = GROUP_LABELS.get(group, (group, group))
                group_label = Gtk.Label(label=f"{group_idx:02d} · " + tr(english_group, chinese_group), xalign=0)
                group_label.get_style_context().add_class("nav-group")
                heading.add(group_label)
                self.list.add(heading)
                previous = group
            row = Gtk.ListBoxRow()
            row.key = key
            row.search_text = " ".join((key, english, chinese, keywords, *extra_keywords.get(key, ()))).casefold()
            row.group = group
            content = Gtk.Box(spacing=8)
            pack(content, icon(glyph, 16))
            lbl = Gtk.Label(label=tr(english, chinese), xalign=0)
            lbl.set_ellipsize(Pango.EllipsizeMode.END)
            lbl.set_max_width_chars(18)
            pack(content, lbl, True)

            row.add(content)
            row.set_tooltip_text(tr(english, chinese))
            self.rows[key] = row
            self.list.add(row)
            previous = group

        self.empty = Gtk.Label(label=tr("No matching settings", "没有匹配的设置"))
        self.empty.set_line_wrap(True)
        self.empty.set_no_show_all(True)
        pack(self, self.empty)

        # Bottom Cairo domain plate (236x292 target on full-size windows; compact on short test windows)
        avail_h = getattr(panel, "available_height", 0)
        plate_h = 256 if avail_h >= 740 else 204
        self.plate = PlateWidget(width=208, height=plate_h)
        self.mascot_box = self.plate  # Backward-compatible attribute for narrow-window hide
        self.update_plate("quick", force=True)
        pack(self, self.plate)

        self.list.set_filter_func(self.matches)
        self.search.connect("search-changed", self.filter)
        self.search.connect("activate", self.search_activate)
        self.search.connect("stop-search", lambda _: self.search.set_text(""))
        self.search.connect("key-press-event", self._on_search_key)
        self.list.connect("row-selected", self.selected)
        self.list.connect("key-press-event", self._on_list_key)
        self.list.connect("size-allocate", self._on_list_allocate)
        self.connect("destroy", self.dispose)

    def refresh_dep_badges(self, *, installed_pkgs: set[str] | None = None):
        """Sidebar stays clean & uncluttered; missing software is prompted inline per feature card."""
        return None

    def update_plate(self, page_key: str, *, force: bool = False):
        """Swap the bottom category artwork card whenever the active group changes."""
        self._active_page = page_key
        g_idx, domain, g_en, g_zh = domain_art.group_meta(page_key)
        if not force and domain == self._active_domain:
            return
        self._active_domain = domain
        path = domain_art.card_for(page_key, self._skin)
        caption = tr(g_en, g_zh)
        self.plate.set_image(path, caption, f"{g_idx:02d}")

    def refresh_mascot(self, skin: str | None = None):
        """Update Overview sidebar artwork when the user changes artwork style."""
        self._skin = skin
        self.update_plate(self._active_page, force=True)

    def _on_search_key(self, _entry, event):
        if event.keyval in (Gdk.KEY_Down, Gdk.KEY_KP_Down):
            target = self.rows.get(self.panel.control_stack.get_visible_child_name())
            if target is None or not self.matches(target):
                target = next((row for row in self.rows.values() if self.matches(row)), None)
            if target is not None:
                self.panel.select_control_tab(target.key, focus=True)
            return True
        return False

    def _visible_rows(self):
        return [row for row in self.rows.values() if self.matches(row)]

    def _on_list_key(self, _list, event):
        if event.keyval in (Gdk.KEY_Right, Gdk.KEY_Return, Gdk.KEY_KP_Enter):
            stack = getattr(self.panel, "control_stack", None)
            visible = stack.get_visible_child() if stack is not None else None
            if visible is not None:
                visible.child_focus(Gtk.DirectionType.TAB_FORWARD)
                return True
        if event.keyval in (Gdk.KEY_Home, Gdk.KEY_KP_Home):
            rows = self._visible_rows()
            if rows:
                self.panel.select_control_tab(rows[0].key, focus=True)
            return True
        if event.keyval in (Gdk.KEY_End, Gdk.KEY_KP_End):
            rows = self._visible_rows()
            if rows:
                self.panel.select_control_tab(rows[-1].key, focus=True)
            return True
        if event.keyval in (Gdk.KEY_Page_Up, Gdk.KEY_KP_Page_Up, Gdk.KEY_Page_Down, Gdk.KEY_KP_Page_Down):
            rows = self._visible_rows()
            if rows:
                cur = self.list.get_selected_row()
                idx = rows.index(cur) if cur in rows else 0
                step = -5 if event.keyval in (Gdk.KEY_Page_Up, Gdk.KEY_KP_Page_Up) else 5
                target = rows[max(0, min(len(rows) - 1, idx + step))]
                self.panel.select_control_tab(target.key, focus=True)
            return True
        return False

    def _query_terms(self) -> tuple[str, ...]:
        raw = self.search.get_text()
        if raw != self._cached_query:
            self._cached_query = raw
            self._cached_terms = tuple(raw.casefold().split())
        return self._cached_terms

    def matches(self, row) -> bool:
        terms = self._query_terms()
        if getattr(row, "is_header", False):
            return not terms
        return all(term in row.search_text for term in terms)

    def filter(self, *_):
        self._query_terms()
        self.list.invalidate_filter()
        self.empty.set_visible(not any(self.matches(row) for row in self.rows.values()))

    def search_activate(self, *_):
        target = next((row for row in self.rows.values() if self.matches(row)), None)
        if target:
            self.panel.select_control_tab(target.key, focus=True)

    def selected(self, _list, row):
        if row and not self.syncing and not getattr(row, "is_header", False):
            self.panel.select_control_tab(row.key)

    def select(self, key, focus=False):
        row = self.rows.get(key)
        if row is None:
            return
        if not self.matches(row):
            self.search.set_text("")
            self.filter()
        self.syncing = True
        self.list.select_row(row)
        self.syncing = False
        self.update_plate(key)
        self._reveal_pending = True
        self.schedule_reveal()
        if focus:
            row.grab_focus()
        else:
            toplevel = self.get_toplevel()
            current_focus = toplevel.get_focus() if isinstance(toplevel, Gtk.Window) else None
            if isinstance(current_focus, Gtk.ListBoxRow) and current_focus.get_parent() is self.list and current_focus is not row:
                row.grab_focus()

    def _on_list_allocate(self, *_):
        if self._reveal_pending:
            self.schedule_reveal()

    def schedule_reveal(self):
        if not self._disposed and self._reveal_source is None:
            self._reveal_source = GLib.idle_add(self.reveal_selected)

    def reveal_selected(self):
        self._reveal_source = None
        if self._disposed:
            return GLib.SOURCE_REMOVE
        row = self.list.get_selected_row()
        if row is None:
            self._reveal_pending = False
            return GLib.SOURCE_REMOVE
        adjustment = self.scroll.get_vadjustment()
        allocation = row.get_allocation()
        if row.get_mapped() and allocation.height > 0 and adjustment.get_page_size() > 0:
            adjustment.clamp_page(allocation.y, allocation.y + allocation.height)
            self._reveal_pending = False
        return GLib.SOURCE_REMOVE

    def dispose(self, *_):
        self._disposed = True
        self._reveal_pending = False
        if self._reveal_source is not None:
            safe_source_remove(self._reveal_source)
            self._reveal_source = None

    def focus_current(self):
        self.select(self.panel.control_stack.get_visible_child_name(), focus=True)
