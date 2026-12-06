"""Ctrl+K global search overlay for pages, settings, and quick actions."""
from __future__ import annotations

import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk, GLib, Gtk, Pango

from _ui_runtime import safe_source_remove, widget_alive
from control_widgets import icon, pack, status_badge, style
from i18n import tr
from navigation_catalog import GROUP_LABELS, PAGES, QUICK_ACTIONS, SETTING_INDEX


class CommandPalette(Gtk.EventBox):
    """Floating search overlay indexing pages, settings, and quick actions."""

    def __init__(self, panel):
        super().__init__()
        self.panel = panel
        self._focus_idle: int | None = None
        self._cached_query: str | None = None
        self._cached_terms: tuple[str, ...] = ()
        style(self, "command-palette-scrim")
        self.set_visible_window(True)
        self.set_above_child(False)
        self.set_no_show_all(True)
        self.connect("button-press-event", self._on_scrim_click)
        self.connect("destroy", self._on_destroy)

        outer = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        outer.set_halign(Gtk.Align.CENTER)
        outer.set_valign(Gtk.Align.START)
        outer.set_margin_top(68)
        self.add(outer)

        card = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10), "command-palette-box")
        panel_w = int(getattr(panel, "panel_width", 648) or 648)
        card.set_size_request(min(600, max(320, panel_w - 48)), -1)
        self._card = card
        outer.pack_start(card, False, False, 0)

        top = pack(card, Gtk.Box(spacing=8))
        self.entry = pack(top, Gtk.SearchEntry(), True)
        page_count = len(PAGES)
        self.entry.set_placeholder_text(
            tr(f"Search {page_count} pages, settings, or quick actions… (Ctrl+K)",
               f"搜索 {page_count} 个页面、设置项或快捷操作…（Ctrl+K）")
        )
        self.entry.connect("search-changed", self._filter)
        self.entry.connect("activate", self._activate_selected)
        self.entry.connect("key-press-event", self._on_entry_key)
        close_btn = style(Gtk.Button(label="×"), "close-button")
        close_btn.set_tooltip_text(tr("Close (Esc)", "关闭（Esc）"))
        close_btn.connect("clicked", lambda _: self.close())
        pack(top, close_btn)

        scroll = Gtk.ScrolledWindow()
        scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        scroll.set_shadow_type(Gtk.ShadowType.NONE)
        scroll.set_min_content_height(140)
        scroll.set_max_content_height(460)
        self.scroll = scroll
        self.list = Gtk.ListBox()
        self.list.set_selection_mode(Gtk.SelectionMode.SINGLE)
        self.list.set_activate_on_single_click(True)
        self.list.connect("row-activated", self._on_row_activated)
        scroll.add(self.list)
        pack(card, scroll, True)

        self.empty_label = style(
            Gtk.Label(label=tr("No matching pages, settings, or actions", "没有匹配的页面、设置项或快捷操作")),
            "command-palette-empty",
        )
        self.empty_label.set_no_show_all(True)
        self.empty_label.hide()
        pack(card, self.empty_label)

        self.hint = pack(card, Gtk.Label(
            label=tr("↑↓ / Ctrl+N/P Navigate · PageUp/Down Jump · Enter Open/Run · Esc Close",
                     "↑↓ / Ctrl+N/P 选择 · PageUp/Down 翻页 · Enter 打开或执行 · Esc 关闭"),
            xalign=0,
        ))
        style(self.hint, "hint")

        self._items = self._build_catalog()
        self._rows: list[Gtk.ListBoxRow] = []
        self._populate()

    def _build_catalog(self) -> list[dict]:
        items = []
        page_titles = {k: tr(en, zh) for k, en, zh, *_ in PAGES}
        page_icons = {k: glyph for k, _en, _zh, glyph, *_ in PAGES}
        for action_id, en, zh, glyph, keywords in QUICK_ACTIONS:
            items.append({
                "kind": "action",
                "action_id": action_id,
                "title": tr(en, zh),
                "badge": tr("Action", "快捷动作"),
                "icon": glyph,
                "page": None,
                "subtab": None,
                "search": " ".join((action_id, en, zh, keywords)).casefold(),
            })
        for key, en, zh, glyph, group, keywords in PAGES:
            g_en, g_zh = GROUP_LABELS.get(group, (group, group))
            items.append({
                "kind": "page",
                "title": tr(en, zh),
                "badge": tr(g_en, g_zh),
                "icon": glyph,
                "page": key,
                "subtab": None,
                "search": " ".join((key, en, zh, g_en, g_zh, keywords)).casefold(),
            })
        for en, zh, page_key, subtab, keywords in SETTING_INDEX:
            items.append({
                "kind": "setting",
                "title": tr(en, zh),
                "badge": page_titles.get(page_key, page_key),
                "icon": page_icons.get(page_key, "preferences-system-symbolic"),
                "page": page_key,
                "subtab": subtab,
                "search": " ".join((en, zh, page_key, str(subtab or ""), keywords)).casefold(),
            })
        return items

    def _populate(self):
        for child in self.list.get_children():
            child.destroy()
        self._rows = []
        for item in self._items:
            row = Gtk.ListBoxRow()
            row._item = item
            box = Gtk.Box(spacing=10)
            box.set_margin_top(4)
            box.set_margin_bottom(4)
            box.set_margin_start(6)
            box.set_margin_end(6)
            pack(box, icon(item["icon"], 16))
            title_lbl = Gtk.Label(label=item["title"], xalign=0)
            title_lbl.set_ellipsize(Pango.EllipsizeMode.END)
            pack(box, title_lbl, True)
            badge_kind = "ok" if item["kind"] == "action" else ("info" if item["kind"] == "page" else "")
            pack(box, status_badge(item["badge"], badge_kind))
            row.add(box)
            self.list.add(row)
            self._rows.append(row)
        self.list.show_all()
        self.list.set_filter_func(self._matches)

    def _query_terms(self) -> tuple[str, ...]:
        raw = self.entry.get_text()
        if raw != self._cached_query:
            self._cached_query = raw
            self._cached_terms = tuple(raw.strip().casefold().split())
        return self._cached_terms

    def _matches(self, row: Gtk.ListBoxRow) -> bool:
        terms = self._query_terms()
        if not terms:
            return row._item["kind"] in ("page", "action")
        hay = row._item["search"]
        return all(t in hay for t in terms)

    def _filter(self, *_) -> None:
        self._query_terms()
        self.list.invalidate_filter()
        first_match = next((row for row in self._rows if self._matches(row)), None)
        if first_match is not None:
            self.list.select_row(first_match)
            self.empty_label.hide()
        else:
            self.list.unselect_all()
            self.empty_label.show()

    def _on_scrim_click(self, _widget, event):
        alloc = self._card.get_allocation()
        if not (alloc.x <= event.x <= alloc.x + alloc.width and alloc.y <= event.y <= alloc.y + alloc.height):
            self.close()
            return True
        return False

    def _reveal_row(self, row: Gtk.ListBoxRow | None):
        if row is None or getattr(self, "scroll", None) is None:
            return
        adj = self.scroll.get_vadjustment()
        alloc = row.get_allocation()
        if adj is not None and alloc.height > 0 and adj.get_page_size() > 0:
            adj.clamp_page(alloc.y, alloc.y + alloc.height)

    def _move_selection(self, step: int, *, absolute: int | None = None):
        visible = [r for r in self._rows if self._matches(r)]
        if not visible:
            return
        if absolute is not None:
            target = visible[max(0, min(len(visible) - 1, absolute))]
        else:
            current = self.list.get_selected_row()
            idx = visible.index(current) if current in visible else -1
            target = visible[(idx + step) % len(visible)]
        self.list.select_row(target)
        self._reveal_row(target)

    def _on_entry_key(self, _entry, event):
        ctrl = bool(event.state & Gdk.ModifierType.CONTROL_MASK)
        if event.keyval == Gdk.KEY_Escape:
            self.close()
            return True
        if event.keyval in (Gdk.KEY_Down, Gdk.KEY_KP_Down) or (ctrl and event.keyval in (Gdk.KEY_n, Gdk.KEY_N)):
            self._move_selection(1)
            return True
        if event.keyval in (Gdk.KEY_Up, Gdk.KEY_KP_Up) or (ctrl and event.keyval in (Gdk.KEY_p, Gdk.KEY_P)):
            self._move_selection(-1)
            return True
        if event.keyval in (Gdk.KEY_Page_Down, Gdk.KEY_KP_Page_Down):
            self._move_selection(6)
            return True
        if event.keyval in (Gdk.KEY_Page_Up, Gdk.KEY_KP_Page_Up):
            self._move_selection(-6)
            return True
        if (ctrl or not self.entry.get_text()) and event.keyval in (Gdk.KEY_Home, Gdk.KEY_KP_Home):
            self._move_selection(0, absolute=0)
            return True
        if (ctrl or not self.entry.get_text()) and event.keyval in (Gdk.KEY_End, Gdk.KEY_KP_End):
            self._move_selection(0, absolute=10**6)
            return True
        return False

    def _activate_selected(self, *_):
        row = self.list.get_selected_row()
        if row is None or not self._matches(row):
            row = next((r for r in self._rows if self._matches(r)), None)
        if row is not None:
            self._jump(row._item)

    def _on_row_activated(self, _list, row):
        if row is not None:
            self._jump(row._item)

    def _jump(self, item: dict):
        self.close()
        if item["kind"] == "action":
            if hasattr(self.panel, "execute_palette_action"):
                self.panel.execute_palette_action(item["action_id"])
            return
        self.panel.select_control_tab(item["page"], subtab=item.get("subtab"))

    def _cancel_focus_idle(self) -> None:
        if self._focus_idle is not None:
            safe_source_remove(self._focus_idle)
            self._focus_idle = None

    def _on_destroy(self, *_args) -> None:
        self._cancel_focus_idle()

    def _focus_entry(self) -> bool:
        self._focus_idle = None
        if widget_alive(self) and self.get_visible() and widget_alive(self.entry):
            self.entry.grab_focus()
        return GLib.SOURCE_REMOVE

    def open(self) -> None:
        self.entry.set_text("")
        self._filter()
        self.set_no_show_all(False)
        self.show_all()
        self.set_no_show_all(True)
        self._cancel_focus_idle()
        self._focus_idle = GLib.idle_add(self._focus_entry)

    def close(self) -> None:
        self._cancel_focus_idle()
        self.hide()

    def is_open(self) -> bool:
        return self.get_visible()
