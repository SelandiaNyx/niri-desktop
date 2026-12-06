"""Config provenance strip, path collapsing, and shared omni UI formatting helpers."""
from __future__ import annotations

import logging
import os
from pathlib import Path
import re
import sys
from typing import Callable

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk, Pango

from _ui_runtime import safe_source_remove, widget_alive
from control_widgets import pack, style
from i18n import tr
import live_probe

BASE = Path(__file__).resolve().parent.parent
_BASE_RESOLVED_STR = str(BASE.resolve())
_BASE_PREFIX = _BASE_RESOLVED_STR + os.sep
_DEFAULT_HOME = os.path.expanduser("~")
_LOG = logging.getLogger(__name__)
_URL_SCHEME_RE = re.compile(r"^[a-zA-Z0-9+.-]+://")
_PATH_CACHE: dict[tuple[str, str, str], str] = {}
_PATH_CACHE_MAX = 512

_SPEC_TO_PAGE: dict[str, str] = {
    "sys.sysctl_zram": "performance",
    "sys.sysctl": "performance",
    "sys.zram": "performance",
    "sys.earlyoom": "performance",
    "sys.scx": "performance",
    "sys.xe": "performance",
    "sys.udev_arc": "performance",
    "niri.local": "performance",
    "niri.games": "gaming",
    "desk.gamemode": "gaming",
    "desk.pipewire": "sound",
    "desk.proxy": "network",
    "sys.bluetooth": "bluetooth",
    "niri.desktop_settings": "desktop",
    "niri.layout": "desktop",
    "niri.animations": "desktop",
    "niri.windows": "desktop",
    "niri.input": "input",
    "niri.startup": "capture",
    "desk.swaylock": "power",
    "desk.swaync": "notifications",
}

_PREFIX_TO_PAGE: dict[str, str] = {
    "perf": "performance",
    "gaming": "gaming",
    "net": "network",
    "bt": "bluetooth",
    "remote": "remote",
    "displays": "displays",
    "sound": "sound",
    "desktop": "desktop",
    "storage": "storage",
    "appearance": "appearance",
    "capture": "capture",
    "backup": "backup",
    "vm": "virtualization",
    "security": "security",
    "power": "power",
    "notif": "notifications",
    "prefs": "preferences",
}

_SYNC_CLASSES = (
    live_probe.SYNC_LIVE,
    live_probe.SYNC_DRIFT,
    live_probe.SYNC_REBOOT,
    live_probe.SYNC_RUNTIME,
    live_probe.SYNC_ABSENT,
    live_probe.SYNC_PREF,
    live_probe.SYNC_RO,
    live_probe.SYNC_UNKNOWN,
)

_REL_PREFIXES = ("conf/", "theme/", "swaync/", "swaylock/", "anyrun/", "swayidle/")


def _active_live():
    mod = sys.modules.get("omni_ui")
    return getattr(mod, "LIVE", None) if mod is not None else None


def _current_base_str() -> str:
    mod = sys.modules.get("omni_ui")
    mod_base = getattr(mod, "BASE", None) if mod is not None else None
    if mod_base is None or mod_base == BASE:
        return _BASE_RESOLVED_STR
    try:
        return str(Path(mod_base).resolve())
    except OSError:
        return str(mod_base)


def format_display_path(raw_path: str | Path | None) -> str:
    """Consistently collapse home & repo Niri paths using ``~`` (e.g. ``~/.config/niri/...``)."""
    if not raw_path:
        return ""
    text = str(raw_path).strip()
    if not text:
        return ""
    if text.startswith(_REL_PREFIXES) or text == "config.kdl":
        return f"~/.config/niri/{text}"
    home = os.environ.get("HOME") or _DEFAULT_HOME
    base_str = _current_base_str()
    cache_key = (text, home, base_str)
    cached = _PATH_CACHE.get(cache_key)
    if cached is not None:
        return cached
    result = text
    cfg_niri = home + "/.config/niri"
    if text.startswith("/"):
        if text == cfg_niri or text.startswith(cfg_niri + "/"):
            result = "~" + text[len(home):]
        elif text == base_str:
            result = "~/.config/niri/."
        elif text.startswith(base_str + os.sep) and ".." not in text:
            rel = text[len(base_str) + 1:].replace(os.sep, "/")
            result = f"~/.config/niri/{rel}"
        else:
            try:
                resolved = os.path.realpath(text)
                if resolved == base_str or resolved.startswith(base_str + os.sep):
                    rel = os.path.relpath(resolved, base_str).replace(os.sep, "/")
                    result = f"~/.config/niri/{rel}"
                elif text == home:
                    result = "~"
                elif text.startswith(home + "/"):
                    result = "~" + text[len(home):]
            except OSError:
                if text == home:
                    result = "~"
                elif text.startswith(home + "/"):
                    result = "~" + text[len(home):]
    elif text == home:
        result = "~"
    elif text.startswith(home + "/"):
        result = "~" + text[len(home):]
    if len(_PATH_CACHE) >= _PATH_CACHE_MAX:
        _PATH_CACHE.clear()
    _PATH_CACHE[cache_key] = result
    return result


def _page_for_key(key: str) -> str:
    prefix = key.split(".", 1)[0] if "." in key else key
    return _PREFIX_TO_PAGE.get(prefix, "quick")


def _sync_chip_label(sync: str) -> str:
    if sync == live_probe.SYNC_LIVE:
        return tr("● LIVE SYNC", "● 实时同步")
    if sync == live_probe.SYNC_DRIFT:
        return tr("◐ DRIFT", "◐ 配置漂移")
    if sync == live_probe.SYNC_REBOOT:
        return tr("⟲ REBOOT", "⟲ 需重启")
    if sync == live_probe.SYNC_RUNTIME:
        return tr("◔ RUNTIME", "◔ 仅运行时")
    if sync == live_probe.SYNC_ABSENT:
        return tr("○ ABSENT", "○ 未创建")
    if sync == live_probe.SYNC_RO:
        return tr("▪ READ-ONLY", "▪ 只读")
    if sync == live_probe.SYNC_PREF:
        return tr("◇ PREF", "◇ 偏好项")
    return tr("? UNKNOWN", "? 未知")


def _dispatch_work(panel, task, done=None, error=None, *, commit: bool = False) -> None:
    """Run ``task`` via ``panel.work`` when available, otherwise execute synchronously."""
    work_fn = getattr(panel, "work", None) if panel is not None else None
    if callable(work_fn):
        work_fn(task, done, error, commit=commit)
        return
    try:
        res = task()
    except Exception as exc:
        msg = str(exc) or type(exc).__name__
        if callable(error):
            error(msg)
        elif panel is not None and hasattr(panel, "feedback"):
            panel.feedback(msg, True)
        return
    if callable(done):
        done(res)


def _format_value_short(val) -> str:
    if val is None:
        return "—"
    if isinstance(val, bool):
        return tr("On", "开启") if val else tr("Off", "关闭")
    s = str(val)
    return s if len(s) <= 28 else (s[:25] + "…")


class ConfigProvenanceStrip(Gtk.Box):
    """Mono provenance footer displaying sync state, ~-collapsed file:line, values & actions.

    On wide cards (>= 420 px) stays a single compact 28 px row; on narrow span-3
    cards (< 420 px) cleanly wraps to 2 rows (chip + path / values + actions) so
    paths remain legible instead of collapsing to ``/e…cx:7``.
    """

    def __init__(self, spec_id: str, *, panel=None, key: str | None = None,
                 diff_cb: Callable[[], None] | None = None,
                 page_key: str | None = None):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=4)
        style(self, "provenance-strip")
        self.spec_id = spec_id
        self.panel = panel
        self.page_key = page_key or _SPEC_TO_PAGE.get(spec_id)
        self._key = key
        self._line: int | None = None
        self._sync: str = live_probe.SYNC_UNKNOWN
        self._path: str = ""
        self._detail: str = ""
        self._diff_cb = diff_cb
        self._extra_cb: Callable[[], None] | None = None
        self._compact = False
        self._reparent_idle: int | None = None
        self._secondary_shadow = False

        self._row1 = pack(self, Gtk.Box(spacing=6))
        self._row2 = pack(self, Gtk.Box(spacing=6))
        self._row2.set_no_show_all(True)
        self._row2.hide()

        self.chip = style(Gtk.Label(label=_sync_chip_label(live_probe.SYNC_UNKNOWN)), "prov-chip")
        self.chip.get_style_context().add_class(live_probe.SYNC_UNKNOWN)
        self.chip.set_valign(Gtk.Align.CENTER)
        pack(self._row1, self.chip)

        initial_path = self._resolve_initial_path(spec_id)
        self._path = initial_path
        disp_init = format_display_path(initial_path)

        self.path_label = style(Gtk.Label(label=f"⌁ {disp_init}", xalign=0), "prov-path")
        self.path_label.set_ellipsize(Pango.EllipsizeMode.MIDDLE)
        self.path_label.set_selectable(True)
        self.path_label.set_valign(Gtk.Align.CENTER)
        self.path_label.set_tooltip_text(disp_init)
        pack(self._row1, self.path_label, True)

        self._build_tail_controls()
        pack(self._row1, self._tail_box, False)

        self.connect("size-allocate", self._on_size_allocate)
        self.connect("destroy", self._on_strip_destroy)

    @staticmethod
    def _resolve_initial_path(spec_id: str) -> str:
        try:
            import config_files_backend as cfg_be
            if spec_id in cfg_be.SPEC_MAP:
                return str(cfg_be.resolve_path(spec_id))
        except (ImportError, KeyError, OSError, ValueError) as exc:
            _LOG.debug("Unable to resolve initial config path for %s: %s", spec_id, exc)
        return spec_id

    def _build_tail_controls(self) -> None:
        self._tail_box = Gtk.Box(spacing=6)
        self._tail_box.set_valign(Gtk.Align.CENTER)
        self.values_label = style(Gtk.Label(label="", xalign=1), "prov-values")
        self.values_label.set_ellipsize(Pango.EllipsizeMode.END)
        self.values_label.set_max_width_chars(32)
        self.values_label.set_valign(Gtk.Align.CENTER)
        pack(self._tail_box, self.values_label, True)

        self.extra_btn = style(Gtk.Button(label=tr("Persist", "持久化")), "prov-action")
        self.extra_btn.set_valign(Gtk.Align.CENTER)
        self.extra_btn.set_no_show_all(True)
        self.extra_btn.hide()
        self.extra_btn.connect("clicked", self._on_extra_clicked)
        pack(self._tail_box, self.extra_btn)

        self.diff_btn = style(Gtk.Button(label=tr("Diff", "对比")), "prov-action")
        self.diff_btn.set_valign(Gtk.Align.CENTER)
        self.diff_btn.connect("clicked", self._on_diff_clicked)
        pack(self._tail_box, self.diff_btn)

        self.inspect_btn = style(Gtk.Button(label=tr("Inspect / Edit →", "检视编辑 →")), "prov-action")
        self.inspect_btn.set_valign(Gtk.Align.CENTER)
        self.inspect_btn.connect("clicked", self._on_inspect_clicked)
        pack(self._tail_box, self.inspect_btn)

    def _on_strip_destroy(self, *_args) -> None:
        if self._reparent_idle is not None:
            safe_source_remove(self._reparent_idle)
            self._reparent_idle = None

    def _on_size_allocate(self, _widget, alloc) -> None:
        width = alloc.width
        if width <= 1 or not widget_alive(self):
            return
        # Hysteresis (< 420 -> 2-row compact; >= 440 -> 1-row wide) prevents resize oscillation.
        want_compact = True if width < 420 else (False if width >= 440 else self._compact)
        if want_compact != self._compact and self._reparent_idle is None:
            self._reparent_idle = GLib.idle_add(self._apply_layout_mode, want_compact)

    def _apply_layout_mode(self, compact: bool) -> bool:
        self._reparent_idle = None
        if compact == self._compact or not widget_alive(self) or not widget_alive(self._tail_box):
            return GLib.SOURCE_REMOVE
        self._compact = compact
        parent = self._tail_box.get_parent()
        if parent is not None:
            parent.remove(self._tail_box)
        if compact:
            self.values_label.set_xalign(0.0)
            self._row2.pack_start(self._tail_box, True, True, 0)
            self._row2.set_no_show_all(False)
            self._row2.show_all()
            if not callable(self._extra_cb):
                self.extra_btn.hide()
        else:
            self.values_label.set_xalign(1.0)
            self._row1.pack_start(self._tail_box, False, False, 0)
            self._row2.set_no_show_all(True)
            self._row2.hide()
        return GLib.SOURCE_REMOVE

    def _resolve_panel(self):
        if self.panel is not None:
            return self.panel
        top = self.get_toplevel()
        if top is not None and hasattr(top, "select_control_tab"):
            return top
        return None

    def set_extra_action(self, label_text: str | None, callback: Callable[[], None] | None) -> None:
        if not widget_alive(self):
            return
        self._extra_cb = callback
        if label_text and callable(callback):
            self.extra_btn.set_label(label_text)
            self.extra_btn.set_no_show_all(False)
            self.extra_btn.show()
        else:
            self.extra_btn.set_no_show_all(True)
            self.extra_btn.hide()

    def _set_chip(self, sync: str, tooltip: str = "") -> None:
        self._sync = sync if sync in _SYNC_CLASSES else live_probe.SYNC_UNKNOWN
        self._detail = tooltip
        ctx = self.chip.get_style_context()
        for cls in _SYNC_CLASSES:
            ctx.remove_class(cls)
        ctx.add_class(self._sync)
        self.chip.set_text(_sync_chip_label(self._sync))
        if tooltip:
            self.chip.set_tooltip_text(tooltip)

    def update_from_live(self, lv: live_probe.LiveValue, *, shadowed: str = "") -> None:
        if not widget_alive(self):
            return
        self._key = lv.key
        self._line = lv.line
        path_str = lv.path or self._path or lv.source
        if path_str:
            self._path = path_str
        disp_path = format_display_path(path_str or lv.source)
        loc = f"{disp_path}:{lv.line}" if (disp_path and lv.line) else disp_path
        self.path_label.set_text(f"⌁ {loc}")
        tip_parts = [loc]
        if shadowed:
            tip_parts.append(shadowed)
        elif lv.detail:
            tip_parts.append(lv.detail)
        tip_text = " · ".join(p for p in tip_parts if p)
        self.path_label.set_tooltip_text(tip_text)
        self._set_chip(lv.sync, lv.detail or lv.source)

        live_str = _format_value_short(lv.value)
        disk_str = _format_value_short(lv.disk)
        self.values_label.set_text(
            tr(f"Live {live_str} · Disk {disk_str}", f"实时 {live_str} · 磁盘 {disk_str}")
        )
        live = _active_live()
        if live is not None:
            live._on_strip_updated(self)

    def update_manual(self, sync: str, path: str, *, line: int | None = None,
                      values_text: str = "", tooltip: str = "", detail: str = "",
                      spec_id: str | None = None) -> None:
        if not widget_alive(self):
            return
        live = _active_live()
        if spec_id and spec_id != self.spec_id:
            old_spec = self.spec_id
            self.spec_id = spec_id
            if live is not None:
                live._reindex_strip_spec(self, old_spec, spec_id)
        self._line = line
        if path:
            self._path = path
        disp_path = format_display_path(path or self._path)
        loc = f"{disp_path}:{line}" if (disp_path and line) else disp_path
        self.path_label.set_text(f"⌁ {loc}")
        self.path_label.set_tooltip_text(tooltip or detail or loc)
        self._set_chip(sync, detail or tooltip)
        self.values_label.set_text(values_text)
        if live is not None:
            live._on_strip_updated(self)

    def _on_extra_clicked(self, _btn) -> None:
        if callable(self._extra_cb):
            self._extra_cb()

    def _on_diff_clicked(self, _btn) -> None:
        if callable(self._diff_cb):
            self._diff_cb()
            return
        target_panel = self._resolve_panel()
        if target_panel is not None:
            import panel_configs
            panel_configs.open_config(
                target_panel, self.spec_id, line=self._line, key=self._key, show_diff=True,
            )

    def _on_inspect_clicked(self, _btn) -> None:
        target_panel = self._resolve_panel()
        if target_panel is not None:
            import panel_configs
            panel_configs.open_config(
                target_panel, self.spec_id, line=self._line, key=self._key,
            )
