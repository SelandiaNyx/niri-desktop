"""Selandia Control Center · Unified Control UI Kit (GTK3).

Zero-clutter auto-detection + live bidirectional binding contract:
- No top-of-page "Dependency Strip" clutter anywhere.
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
from pathlib import Path
from typing import Callable

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gio, GLib, Gtk, Pango

from _ui_cards import (  # noqa: F401 - backward-compatible public re-exports
    DependencyStrip,
    PerformanceQuickStrip,
    SubtabBar,
    _AUR_FALLBACK_CACHE,
    _aur_fallback_packages,
    _launch_package_install,
    _lock_widget,
    _lookup_pkg_meta,
    _split_repo_aur,
    bento_card,
    capability_badge,
    inline_install_callout,
    omni_action_grid,
    run_terminal_command,
)
from _ui_provenance import (  # noqa: F401 - backward-compatible public re-exports
    BASE,
    ConfigProvenanceStrip,
    _PREFIX_TO_PAGE,
    _SPEC_TO_PAGE,
    _SYNC_CLASSES,
    _URL_SCHEME_RE,
    _dispatch_work,
    _format_value_short,
    _page_for_key,
    _sync_chip_label,
    format_display_path,
)
from _ui_runtime import safe_source_remove, widget_alive
import capability_registry
from control_widgets import icon, pack, setting_row, status_badge, style, wrap_label  # noqa: F401
import frontend_state
from i18n import tr
import kdl_resolver
import live_probe
import performance_backend as perf_backend  # noqa: F401 - compatibility export
import software_deps  # noqa: F401 - compatibility export

_LOG = logging.getLogger(__name__)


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

    def __init__(self) -> None:
        self._bindings: list[_Binding] = []
        self._by_key: dict[str, list[_Binding]] = {}
        self._strips_by_spec: dict[str, list[ConfigProvenanceStrip]] = {}
        self._strip_bindings: list[_StripBinding] = []
        self._strip_binding_by_id: dict[int, _StripBinding] = {}
        self._last_values: dict[str, live_probe.LiveValue] = {}
        self._key_gen: dict[str, int] = {}
        self._probe_seq: int = 0
        self._summary_cbs: list[Callable[[str, dict], None]] = []
        self._pending_keys: set[str] = set()
        self._pending_pages: set[str] = set()
        self._pages_probed: set[str] = set()
        self._active_page: str | None = None
        self._idle_source: int | None = None
        self._poll_source: int | None = None
        self._in_flight: bool = False
        self._in_flight_pages: set[str] = set()
        self._inflight_tokens: dict[int, tuple[int | None, set[str]]] = {}
        self._monitors: dict[str, tuple[Gio.FileMonitor, int, dict[str, int]]] = {}
        self._monitor_debounce: dict[str, int] = {}

    def _recompute_inflight(self) -> None:
        pages: set[str] = set()
        for _pid, pset in self._inflight_tokens.values():
            pages.update(pset)
        self._in_flight_pages = pages
        self._in_flight = bool(pages)

    def release_panel(self, panel: object) -> None:
        """Drop in-flight probe locks belonging to a panel that was destroyed mid-probe."""
        pid = id(panel)
        stale = [tok for tok, (owner, _pset) in self._inflight_tokens.items() if owner == pid]
        if stale:
            for tok in stale:
                self._inflight_tokens.pop(tok, None)
            self._recompute_inflight()

    def reset(self) -> None:
        """Clear all registered bindings, timers and file monitors (useful in tests)."""
        safe_source_remove(self._idle_source)
        self._idle_source = None
        safe_source_remove(self._poll_source)
        self._poll_source = None
        for sid in tuple(self._monitor_debounce.values()):
            safe_source_remove(sid)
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
        self._strip_binding_by_id.clear()
        self._last_values.clear()
        self._key_gen.clear()
        self._probe_seq = 0
        self._summary_cbs.clear()
        self._pending_keys.clear()
        self._pending_pages.clear()
        self._pages_probed.clear()
        self._inflight_tokens.clear()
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
        """Register a ``ConfigProvenanceStrip`` or attach KDL node paths to a card's strip."""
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

        existing = self._strip_binding_by_id.get(id(strip))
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
        self._strip_binding_by_id[id(strip)] = sb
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
        sb = self._strip_binding_by_id.get(id(strip))
        if sb is not None:
            sb.spec_id = new_spec

    def _unregister_strip(self, sb: _StripBinding) -> None:
        sb.mapped = False
        self._strip_binding_by_id.pop(id(sb.strip), None)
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
        if not sb.kdl_paths or not widget_alive(sb.strip):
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
            sb.strip.update_manual(
                live_probe.SYNC_LIVE,
                hit.path,
                line=hit.line,
                values_text=" · ".join(parts),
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
            pending_src = self._monitor_debounce.pop(path, None)
            safe_source_remove(pending_src)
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
        safe_source_remove(self._monitor_debounce.pop(path, None))

        def _fire() -> bool:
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
            safe_source_remove(self._poll_source)
            self._poll_source = None
            safe_source_remove(self._idle_source)
            self._idle_source = None
            for src in tuple(self._monitor_debounce.values()):
                safe_source_remove(src)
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

    @staticmethod
    def _collect_strip_statuses(spec_ids: list[str]) -> dict[str, dict]:
        if not spec_ids:
            return {}
        try:
            import config_files_backend as cfg_be
        except ImportError as exc:
            _LOG.debug("Unable to import config_files_backend for strip probe: %s", exc)
            return {}
        statuses: dict[str, dict] = {}
        for spec_id in spec_ids:
            try:
                statuses[spec_id] = cfg_be.sync_status(spec_id)
            except Exception as exc:
                _LOG.debug("sync_status failed for %s: %s", spec_id, exc)
        return statuses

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
                if b.mapped and widget_alive(b.widget) and callable(b.on_probe_start) and panel is not None:
                    b.on_probe_start()
                    started_bindings.append(b)

        strip_targets = [sb for sb in self._strip_bindings if sb.page_key in pages_set]
        need_kdl = any(sb.kdl_paths for sb in strip_targets)
        key_specs = {capability_registry.BINDINGS.get(k) for k in keys}
        plain_spec_ids = list(dict.fromkeys(
            sb.spec_id for sb in strip_targets
            if (not sb.kdl_paths)
            and (not getattr(sb.strip, "_secondary_shadow", False))
            and sb.spec_id not in key_specs
            and sb.strip._sync == live_probe.SYNC_UNKNOWN
        ))
        self._probe_seq += 1
        token = self._probe_seq
        for k in keys:
            self._key_gen[k] = token
        owner_id = id(panel) if panel is not None else None
        self._inflight_tokens[token] = (owner_id, pages_set)
        self._recompute_inflight()

        def _end_started(ended: set[int] | None = None) -> None:
            for b in started_bindings:
                if ended is not None and id(b) in ended:
                    continue
                if widget_alive(b.widget) and callable(b.on_probe_end):
                    try:
                        b.on_probe_end()
                    except Exception as exc:
                        _LOG.debug("on_probe_end failed for %s: %s", b.key, exc)

        def _clear_inflight() -> None:
            self._inflight_tokens.pop(token, None)
            self._recompute_inflight()

        def op():
            probed = capability_registry.probe_live_values(keys) if keys else {}
            kdl_idx = kdl_resolver.KdlIndex() if need_kdl else None
            strip_statuses = self._collect_strip_statuses(plain_spec_ids)
            return probed, kdl_idx, strip_statuses

        def done(payload):
            _clear_inflight()
            results, kdl_idx, strip_statuses = payload
            ended = self._apply_results(
                results, pages=pages_set, kdl_idx=kdl_idx,
                strip_statuses=strip_statuses, probe_token=token,
            )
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

    def _update_spec_strips(self, lv: live_probe.LiveValue) -> None:
        if not lv.config_id:
            return
        for strip in list(self._strips_by_spec.get(lv.config_id, ())):
            if not widget_alive(strip):
                continue
            sb = self._strip_binding_by_id.get(id(strip))
            if sb is not None and sb.kdl_paths:
                continue
            try:
                strip.update_from_live(lv)
            except Exception as exc:
                _LOG.debug("Strip update_from_live failed for %s: %s", lv.config_id, exc)

    def _apply_results(self, results: dict[str, live_probe.LiveValue], *,
                       pages: set[str] | None = None,
                       kdl_idx: kdl_resolver.KdlIndex | None = None,
                       strip_statuses: dict[str, dict] | None = None,
                       probe_token: int | None = None) -> set[int]:
        touched_pages: set[str] = set(pages or ())
        ended_bindings: set[int] = set()
        for key, lv in results.items():
            # Reject stale out-of-order probe responses that lost a race to a newer probe or write.
            if probe_token is not None and self._key_gen.get(key, 0) > probe_token:
                continue
            self._last_values[key] = lv
            touched_pages.add(_page_for_key(key))
            for b in list(self._by_key.get(key, ())):
                if not widget_alive(b.widget):
                    continue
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
            self._update_spec_strips(lv)

        if kdl_idx is not None:
            for sb in list(self._strip_bindings):
                if sb.kdl_paths and sb.page_key in touched_pages and widget_alive(sb.strip):
                    try:
                        self._apply_kdl_strip(sb, kdl_idx)
                    except Exception as exc:
                        _LOG.debug("KDL strip update failed for %s: %s", sb.spec_id, exc)

        if strip_statuses:
            for sb in list(self._strip_bindings):
                if (sb.spec_id in strip_statuses and not sb.kdl_paths
                        and widget_alive(sb.strip) and sb.strip._sync == live_probe.SYNC_UNKNOWN):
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
        self._probe_seq += 1
        self._key_gen[lv.key] = self._probe_seq
        self._last_values[lv.key] = lv
        self._update_spec_strips(lv)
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
            "bound": 0, "live": 0, "pref": 0, "drift": 0,
            "reboot": 0, "runtime": 0, "unknown": 0, "drift_keys": [],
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

        seen_strip_only_specs: set[str] = set()
        strip_only_count = 0
        for sb in self._strip_bindings:
            if sb.page_key != page_key or getattr(sb.strip, "_secondary_shadow", False):
                continue
            if sb.kdl_paths or (sb.spec_id not in bound_specs_from_keys and sb.spec_id not in seen_strip_only_specs):
                if not sb.kdl_paths:
                    seen_strip_only_specs.add(sb.spec_id)
                strip_only_count += 1
                bucket = self._bucket_for_sync(sb.strip._sync)
                counts[bucket] += 1
                if bucket == "drift":
                    counts["drift_keys"].append(sb.spec_id)

        counts["bound"] = len(page_keys) + strip_only_count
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

        def _unsub() -> None:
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
# Async, Live-Bound Omni Controls (§3.3)
# ---------------------------------------------------------------------------
def _verify_after_write(state_key: str, expected):
    """Run read-after-write verification safely; returns ``(lv, drifted)``."""
    try:
        lv = capability_registry.probe_live_value(state_key)
    except Exception as exc:
        _LOG.debug("Read-after-write probe failed for %s: %s", state_key, exc)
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
            exp_str = _URL_SCHEME_RE.sub("", exp_str)
            got_str = _URL_SCHEME_RE.sub("", got_str)
        drifted = got_str != exp_str
    if drifted:
        lv = live_probe.LiveValue(
            key=lv.key, value=lv.value, disk=lv.disk, sync=live_probe.SYNC_DRIFT,
            source=lv.source, config_id=lv.config_id, path=lv.path, line=lv.line,
            detail=f"requested {expected}, system reports {lv.value}", choices=lv.choices,
        )
    return lv, drifted


def _feedback(panel, text: str, error: bool = False) -> None:
    if panel is not None and hasattr(panel, "feedback"):
        panel.feedback(text, error) if error else panel.feedback(text)


def _locked_subtitle(cap: dict, subtitle: str) -> str:
    if cap["available"]:
        return subtitle
    missing = cap.get("missing")
    if missing:
        joined = ", ".join(missing)
        return tr(f"Software not installed ({joined})", f"软件未安装（{joined}）")
    return subtitle


def _commit_omni_value(
    panel,
    state_key: str,
    value,
    *,
    installed_pkgs: set[str] | None,
    pending_widget: Gtk.Widget,
    on_done_state: Callable[[], None],
    on_success: Callable[[str, live_probe.LiveValue | None, bool], None],
    on_rollback: Callable[[], None],
    on_after: Callable[[], None] | None = None,
) -> None:
    """Shared async apply + read-after-write verify + safe rollback engine for omni controls."""
    if widget_alive(pending_widget):
        pending_widget.get_style_context().add_class("pending")

    def op():
        ok, msg = capability_registry.apply_value(state_key, value, installed_pkgs=installed_pkgs)
        lv, drifted = _verify_after_write(state_key, value) if ok else (None, False)
        return ok, msg, lv, drifted

    def done(res) -> None:
        ok, msg, lv, drifted = res
        on_done_state()
        if widget_alive(pending_widget):
            pending_widget.get_style_context().remove_class("pending")
        if not ok:
            if widget_alive(pending_widget):
                on_rollback()
            _feedback(panel, msg, True)
            if on_after is not None:
                on_after()
            return
        if lv is not None:
            LIVE.notify_live_value(lv)
        if widget_alive(pending_widget):
            on_success(msg, lv, drifted)
        if drifted:
            _feedback(
                panel,
                tr("Applied, but system reports: ", "已执行，但系统当前返回：") + _format_value_short(lv.value),
                True,
            )
        if on_after is not None:
            on_after()

    def fail(err) -> None:
        on_done_state()
        if widget_alive(pending_widget):
            pending_widget.get_style_context().remove_class("pending")
            on_rollback()
        _feedback(panel, str(err), True)
        if on_after is not None:
            on_after()

    _dispatch_work(panel, op, done, fail, commit=True)


def _attach_row_live(
    panel,
    state_key: str,
    cap: dict,
    row: Gtk.Widget,
    widget: Gtk.Widget,
    setter: Callable[[live_probe.LiveValue], None],
    *,
    config_id: str | None,
    probing: list[bool],
    sync_sensitive: Callable[[], None],
    on_start_extra: Callable[[], bool] | None = None,
    on_end_extra: Callable[[], None] | None = None,
) -> None:
    if not cap["available"]:
        row.get_style_context().add_class("omni-row-locked")
        row.set_tooltip_text(cap["reason"])
        return

    def _p_start() -> None:
        if not widget_alive(row) or not widget_alive(widget):
            return
        if on_start_extra is not None and on_start_extra() is False:
            return
        probing[0] = True
        row.get_style_context().add_class("probing")
        sync_sensitive()

    def _p_end() -> None:
        probing[0] = False
        if widget_alive(row):
            row.get_style_context().remove_class("probing")
        if widget_alive(widget):
            if on_end_extra is not None:
                on_end_extra()
            sync_sensitive()

    LIVE.register(
        panel, state_key, widget, setter,
        config_id=config_id, row=row, on_probe_start=_p_start, on_probe_end=_p_end,
    )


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

    guard, committing, probing = [False], [False], [False]

    def _sync_sensitive() -> None:
        if widget_alive(sw):
            sw.set_sensitive(cap["available"] and not committing[0] and not probing[0])

    def _apply_flag(flag: bool) -> None:
        guard[0] = True
        try:
            sw.set_active(flag)
            sw.set_state(flag)
        finally:
            guard[0] = False

    def _set_from_probe(lv: live_probe.LiveValue) -> None:
        if lv.sync == live_probe.SYNC_UNKNOWN or lv.value is None or committing[0] or not widget_alive(sw):
            return
        _apply_flag(bool(lv.value))

    def _changed(_widget, active: bool) -> bool:
        if guard[0]:
            return False
        if not cap["available"]:
            _apply_flag(val)
            return True
        flag = bool(active)
        committing[0] = True
        _sync_sensitive()

        def _done_state() -> None:
            committing[0] = False
            _sync_sensitive()

        def _on_ok(msg: str, _lv, drifted: bool) -> None:
            guard[0] = True
            try:
                sw.set_state(flag)
            finally:
                guard[0] = False
            if not drifted:
                if callable(on_change):
                    on_change(flag)
                else:
                    _feedback(panel, f"{title}：{tr('On' if flag else 'Off', '已开启' if flag else '已关闭')} · {msg}")

        _commit_omni_value(
            panel, state_key, flag, installed_pkgs=installed_pkgs, pending_widget=sw,
            on_done_state=_done_state, on_success=_on_ok, on_rollback=lambda: _apply_flag(not flag),
        )
        return True

    sw.connect("state-set", _changed)
    row = setting_row(title, ctrl_box, _locked_subtitle(cap, subtitle))
    _attach_row_live(
        panel, state_key, cap, row, sw, _set_from_probe,
        config_id=config_id, probing=probing, sync_sensitive=_sync_sensitive,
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

    guard, committing, probing = [False], [False], [False]
    prev_id = [combo.get_active_id() or saved]

    def _sync_sensitive() -> None:
        if widget_alive(combo):
            combo.set_sensitive(cap["available"] and not committing[0] and not probing[0])

    def _restore(old_cid: str) -> None:
        guard[0] = True
        try:
            if old_cid:
                combo.set_active_id(old_cid)
        finally:
            guard[0] = False

    def _set_from_probe(lv: live_probe.LiveValue) -> None:
        if lv.sync == live_probe.SYNC_UNKNOWN or lv.value is None or committing[0] or not widget_alive(combo):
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

    def _changed(widget) -> None:
        if guard[0] or not cap["available"]:
            return
        cid = widget.get_active_id()
        if cid is None or cid == prev_id[0]:
            return
        old_cid = prev_id[0]
        label_now = widget.get_active_text() or cid
        committing[0] = True
        _sync_sensitive()

        def _done_state() -> None:
            committing[0] = False
            _sync_sensitive()

        def _on_ok(_msg: str, _lv, drifted: bool) -> None:
            prev_id[0] = cid
            if not drifted:
                if callable(on_change):
                    on_change(cid)
                else:
                    _feedback(panel, tr(f"Updated {title}: {label_now}", f"已更新 {title}：{label_now}"))

        _commit_omni_value(
            panel, state_key, cid, installed_pkgs=installed_pkgs, pending_widget=combo,
            on_done_state=_done_state, on_success=_on_ok, on_rollback=lambda: _restore(old_cid),
        )

    combo.connect("changed", _changed)
    row = setting_row(title, ctrl_box, _locked_subtitle(cap, subtitle))
    _attach_row_live(
        panel, state_key, cap, row, combo, _set_from_probe,
        config_id=config_id, probing=probing, sync_sensitive=_sync_sensitive,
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
    try:
        val = float(frontend_state.get(state_key, low))
    except (TypeError, ValueError):
        val = float(low)
    fmt = lambda v: f"{v:.1f}{unit}" if step < 1 else f"{int(round(v))}{unit}"
    quantize = lambda raw_v: round(raw_v, 2) if step < 1 else int(round(raw_v))
    readout = pack(top, style(Gtk.Label(label=fmt(val)), "value"))
    scale = Gtk.Scale.new_with_range(Gtk.Orientation.HORIZONTAL, low, high, step)
    scale.set_draw_value(False)
    scale.set_value(max(low, min(high, val)))
    scale.set_sensitive(cap["available"])

    guard, dragging, committing, probing = [False], [False], [False], [False]
    queued_val: list = [None]
    timer_id: list[int | None] = [None]
    last_committed = [quantize(val)]

    def _sync_sensitive() -> None:
        if widget_alive(scale):
            scale.set_sensitive(cap["available"] and not probing[0])

    def _cancel_timer() -> None:
        safe_source_remove(timer_id[0])
        timer_id[0] = None

    def _set_visual(target) -> None:
        guard[0] = True
        try:
            scale.set_value(max(low, min(high, float(target))))
            if widget_alive(readout):
                readout.set_text(fmt(target))
        finally:
            guard[0] = False

    def _drain_queued() -> None:
        nxt = queued_val[0]
        queued_val[0] = None
        if nxt is not None and nxt != last_committed[0] and widget_alive(scale):
            _commit_value(nxt)

    def _commit_value(cur) -> None:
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

        def _done_state() -> None:
            committing[0] = False

        def _on_rollback() -> None:
            last_committed[0] = prev_val
            if queued_val[0] is None:
                _set_visual(prev_val)

        def _on_ok(msg: str, _lv, drifted: bool) -> None:
            if not drifted:
                if callable(on_change):
                    on_change(cur)
                else:
                    _feedback(panel, f"{title}：{fmt(cur)} · {msg}")

        _commit_omni_value(
            panel, state_key, cur, installed_pkgs=installed_pkgs, pending_widget=scale,
            on_done_state=_done_state, on_success=_on_ok, on_rollback=_on_rollback,
            on_after=_drain_queued,
        )

    def _flush_commit() -> bool:
        timer_id[0] = None
        if not dragging[0] and widget_alive(scale):
            _commit_value(quantize(scale.get_value()))
        return GLib.SOURCE_REMOVE

    def _changed(widget) -> None:
        if guard[0] or not cap["available"]:
            return
        cur = quantize(widget.get_value())
        readout.set_text(fmt(cur))
        _cancel_timer()
        if not dragging[0]:
            timer_id[0] = GLib.timeout_add(450, _flush_commit)

    def _on_press(_w, _ev) -> bool:
        dragging[0] = True
        _cancel_timer()
        return False

    def _on_release(_w, _ev) -> bool:
        dragging[0] = False
        if widget_alive(scale):
            _commit_value(quantize(scale.get_value()))
        return False

    def _set_from_probe(lv: live_probe.LiveValue) -> None:
        if lv.sync == live_probe.SYNC_UNKNOWN or lv.value is None or dragging[0] or committing[0] or not widget_alive(scale):
            return
        try:
            num = float(lv.value)
        except (TypeError, ValueError):
            return
        q = quantize(num)
        last_committed[0] = q
        _set_visual(q)

    scale.connect("value-changed", _changed)
    scale.connect("button-press-event", _on_press)
    scale.connect("button-release-event", _on_release)
    scale.connect("key-release-event", _on_release)
    scale.connect("destroy", lambda _w: _cancel_timer())
    scale._commit_now = lambda: _commit_value(quantize(scale.get_value()))
    scale._apply_probe = _set_from_probe

    pack(outer, scale)
    if subtitle:
        pack(outer, wrap_label(subtitle, "hint"))
    _attach_row_live(
        panel, state_key, cap, outer, scale, _set_from_probe,
        config_id=config_id, probing=probing, sync_sensitive=_sync_sensitive,
        on_start_extra=lambda: False if committing[0] else (readout.set_text("…"), True)[1],
        on_end_extra=lambda: readout.set_text(fmt(quantize(scale.get_value()))) if widget_alive(readout) else None,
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

    guard, committing = [False], [False]
    last_saved = [initial_txt]
    save_btn: list[Gtk.Button | None] = [None]

    def _set_from_probe(lv: live_probe.LiveValue) -> None:
        if lv.sync == live_probe.SYNC_UNKNOWN or lv.value is None or committing[0] or not widget_alive(entry) or entry.has_focus():
            return
        txt = str(lv.value)
        guard[0] = True
        try:
            entry.set_text(txt)
            last_saved[0] = txt
        finally:
            guard[0] = False

    def _commit(*_args) -> None:
        if guard[0] or committing[0] or not cap["available"] or not widget_alive(entry):
            return
        txt = entry.get_text().strip()
        if txt == last_saved[0]:
            return
        committing[0] = True
        if widget_alive(save_btn[0]):
            save_btn[0].set_sensitive(False)

        def _done_state() -> None:
            committing[0] = False
            if widget_alive(save_btn[0]):
                save_btn[0].set_sensitive(cap["available"])

        def _on_ok(_msg: str, _lv, drifted: bool) -> None:
            last_saved[0] = txt
            if not drifted:
                if callable(on_save):
                    on_save(txt)
                else:
                    _feedback(panel, tr(f"Saved {title}", f"已保存 {title}"))

        _commit_omni_value(
            panel, state_key, txt, installed_pkgs=installed_pkgs, pending_widget=entry,
            on_done_state=_done_state, on_success=_on_ok, on_rollback=lambda: None,
        )

    entry.connect("activate", _commit)
    if button_label:
        btn = style(Gtk.Button(label=button_label), "small-button")
        btn.set_sensitive(cap["available"])
        btn.connect("clicked", _commit)
        pack(row, btn)
        save_btn[0] = btn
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
    guard, committing, probing = [False], [False], [False]
    current_key = [saved if any(k == saved for k, _ in options) else (options[0][0] if options else "")]
    option_labels = dict(options)

    def _sync_sensitive() -> None:
        sens = cap["available"] and not committing[0] and not probing[0]
        for b in buttons.values():
            if widget_alive(b):
                b.set_sensitive(sens)

    def _apply_visual(key: str) -> None:
        guard[0] = True
        try:
            for k, b in buttons.items():
                if not widget_alive(b):
                    continue
                on = k == key
                b.set_active(on)
                ctx = b.get_style_context()
                (ctx.add_class if on else ctx.remove_class)("active")
        finally:
            guard[0] = False

    def _set_from_probe(lv: live_probe.LiveValue) -> None:
        if lv.sync == live_probe.SYNC_UNKNOWN or lv.value is None or committing[0] or not widget_alive(bar):
            return
        k = str(lv.value)
        if k in buttons:
            current_key[0] = k
            _apply_visual(k)

    def _select(key: str, notify: bool) -> None:
        old_key = current_key[0]
        _apply_visual(key)
        if not (notify and cap["available"]):
            current_key[0] = key
            return
        committing[0] = True
        _sync_sensitive()

        def _done_state() -> None:
            committing[0] = False
            _sync_sensitive()

        def _on_ok(_msg: str, _lv, drifted: bool) -> None:
            current_key[0] = key
            if not drifted:
                if callable(on_change):
                    on_change(key)
                else:
                    lbl = option_labels.get(key, key)
                    _feedback(panel, tr(f"{title}: {lbl}", f"{title}：{lbl}"))

        _commit_omni_value(
            panel, state_key, key, installed_pkgs=installed_pkgs, pending_widget=bar,
            on_done_state=_done_state, on_success=_on_ok, on_rollback=lambda: _apply_visual(old_key),
        )

    for key, text_lbl in options:
        btn = Gtk.ToggleButton(label=text_lbl)
        btn.set_sensitive(cap["available"])

        def _toggled(w, k: str = key) -> None:
            if guard[0] or not cap["available"]:
                return
            if not w.get_active():
                guard[0] = True
                try:
                    w.set_active(True)
                finally:
                    guard[0] = False
                return
            _select(k, True)

        btn.connect("toggled", _toggled)
        pack(bar, btn, True)
        buttons[key] = btn

    _select(current_key[0], False)
    _attach_row_live(
        panel, state_key, cap, outer, bar, _set_from_probe,
        config_id=config_id, probing=probing, sync_sensitive=_sync_sensitive,
    )
    outer._apply_probe = _set_from_probe
    return outer, buttons
