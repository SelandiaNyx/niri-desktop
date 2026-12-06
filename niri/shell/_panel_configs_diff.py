"""Side-by-side configuration diff reviewer widget for ``panel_configs``."""
from __future__ import annotations

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk

from control_widgets import pack, status_badge, style, wrap_label
from i18n import tr


def _apply_line_diff_buffer(
    buf: Gtk.TextBuffer,
    lines: list[str],
    marked: set[int],
    prefix_marked: str,
    tag: Gtk.TextTag,
) -> None:
    """Batch-insert formatted lines in a single ``set_text`` call, then highlight changed lines."""
    if not lines:
        buf.set_text("")
        return
    chunks = [
        f"{idx + 1:4d} {prefix_marked if idx in marked else '  '}{line}\n"
        for idx, line in enumerate(lines)
    ]
    buf.set_text("".join(chunks))
    if not marked:
        return
    # Coalesce adjacent changed indices into contiguous ranges to minimize tag spans.
    sorted_indices = sorted(marked)
    range_start = sorted_indices[0]
    range_end = range_start
    total = len(lines)
    for idx in sorted_indices[1:]:
        if idx == range_end + 1:
            range_end = idx
            continue
        if range_start < total:
            it_s = buf.get_iter_at_line(range_start)
            it_e = buf.get_iter_at_line(min(range_end + 1, total))
            buf.apply_tag(tag, it_s, it_e)
        range_start = range_end = idx
    if range_start < total:
        it_s = buf.get_iter_at_line(range_start)
        it_e = buf.get_iter_at_line(min(range_end + 1, total))
        buf.apply_tag(tag, it_s, it_e)


class DiffSheet(Gtk.Revealer):
    """Side-by-side disk vs proposed diff reviewer replacing the editor before every write."""

    def __init__(self, *, on_cancel, on_validate, on_confirm, on_reload_disk):
        super().__init__()
        self.set_transition_type(Gtk.RevealerTransitionType.CROSSFADE)
        self.set_transition_duration(120)
        self.set_reveal_child(False)
        self._on_cancel = on_cancel
        self._on_validate = on_validate
        self._on_confirm = on_confirm
        self._on_reload_disk = on_reload_disk
        self._spec_id: str | None = None
        self._proposed_text: str = ""

        root = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8), "diff-sheet")
        self.add(root)

        top = pack(root, Gtk.Box(spacing=8))
        self.title_lbl = pack(top, wrap_label(tr("REVIEW DIFF BEFORE SAVING", "保存前检视变更差异"), "section-title"), True)
        self.stats_badge = pack(top, status_badge("+0 −0", "info"))
        self.polkit_badge = pack(top, status_badge(tr("Polkit", "提权"), "warn"))
        self.polkit_badge.set_no_show_all(True)
        self.polkit_badge.hide()

        self.warn_bar = style(Gtk.Box(spacing=8), "module-install-bar")
        self.warn_bar.set_no_show_all(True)
        self.warn_bar.hide()
        self.warn_lbl = pack(self.warn_bar, wrap_label(
            tr("File changed on disk since it was loaded; review carefully or reload.",
               "磁盘文件在载入后已被外部修改，请仔细核对或重新载入。"),
            "module-install-pkg",
        ), True)
        reload_disk_btn = style(Gtk.Button(label=tr("Reload disk", "重读磁盘")), "small-button")
        reload_disk_btn.connect("clicked", lambda _: self._on_reload_disk())
        pack(self.warn_bar, reload_disk_btn)
        pack(root, self.warn_bar)

        cols = pack(root, Gtk.Box(spacing=8, homogeneous=True), True)
        left_scroll, self.left_view, self.left_buf, self.left_del_tag = self._make_pane(
            cols,
            tr("ON DISK (CURRENT)", "磁盘当前内容"),
            "diff-line-del",
            "rgba(255, 77, 151, 0.14)",
        )
        right_scroll, self.right_view, self.right_buf, self.right_add_tag = self._make_pane(
            cols,
            tr("PROPOSED (TO SAVE)", "拟保存的新内容"),
            "diff-line-add",
            "rgba(57, 197, 187, 0.14)",
        )

        # Synchronize vertical scrolling between left and right diff panes.
        v_left = left_scroll.get_vadjustment()
        v_right = right_scroll.get_vadjustment()
        syncing = [False]

        def _sync_v(src, dst):
            if syncing[0]:
                return
            syncing[0] = True
            try:
                upper = max(dst.get_lower(), dst.get_upper() - dst.get_page_size())
                dst.set_value(min(upper, src.get_value()))
            finally:
                syncing[0] = False

        v_left.connect("value-changed", lambda a: _sync_v(a, v_right))
        v_right.connect("value-changed", lambda a: _sync_v(a, v_left))

        self.status_lbl = pack(root, wrap_label("", "hint"))

        footer = pack(root, Gtk.Box(spacing=8))
        cancel_btn = style(Gtk.Button(label=tr("Cancel", "取消")), "small-button")
        cancel_btn.connect("clicked", lambda _: self._on_cancel())
        pack(footer, cancel_btn)

        self.val_btn = style(Gtk.Button(label=tr("Validate", "校验语法")), "small-button")
        self.val_btn.connect("clicked", lambda _: self._on_validate(self._spec_id, self._proposed_text))
        pack(footer, self.val_btn)

        pack(footer, Gtk.Box(), True)

        self.confirm_btn = style(Gtk.Button(label=tr("Confirm & Save", "确认并保存")), "accent-button")
        self.confirm_btn.get_style_context().add_class("small-button")
        self.confirm_btn.connect("clicked", lambda _: self._on_confirm(self._spec_id, self._proposed_text))
        pack(footer, self.confirm_btn)

    @staticmethod
    def _make_pane(
        parent: Gtk.Box,
        heading: str,
        tag_name: str,
        rgba_bg: str,
    ) -> tuple[Gtk.ScrolledWindow, Gtk.TextView, Gtk.TextBuffer, Gtk.TextTag]:
        col = pack(parent, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4), True)
        pack(col, wrap_label(heading, "hint"))
        view = style(Gtk.TextView(), "config-editor")
        view.set_editable(False)
        view.set_monospace(True)
        view.set_wrap_mode(Gtk.WrapMode.NONE)
        buf = view.get_buffer()
        tag = buf.create_tag(tag_name, background=rgba_bg)
        scroll = style(Gtk.ScrolledWindow(), "diff-pane")
        scroll.set_policy(Gtk.PolicyType.AUTOMATIC, Gtk.PolicyType.AUTOMATIC)
        scroll.set_min_content_height(340)
        scroll.add(view)
        pack(col, scroll, True)
        return scroll, view, buf, tag

    def populate(self, spec_id: str, diff_data: dict, *, access: str = "user") -> None:
        self._spec_id = spec_id
        self._proposed_text = diff_data.get("proposed", "")
        adds, dels = diff_data.get("stats", (0, 0))
        hunk_count = len(diff_data.get("hunks") or ())
        self.stats_badge.set_text(
            tr(f"+{adds} −{dels} · {hunk_count} hunks", f"+{adds} −{dels} · {hunk_count} 处变更")
        )
        is_polkit = access == "polkit"
        self.polkit_badge.set_no_show_all(not is_polkit)
        self.polkit_badge.set_visible(is_polkit)

        changed_on_disk = bool(diff_data.get("changed_on_disk"))
        self.warn_bar.set_no_show_all(not changed_on_disk)
        self.warn_bar.set_visible(changed_on_disk)

        readonly = access == "readonly"
        self.confirm_btn.set_sensitive((not readonly) and (adds > 0 or dels > 0 or not diff_data.get("exists")))
        if readonly:
            self.status_lbl.set_text(tr("Read-only file: diff preview only.", "只读受保护文件，仅支持差异检视。"))
        elif adds == 0 and dels == 0:
            self.status_lbl.set_text(tr("No differences against current disk file.", "与当前磁盘文件完全一致，无变更。"))
        else:
            self.status_lbl.set_text(tr("Review highlighted lines, then click Confirm & Save.", "请核对高亮变更行，确认无误后保存。"))

        self._render_side_by_side(diff_data)
        self.set_reveal_child(True)

    def _render_side_by_side(self, diff_data: dict) -> None:
        disk_lines = (diff_data.get("disk") or "").splitlines()
        new_lines = (diff_data.get("proposed") or "").splitlines()
        hunks = diff_data.get("hunks") or ()

        del_set: set[int] = set()
        add_set: set[int] = set()
        for h in hunks:
            i1, i2 = int(h.get("i1", 0)), int(h.get("i2", 0))
            j1, j2 = int(h.get("j1", 0)), int(h.get("j2", 0))
            del_set.update(range(max(0, i1), max(0, i2)))
            add_set.update(range(max(0, j1), max(0, j2)))

        _apply_line_diff_buffer(self.left_buf, disk_lines, del_set, "− ", self.left_del_tag)
        _apply_line_diff_buffer(self.right_buf, new_lines, add_set, "+ ", self.right_add_tag)
