"""System & Niri Configuration File Control Page.

Bidirectional config hub (§3.6):
- ``open_config(panel, spec_id, line=..., key=..., show_diff=..., proposed_text=...)``
  jumps directly from any card's provenance strip or structured editor with
  line highlighting and a ``← Back`` breadcrumb.
- Left inventory displays live sync chips and clickable backlinks ("Bound by: ...").
- Every save routes through ``DiffSheet`` (side-by-side disk vs buffer diff,
  concurrent disk-change warning, validate, and Polkit badge).
"""
from __future__ import annotations

import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
gi.require_version("Pango", "1.0")
from gi.repository import Gdk, GLib, Gtk, Pango

from _panel_configs_diff import DiffSheet
from _panel_runtime import (
    AsyncGate,
    TimerBag,
    clear_container,
    guarded,
    set_badge,
    set_widgets_sensitive,
    widget_alive,
)
import config_files_backend as cfg_backend
from control_widgets import pack, status_badge, style, wrap_label
from i18n import tr
import live_probe
import navigation_catalog as nav_cat
from omni_ui import LIVE, SubtabBar, _sync_chip_label, bento_card


def _page_title(page_key: str | None) -> str:
    if not page_key:
        return ""
    for item in nav_cat.PAGES:
        if item[0] == page_key:
            return tr(item[1], item[2])
    return page_key


def open_config(
    panel,
    spec_id: str,
    *,
    line: int | None = None,
    key: str | None = None,
    show_diff: bool = False,
    proposed_text: str | None = None,
) -> bool:
    """Navigate Control Center to ``configs``, select ``spec_id``, highlight line or open DiffSheet."""
    spec = cfg_backend.SPEC_MAP.get(spec_id)
    if spec is None or panel is None:
        return False

    origin_label = ""
    stack = getattr(panel, "control_stack", None)
    if stack is not None and hasattr(stack, "get_visible_child_name"):
        cur_tab = stack.get_visible_child_name()
        if cur_tab and cur_tab != "configs":
            origin_label = _page_title(cur_tab)

    if hasattr(panel, "select_control_tab"):
        panel.select_control_tab("configs", subtab=spec.scope)

    page_host = getattr(panel, "page_host", None)
    entry = page_host.entries.get("configs") if page_host is not None else None
    page = entry.content if entry is not None else None
    if page is not None and hasattr(page, "select_config"):
        page.select_config(
            spec_id,
            line=line,
            key=key,
            show_diff=show_diff,
            proposed_text=proposed_text,
            back_label=origin_label,
        )
        return True
    return False


class ConfigsPage(Gtk.Box):
    SUBTABS = (
        ("niri", "Niri Modules (KDL)", "Niri 模块配置"),
        ("desktop", "Desktop & Session", "桌面组件配置"),
        ("system", "Arch System (/etc)", "Arch 系统底层"),
    )

    def __init__(self, panel):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self.panel = panel
        self._current_scope = "niri"
        self._current_id: str | None = None
        self._saved_text = ""
        self._loaded_hash: str | None = None
        self._loaded_mtime_ns: int | None = None
        self._guard = False
        self._items_by_id: dict[str, dict] = {}
        self._rows_by_id: dict[str, Gtk.ListBoxRow] = {}
        self._sync_chips_by_id: dict[str, Gtk.Label] = {}
        self._timers = TimerBag(getattr(panel, "pending", None))
        self._chips_gate = AsyncGate()
        self._validate_gate = AsyncGate()
        self._save_busy = False
        self._undo_busy = False
        self._reload_busy = False
        self.connect("destroy", lambda *_: self.suspend())

        top_bar = pack(self, Gtk.Box(spacing=8))
        self.back_btn = style(Gtk.Button(label=tr("← Back", "← 返回来源页")), "small-button")
        self.back_btn.set_no_show_all(True)
        self.back_btn.hide()
        self.back_btn.connect("clicked", lambda _: self._go_back())
        pack(top_bar, self.back_btn)

        self.subtabs = SubtabBar(self.SUBTABS, self._on_scope_changed)
        pack(top_bar, self.subtabs, True)

        # Split layout: Left categorized config file list | Right live validated code editor + DiffSheet
        split = pack(self, Gtk.Box(spacing=12), True)

        left_card = bento_card(
            tr("CONFIG INVENTORY", "配置文件列表"),
            tr("Click any file to inspect, validate, diff, edit & hot-reload", "点击文件即可检视、对比差异、校验保存并热重载"),
            icon_name="document-properties-symbolic", live=True,
        )
        left_card.set_size_request(330, -1)
        self.search_entry = Gtk.SearchEntry()
        self.search_entry.set_placeholder_text(tr("Filter config files…", "筛选配置文件名或路径…"))
        self.search_entry.connect("search-changed", lambda _: self.file_list.invalidate_filter())
        pack(left_card, self.search_entry)

        self.file_list = style(Gtk.ListBox(), "config-file-list")
        self.file_list.set_selection_mode(Gtk.SelectionMode.SINGLE)
        self.file_list.set_filter_func(self._filter_row)
        self.file_list.connect("row-selected", self._on_file_selected)

        list_scroll = Gtk.ScrolledWindow()
        list_scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        list_scroll.set_shadow_type(Gtk.ShadowType.NONE)
        list_scroll.set_min_content_height(460)
        list_scroll.add(self.file_list)
        pack(left_card, list_scroll, True)
        pack(split, left_card, False)

        # Right column: Live Editor, DiffSheet & Validation Toolbar
        self.access_badge = status_badge(tr("Editable", "可编辑"), "ok")
        self.valid_badge = status_badge(tr("Ready", "就绪"), "info")
        hdr_extra = Gtk.Box(spacing=6)
        pack(hdr_extra, self.access_badge)
        pack(hdr_extra, self.valid_badge)

        right_card = bento_card(
            tr("LIVE CONFIGURATION EDITOR", "配置文件编辑器与实时语法校验"),
            tr("Reviews side-by-side diff before saving, keeps backups, and reloads live",
               "保存前先审阅差异，强制语法校验，自动留存备份并支持一键撤销"),
            icon_name="accessories-text-editor-symbolic", header_extra=hdr_extra,
        )

        self.path_label = pack(right_card, wrap_label("", "config-path-pill"))
        self.desc_label = pack(right_card, wrap_label("", "hint"))
        self.backlinks_box = pack(right_card, Gtk.Box(spacing=6))

        toolbar = pack(right_card, Gtk.Box(spacing=8))
        self.validate_btn = style(Gtk.Button(label=tr("Validate", "校验语法")), "small-button")
        self.validate_btn.connect("clicked", lambda _: self._validate_now())
        pack(toolbar, self.validate_btn)

        self.save_btn = style(Gtk.Button(label=tr("Review & Save", "对比并保存")), "accent-button")
        self.save_btn.get_style_context().add_class("small-button")
        self.save_btn.connect("clicked", lambda _: self._open_diff_for_current())
        pack(toolbar, self.save_btn)

        self.undo_btn = style(Gtk.Button(label=tr("Undo Backup", "撤销备份")), "small-button")
        self.undo_btn.connect("clicked", lambda _: self._undo_now())
        pack(toolbar, self.undo_btn)

        self.reload_btn = style(Gtk.Button(label=tr("Reload", "热重载")), "small-button")
        self.reload_btn.connect("clicked", lambda _: self._reload_now())
        pack(toolbar, self.reload_btn)

        self.ext_btn = style(Gtk.Button(label=tr("Open External", "外部编辑")), "flat")
        self.ext_btn.connect("clicked", lambda _: self._open_external())
        pack(toolbar, self.ext_btn)

        defaults_jump = style(Gtk.Button(label=tr("↺ Defaults", "↺ 恢复默认")), "flat")
        defaults_jump.connect("clicked", lambda _: self.panel.select_control_tab("backup", subtab="recovery"))
        pack(toolbar, defaults_jump)

        self.diff_sheet = DiffSheet(
            on_cancel=self._close_diff_sheet,
            on_validate=self._validate_text_async,
            on_confirm=self._commit_diff_save,
            on_reload_disk=self._reload_from_disk_after_conflict,
        )
        pack(right_card, self.diff_sheet)

        self.editor_frame = pack(right_card, style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL), "config-editor-frame"), True)
        self.text_view = style(Gtk.TextView(), "config-editor")
        self.text_view.set_monospace(True)
        self.text_view.set_wrap_mode(Gtk.WrapMode.NONE)
        self.text_view.set_left_margin(8)
        self.text_view.set_right_margin(8)
        self.text_view.set_top_margin(6)
        self.text_view.set_bottom_margin(6)
        self.buffer = self.text_view.get_buffer()
        self.line_highlight_tag = self.buffer.create_tag("line-highlight")
        self.buffer.connect("changed", self._on_buffer_changed)

        ed_scroll = Gtk.ScrolledWindow()
        ed_scroll.set_policy(Gtk.PolicyType.AUTOMATIC, Gtk.PolicyType.AUTOMATIC)
        ed_scroll.set_shadow_type(Gtk.ShadowType.NONE)
        ed_scroll.set_min_content_height(420)
        ed_scroll.add(self.text_view)
        pack(self.editor_frame, ed_scroll, True)

        self.result_label = pack(right_card, wrap_label("", "hint"))
        pack(split, right_card, True)

        self._populate_scope("niri")

    def suspend(self) -> None:
        self._timers.cancel_all()
        self._chips_gate.invalidate()
        self._validate_gate.invalidate()

    def _is_dirty(self) -> bool:
        return bool(self._current_id) and self._current_text() != self._saved_text

    def _go_back(self):
        self.back_btn.set_no_show_all(True)
        self.back_btn.hide()
        if hasattr(self.panel, "nav_back"):
            self.panel.nav_back()

    def select_subtab(self, name: str | None):
        if name in ("niri", "desktop", "system"):
            self.subtabs.select(name, notify=True)

    def cycle_subtab(self, delta: int):
        self.subtabs.cycle(delta)

    def select_config(
        self,
        spec_id: str,
        line: int | None = None,
        key: str | None = None,
        *,
        show_diff: bool = False,
        proposed_text: str | None = None,
        back_label: str | None = None,
    ) -> bool:
        """Select scope tab + file row, load content, highlight line, and optionally open DiffSheet."""
        spec = cfg_backend.SPEC_MAP.get(spec_id)
        if spec is None:
            return False
        if back_label:
            self.back_btn.set_label(tr(f"← Back to {back_label}", f"← 返回 {back_label}"))
            self.back_btn.set_no_show_all(False)
            self.back_btn.show()
        if self._current_scope != spec.scope:
            self.subtabs.select(spec.scope, notify=True)
        row = self._rows_by_id.get(spec_id)
        if row is not None:
            self.file_list.select_row(row)
        else:
            self._load_spec(spec_id)

        target_line = line if (line is not None and line > 0) else (
            cfg_backend.locate_key(spec_id, key) if key else None
        )
        if target_line:
            self._highlight_line(target_line)

        if show_diff:
            text_to_diff = proposed_text if proposed_text is not None else self._current_text()
            self._open_diff_sheet(spec_id, text_to_diff)
        else:
            self._close_diff_sheet()
        return True

    def _highlight_line(self, line_1based: int) -> None:
        self.buffer.remove_tag(self.line_highlight_tag, self.buffer.get_start_iter(), self.buffer.get_end_iter())
        ok_color, rgba = self.text_view.get_style_context().lookup_color("md3_primary")
        if ok_color:
            tinted = Gdk.RGBA(rgba.red, rgba.green, rgba.blue, 0.18)
        else:
            tinted = Gdk.RGBA(0.224, 0.773, 0.733, 0.18)
        self.line_highlight_tag.set_property("paragraph-background-rgba", tinted)

        line_idx = max(0, min(max(0, self.buffer.get_line_count() - 1), int(line_1based) - 1))
        it_start = self.buffer.get_iter_at_line(line_idx)
        it_end = it_start.copy()
        if not it_end.ends_line():
            it_end.forward_to_line_end()
        self.buffer.apply_tag(self.line_highlight_tag, it_start, it_end)
        self.buffer.place_cursor(it_start)
        def _scroll_if_mapped():
            if widget_alive(self.text_view, self.panel) and self.text_view.get_mapped():
                cur_it = self.buffer.get_iter_at_line(line_idx)
                self.text_view.scroll_to_iter(cur_it, 0.15, True, 0.0, 0.35)
            return GLib.SOURCE_REMOVE

        self._timers.idle("scroll_line", _scroll_if_mapped)

    def _on_scope_changed(self, scope: str):
        self._current_scope = scope
        self._populate_scope(scope)

    def _filter_row(self, row) -> bool:
        q = self.search_entry.get_text().strip().casefold()
        if not q:
            return True
        return q in getattr(row, "search_blob", "")

    def _populate_scope(self, scope: str):
        self._close_diff_sheet()
        clear_container(self.file_list)
        self._rows_by_id.clear()
        self._sync_chips_by_id.clear()

        items = cfg_backend.list_configs(scope=scope)
        self._items_by_id = {it["id"]: it for it in items}
        first_row = None
        for it in items:
            spec_id = it["id"]
            row = Gtk.ListBoxRow()
            row.spec_id = spec_id
            links = cfg_backend.bindings_for(spec_id)
            link_blob = " ".join(lk["label"] for lk in links)
            row.search_blob = f"{spec_id} {it['title']} {it['path']} {it['desc']} {link_blob}".casefold()

            box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=3)
            top = pack(box, Gtk.Box(spacing=6))
            title_lbl = Gtk.Label(label=it["title"], xalign=0)
            title_lbl.set_ellipsize(Pango.EllipsizeMode.END)
            title_lbl.get_style_context().add_class("control-label")
            pack(top, title_lbl, True)

            if it["access"] == "readonly":
                tag, kind = tr("RO", "只读"), ""
            elif it["access"] == "polkit":
                tag, kind = tr("ROOT", "提权"), "warn"
            else:
                tag, kind = it["kind"].upper(), "info"
            pack(top, status_badge(tag, kind))

            meta_row = pack(box, Gtk.Box(spacing=6))
            init_sync = live_probe.SYNC_RO if it["access"] == "readonly" else (
                live_probe.SYNC_ABSENT if not it["exists"] else live_probe.SYNC_UNKNOWN
            )
            sync_chip = style(Gtk.Label(label=_sync_chip_label(init_sync)), "prov-chip")
            sync_chip.get_style_context().add_class(init_sync)
            pack(meta_row, sync_chip)
            self._sync_chips_by_id[spec_id] = sync_chip

            sub_txt = f"{it['lines']} {tr('lines', '行')}" if it["exists"] else tr("Not created yet", "尚未创建")
            pack(meta_row, wrap_label(sub_txt, "hint"), True)

            if links:
                link_row = pack(box, Gtk.Box(spacing=4))
                pack(link_row, wrap_label(tr("Bound by:", "绑定："), "hint"))
                for lk in links[:2]:
                    lbtn = style(Gtk.Button(label=lk["label"]), "prov-action")
                    lbtn.connect("clicked", lambda _b, p=lk["page"], s=lk["subtab"]: self.panel.select_control_tab(p, subtab=s))
                    pack(link_row, lbtn)

            row.add(box)
            self.file_list.add(row)
            self._rows_by_id[spec_id] = row
            if first_row is None:
                first_row = row
        self.file_list.show_all()
        if first_row is not None:
            self.file_list.select_row(first_row)
        self._refresh_inventory_sync_chips(list(self._items_by_id.keys()))

    def _refresh_inventory_sync_chips(self, spec_ids: list[str]) -> None:
        if not spec_ids or not hasattr(self.panel, "work"):
            return
        token = self._chips_gate.next()

        def op():
            return {sid: cfg_backend.sync_status(sid) for sid in spec_ids}

        def done(statuses: dict[str, dict]):
            if not self._chips_gate.is_current(token) or not widget_alive(self, self.panel):
                return
            for sid, st in statuses.items():
                chip = self._sync_chips_by_id.get(sid)
                if not widget_alive(chip):
                    continue
                sync = st.get("sync", live_probe.SYNC_UNKNOWN)
                set_badge(
                    chip,
                    _sync_chip_label(sync),
                    sync,
                    classes=("live", "drift", "reboot", "runtime", "absent", "ro", "pref", "unknown"),
                )
                if st.get("detail"):
                    chip.set_tooltip_text(st["detail"])

        self.panel.work(op, done, lambda _e: None)

    def _on_file_selected(self, _lb, row):
        if row is None:
            return
        spec_id = getattr(row, "spec_id", None)
        if not spec_id:
            return
        self._load_spec(spec_id)

    def _load_spec(self, spec_id: str):
        self._close_diff_sheet()
        self._current_id = spec_id
        meta = self._items_by_id.get(spec_id) or {}
        data = cfg_backend.read_config(spec_id)
        with guarded(self, "_guard"):
            self._saved_text = data.get("content", "")
            self._loaded_hash = data.get("sha256")
            self._loaded_mtime_ns = data.get("mtime_ns")
            self.buffer.set_text(self._saved_text)

        editable = data["access"] != "readonly" and data["readable"]
        self.text_view.set_editable(editable)
        self.save_btn.set_sensitive(editable)
        self.validate_btn.set_sensitive(data["readable"])
        self.undo_btn.set_sensitive(editable and data.get("backups", 0) > 0)
        self.reload_btn.set_sensitive(bool(meta.get("reload_hint")))

        self.path_label.set_text(data["path"])
        self.desc_label.set_text(meta.get("desc", ""))

        # Populate clickable backlinks for the selected spec
        clear_container(self.backlinks_box)
        links = cfg_backend.bindings_for(spec_id)
        if links:
            pack(self.backlinks_box, wrap_label(tr("Bound by:", "绑定模块："), "hint"))
            for lk in links:
                btn = style(Gtk.Button(label=lk["label"]), "prov-action")
                btn.connect("clicked", lambda _b, p=lk["page"], s=lk["subtab"]: self.panel.select_control_tab(p, subtab=s))
                pack(self.backlinks_box, btn)
            self.backlinks_box.show_all()
        else:
            self.backlinks_box.hide()

        for cls in ("ok", "warn", "err", "info"):
            self.access_badge.get_style_context().remove_class(cls)
        if data["access"] == "readonly":
            self.access_badge.set_text(tr("Read-only Protected", "只读保护"))
            self.access_badge.get_style_context().add_class("info")
        elif data["access"] == "polkit":
            self.access_badge.set_text(tr("Polkit Auth on Save", "保存需管理员授权"))
            self.access_badge.get_style_context().add_class("warn")
        else:
            self.access_badge.set_text(tr("User Writable", "用户可写"))
            self.access_badge.get_style_context().add_class("ok")

        if not data["readable"]:
            self._set_valid_state("err", tr("Unreadable", "无权限读取"))
            self.result_label.set_text(data.get("error", tr("Permission denied", "无权读取该文件")))
        elif not data["exists"]:
            self._set_valid_state("info", tr("New File", "新建文件"))
            self.result_label.set_text(tr("File does not exist yet; saving will create it safely.",
                                          "文件尚未创建；保存后将自动安全生成。"))
        else:
            self._set_valid_state("ok", tr("Loaded", "已载入"))
            bk = data.get("backups", 0)
            self.result_label.set_text(
                tr(f"Ready · {bk} backup(s) available", f"已就绪 · 当前保留 {bk} 份历史备份")
            )

    def _set_valid_state(self, kind: str, label_txt: str):
        set_badge(self.valid_badge, label_txt, kind)

    def _current_text(self) -> str:
        return self.buffer.get_text(self.buffer.get_start_iter(), self.buffer.get_end_iter(), True)

    def _on_buffer_changed(self, *_):
        if self._guard:
            return
        dirty = self._current_text() != self._saved_text
        if dirty:
            self._set_valid_state("warn", tr("Unsaved", "未保存"))
        else:
            self._set_valid_state("ok", tr("Clean", "已同步"))

    def _open_diff_for_current(self):
        if not self._current_id:
            return
        self._open_diff_sheet(self._current_id, self._current_text())

    def _open_diff_sheet(self, spec_id: str, proposed_text: str):
        spec = cfg_backend.SPEC_MAP.get(spec_id)
        if spec is None:
            return
        diff_data = cfg_backend.diff_against_disk(
            spec_id,
            proposed_text,
            loaded_hash=self._loaded_hash if spec_id == self._current_id else None,
            loaded_mtime_ns=self._loaded_mtime_ns if spec_id == self._current_id else None,
        )
        self.editor_frame.hide()
        self.diff_sheet.populate(spec_id, diff_data, access=spec.access)
        self.diff_sheet.show_all()

    def _close_diff_sheet(self):
        self.diff_sheet.set_reveal_child(False)
        self.diff_sheet.hide()
        self.editor_frame.show()

    def _reload_from_disk_after_conflict(self):
        if self._current_id:
            self._load_spec(self._current_id)

    def _validate_text_async(self, spec_id: str | None, text: str):
        if not spec_id:
            return
        token = self._validate_gate.next()
        set_widgets_sensitive((self.validate_btn, self.diff_sheet.val_btn), False)

        def op():
            return cfg_backend.validate_content(spec_id, text)

        def done(res):
            set_widgets_sensitive((self.validate_btn, self.diff_sheet.val_btn), True)
            if not self._validate_gate.is_current(token) or not widget_alive(self, self.panel):
                return
            ok, msg = res
            self._set_valid_state("ok" if ok else "err", tr("Valid", "语法通过") if ok else tr("Error", "语法错误"))
            self.result_label.set_text(msg)
            self.diff_sheet.status_lbl.set_text(msg)
            self.panel.feedback(msg, not ok)

        def fail(err):
            set_widgets_sensitive((self.validate_btn, self.diff_sheet.val_btn), True)
            if not self._validate_gate.is_current(token) or not widget_alive(self, self.panel):
                return
            msg = str(err)
            self._set_valid_state("err", tr("Error", "语法错误"))
            self.result_label.set_text(msg)
            self.diff_sheet.status_lbl.set_text(msg)
            self.panel.feedback(msg, True)

        self.panel.work(op, done, fail)

    def _validate_now(self):
        self._validate_text_async(self._current_id, self._current_text())

    def _commit_diff_save(self, spec_id: str | None, text: str):
        if not spec_id or self._save_busy:
            return
        self._save_busy = True
        set_widgets_sensitive((self.save_btn, self.diff_sheet.confirm_btn), False)

        def op():
            res = cfg_backend.save_config(spec_id, text, auto_reload=True)
            fresh = cfg_backend.read_config(spec_id)
            return res, fresh

        def done(payload):
            self._save_busy = False
            set_widgets_sensitive((self.save_btn, self.diff_sheet.confirm_btn), True)
            if not widget_alive(self, self.panel):
                return
            res, fresh = payload
            normalized = text if text.endswith("\n") or not text else text + "\n"
            if self._current_id == spec_id:
                with guarded(self, "_guard"):
                    self._saved_text = normalized
                    self.buffer.set_text(normalized)
                self._loaded_hash = fresh.get("sha256")
                self._loaded_mtime_ns = fresh.get("mtime_ns")
                self._close_diff_sheet()
                self.undo_btn.set_sensitive(res.get("backups", 0) > 0)
                self._set_valid_state("ok", tr("Saved", "已生效"))
                self.result_label.set_text(res.get("message", ""))
            self.panel.feedback(res.get("message", ""))
            self._refresh_inventory_sync_chips([spec_id])
            LIVE.refresh_visible()

        def fail(err):
            self._save_busy = False
            set_widgets_sensitive((self.save_btn, self.diff_sheet.confirm_btn), True)
            if not widget_alive(self, self.panel):
                return
            self._set_valid_state("err", tr("Blocked", "已拦截"))
            self.result_label.set_text(str(err))
            self.diff_sheet.status_lbl.set_text(str(err))
            self.panel.feedback(str(err), True)

        self.panel.work(op, done, fail, commit=True)

    def _undo_now(self):
        if not self._current_id or self._undo_busy:
            return
        self._undo_busy = True
        set_widgets_sensitive((self.undo_btn,), False)
        spec_id = self._current_id

        def op():
            res = cfg_backend.restore_latest_backup(spec_id, auto_reload=True)
            fresh = cfg_backend.read_config(spec_id)
            return res, fresh

        def done(payload):
            self._undo_busy = False
            if not widget_alive(self, self.panel):
                return
            res, fresh = payload
            if self._current_id == spec_id:
                with guarded(self, "_guard"):
                    self._saved_text = res.get("content", "")
                    self.buffer.set_text(self._saved_text)
                self._loaded_hash = fresh.get("sha256")
                self._loaded_mtime_ns = fresh.get("mtime_ns")
                self.undo_btn.set_sensitive(res.get("backups", 0) > 0)
                self._set_valid_state("ok", tr("Restored", "已撤销"))
                self.result_label.set_text(res.get("message", ""))
            else:
                set_widgets_sensitive((self.undo_btn,), True)
            self.panel.feedback(res.get("message", ""))
            self._refresh_inventory_sync_chips([spec_id])

        def fail(err):
            self._undo_busy = False
            set_widgets_sensitive((self.undo_btn,), True)
            self.panel.feedback(str(err), True)

        self.panel.work(op, done, fail, commit=True)

    def _reload_now(self):
        if not self._current_id or self._reload_busy:
            return
        self._reload_busy = True
        set_widgets_sensitive((self.reload_btn,), False)
        spec_id = self._current_id

        def done(res):
            self._reload_busy = False
            set_widgets_sensitive((self.reload_btn,), True)
            if not widget_alive(self, self.panel):
                return
            ok, msg = res
            self.result_label.set_text(msg)
            self.panel.feedback(msg, not ok)

        def fail(err):
            self._reload_busy = False
            set_widgets_sensitive((self.reload_btn,), True)
            self.panel.feedback(str(err), True)

        self.panel.work(lambda: cfg_backend.reload_config(spec_id), done, fail)

    def _open_external(self):
        if not self._current_id:
            return
        path = str(cfg_backend.resolve_path(self._current_id))
        self.panel.launch_external(["xdg-open", path])
        self.panel.feedback(tr("Opened in external editor: ", "已在外部编辑器打开：") + path)

    def refresh(self):
        if self._is_dirty() or self.diff_sheet.get_reveal_child():
            # Preserve unsaved user edits or open diff review; refresh sync chips only.
            self._refresh_inventory_sync_chips(list(self._items_by_id.keys()))
            return
        prev_id = self._current_id
        self._populate_scope(self._current_scope)
        if prev_id and prev_id in self._rows_by_id and prev_id != self._current_id:
            self.file_list.select_row(self._rows_by_id[prev_id])
