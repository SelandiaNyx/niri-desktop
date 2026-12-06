"""Shared async, timer, sync-guard, snapshot-diff, and UI helpers for Control Center panels."""
from __future__ import annotations

from collections.abc import Callable, Iterable, Sequence
from contextlib import contextmanager
import logging
import subprocess
from typing import Any

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk

_LOG = logging.getLogger(__name__)
_UNSET = object()
STEAM_AUTH_SENTINEL = "_selandia_steam_auth_required"


class AsyncGate:
    """Monotonic generation counter for suppressing stale async read callbacks."""

    __slots__ = ("_gen",)

    def __init__(self) -> None:
        self._gen = 0

    @property
    def current(self) -> int:
        return self._gen

    def next(self) -> int:
        self._gen += 1
        return self._gen

    def invalidate(self) -> int:
        self._gen += 1
        return self._gen

    def is_current(self, token: int) -> bool:
        return token == self._gen


class TimerBag:
    """Tracked GLib idle/timeout registry preventing leaked or double-removed sources."""

    def __init__(self, pending: set[int] | None = None) -> None:
        self._sources: dict[str, int] = {}
        self._pending = pending

    def _drop_pending(self, src_id: int) -> None:
        if self._pending is not None:
            self._pending.discard(src_id)

    def _register(self, key: str, adder: Callable[..., int], *adder_args: Any) -> int:
        self.cancel(key)
        box: list[int] = []
        callback = adder_args[-1]
        cb_args = ()
        if isinstance(callback, tuple):
            callback, cb_args = callback
            adder_args = adder_args[:-1]
        else:
            adder_args = adder_args[:-1]

        def _wrapped() -> bool:
            keep = False
            try:
                keep = bool(callback(*cb_args))
            finally:
                if not keep and box:
                    src = box[0]
                    if self._sources.get(key) == src:
                        self._sources.pop(key, None)
                    self._drop_pending(src)
            return GLib.SOURCE_CONTINUE if keep else GLib.SOURCE_REMOVE

        src_id = int(adder(*adder_args, _wrapped))
        box.append(src_id)
        self._sources[key] = src_id
        if self._pending is not None:
            self._pending.add(src_id)
        return src_id

    def idle(self, key: str, callback: Callable[..., Any], *args: Any) -> int:
        return self._register(key, GLib.idle_add, (callback, args))

    def timeout(self, key: str, interval_ms: int, callback: Callable[..., Any], *args: Any) -> int:
        return self._register(key, GLib.timeout_add, interval_ms, (callback, args))

    def timeout_seconds(self, key: str, interval_s: int, callback: Callable[..., Any], *args: Any) -> int:
        return self._register(key, GLib.timeout_add_seconds, interval_s, (callback, args))

    def active(self, key: str) -> bool:
        return key in self._sources

    def cancel(self, key: str) -> None:
        src_id = self._sources.pop(key, None)
        if src_id is None:
            return
        self._drop_pending(src_id)
        try:
            GLib.source_remove(src_id)
        except (TypeError, ValueError):
            pass

    def cancel_all(self) -> None:
        for key in tuple(self._sources):
            self.cancel(key)


@contextmanager
def guarded(obj: Any, attr: str = "_guard"):
    """Nesting-safe programmatic UI sync guard that always restores prior state."""
    prev = bool(getattr(obj, attr, False))
    setattr(obj, attr, True)
    try:
        yield
    finally:
        setattr(obj, attr, prev)


def safe_markup(value: Any) -> str:
    """Escape dynamic/untrusted text before interpolation into Pango markup."""
    return GLib.markup_escape_text(str("" if value is None else value))


def widget_alive(widget: Any, panel: Any = None) -> bool:
    """Return True when both optional host panel and GTK widget are still alive."""
    if panel is not None and not getattr(panel, "alive", True):
        return False
    if widget is None:
        return False
    in_destr = getattr(widget, "in_destruction", None)
    if callable(in_destr):
        try:
            if in_destr():
                return False
        except (TypeError, RuntimeError):
            return False
    return True


def clear_container(container: Gtk.Container, *, start: int = 0) -> None:
    """Destroy child widgets from index ``start`` onward."""
    children = container.get_children()
    for child in children[start:]:
        child.destroy()


def snapshot_changed(target: Any, snapshot: Any, attr: str = "_selandia_snapshot") -> bool:
    """Return True and store ``snapshot`` when it differs from the previously rendered one."""
    prev = getattr(target, attr, _UNSET)
    if prev == snapshot:
        return False
    setattr(target, attr, snapshot)
    return True


def set_combo_choices(
    combo: Gtk.ComboBoxText,
    rows: Sequence[tuple[str, str]],
    *,
    preferred: str | None = None,
    fallback: str | None = None,
    cache_attr: str = "_selandia_combo_rows",
) -> str | None:
    """Update ComboBoxText items only when rows change so open popups are preserved."""
    row_tuple = tuple((str(k), str(v)) for k, v in rows)
    selected = preferred if preferred is not None else combo.get_active_id()
    ids = {k for k, _ in row_tuple}
    if selected not in ids:
        selected = fallback if fallback in ids else (row_tuple[0][0] if row_tuple else None)
    if getattr(combo, cache_attr, None) != row_tuple:
        combo.remove_all()
        for item_id, title in row_tuple:
            combo.append(item_id, title)
        setattr(combo, cache_attr, row_tuple)
    if combo.get_active_id() != selected:
        if selected is None:
            combo.set_active(-1)
        else:
            combo.set_active_id(selected)
    return selected


def set_badge(
    badge: Gtk.Widget,
    text: str,
    kind: str,
    *,
    classes: tuple[str, ...] = ("ok", "warn", "err", "info"),
) -> None:
    """Update a status badge label and style class atomically."""
    ctx = badge.get_style_context()
    for cls in classes:
        ctx.remove_class(cls)
    if kind:
        ctx.add_class(kind)
    set_text = getattr(badge, "set_text", None)
    if callable(set_text):
        set_text(text)


def set_widgets_sensitive(widgets: Iterable[Gtk.Widget | None], sensitive: bool) -> None:
    """Toggle sensitivity on alive widgets without touching destroyed instances."""
    for widget in widgets:
        if widget_alive(widget):
            widget.set_sensitive(sensitive)


def copy_to_clipboard(
    panel: Any,
    content: str,
    ok_message: str,
    *,
    timeout: int = 5,
    on_error: Callable[[Any], Any] | None = None,
) -> None:
    """Copy text via wl-copy on a background commit thread with feedback."""
    def _run() -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            ["wl-copy"],
            input=content,
            text=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=timeout,
            check=True,
        )

    err_cb = on_error if on_error is not None else (lambda err: panel.feedback(str(err), True))
    panel.work(_run, lambda _r: panel.feedback(ok_message), err_cb, commit=True)


def reload_app_theme(panel: Any, *, logger: logging.Logger | None = None) -> str | None:
    """Safely reload the GTK application theme; returns error message string on failure."""
    get_app = getattr(panel, "get_application", None)
    app = get_app() if callable(get_app) else None
    if app is None:
        return None
    reload_fn = getattr(app, "reload_theme", None)
    if not callable(reload_fn):
        return None
    try:
        reload_fn()
    except (AttributeError, GLib.Error, OSError) as exc:
        (logger or _LOG).debug("reload_theme failed: %s", exc)
        return str(exc)
    return None


def transient_window(panel: Any) -> Gtk.Window | None:
    """Return ``panel`` when it is a real Gtk.Window, else None (safe for test doubles)."""
    return panel if isinstance(panel, Gtk.Window) else None


def run_steam_auth_call(fn: Callable[[], Any], sw_module: Any) -> Any:
    """Execute a Steam Workshop call and convert SteamAuthRequiredError into a tagged dict.

    ``Panel.work`` stringifies raised exceptions before calling the UI error callback,
    so callers cannot rely solely on ``isinstance(err, SteamAuthRequiredError)``.
    """
    auth_cls = getattr(sw_module, "SteamAuthRequiredError", None)
    try:
        return fn()
    except Exception as exc:
        if auth_cls is not None and isinstance(exc, auth_cls):
            return {STEAM_AUTH_SENTINEL: True, "detail": str(exc)}
        raise


def is_steam_auth_sentinel(result: Any) -> bool:
    """Return True when ``result`` was produced by ``run_steam_auth_call`` on auth expiry."""
    return isinstance(result, dict) and bool(result.get(STEAM_AUTH_SENTINEL))
