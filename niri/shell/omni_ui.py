"""Selandia Control Center · Unified Control UI Kit (GTK3).

Zero-clutter auto-detection + live bidirectional binding contract:
- No top-of-page "Dependency Strip / 依赖清单" clutter anywhere.
- Every ``omni_*`` control registers with ``LIVE`` (``LiveBindingRegistry``),
  coalesces ``map``-triggered live probes off the GTK main loop via
  ``panel.work``, refreshes every 15 s while visible, and watches bound config
  files via ``Gio.FileMonitor``.
- All privileged / backend mutations run asynchronously via ``panel.work``
  (with sync fallback when a mock panel lacks ``work``), debounced for sliders,
  followed by read-after-write verification.
- ``bento_card(..., config_id=...)`` attaches ``ConfigProvenanceStrip`` fed by
  the exact same ``LiveValue`` objects as the controls inside the card.
"""
from __future__ import annotations

from dataclasses import dataclass
import logging
import os
from pathlib import Path
import re
import subprocess
import sys
from typing import Callable

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gio, GLib, Gtk, Pango

import capability_registry
from control_widgets import icon, pack, setting_row, status_badge, style, wrap_label
import frontend_state
from i18n import tr
import kdl_resolver
import live_probe
import performance_backend as perf_backend
import software_deps

BASE = Path(__file__).resolve().parent.parent
_LOG = logging.getLogger(__name__)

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


def format_display_path(raw_path: str | Path | None) -> str:
    """Consistently collapse home & repo Niri paths using ``~`` (e.g. ``~/.config/niri/...``)."""
    if not raw_path:
        return ""
    text = str(raw_path).strip()
    if not text:
        return ""
    if text.startswith(("conf/", "theme/", "swaync/", "swaylock/", "anyrun/", "swayidle/")) or text == "config.kdl":
        return f"~/.config/niri/{text}"
    try:
        p = Path(text)
        base_resolved = BASE.resolve()
        if p.is_absolute():
            # Preserve symlink path if already under ~/.config/niri
            cfg_niri = str(Path.home() / ".config/niri")
            if text == cfg_niri or text.startswith(cfg_niri + "/"):
                return "~" + text[len(str(Path.home())):]
            resolved = p.resolve()
            if resolved == base_resolved or str(resolved).startswith(str(base_resolved) + os.sep):
                rel = resolved.relative_to(base_resolved).as_posix()
                return f"~/.config/niri/{rel}"
    except OSError:
        pass
    home = str(Path.home())
    if text == home:
        return "~"
    if text.startswith(home + "/"):
        return "~" + text[len(home):]
    return text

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


def _dispatch_work(panel, task, done=None, error=None, *, commit: bool = False):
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


# ---------------------------------------------------------------------------
# Per-Card Config Provenance Strip (§3.5, adaptive 1-line / 2-line wrap < 420px)
# ---------------------------------------------------------------------------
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

        initial_path = spec_id
        try:
            import config_files_backend as cfg_be
            if spec_id in cfg_be.SPEC_MAP:
                initial_path = str(cfg_be.resolve_path(spec_id))
        except (ImportError, KeyError, OSError, ValueError) as exc:
            _LOG.debug("Unable to resolve initial config path for %s: %s", spec_id, exc)
        self._path = initial_path
        disp_init = format_display_path(initial_path)

        self.path_label = style(Gtk.Label(label=f"⌁ {disp_init}", xalign=0), "prov-path")
        self.path_label.set_ellipsize(Pango.EllipsizeMode.MIDDLE)
        self.path_label.set_selectable(True)
        self.path_label.set_valign(Gtk.Align.CENTER)
        self.path_label.set_tooltip_text(disp_init)
        pack(self._row1, self.path_label, True)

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

        pack(self._row1, self._tail_box, False)

        self.connect("size-allocate", self._on_size_allocate)
        self.connect("destroy", self._on_strip_destroy)

    def _on_strip_destroy(self, *_):
        if self._reparent_idle is not None:
            GLib.source_remove(self._reparent_idle)
            self._reparent_idle = None

    def _on_size_allocate(self, _widget, alloc):
        width = alloc.width
        if width <= 1:
            return
        # Hysteresis (< 420 -> 2-row compact; >= 440 -> 1-row wide) prevents resize oscillation.
        want_compact = True if width < 420 else (False if width >= 440 else self._compact)
        if want_compact != self._compact and self._reparent_idle is None:
            self._reparent_idle = GLib.idle_add(self._apply_layout_mode, want_compact)

    def _apply_layout_mode(self, compact: bool) -> bool:
        self._reparent_idle = None
        if compact == self._compact or self.in_destruction():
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

    def set_extra_action(self, label_text: str | None, callback: Callable[[], None] | None):
        self._extra_cb = callback
        if label_text and callable(callback):
            self.extra_btn.set_label(label_text)
            self.extra_btn.set_no_show_all(False)
            self.extra_btn.show()
        else:
            self.extra_btn.set_no_show_all(True)
            self.extra_btn.hide()

    def _set_chip(self, sync: str, tooltip: str = ""):
        self._sync = sync if sync in _SYNC_CLASSES else live_probe.SYNC_UNKNOWN
        self._detail = tooltip
        ctx = self.chip.get_style_context()
        for cls in _SYNC_CLASSES:
            ctx.remove_class(cls)
        ctx.add_class(self._sync)
        self.chip.set_text(_sync_chip_label(self._sync))
        if tooltip:
            self.chip.set_tooltip_text(tooltip)

    def update_from_live(self, lv: live_probe.LiveValue, *, shadowed: str = ""):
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
        LIVE._on_strip_updated(self)

    def update_manual(self, sync: str, path: str, *, line: int | None = None,
                      values_text: str = "", tooltip: str = "", detail: str = "",
                      spec_id: str | None = None):
        if spec_id and spec_id != self.spec_id:
            old_spec = self.spec_id
            self.spec_id = spec_id
            LIVE._reindex_strip_spec(self, old_spec, spec_id)
        self._line = line
        if path:
            self._path = path
        disp_path = format_display_path(path or self._path)
        loc = f"{disp_path}:{line}" if (disp_path and line) else disp_path
        self.path_label.set_text(f"⌁ {loc}")
        self.path_label.set_tooltip_text(tooltip or detail or loc)
        self._set_chip(sync, detail or tooltip)
        self.values_label.set_text(values_text)
        LIVE._on_strip_updated(self)

    def _on_extra_clicked(self, _btn):
        if callable(self._extra_cb):
            self._extra_cb()

    def _on_diff_clicked(self, _btn):
        if callable(self._diff_cb):
            self._diff_cb()
            return
        target_panel = self._resolve_panel()
        if target_panel is not None:
            import panel_configs
            panel_configs.open_config(
                target_panel, self.spec_id, line=self._line, key=self._key, show_diff=True,
            )

    def _on_inspect_clicked(self, _btn):
        target_panel = self._resolve_panel()
        if target_panel is not None:
            import panel_configs
            panel_configs.open_config(
                target_panel, self.spec_id, line=self._line, key=self._key,
            )


# ---------------------------------------------------------------------------
# LiveBindingRegistry (module singleton LIVE, §3.3 + B1/B2/B4)
# ---------------------------------------------------------------------------
@dataclass
class _Binding:
    panel: object
    key: str
    widget: Gtk.Widget
    setter: Callable[[live_probe.LiveValue], None]
    config_id: str | None
    page_key: str
    row: Gtk.Widget | None = None
    on_probe_start: Callable[[], None] | None = None
    on_probe_end: Callable[[], None] | None = None
    mapped: bool = False
    monitored_path: str | None = None


@dataclass
class _StripBinding:
    spec_id: str
    strip: ConfigProvenanceStrip
    page_key: str
    kdl_paths: tuple[tuple[str, ...], ...] = ()
    mapped: bool = False


class LiveBindingRegistry:
    """Coalesced page-level & map-triggered live probe coordinator, 15 s ticker, FileMonitor & summary bus."""

    def __init__(self):
        self._bindings: list[_Binding] = []
        self._by_key: dict[str, list[_Binding]] = {}
        self._strips_by_spec: dict[str, list[ConfigProvenanceStrip]] = {}
        self._strip_bindings: list[_StripBinding] = []
        self._last_values: dict[str, live_probe.LiveValue] = {}
        self._summary_cbs: list[Callable[[str, dict], None]] = []
        self._pending_keys: set[str] = set()
        self._pending_pages: set[str] = set()
        self._pages_probed: set[str] = set()
        self._active_page: str | None = None
        self._idle_source: int | None = None
        self._poll_source: int | None = None
        self._in_flight: bool = False
        self._in_flight_pages: set[str] = set()
        self._monitors: dict[str, tuple[Gio.FileMonitor, int, dict[str, int]]] = {}
        self._monitor_debounce: dict[str, int] = {}

    def reset(self) -> None:
        """Clear all registered bindings, timers and file monitors (useful in tests)."""
        if self._idle_source is not None:
            GLib.source_remove(self._idle_source)
            self._idle_source = None
        if self._poll_source is not None:
            GLib.source_remove(self._poll_source)
            self._poll_source = None
        for sid in list(self._monitor_debounce.values()):
            GLib.source_remove(sid)
        self._monitor_debounce.clear()
        for mon, _rc, _keys in self._monitors.values():
            try:
                mon.cancel()
            except (GLib.Error, RuntimeError) as exc:
                _LOG.debug("FileMonitor cancel failed: %s", exc)
        self._monitors.clear()
        self._bindings.clear()
        self._by_key.clear()
        self._strips_by_spec.clear()
        self._strip_bindings.clear()
        self._last_values.clear()
        self._summary_cbs.clear()
        self._pending_keys.clear()
        self._pending_pages.clear()
        self._pages_probed.clear()
        self._in_flight_pages.clear()
        self._active_page = None
        self._in_flight = False

    def register(self, panel, key: str, widget: Gtk.Widget, setter: Callable[[live_probe.LiveValue], None],
                 config_id: str | None = None, *, page_key: str | None = None,
                 row: Gtk.Widget | None = None,
                 on_probe_start: Callable[[], None] | None = None,
                 on_probe_end: Callable[[], None] | None = None) -> _Binding:
        cid = config_id if config_id is not None else capability_registry.BINDINGS.get(key)
        pkey = page_key or _page_for_key(key)
        binding = _Binding(
            panel=panel,
            key=key,
            widget=widget,
            setter=setter,
            config_id=cid,
            page_key=pkey,
            row=row or widget,
            on_probe_start=on_probe_start,
            on_probe_end=on_probe_end,
        )
        self._bindings.append(binding)
        self._by_key.setdefault(key, []).append(binding)

        target = binding.row or widget
        target.connect("map", lambda _w, b=binding: self._on_map(b))
        target.connect("unmap", lambda _w, b=binding: self._on_unmap(b))
        target.connect("destroy", lambda _w, b=binding: self.unregister(b))
        return binding

    def register_strip(self, spec_or_card, strip_or_config_id, kdl_paths=None, *,
                       page_key: str | None = None) -> ConfigProvenanceStrip | None:
        """Register a ``ConfigProvenanceStrip`` or attach KDL node paths to a card's strip.

        Supports both:
        - ``register_strip(spec_id: str, strip: ConfigProvenanceStrip, *, page_key=None)``
        - ``register_strip(card: Gtk.Box, config_id: str, kdl_paths: Iterable, *, page_key=None)``
        """
        if isinstance(spec_or_card, str) and isinstance(strip_or_config_id, ConfigProvenanceStrip):
            spec_id = spec_or_card
            strip = strip_or_config_id
        else:
            card = spec_or_card
            spec_id = str(strip_or_config_id)
            strips = list(getattr(card, "provenance_strips", ()))
            strip = next((s for s in strips if s.spec_id == spec_id), None)
            if strip is None:
                strip = getattr(card, "provenance_strip", None)
            if strip is None:
                return None

        pkey = page_key or strip.page_key or _SPEC_TO_PAGE.get(spec_id) or "quick"
        strip.page_key = pkey

        norm_paths: tuple[tuple[str, ...], ...] = ()
        if kdl_paths:
            norm_paths = tuple(kdl_resolver._normalize_path(p) for p in kdl_paths if p)

        existing = next((sb for sb in self._strip_bindings if sb.strip is strip), None)
        if existing is not None:
            if existing.spec_id != spec_id:
                self._reindex_strip_spec(strip, existing.spec_id, spec_id)
                existing.spec_id = spec_id
            existing.page_key = pkey
            if norm_paths:
                existing.kdl_paths = norm_paths
            if existing.kdl_paths:
                self._apply_kdl_strip(existing, kdl_resolver.KdlIndex())
            return strip

        sb = _StripBinding(spec_id=spec_id, strip=strip, page_key=pkey, kdl_paths=norm_paths)
        self._strip_bindings.append(sb)
        self._strips_by_spec.setdefault(spec_id, []).append(strip)
        strip.connect("map", lambda _w, item=sb: self._on_strip_map(item))
        strip.connect("unmap", lambda _w, item=sb: self._on_strip_unmap(item))
        strip.connect("destroy", lambda _w, item=sb: self._unregister_strip(item))

        if sb.kdl_paths:
            self._apply_kdl_strip(sb, kdl_resolver.KdlIndex())
        else:
            for lv in self._last_values.values():
                if lv.config_id == spec_id:
                    strip.update_from_live(lv)
                    break
        return strip

    def _reindex_strip_spec(self, strip: ConfigProvenanceStrip, old_spec: str, new_spec: str) -> None:
        if old_spec == new_spec:
            return
        old_bucket = self._strips_by_spec.get(old_spec)
        if old_bucket and strip in old_bucket:
            old_bucket.remove(strip)
            if not old_bucket:
                self._strips_by_spec.pop(old_spec, None)
        new_bucket = self._strips_by_spec.setdefault(new_spec, [])
        if strip not in new_bucket:
            new_bucket.append(strip)
        for sb in self._strip_bindings:
            if sb.strip is strip:
                sb.spec_id = new_spec

    def _unregister_strip(self, sb: _StripBinding) -> None:
        sb.mapped = False
        if sb in self._strip_bindings:
            self._strip_bindings.remove(sb)
        bucket = self._strips_by_spec.get(sb.spec_id)
        if bucket and sb.strip in bucket:
            bucket.remove(sb.strip)
            if not bucket:
                self._strips_by_spec.pop(sb.spec_id, None)
        self._maybe_stop_poll_timer()

    def _on_strip_updated(self, strip: ConfigProvenanceStrip) -> None:
        if strip.page_key:
            self._emit_summary(strip.page_key)

    def _apply_kdl_strip(self, sb: _StripBinding, idx: kdl_resolver.KdlIndex) -> None:
        if not sb.kdl_paths or sb.strip.in_destruction():
            return
        parts: list[str] = []
        primary_res: kdl_resolver.KdlResolution | None = None
        shadowed_notes: list[str] = []

        for node_path in sb.kdl_paths:
            if len(node_path) == 2 and node_path[0].startswith("window-rules-games:"):
                try:
                    r_idx = int(node_path[0].split(":", 1)[1])
                except ValueError:
                    r_idx = 0
                res = idx.effective_game_rule(node_path[1], rule_index=r_idx)
                label_key = node_path[1]
            else:
                res = idx.effective(node_path)
                label_key = node_path[-1]
            if res.effective is not None:
                if primary_res is None:
                    primary_res = res
                val_txt = _format_value_short(res.value)
                short_k = label_key.replace("xcursor-", "").replace("hide-when-typing", "hide").replace("default-column-width", "width")
                parts.append(f"{short_k}={val_txt}")
                if res.shadowed:
                    note = res.summary_text()
                    if note not in shadowed_notes:
                        shadowed_notes.append(note)

        if primary_res is not None and primary_res.effective is not None:
            hit = primary_res.effective
            tip = " · ".join(shadowed_notes) if shadowed_notes else primary_res.summary_text()
            vals_str = " · ".join(parts)
            sb.strip.update_manual(
                live_probe.SYNC_LIVE,
                hit.path,
                line=hit.line,
                values_text=vals_str,
                tooltip=tip,
                detail=tip,
                spec_id=hit.config_id or sb.spec_id,
            )

    def unregister(self, binding: _Binding) -> None:
        self._on_unmap(binding)
        if binding in self._bindings:
            self._bindings.remove(binding)
        bucket = self._by_key.get(binding.key)
        if bucket and binding in bucket:
            bucket.remove(binding)
            if not bucket:
                self._by_key.pop(binding.key, None)

    def _resolve_watch_path(self, binding: _Binding) -> str | None:
        lv = self._last_values.get(binding.key)
        if lv and lv.path and Path(lv.path).exists():
            return lv.path
        if binding.config_id:
            try:
                import config_files_backend as cfg_be
                if binding.config_id in cfg_be.SPEC_MAP:
                    p = cfg_be.resolve_path(binding.config_id)
                    if p.exists():
                        return str(p)
            except (ImportError, KeyError, OSError, ValueError) as exc:
                _LOG.debug("Unable to resolve watch path for %s: %s", binding.config_id, exc)
        return None

    def _retain_monitor(self, path: str, key: str) -> None:
        if path in self._monitors:
            mon, rc, key_counts = self._monitors[path]
            key_counts[key] = key_counts.get(key, 0) + 1
            self._monitors[path] = (mon, rc + 1, key_counts)
            return
        try:
            gfile = Gio.File.new_for_path(path)
            mon = gfile.monitor_file(Gio.FileMonitorFlags.NONE, None)
            mon.connect("changed", self._on_file_changed, path)
            self._monitors[path] = (mon, 1, {key: 1})
        except (GLib.Error, OSError, RuntimeError) as exc:
            _LOG.debug("Unable to watch file %s: %s", path, exc)

    def _release_monitor(self, path: str, key: str) -> None:
        entry = self._monitors.get(path)
        if not entry:
            return
        mon, rc, key_counts = entry
        rem = key_counts.get(key, 0) - 1
        if rem <= 0:
            key_counts.pop(key, None)
        else:
            key_counts[key] = rem
        if rc <= 1 or not key_counts:
            self._monitors.pop(path, None)
            try:
                mon.cancel()
            except (GLib.Error, RuntimeError) as exc:
                _LOG.debug("FileMonitor cancel failed for %s: %s", path, exc)
        else:
            self._monitors[path] = (mon, rc - 1, key_counts)

    def _on_file_changed(self, _mon, _file, _other, event_type, path: str) -> None:
        if event_type not in (
            Gio.FileMonitorEvent.CHANGED,
            Gio.FileMonitorEvent.CHANGES_DONE_HINT,
            Gio.FileMonitorEvent.CREATED,
            Gio.FileMonitorEvent.DELETED,
            Gio.FileMonitorEvent.ATTRIBUTE_CHANGED,
        ):
            return
        prev = self._monitor_debounce.pop(path, None)
        if prev is not None:
            GLib.source_remove(prev)

        def _fire():
            self._monitor_debounce.pop(path, None)
            entry = self._monitors.get(path)
            if entry:
                self.refresh(tuple(entry[2]))
            return GLib.SOURCE_REMOVE

        self._monitor_debounce[path] = GLib.timeout_add(250, _fire)

    def _on_map(self, binding: _Binding) -> None:
        if not binding.mapped:
            binding.mapped = True
            watch = self._resolve_watch_path(binding)
            if watch:
                binding.monitored_path = watch
                self._retain_monitor(watch, binding.key)
            self._ensure_poll_timer()
        self._active_page = binding.page_key
        # Probe ALL keys registered to this page (not just the visible subtab).
        self._schedule_page(binding.page_key)

    def _on_unmap(self, binding: _Binding) -> None:
        if binding.mapped:
            binding.mapped = False
            if binding.monitored_path:
                self._release_monitor(binding.monitored_path, binding.key)
                binding.monitored_path = None
            self._maybe_stop_poll_timer()

    def _on_strip_map(self, sb: _StripBinding) -> None:
        if not sb.mapped:
            sb.mapped = True
            self._ensure_poll_timer()
        self._active_page = sb.page_key
        self._schedule_page(sb.page_key)

    def _on_strip_unmap(self, sb: _StripBinding) -> None:
        if sb.mapped:
            sb.mapped = False
            self._maybe_stop_poll_timer()

    def _any_mapped(self) -> bool:
        return any(b.mapped for b in self._bindings) or any(sb.mapped for sb in self._strip_bindings)

    def _ensure_poll_timer(self) -> None:
        if self._poll_source is None and self._any_mapped():
            self._poll_source = GLib.timeout_add_seconds(15, self._periodic_tick)

    def _maybe_stop_poll_timer(self) -> None:
        if not self._any_mapped():
            if self._poll_source is not None:
                GLib.source_remove(self._poll_source)
                self._poll_source = None
            if self._idle_source is not None:
                GLib.source_remove(self._idle_source)
                self._idle_source = None
            for src in tuple(self._monitor_debounce.values()):
                GLib.source_remove(src)
            self._monitor_debounce.clear()
            self._pending_keys.clear()
            self._pending_pages.clear()

    def _periodic_tick(self) -> bool:
        if not self._any_mapped():
            self._poll_source = None
            return GLib.SOURCE_REMOVE
        self.refresh_visible()
        return GLib.SOURCE_CONTINUE

    def _schedule(self, key: str) -> None:
        self._pending_keys.add(key)
        if self._idle_source is None:
            self._idle_source = GLib.idle_add(self._flush_pending)

    def _schedule_page(self, page_key: str) -> None:
        if not page_key:
            return
        self._pending_pages.add(page_key)
        if self._idle_source is None:
            self._idle_source = GLib.idle_add(self._flush_pending)

    def _keys_for_page(self, page_key: str) -> list[str]:
        keys = {b.key for b in self._bindings if b.page_key == page_key}
        keys.update(k for k in capability_registry.CAPABILITIES if _page_for_key(k) == page_key)
        return sorted(keys)

    def _pick_panel(self, keys: list[str], pages: set[str] | None = None):
        for k in keys:
            for b in self._by_key.get(k, ()):
                if b.panel is not None and callable(getattr(b.panel, "work", None)):
                    return b.panel
        if pages:
            for sb in self._strip_bindings:
                if sb.page_key in pages and sb.strip.panel is not None and callable(getattr(sb.strip.panel, "work", None)):
                    return sb.strip.panel
        for b in self._bindings:
            if b.panel is not None and callable(getattr(b.panel, "work", None)):
                return b.panel
        return None

    def _flush_pending(self) -> bool:
        self._idle_source = None
        pages = set(self._pending_pages)
        self._pending_pages.clear()
        keys = set(self._pending_keys)
        self._pending_keys.clear()
        for p in pages:
            keys.update(self._keys_for_page(p))
            self._pages_probed.add(p)
        if keys or pages:
            self._run_probe(sorted(keys), pages=pages)
        return GLib.SOURCE_REMOVE

    def _run_probe(self, keys: list[str], *, pages: set[str] | None = None) -> None:
        pages_set = set(pages or ())
        for k in keys:
            pages_set.add(_page_for_key(k))
        panel = self._pick_panel(keys, pages=pages_set)
        if panel is None and not self._any_mapped() and not self._bindings and not self._strip_bindings:
            return
        started_bindings: list[_Binding] = []
        for k in keys:
            for b in self._by_key.get(k, ()):
                if b.mapped and callable(b.on_probe_start) and panel is not None:
                    b.on_probe_start()
                    started_bindings.append(b)

        strip_targets = [sb for sb in self._strip_bindings if sb.page_key in pages_set]
        need_kdl = any(sb.kdl_paths for sb in strip_targets)
        key_specs = {capability_registry.BINDINGS.get(k) for k in keys}
        plain_strips = [
            sb for sb in strip_targets
            if (not sb.kdl_paths)
            and (not getattr(sb.strip, "_secondary_shadow", False))
            and sb.spec_id not in key_specs
            and sb.strip._sync == live_probe.SYNC_UNKNOWN
        ]
        self._in_flight = True
        self._in_flight_pages.update(pages_set)

        def _end_started(ended: set[int] | None = None) -> None:
            for b in started_bindings:
                if ended is not None and id(b) in ended:
                    continue
                if callable(b.on_probe_end):
                    try:
                        b.on_probe_end()
                    except Exception as exc:
                        _LOG.debug("on_probe_end failed for %s: %s", b.key, exc)

        def _clear_inflight() -> None:
            self._in_flight_pages.difference_update(pages_set)
            self._in_flight = bool(self._in_flight_pages)

        def op():
            probed = capability_registry.probe_live_values(keys) if keys else {}
            kdl_idx = kdl_resolver.KdlIndex() if need_kdl else None
            strip_statuses: dict[str, dict] = {}
            if plain_strips:
                try:
                    import config_files_backend as cfg_be
                except ImportError as exc:
                    _LOG.debug("Unable to import config_files_backend for strip probe: %s", exc)
                    cfg_be = None
                if cfg_be is not None:
                    for sb in plain_strips:
                        if sb.spec_id in strip_statuses:
                            continue
                        try:
                            strip_statuses[sb.spec_id] = cfg_be.sync_status(sb.spec_id)
                        except Exception as exc:
                            _LOG.debug("sync_status failed for %s: %s", sb.spec_id, exc)
            return probed, kdl_idx, strip_statuses

        def done(payload):
            _clear_inflight()
            results, kdl_idx, strip_statuses = payload
            ended = self._apply_results(results, pages=pages_set, kdl_idx=kdl_idx, strip_statuses=strip_statuses)
            _end_started(ended)

        def fail(_err):
            _clear_inflight()
            _end_started()

        try:
            _dispatch_work(panel, op, done, fail, commit=False)
        except BaseException:
            _clear_inflight()
            _end_started()
            raise

    def _apply_results(self, results: dict[str, live_probe.LiveValue], *,
                       pages: set[str] | None = None,
                       kdl_idx: kdl_resolver.KdlIndex | None = None,
                       strip_statuses: dict[str, dict] | None = None) -> set[int]:
        touched_pages: set[str] = set(pages or ())
        ended_bindings: set[int] = set()
        for key, lv in results.items():
            self._last_values[key] = lv
            touched_pages.add(_page_for_key(key))
            for b in list(self._by_key.get(key, ())):
                try:
                    b.setter(lv)
                except Exception as exc:
                    _LOG.debug("Live binding setter failed for %s: %s", key, exc)
                if callable(b.on_probe_end):
                    ended_bindings.add(id(b))
                    try:
                        b.on_probe_end()
                    except Exception as exc:
                        _LOG.debug("Live binding on_probe_end failed for %s: %s", key, exc)
                if b.mapped and lv.path and not b.monitored_path and Path(lv.path).exists():
                    b.monitored_path = lv.path
                    self._retain_monitor(lv.path, key)
            if lv.config_id:
                for strip in list(self._strips_by_spec.get(lv.config_id, ())):
                    # Don't overwrite KDL-bound strips (e.g. cursor size/hide) with an unrelated key
                    sb = next((item for item in self._strip_bindings if item.strip is strip), None)
                    if sb is not None and sb.kdl_paths:
                        continue
                    try:
                        strip.update_from_live(lv)
                    except Exception as exc:
                        _LOG.debug("Strip update_from_live failed for %s: %s", lv.config_id, exc)

        if kdl_idx is not None:
            for sb in list(self._strip_bindings):
                if sb.kdl_paths and sb.page_key in touched_pages:
                    try:
                        self._apply_kdl_strip(sb, kdl_idx)
                    except Exception as exc:
                        _LOG.debug("KDL strip update failed for %s: %s", sb.spec_id, exc)

        if strip_statuses:
            for sb in list(self._strip_bindings):
                if sb.spec_id in strip_statuses and not sb.kdl_paths and sb.strip._sync == live_probe.SYNC_UNKNOWN:
                    st = strip_statuses[sb.spec_id]
                    try:
                        sb.strip.update_manual(
                            st.get("sync", live_probe.SYNC_UNKNOWN),
                            sb.strip._path,
                            detail=st.get("detail", ""),
                        )
                    except Exception as exc:
                        _LOG.debug("Strip update_manual failed for %s: %s", sb.spec_id, exc)

        for page_key in touched_pages:
            self._emit_summary(page_key)
        return ended_bindings

    def notify_live_value(self, lv: live_probe.LiveValue) -> None:
        """Push an updated ``LiveValue`` (e.g., after read-after-write verification) to strips & summary."""
        self._last_values[lv.key] = lv
        if lv.config_id:
            for strip in list(self._strips_by_spec.get(lv.config_id, ())):
                sb = next((item for item in self._strip_bindings if item.strip is strip), None)
                if sb is not None and sb.kdl_paths:
                    continue
                try:
                    strip.update_from_live(lv)
                except Exception as exc:
                    _LOG.debug("Strip notify update failed for %s: %s", lv.config_id, exc)
        self._emit_summary(_page_for_key(lv.key))

    def refresh(self, keys=None) -> None:
        if keys is None:
            self.refresh_visible()
            return
        target = list(dict.fromkeys(keys))
        if target:
            self._run_probe(target)

    def refresh_page(self, page_key: str) -> None:
        if not page_key:
            return
        self._pending_pages.discard(page_key)
        page_keys = self._keys_for_page(page_key)
        self._pending_keys.difference_update(page_keys)
        self._pages_probed.add(page_key)
        if page_key in self._in_flight_pages:
            return
        self._run_probe(page_keys, pages={page_key})

    def refresh_visible(self) -> None:
        visible_pages = {b.page_key for b in self._bindings if b.mapped}
        visible_pages.update(sb.page_key for sb in self._strip_bindings if sb.mapped)
        if self._active_page:
            visible_pages.add(self._active_page)
        if not visible_pages:
            return
        keys: set[str] = set()
        for p in visible_pages:
            keys.update(self._keys_for_page(p))
            self._pages_probed.add(p)
        self._run_probe(sorted(keys), pages=visible_pages)

    @staticmethod
    def _bucket_for_sync(sync: str) -> str:
        if sync in (live_probe.SYNC_LIVE, live_probe.SYNC_RO):
            return "live"
        if sync == live_probe.SYNC_PREF:
            return "pref"
        if sync == live_probe.SYNC_DRIFT:
            return "drift"
        if sync == live_probe.SYNC_REBOOT:
            return "reboot"
        if sync == live_probe.SYNC_RUNTIME:
            return "runtime"
        return "unknown"

    def summary(self, page_key: str, *, update_active: bool = True) -> dict:
        if update_active:
            self._active_page = page_key
        counts: dict = {
            "bound": 0,
            "live": 0,
            "pref": 0,
            "drift": 0,
            "reboot": 0,
            "runtime": 0,
            "unknown": 0,
            "drift_keys": [],
        }
        page_keys = {b.key for b in self._bindings if b.page_key == page_key}
        if not page_keys:
            page_keys = {k for k in capability_registry.CAPABILITIES if _page_for_key(k) == page_key}

        bound_specs_from_keys: set[str] = set()
        for key in sorted(page_keys):
            cid = capability_registry.BINDINGS.get(key)
            if cid:
                bound_specs_from_keys.add(cid)
            lv = self._last_values.get(key)
            if lv is None:
                counts["unknown"] += 1
            else:
                if lv.config_id:
                    bound_specs_from_keys.add(lv.config_id)
                bucket = self._bucket_for_sync(lv.sync)
                counts[bucket] += 1
                if bucket == "drift":
                    counts["drift_keys"].append(key)

        # Count strip-only bindings (cards with config_id/kdl_paths and no omni_* key on this page).
        seen_strip_only_specs: set[str] = set()
        strip_only_count = 0
        for sb in self._strip_bindings:
            if sb.page_key != page_key or getattr(sb.strip, "_secondary_shadow", False):
                continue
            if sb.kdl_paths:
                # Each KDL-bound card strip tracks a distinct set of KDL properties.
                strip_only_count += 1
                bucket = self._bucket_for_sync(sb.strip._sync)
                counts[bucket] += 1
                if bucket == "drift":
                    counts["drift_keys"].append(sb.spec_id)
            elif sb.spec_id not in bound_specs_from_keys and sb.spec_id not in seen_strip_only_specs:
                seen_strip_only_specs.add(sb.spec_id)
                strip_only_count += 1
                bucket = self._bucket_for_sync(sb.strip._sync)
                counts[bucket] += 1
                if bucket == "drift":
                    counts["drift_keys"].append(sb.spec_id)

        counts["bound"] = len(page_keys) + strip_only_count

        # If page is shown and hasn't been probed yet, auto-schedule a full page probe asynchronously.
        if (
            page_key not in self._pages_probed
            and counts["unknown"] > 0
            and self._pick_panel(sorted(page_keys), pages={page_key}) is not None
        ):
            self._schedule_page(page_key)
        return counts

    def connect_summary(self, cb: Callable[[str, dict], None]) -> Callable[[], None]:
        if callable(cb) and cb not in self._summary_cbs:
            self._summary_cbs.append(cb)

        def _unsub():
            if cb in self._summary_cbs:
                self._summary_cbs.remove(cb)

        return _unsub

    def _emit_summary(self, page_key: str) -> None:
        snap = self.summary(page_key, update_active=False)
        for cb in list(self._summary_cbs):
            try:
                cb(page_key, snap)
            except Exception as exc:
                _LOG.debug("Summary listener failed for %s: %s", page_key, exc)


LIVE = LiveBindingRegistry()


# ---------------------------------------------------------------------------
# Terminal & Inline Package Installation Helpers
# ---------------------------------------------------------------------------
def run_terminal_command(argv: list[str], *, title: str = "") -> list[str]:
    """Return safe argv to launch a real command inside the user's held terminal."""
    win_title = title or tr("Selandia Utility", "Selandia 工具终端")
    return [
        sys.executable, "-B", str(BASE / "shell/component_preferences.py"),
        "terminal", "--class", "selandia-settings", "--title", win_title, "--hold",
        "--", *argv,
    ]


_AUR_FALLBACK_CACHE: frozenset[str] | None = None


def _aur_fallback_packages() -> frozenset[str]:
    global _AUR_FALLBACK_CACHE
    if _AUR_FALLBACK_CACHE is None:
        try:
            _, base_aur = software_deps.parse_base_packages_txt()
            _AUR_FALLBACK_CACHE = frozenset(base_aur)
        except Exception:
            _AUR_FALLBACK_CACHE = frozenset()
    return _AUR_FALLBACK_CACHE


def _lookup_pkg_meta(pkg_name: str) -> tuple[str, str]:
    """Return ``(source, localized_role)`` for a package across all submenu definitions."""
    for deps in software_deps.SUBMENU_DEPS.values():
        for dep in deps:
            if dep.package == pkg_name:
                return dep.source, tr(dep.role_en, dep.role_zh)
    if pkg_name in _AUR_FALLBACK_CACHE if _AUR_FALLBACK_CACHE else pkg_name in _aur_fallback_packages():
        return "aur", ""
    return "repo", ""


def _split_repo_aur(packages: list[str] | tuple[str, ...]) -> tuple[list[str], list[str]]:
    repo: list[str] = []
    aur: list[str] = []
    seen: set[str] = set()
    for pkg in packages:
        if not pkg or pkg in seen:
            continue
        seen.add(pkg)
        src, _ = _lookup_pkg_meta(pkg)
        (aur if src == "aur" else repo).append(pkg)
    return repo, aur


def _launch_package_install(packages: list[str] | tuple[str, ...], *, panel=None, anchor: Gtk.Widget | None = None):
    """Launch an interactive terminal installer for missing packages (never partial-upgrades)."""
    repo_pkgs, aur_pkgs = _split_repo_aur(packages)
    if not repo_pkgs and not aur_pkgs:
        return
    names = ", ".join(repo_pkgs + aur_pkgs)
    target_panel = panel
    if target_panel is None and anchor is not None:
        top = anchor.get_toplevel()
        if hasattr(top, "launch_external"):
            target_panel = top
    try:
        cmd = software_deps.run_terminal_install(
            repo_pkgs, aur_pkgs,
            title=tr(f"Install {names}", f"安装软件：{names}"),
        )
    except (ValueError, RuntimeError) as err:
        if target_panel is not None and hasattr(target_panel, "feedback"):
            target_panel.feedback(str(err) or type(err).__name__, True)
        return
    if target_panel is not None and hasattr(target_panel, "launch_external"):
        target_panel.launch_external(cmd)
    else:
        try:
            subprocess.Popen(cmd, start_new_session=True)
        except OSError:
            pass
    if target_panel is not None and hasattr(target_panel, "feedback"):
        preview = software_deps.build_install_command_preview(repo_pkgs, aur_pkgs)
        target_panel.feedback(tr("Opened terminal installer: ", "已打开终端执行安装：") + preview)


def inline_install_callout(missing_pkgs: list[str] | tuple[str, ...], *, panel=None,
                           any_of: bool = False) -> Gtk.Box:
    """Contextual inline missing-software notice + one-click Install button for one feature module."""
    pkgs = list(dict.fromkeys(missing_pkgs))
    install_targets = pkgs[:1] if any_of and len(pkgs) > 1 else pkgs
    repo_pkgs, aur_pkgs = _split_repo_aur(install_targets)
    names_disp = " / ".join(pkgs) if any_of else ", ".join(pkgs)
    role_hints = [role for p in pkgs[:2] if (role := _lookup_pkg_meta(p)[1])]
    role_suffix = f" · {role_hints[0]}" if len(role_hints) == 1 else ""

    bar = style(Gtk.Box(spacing=10), "module-install-bar")
    ic = icon("system-software-install-symbolic", 16)
    ic.set_valign(Gtk.Align.CENTER)
    pack(bar, ic)

    text_col = pack(bar, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=1), True)
    pack(text_col, wrap_label(
        tr(f"Software not installed: {names_disp}", f"未安装所需软件：{names_disp}"),
        "module-install-pkg",
    ))
    pack(text_col, wrap_label(
        tr("Install to unlock this module" + role_suffix, "安装后即可自动启用该功能模块" + role_suffix),
        "module-install-hint",
    ))

    btn_label = (
        tr(f"Install {install_targets[0]}", f"安装 {install_targets[0]}")
        if len(install_targets) == 1
        else tr(f"Install ({len(install_targets)})", f"一键安装（{len(install_targets)}）")
    )
    btn = style(Gtk.Button(label=btn_label), "accent-button")
    btn.get_style_context().add_class("small-button")
    btn.set_valign(Gtk.Align.CENTER)
    btn.set_tooltip_text(software_deps.build_install_command_preview(repo_pkgs, aur_pkgs))
    btn.connect("clicked", lambda b: _launch_package_install(install_targets, panel=panel, anchor=b))
    pack(bar, btn)
    bar.install_button = btn
    return bar


def capability_badge(live: bool = False, *, requires: tuple[str, ...] = (),
                     any_of: bool = False, installed_pkgs: set[str] | None = None) -> Gtk.Label:
    """Honest semantic chip: missing software -> warn, live wired -> ok, pending backend -> muted."""
    if requires:
        ok, missing = capability_registry.check_packages(requires, any_of=any_of, installed_pkgs=installed_pkgs)
        if not ok:
            miss_txt = " / ".join(missing) if any_of else ", ".join(missing)
            badge = status_badge(tr(f"Not installed: {miss_txt}", f"未安装 {miss_txt}"), "warn")
            badge.set_tooltip_text(tr(
                f"Click Install inside this card to install {miss_txt} and enable this module.",
                f"点击本模块内的安装按钮安装 {miss_txt} 后即可启用。",
            ))
            return badge
    if live:
        return status_badge(tr("LIVE", "实时接入"), "ok")
    badge = status_badge(tr("Backend pending", "待接后端"), "")
    badge.set_tooltip_text(tr(
        "Control unavailable until its backend handler is connected.",
        "后端处理程序未接入，此项暂不可用。",
    ))
    return badge


def bento_card(title: str, subtitle: str = "", *, icon_name: str | None = None,
               live: bool | None = None, requires: tuple[str, ...] = (),
               any_of: bool = False, header_extra: Gtk.Widget | None = None,
               installed_pkgs: set[str] | None = None, panel=None,
               config_id: str | tuple[str, ...] | None = None,
               page_key: str | None = None) -> Gtk.Box:
    """Settings card container with inline package install prompt and optional ConfigProvenanceStrip."""
    card = style(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10), "card")
    card.get_style_context().add_class("bento-card")
    hdr = pack(card, Gtk.Box(spacing=8))
    if icon_name:
        ic_wrap = style(Gtk.Box(), "bento-icon-wrap")
        ic_wrap.set_valign(Gtk.Align.CENTER)
        pack(ic_wrap, icon(icon_name, 16))
        pack(hdr, ic_wrap)
    title_col = pack(hdr, Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=1), True)
    pack(title_col, wrap_label(title, "section-title"))
    if subtitle:
        pack(title_col, wrap_label(subtitle, "hint"))
    if header_extra is not None:
        header_extra.set_valign(Gtk.Align.CENTER)
        pack(hdr, header_extra)
    missing: list[str] = []
    if requires:
        ok, missing = capability_registry.check_packages(requires, any_of=any_of, installed_pkgs=installed_pkgs)
        if not ok:
            card.get_style_context().add_class("module-missing")
    if live is not None or requires:
        badge = capability_badge(bool(live), requires=requires, any_of=any_of, installed_pkgs=installed_pkgs)
        badge.set_valign(Gtk.Align.CENTER)
        pack(hdr, badge)
    if missing:
        callout = inline_install_callout(missing, panel=panel, any_of=any_of)
        pack(card, callout)
        card.install_callout = callout

    if config_id:
        ids = (config_id,) if isinstance(config_id, str) else tuple(config_id)
        strips: list[ConfigProvenanceStrip] = []
        # pack_end pins provenance strips cleanly to the bottom even as controls are pack_start'ed.
        for sid in reversed(ids):
            strip = ConfigProvenanceStrip(sid, panel=panel, page_key=page_key)
            card.pack_end(strip, False, False, 0)
            LIVE.register_strip(sid, strip, page_key=page_key)
            strips.insert(0, strip)
        card.provenance_strips = strips
        card.provenance_strip = strips[0] if strips else None
    return card


def _lock_widget(cap: dict, *, panel=None) -> Gtk.Widget:
    """For missing software, return a clickable inline Install button; otherwise a status badge."""
    missing = cap.get("missing") or []
    if missing:
        any_of = bool(cap.get("any_of", False))
        install_targets = list(missing[:1]) if (any_of and len(missing) > 1) else list(missing)
        repo_pkgs, aur_pkgs = _split_repo_aur(install_targets)
        btn_label = (
            tr(f"Install {install_targets[0]}", f"安装 {install_targets[0]}")
            if len(install_targets) == 1
            else tr(f"Install ({len(install_targets)})", f"一键安装（{len(install_targets)}）")
        )
        btn = style(Gtk.Button(label=btn_label), "small-button")
        btn.get_style_context().add_class("cap-chip")
        btn.set_valign(Gtk.Align.CENTER)
        sep = " / " if any_of else ", "
        btn.set_tooltip_text(
            tr(f"Software not installed ({sep.join(missing)}) · Click to install: ",
               f"软件未安装（{sep.join(missing)}）· 点击立即安装：")
            + software_deps.build_install_command_preview(repo_pkgs, aur_pkgs)
        )
        btn.connect("clicked", lambda b: _launch_package_install(install_targets, panel=panel, anchor=b))
        return btn
    chip = status_badge(cap["badge"], cap["badge_kind"])
    chip.get_style_context().add_class("cap-chip")
    chip.set_valign(Gtk.Align.CENTER)
    chip.set_tooltip_text(cap["reason"])
    return chip


class DependencyStrip(Gtk.Box):
    """Compatibility helper retained for tests; no longer rendered on Control Center pages."""

    def __init__(self, page_key: str, panel, *, installed_pkgs: set[str] | None = None, on_refresh=None):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        self.page_key = page_key
        self.panel = panel
        self._on_refresh = on_refresh
        self.install_all_btn: Gtk.Button | None = None
        self.per_pkg_install_buttons: dict[str, Gtk.Button] = {}
        self.status_data: dict = {}
        self.reload(installed_pkgs=installed_pkgs)

    def reload(self, *, installed_pkgs: set[str] | None = None):
        for child in self.get_children():
            child.destroy()
        self.install_all_btn = None
        self.per_pkg_install_buttons = {}
        st = software_deps.submenu_status(self.page_key, installed_pkgs=installed_pkgs)
        self.status_data = st
        if st["all_installed"] or st["total"] == 0:
            self.set_no_show_all(True)
            self.hide()
            return
        self.set_no_show_all(False)
        callout = inline_install_callout(st["missing_all"], panel=self.panel)
        pack(self, callout)
        self.install_all_btn = callout.install_button
        for pkg in st["missing_all"]:
            btn = style(Gtk.Button(label=tr(f"Install {pkg}", f"安装 {pkg}")), "small-button")
            btn.connect("clicked", lambda b, p=pkg: _launch_package_install([p], panel=self.panel, anchor=b))
            self.per_pkg_install_buttons[pkg] = btn
        self.show_all()


class SubtabBar(Gtk.Box):
    """Segmented subtab switcher paired with a Gtk.Stack."""

    def __init__(self, tabs: tuple[tuple[str, str, str], ...], on_select=None):
        super().__init__(spacing=6)
        style(self, "md3-subtabs")
        self.tabs = tabs
        self._on_select = on_select
        self._guard = False
        self.buttons: dict[str, Gtk.ToggleButton] = {}
        self.current = tabs[0][0] if tabs else ""
        for key, en, zh in tabs:
            btn = Gtk.ToggleButton(label=tr(en, zh))
            btn.connect("toggled", self._toggled, key)
            pack(self, btn, True)
            self.buttons[key] = btn
        if self.current:
            self.select(self.current, notify=False)

    def _toggled(self, btn, key: str):
        if self._guard:
            return
        if not btn.get_active():
            if self.current == key:
                self._guard = True
                btn.set_active(True)
                self._guard = False
            return
        self.select(key, notify=True)

    def select(self, key: str, *, notify: bool = True):
        if key not in self.buttons:
            return
        self.current = key
        self._guard = True
        for k, b in self.buttons.items():
            active = k == key
            b.set_active(active)
            ctx = b.get_style_context()
            (ctx.add_class if active else ctx.remove_class)("active")
        self._guard = False
        if notify and callable(self._on_select):
            self._on_select(key)

    def cycle(self, delta: int):
        keys = [t[0] for t in self.tabs]
        if not keys:
            return
        idx = keys.index(self.current) if self.current in keys else 0
        self.select(keys[(idx + delta) % len(keys)], notify=True)


class PerformanceQuickStrip(Gtk.Box):
    """4-mode tactile quick performance mode switcher (Eco / Balanced / Performance / Gaming)."""

    def __init__(self, panel, *, compact: bool = False, on_changed=None):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self.panel = panel
        self.on_changed = on_changed
        self._compact = bool(compact)
        self._guard = False
        self._last_state: dict | None = None
        self.buttons: dict[str, Gtk.ToggleButton] = {}
        style(self, "perf-strip-card")

        hdr = pack(self, Gtk.Box(spacing=8))
        title_txt = tr("PERFORMANCE", "性能档位") if compact else tr("PERFORMANCE PROFILE", "性能档位与自动切换")
        pack(hdr, wrap_label(title_txt, "section-title"), True)
        self.auto_btn = style(Gtk.ToggleButton(label=tr("⚡ Auto Switch", "⚡ 自动切换")), "perf-auto-btn")
        self.auto_btn.set_tooltip_text(tr(
            "Switches to Gaming profile when a game starts and restores the baseline work profile on exit",
            "检测到游戏启动时自动切换游戏档位，退出后恢复日常档位",
        ))
        self.auto_btn.connect("toggled", self._on_auto_toggled)
        pack(hdr, self.auto_btn)
        self.hw_badge = pack(hdr, status_badge(tr("Balanced", "平衡模式"), "info"))
        self.gov_label = wrap_label("", "hint")
        self.gov_label.set_valign(Gtk.Align.CENTER)
        if compact:
            self.gov_label.set_no_show_all(True)
            self.gov_label.hide()
        else:
            pack(hdr, self.gov_label)

        row = pack(self, style(Gtk.Box(spacing=8), "perf-mode-row"))
        for spec in perf_backend.MODES:
            mode_id = spec["id"]
            btn = style(Gtk.ToggleButton(), "perf-mode-btn")
            btn.get_style_context().add_class(f"perf-{mode_id}")
            inner = Gtk.Box(orientation=Gtk.Orientation.VERTICAL if not compact else Gtk.Orientation.HORIZONTAL,
                            spacing=3 if not compact else 6)
            inner.set_halign(Gtk.Align.CENTER)
            top_line = pack(inner, Gtk.Box(spacing=6))
            top_line.set_halign(Gtk.Align.CENTER)
            pack(top_line, style(Gtk.Label(label=spec["glyph"]), "perf-glyph"))
            pack(top_line, style(Gtk.Label(label=tr(spec["en"], spec["zh"])), "perf-name"))
            if not compact:
                sub = wrap_label(tr(spec["short_en"], spec["short_zh"]), "hint")
                sub.set_justify(Gtk.Justification.CENTER)
                sub.set_xalign(0.5)
                pack(inner, sub)
            btn.add(inner)
            btn.set_tooltip_text(tr(spec["desc_en"], spec["desc_zh"]))
            btn.connect("toggled", self._on_toggled, mode_id)
            pack(row, btn, True)
            self.buttons[mode_id] = btn

        self.desc_label = pack(self, wrap_label("", "hint"))
        self.refresh()

    def refresh(self):
        if hasattr(self.panel, "work"):
            self.panel.work(perf_backend.read_state, self.apply_state)
        else:
            self.apply_state(perf_backend.read_state())

    def apply_state(self, st: dict):
        self._last_state = dict(st)
        mode = st.get("mode", "balanced")
        auto_on = bool(st.get("auto_dynamic", True))
        self._guard = True
        for key, btn in self.buttons.items():
            active = key == mode
            btn.set_active(active)
            ctx = btn.get_style_context()
            (ctx.add_class if active else ctx.remove_class)("active")
        if hasattr(self, "auto_btn"):
            self.auto_btn.set_active(auto_on)
            actx = self.auto_btn.get_style_context()
            (actx.add_class if auto_on else actx.remove_class)("active")
            self.auto_btn.set_label(tr("⚡ Auto: ON", "⚡ 自动切换：开") if auto_on else tr("⚡ Auto: OFF", "⚡ 自动切换：关"))
        self._guard = False
        self.hw_badge.set_text(f"{st.get('glyph', '')}  {st.get('label', mode)}")
        bctx = self.hw_badge.get_style_context()
        for cls in ("ok", "warn", "err", "info"):
            bctx.remove_class(cls)
        bctx.add_class({"eco": "ok", "balanced": "info", "performance": "warn", "gaming": "err"}.get(mode, "info"))
        epp = st.get("epp", "") or st.get("governor", "")
        gm = tr(" · GameMode ON", " · GameMode 运行中") if st.get("gamemode_active") else ""
        ppd_hint = "" if st.get("ppd_installed") else tr(
            " · Profile only (install power-profiles-daemon for ACPI hardware control)",
            " · 仅记录档位（安装 power-profiles-daemon 可接管硬件功耗）",
        )
        gov_txt = f"{epp}{gm}"
        self.gov_label.set_text(gov_txt)
        desc_parts = [st.get("description", "")]
        if self._compact and gov_txt:
            desc_parts.append(gov_txt)
        base_desc = " · ".join(p for p in desc_parts if p)
        self.desc_label.set_text(base_desc + ppd_hint)

    def _on_auto_toggled(self, btn):
        if self._guard:
            return
        enabled = bool(btn.get_active())

        def op():
            st = perf_backend.set_auto_policy(auto_dynamic=enabled)
            frontend_state.set_value("perf.auto_dynamic", enabled)
            try:
                import island
                island.send("perf", **perf_backend.bar_payload(st))
            except (ImportError, OSError, RuntimeError, ValueError) as exc:
                _LOG.debug("Unable to push perf auto state to island: %s", exc)
            return st

        def done(st):
            self.apply_state(st)
            if hasattr(self.panel, "sync_header_perf"):
                self.panel.sync_header_perf(st)
            if hasattr(self.panel, "feedback"):
                self.panel.feedback(tr(
                    "Dynamic Work/Gaming auto-switching enabled" if enabled else "Dynamic auto-switching paused (manual mode)",
                    "已开启游戏/办公实时自动切换" if enabled else "已切换为手动性能档位锁定",
                ))

        def fail(err):
            if self._last_state is not None:
                self.apply_state(self._last_state)
            else:
                self._guard = True
                try:
                    btn.set_active(not enabled)
                finally:
                    self._guard = False
            if hasattr(self.panel, "feedback"):
                self.panel.feedback(str(err), True)

        _dispatch_work(self.panel, op, done, fail, commit=True)

    def _on_toggled(self, btn, mode_id: str):
        if self._guard:
            return
        if not btn.get_active():
            self._guard = True
            btn.set_active(True)
            self._guard = False
            return

        def op():
            st = perf_backend.set_mode(mode_id)
            try:
                import island
                island.send("perf", **perf_backend.bar_payload(st))
            except (ImportError, OSError, RuntimeError, ValueError) as exc:
                _LOG.debug("Unable to push perf mode to island: %s", exc)
            return st

        def done(st):
            self.apply_state(st)
            if hasattr(self.panel, "sync_header_perf"):
                self.panel.sync_header_perf(st)
            if hasattr(self.panel, "feedback"):
                self.panel.feedback(tr(f"Performance mode: {st['label']}", f"已切换性能模式：{st['label']}"))
            if callable(self.on_changed):
                self.on_changed(st)

        def fail(err):
            if self._last_state is not None:
                self.apply_state(self._last_state)
            else:
                self._guard = True
                try:
                    btn.set_active(False)
                finally:
                    self._guard = False
            if hasattr(self.panel, "feedback"):
                self.panel.feedback(str(err), True)

        _dispatch_work(self.panel, op, done, fail, commit=True)


# ---------------------------------------------------------------------------
# Async, Live-Bound Omni Controls (§3.3)
# ---------------------------------------------------------------------------
def _verify_after_write(state_key: str, expected):
    """Run read-after-write verification safely; returns ``(lv, drifted)``."""
    try:
        lv = capability_registry.probe_live_value(state_key)
    except Exception:
        return None, False
    if lv is None or lv.sync in (live_probe.SYNC_UNKNOWN, live_probe.SYNC_PREF, live_probe.SYNC_ABSENT):
        return lv, False
    if isinstance(expected, bool):
        drifted = bool(lv.value) != expected
    elif isinstance(expected, (int, float)) and isinstance(lv.value, (int, float)):
        drifted = abs(float(lv.value) - float(expected)) > 0.05
    else:
        exp_str = str(expected).strip()
        got_str = str(lv.value).strip()
        if state_key in ("net.proxy_http", "net.proxy_socks"):
            exp_str = re.sub(r"^[a-zA-Z0-9+.-]+://", "", exp_str)
            got_str = re.sub(r"^[a-zA-Z0-9+.-]+://", "", got_str)
        drifted = got_str != exp_str
    if drifted:
        lv = live_probe.LiveValue(
            key=lv.key,
            value=lv.value,
            disk=lv.disk,
            sync=live_probe.SYNC_DRIFT,
            source=lv.source,
            config_id=lv.config_id,
            path=lv.path,
            line=lv.line,
            detail=f"requested {expected}, system reports {lv.value}",
            choices=lv.choices,
        )
    return lv, drifted


def omni_switch(panel, state_key: str, title: str, subtitle: str = "", *,
                on_change=None, installed_pkgs: set[str] | None = None,
                config_id: str | None = None) -> tuple[Gtk.Box, Gtk.Switch]:
    """Capability-gated async toggle switch with live probing & read-after-write verification."""
    cap = capability_registry.status(state_key, installed_pkgs=installed_pkgs)
    sw = Gtk.Switch()
    if cap["available"]:
        val = bool(frontend_state.get(state_key, False))
    else:
        cap_obj = capability_registry.CAPABILITIES.get(state_key)
        val = bool(cap_obj.default) if (cap_obj is not None and state_key == "desktop.bar_tooltip_solid") else False
    sw.set_active(val)
    sw.set_state(val)
    sw.set_sensitive(cap["available"])

    ctrl_box = Gtk.Box(spacing=6)
    ctrl_box.set_valign(Gtk.Align.CENTER)
    if not cap["available"]:
        pack(ctrl_box, _lock_widget(cap, panel=panel))
    pack(ctrl_box, sw)

    guard = [False]
    committing = [False]
    probing = [False]

    def _sync_sensitive():
        sw.set_sensitive(cap["available"] and not committing[0] and not probing[0])

    def _set_from_probe(lv: live_probe.LiveValue):
        if lv.sync == live_probe.SYNC_UNKNOWN or lv.value is None or committing[0]:
            return
        flag = bool(lv.value)
        guard[0] = True
        try:
            sw.set_active(flag)
            sw.set_state(flag)
        finally:
            guard[0] = False

    def _changed(widget, active):
        if guard[0]:
            return False
        if not cap["available"]:
            guard[0] = True
            try:
                widget.set_active(val)
                widget.set_state(val)
            finally:
                guard[0] = False
            return True

        flag = bool(active)
        committing[0] = True
        widget.get_style_context().add_class("pending")
        _sync_sensitive()

        def op():
            ok, msg = capability_registry.apply_value(state_key, flag, installed_pkgs=installed_pkgs)
            lv, drifted = _verify_after_write(state_key, flag) if ok else (None, False)
            return ok, msg, lv, drifted

        def done(res):
            ok, msg, lv, drifted = res
            committing[0] = False
            widget.get_style_context().remove_class("pending")
            _sync_sensitive()
            if not ok:
                guard[0] = True
                try:
                    widget.set_active(not flag)
                    widget.set_state(not flag)
                finally:
                    guard[0] = False
                if panel is not None and hasattr(panel, "feedback"):
                    panel.feedback(msg, True)
                return
            guard[0] = True
            try:
                widget.set_state(flag)
            finally:
                guard[0] = False
            if lv is not None:
                LIVE.notify_live_value(lv)
            if drifted and panel is not None and hasattr(panel, "feedback"):
                panel.feedback(
                    tr("Applied, but system reports: ", "已执行，但系统当前返回：") + _format_value_short(lv.value),
                    True,
                )
            elif callable(on_change):
                on_change(flag)
            elif panel is not None and hasattr(panel, "feedback"):
                panel.feedback(f"{title}：{tr('On' if flag else 'Off', '已开启' if flag else '已关闭')} · {msg}")

        def fail(err):
            committing[0] = False
            widget.get_style_context().remove_class("pending")
            _sync_sensitive()
            guard[0] = True
            try:
                widget.set_active(not flag)
                widget.set_state(not flag)
            finally:
                guard[0] = False
            if panel is not None and hasattr(panel, "feedback"):
                panel.feedback(str(err), True)

        _dispatch_work(panel, op, done, fail, commit=True)
        return True

    sw.connect("state-set", _changed)
    eff_sub = subtitle if cap["available"] else (
        tr(f"Software not installed ({', '.join(cap['missing'])})", f"软件未安装（{', '.join(cap['missing'])}）")
        if cap.get("missing") else subtitle
    )
    row = setting_row(title, ctrl_box, eff_sub)
    if not cap["available"]:
        row.get_style_context().add_class("omni-row-locked")
        row.set_tooltip_text(cap["reason"])
    else:
        def _p_start():
            probing[0] = True
            row.get_style_context().add_class("probing")
            _sync_sensitive()

        def _p_end():
            probing[0] = False
            row.get_style_context().remove_class("probing")
            _sync_sensitive()

        LIVE.register(
            panel, state_key, sw, _set_from_probe,
            config_id=config_id, row=row, on_probe_start=_p_start, on_probe_end=_p_end,
        )
    sw._apply_probe = _set_from_probe
    return row, sw


def omni_combo(panel, state_key: str, title: str, choices: list[tuple[str, str]],
               subtitle: str = "", *, on_change=None,
               installed_pkgs: set[str] | None = None,
               config_id: str | None = None) -> tuple[Gtk.Box, Gtk.ComboBoxText]:
    """Capability-gated async dropdown with dynamic live choices & read-after-write verification."""
    cap = capability_registry.status(state_key, installed_pkgs=installed_pkgs)
    combo = Gtk.ComboBoxText()
    known_ids: set[str] = set()
    for cid, label_txt in choices:
        combo.append(cid, label_txt)
        known_ids.add(cid)
    for renderer in combo.get_cells():
        if isinstance(renderer, Gtk.CellRendererText):
            renderer.set_property("ellipsize", Pango.EllipsizeMode.END)
            renderer.set_property("max-width-chars", 26)
    saved = str(frontend_state.get(state_key, choices[0][0] if choices else ""))
    combo.set_active_id(saved)
    if combo.get_active_id() is None and choices:
        combo.set_active_id(choices[0][0])
    combo.set_sensitive(cap["available"])

    ctrl_box = Gtk.Box(spacing=6)
    ctrl_box.set_valign(Gtk.Align.CENTER)
    if not cap["available"]:
        pack(ctrl_box, _lock_widget(cap, panel=panel))
    pack(ctrl_box, combo)

    guard = [False]
    committing = [False]
    probing = [False]
    prev_id = [combo.get_active_id() or saved]

    def _sync_sensitive():
        combo.set_sensitive(cap["available"] and not committing[0] and not probing[0])

    def _set_from_probe(lv: live_probe.LiveValue):
        if lv.sync == live_probe.SYNC_UNKNOWN or lv.value is None or committing[0]:
            return
        guard[0] = True
        try:
            if lv.choices:
                combo.remove_all()
                known_ids.clear()
                for cid, lbl in lv.choices:
                    combo.append(str(cid), str(lbl))
                    known_ids.add(str(cid))
            target = str(lv.value)
            if target and target not in known_ids:
                combo.append(target, target)
                known_ids.add(target)
            combo.set_active_id(target)
            prev_id[0] = target
        finally:
            guard[0] = False

    def _changed(widget):
        if guard[0] or not cap["available"]:
            return
        cid = widget.get_active_id()
        if cid is None or cid == prev_id[0]:
            return
        old_cid = prev_id[0]
        label_now = widget.get_active_text() or cid
        committing[0] = True
        widget.get_style_context().add_class("pending")
        _sync_sensitive()

        def op():
            ok, msg = capability_registry.apply_value(state_key, cid, installed_pkgs=installed_pkgs)
            lv, drifted = _verify_after_write(state_key, cid) if ok else (None, False)
            return ok, msg, lv, drifted

        def done(res):
            ok, msg, lv, drifted = res
            committing[0] = False
            widget.get_style_context().remove_class("pending")
            _sync_sensitive()
            if not ok:
                guard[0] = True
                try:
                    if old_cid:
                        widget.set_active_id(old_cid)
                finally:
                    guard[0] = False
                if panel is not None and hasattr(panel, "feedback"):
                    panel.feedback(msg, True)
                return
            prev_id[0] = cid
            if lv is not None:
                LIVE.notify_live_value(lv)
            if drifted and panel is not None and hasattr(panel, "feedback"):
                panel.feedback(
                    tr("Applied, but system reports: ", "已执行，但系统当前返回：") + _format_value_short(lv.value),
                    True,
                )
            elif callable(on_change):
                on_change(cid)
            elif panel is not None and hasattr(panel, "feedback"):
                panel.feedback(tr(f"Updated {title}: {label_now}", f"已更新 {title}：{label_now}"))

        def fail(err):
            committing[0] = False
            widget.get_style_context().remove_class("pending")
            _sync_sensitive()
            guard[0] = True
            try:
                if old_cid:
                    widget.set_active_id(old_cid)
            finally:
                guard[0] = False
            if panel is not None and hasattr(panel, "feedback"):
                panel.feedback(str(err), True)

        _dispatch_work(panel, op, done, fail, commit=True)

    combo.connect("changed", _changed)
    eff_sub = subtitle if cap["available"] else (
        tr(f"Software not installed ({', '.join(cap['missing'])})", f"软件未安装（{', '.join(cap['missing'])}）")
        if cap.get("missing") else subtitle
    )
    row = setting_row(title, ctrl_box, eff_sub)
    if not cap["available"]:
        row.get_style_context().add_class("omni-row-locked")
        row.set_tooltip_text(cap["reason"])
    else:
        def _p_start():
            probing[0] = True
            row.get_style_context().add_class("probing")
            _sync_sensitive()

        def _p_end():
            probing[0] = False
            row.get_style_context().remove_class("probing")
            _sync_sensitive()

        LIVE.register(
            panel, state_key, combo, _set_from_probe,
            config_id=config_id, row=row, on_probe_start=_p_start, on_probe_end=_p_end,
        )
    combo._apply_probe = _set_from_probe
    return row, combo


def omni_slider(panel, state_key: str, title: str, low: float, high: float, step: float = 1.0,
                *, unit: str = "", subtitle: str = "", on_change=None,
                installed_pkgs: set[str] | None = None,
                config_id: str | None = None) -> tuple[Gtk.Box, Gtk.Scale]:
    """Capability-gated debounced horizontal slider (at most 1 apply/pkexec per drag gesture)."""
    cap = capability_registry.status(state_key, installed_pkgs=installed_pkgs)
    outer = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
    top = pack(outer, Gtk.Box(spacing=8))
    pack(top, wrap_label(title, "control-label"), True)
    if not cap["available"]:
        pack(top, _lock_widget(cap, panel=panel))
    val = float(frontend_state.get(state_key, low))
    fmt = lambda v: f"{v:.1f}{unit}" if step < 1 else f"{int(round(v))}{unit}"
    readout = pack(top, style(Gtk.Label(label=fmt(val)), "value"))
    scale = Gtk.Scale.new_with_range(Gtk.Orientation.HORIZONTAL, low, high, step)
    scale.set_draw_value(False)
    scale.set_value(max(low, min(high, val)))
    scale.set_sensitive(cap["available"])

    guard = [False]
    dragging = [False]
    committing = [False]
    probing = [False]
    queued_val: list = [None]
    timer_id: list[int | None] = [None]
    last_committed = [round(val, 2) if step < 1 else int(round(val))]

    def _sync_sensitive():
        scale.set_sensitive(cap["available"] and not probing[0])

    def _quantize(raw_v: float):
        return round(raw_v, 2) if step < 1 else int(round(raw_v))

    def _cancel_timer():
        if timer_id[0] is not None:
            GLib.source_remove(timer_id[0])
            timer_id[0] = None

    def _drain_queued():
        nxt = queued_val[0]
        queued_val[0] = None
        if nxt is not None and nxt != last_committed[0]:
            _commit_value(nxt)

    def _commit_value(cur):
        _cancel_timer()
        if not cap["available"]:
            return
        if committing[0]:
            queued_val[0] = cur
            return
        if cur == last_committed[0]:
            return
        prev_val = last_committed[0]
        last_committed[0] = cur
        committing[0] = True
        scale.get_style_context().add_class("pending")

        def op():
            ok, msg = capability_registry.apply_value(state_key, cur, installed_pkgs=installed_pkgs)
            lv, drifted = _verify_after_write(state_key, cur) if ok else (None, False)
            return ok, msg, lv, drifted

        def done(res):
            ok, msg, lv, drifted = res
            committing[0] = False
            scale.get_style_context().remove_class("pending")
            if not ok:
                last_committed[0] = prev_val
                if queued_val[0] is None:
                    guard[0] = True
                    try:
                        scale.set_value(max(low, min(high, float(prev_val))))
                        readout.set_text(fmt(prev_val))
                    finally:
                        guard[0] = False
                if panel is not None and hasattr(panel, "feedback"):
                    panel.feedback(msg, True)
                _drain_queued()
                return
            if lv is not None:
                LIVE.notify_live_value(lv)
            if drifted and panel is not None and hasattr(panel, "feedback"):
                panel.feedback(
                    tr("Applied, but system reports: ", "已执行，但系统当前返回：") + _format_value_short(lv.value),
                    True,
                )
            elif callable(on_change):
                on_change(cur)
            elif panel is not None and hasattr(panel, "feedback"):
                panel.feedback(f"{title}：{fmt(cur)} · {msg}")
            _drain_queued()

        def fail(err):
            committing[0] = False
            scale.get_style_context().remove_class("pending")
            last_committed[0] = prev_val
            if queued_val[0] is None:
                guard[0] = True
                try:
                    scale.set_value(max(low, min(high, float(prev_val))))
                    readout.set_text(fmt(prev_val))
                finally:
                    guard[0] = False
            if panel is not None and hasattr(panel, "feedback"):
                panel.feedback(str(err), True)
            _drain_queued()

        _dispatch_work(panel, op, done, fail, commit=True)

    def _flush_commit():
        timer_id[0] = None
        if not dragging[0]:
            _commit_value(_quantize(scale.get_value()))
        return GLib.SOURCE_REMOVE

    def _changed(widget):
        if guard[0] or not cap["available"]:
            return
        cur = _quantize(widget.get_value())
        readout.set_text(fmt(cur))
        _cancel_timer()
        if not dragging[0]:
            timer_id[0] = GLib.timeout_add(450, _flush_commit)

    def _on_press(_w, _ev):
        dragging[0] = True
        _cancel_timer()
        return False

    def _on_release(_w, _ev):
        dragging[0] = False
        _commit_value(_quantize(scale.get_value()))
        return False

    def _set_from_probe(lv: live_probe.LiveValue):
        if lv.sync == live_probe.SYNC_UNKNOWN or lv.value is None or dragging[0] or committing[0]:
            return
        try:
            num = float(lv.value)
        except (TypeError, ValueError):
            return
        q = _quantize(num)
        guard[0] = True
        try:
            last_committed[0] = q
            scale.set_value(max(low, min(high, float(q))))
            readout.set_text(fmt(q))
        finally:
            guard[0] = False

    scale.connect("value-changed", _changed)
    scale.connect("button-press-event", _on_press)
    scale.connect("button-release-event", _on_release)
    scale.connect("key-release-event", _on_release)
    scale.connect("destroy", lambda _w: _cancel_timer())
    scale._commit_now = lambda: _commit_value(_quantize(scale.get_value()))
    scale._apply_probe = _set_from_probe

    pack(outer, scale)
    if subtitle:
        pack(outer, wrap_label(subtitle, "hint"))
    if not cap["available"]:
        outer.get_style_context().add_class("omni-row-locked")
        outer.set_tooltip_text(cap["reason"])
    else:
        def _p_start():
            if committing[0]:
                return
            probing[0] = True
            outer.get_style_context().add_class("probing")
            readout.set_text("…")
            _sync_sensitive()

        def _p_end():
            probing[0] = False
            outer.get_style_context().remove_class("probing")
            readout.set_text(fmt(_quantize(scale.get_value())))
            _sync_sensitive()

        LIVE.register(
            panel, state_key, scale, _set_from_probe,
            config_id=config_id, row=outer, on_probe_start=_p_start, on_probe_end=_p_end,
        )
    return outer, scale


def omni_entry(panel, state_key: str, title: str, placeholder: str = "",
               subtitle: str = "", *, button_label: str | None = None, on_save=None,
               installed_pkgs: set[str] | None = None,
               config_id: str | None = None) -> tuple[Gtk.Box, Gtk.Entry]:
    """Capability-gated async text entry with live probe synchronization."""
    cap = capability_registry.status(state_key, installed_pkgs=installed_pkgs)
    outer = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
    hdr = pack(outer, Gtk.Box(spacing=8))
    pack(hdr, wrap_label(title, "control-label"), True)
    if not cap["available"]:
        pack(hdr, _lock_widget(cap, panel=panel))
    row = pack(outer, Gtk.Box(spacing=8))
    entry = pack(row, Gtk.Entry(), True)
    initial_txt = str(frontend_state.get(state_key, ""))
    entry.set_text(initial_txt)
    entry.set_placeholder_text(placeholder)
    entry.set_sensitive(cap["available"])

    guard = [False]
    last_saved = [initial_txt]

    def _set_from_probe(lv: live_probe.LiveValue):
        if lv.sync == live_probe.SYNC_UNKNOWN or lv.value is None or entry.has_focus():
            return
        txt = str(lv.value)
        guard[0] = True
        try:
            entry.set_text(txt)
            last_saved[0] = txt
        finally:
            guard[0] = False

    def _commit(*_):
        if guard[0] or not cap["available"]:
            return
        txt = entry.get_text().strip()
        if txt == last_saved[0]:
            return
        entry.get_style_context().add_class("pending")

        def op():
            ok, msg = capability_registry.apply_value(state_key, txt, installed_pkgs=installed_pkgs)
            lv, drifted = _verify_after_write(state_key, txt) if ok else (None, False)
            return ok, msg, lv, drifted

        def done(res):
            ok, msg, lv, drifted = res
            entry.get_style_context().remove_class("pending")
            if not ok:
                if panel is not None and hasattr(panel, "feedback"):
                    panel.feedback(msg, True)
                return
            last_saved[0] = txt
            if lv is not None:
                LIVE.notify_live_value(lv)
            if drifted and panel is not None and hasattr(panel, "feedback"):
                panel.feedback(
                    tr("Applied, but system reports: ", "已执行，但系统当前返回：") + _format_value_short(lv.value),
                    True,
                )
            elif callable(on_save):
                on_save(txt)
            elif panel is not None and hasattr(panel, "feedback"):
                panel.feedback(tr(f"Saved {title}", f"已保存 {title}"))

        def fail(err):
            entry.get_style_context().remove_class("pending")
            if panel is not None and hasattr(panel, "feedback"):
                panel.feedback(str(err), True)

        _dispatch_work(panel, op, done, fail, commit=True)

    entry.connect("activate", _commit)
    if button_label:
        btn = style(Gtk.Button(label=button_label), "small-button")
        btn.set_sensitive(cap["available"])
        btn.connect("clicked", _commit)
        pack(row, btn)
    else:
        entry.connect("focus-out-event", lambda *_: (_commit(), False)[1])
    if subtitle:
        pack(outer, wrap_label(subtitle, "hint"))
    if not cap["available"]:
        outer.get_style_context().add_class("omni-row-locked")
        outer.set_tooltip_text(cap["reason"])
    else:
        LIVE.register(panel, state_key, entry, _set_from_probe, config_id=config_id, row=outer)
    entry._apply_probe = _set_from_probe
    return outer, entry


def omni_segmented(panel, state_key: str, title: str, options: list[tuple[str, str]],
                   subtitle: str = "", *, on_change=None,
                   installed_pkgs: set[str] | None = None,
                   config_id: str | None = None) -> tuple[Gtk.Box, dict[str, Gtk.ToggleButton]]:
    """Capability-gated async segmented selector with live probing & read-after-write verification."""
    cap = capability_registry.status(state_key, installed_pkgs=installed_pkgs)
    outer = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
    hdr = pack(outer, Gtk.Box(spacing=8))
    pack(hdr, wrap_label(title, "control-label"), True)
    if not cap["available"]:
        pack(hdr, _lock_widget(cap, panel=panel))
    if subtitle:
        pack(outer, wrap_label(subtitle, "hint"))
    bar = pack(outer, style(Gtk.Box(spacing=4), "omni-segmented"))
    saved = str(frontend_state.get(state_key, options[0][0] if options else ""))
    buttons: dict[str, Gtk.ToggleButton] = {}
    guard = [False]
    committing = [False]
    probing = [False]
    current_key = [saved if any(k == saved for k, _ in options) else (options[0][0] if options else "")]

    def _sync_sensitive():
        sens = cap["available"] and not committing[0] and not probing[0]
        for b in buttons.values():
            b.set_sensitive(sens)

    def _apply_visual(key: str):
        guard[0] = True
        try:
            for k, b in buttons.items():
                on = k == key
                b.set_active(on)
                ctx = b.get_style_context()
                (ctx.add_class if on else ctx.remove_class)("active")
        finally:
            guard[0] = False

    def _set_from_probe(lv: live_probe.LiveValue):
        if lv.sync == live_probe.SYNC_UNKNOWN or lv.value is None or committing[0]:
            return
        k = str(lv.value)
        if k in buttons:
            current_key[0] = k
            _apply_visual(k)

    def _select(key: str, notify: bool):
        old_key = current_key[0]
        _apply_visual(key)
        if not (notify and cap["available"]):
            current_key[0] = key
            return
        committing[0] = True
        bar.get_style_context().add_class("pending")
        _sync_sensitive()

        def op():
            ok, msg = capability_registry.apply_value(state_key, key, installed_pkgs=installed_pkgs)
            lv, drifted = _verify_after_write(state_key, key) if ok else (None, False)
            return ok, msg, lv, drifted

        def done(res):
            ok, msg, lv, drifted = res
            committing[0] = False
            bar.get_style_context().remove_class("pending")
            _sync_sensitive()
            if not ok:
                _apply_visual(old_key)
                if panel is not None and hasattr(panel, "feedback"):
                    panel.feedback(msg, True)
                return
            current_key[0] = key
            if lv is not None:
                LIVE.notify_live_value(lv)
            if drifted and panel is not None and hasattr(panel, "feedback"):
                panel.feedback(
                    tr("Applied, but system reports: ", "已执行，但系统当前返回：") + _format_value_short(lv.value),
                    True,
                )
            elif callable(on_change):
                on_change(key)
            elif panel is not None and hasattr(panel, "feedback"):
                lbl = next((t for k, t in options if k == key), key)
                panel.feedback(tr(f"{title}: {lbl}", f"{title}：{lbl}"))

        def fail(err):
            committing[0] = False
            bar.get_style_context().remove_class("pending")
            _sync_sensitive()
            _apply_visual(old_key)
            if panel is not None and hasattr(panel, "feedback"):
                panel.feedback(str(err), True)

        _dispatch_work(panel, op, done, fail, commit=True)

    for key, text_lbl in options:
        btn = Gtk.ToggleButton(label=text_lbl)
        btn.set_sensitive(cap["available"])

        def _toggled(w, k=key):
            if guard[0] or not cap["available"]:
                return
            if not w.get_active():
                guard[0] = True
                w.set_active(True)
                guard[0] = False
                return
            _select(k, True)

        btn.connect("toggled", _toggled)
        pack(bar, btn, True)
        buttons[key] = btn
    _select(current_key[0], False)
    if not cap["available"]:
        outer.get_style_context().add_class("omni-row-locked")
        outer.set_tooltip_text(cap["reason"])
    else:
        def _p_start():
            probing[0] = True
            outer.get_style_context().add_class("probing")
            _sync_sensitive()

        def _p_end():
            probing[0] = False
            outer.get_style_context().remove_class("probing")
            _sync_sensitive()

        LIVE.register(
            panel, state_key, bar, _set_from_probe,
            config_id=config_id, row=outer, on_probe_start=_p_start, on_probe_end=_p_end,
        )
    outer._apply_probe = _set_from_probe
    return outer, buttons


def omni_action_grid(actions: list[tuple], *, columns: int = 2,
                     installed_pkgs: set[str] | None = None) -> Gtk.Grid:
    """Uniform grid of action buttons; missing packages disable action & attach inline install row."""
    grid = Gtk.Grid(column_spacing=8, row_spacing=8, column_homogeneous=True)
    missing_collected: list[str] = []
    for idx, entry in enumerate(actions):
        label_txt, icon_name, cb = entry[0], entry[1], entry[2]
        reqs = tuple(entry[3]) if len(entry) >= 4 and entry[3] else ()
        ok, missing = capability_registry.check_packages(reqs, installed_pkgs=installed_pkgs) if reqs else (True, [])
        btn = style(Gtk.Button(), "small-button")
        inner = Gtk.Box(spacing=6)
        inner.set_halign(Gtk.Align.CENTER)
        if icon_name:
            pack(inner, icon(icon_name, 15))
        pack(inner, Gtk.Label(label=label_txt))
        btn.add(inner)
        btn.set_sensitive(ok)
        if not ok:
            miss = ", ".join(missing)
            missing_collected.extend(missing)
            btn.set_tooltip_text(tr(f"Not installed ({miss}) — use Install button below", f"软件未安装（{miss}）— 请点击下方安装按钮"))
        btn.connect("clicked", lambda _b, fn=cb, ready=ok: fn() if ready else None)
        grid.attach(btn, idx % columns, idx // columns, 1, 1)
    if missing_collected:
        rows_used = (len(actions) + columns - 1) // max(1, columns)
        grid.attach(inline_install_callout(missing_collected), 0, rows_used, max(1, columns), 1)
    return grid
