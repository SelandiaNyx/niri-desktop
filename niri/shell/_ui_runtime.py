"""Shared GTK3/GLib lifecycle, display, CSS, and text-sanitization helpers."""
from __future__ import annotations

import logging
import os
from pathlib import Path
import re
from typing import Iterable, Mapping

import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk, GLib, Gtk

_LOG = logging.getLogger(__name__)

_ANSI_ESCAPE_RE = re.compile(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[@-Z\\-_])")
# Strip Unicode bidi controls (RLO/LRO/isolates) to prevent visual spoofing in auth/clipboard UIs.
_BIDI_RE = re.compile(r"[\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]")
_CTRL_INLINE_RE = re.compile(r"[\x00-\x1f\x7f-\x9f]+")
_CTRL_MULTILINE_RE = re.compile(r"[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f]+")
_DISPLAY_ID_RE = re.compile(r"[^A-Za-z0-9_]")


def safe_source_remove(source_id: int | None, *, glib=None) -> None:
    """Remove a GLib timer/idle source ID without raising on invalid/stale IDs."""
    if not source_id:
        return
    target = GLib if glib is None else glib
    try:
        target.source_remove(source_id)
    except (GLib.Error, TypeError, ValueError, RuntimeError):
        pass


def widget_alive(widget: object | None) -> bool:
    """Return True when ``widget`` exists and is not currently in GTK destruction."""
    if widget is None:
        return False
    in_destruction = getattr(widget, "in_destruction", None)
    if callable(in_destruction):
        try:
            return not bool(in_destruction())
        except (TypeError, RuntimeError):
            return False
    return True


def rgba_visual_or_none(widget: Gtk.Widget):
    """Return the widget screen's RGBA visual when a GDK screen is attached."""
    get_screen = getattr(widget, "get_screen", None)
    screen = get_screen() if callable(get_screen) else None
    if screen is None:
        return None
    return screen.get_rgba_visual()


def set_accessible_name(widget: Gtk.Widget, name: str) -> None:
    """Safely assign an ATK accessible name even when AT-SPI is disabled/headless."""
    get_acc = getattr(widget, "get_accessible", None)
    acc = get_acc() if callable(get_acc) else None
    if acc is not None:
        acc.set_name(name)


def sanitize_untrusted_text(
    value: object,
    *,
    preserve_newlines: bool = False,
    max_len: int = 0,
) -> str:
    """Strip ANSI escapes, Unicode bidi overrides, and unsafe control characters."""
    text = "" if value is None else str(value)
    if not text:
        return ""
    cleaned = _ANSI_ESCAPE_RE.sub("", text)
    cleaned = _BIDI_RE.sub("", cleaned)
    if preserve_newlines:
        cleaned = cleaned.replace("\r\n", "\n").replace("\r", "\n")
        cleaned = _CTRL_MULTILINE_RE.sub("", cleaned)
    else:
        cleaned = _CTRL_INLINE_RE.sub(" ", cleaned).strip()
    if max_len > 0 and len(cleaned) > max_len:
        cleaned = cleaned[:max_len]
    return cleaned


def resolve_display_id(environ: Mapping[str, str] | None = None) -> str:
    """Derive a D-Bus-safe display suffix, isolating Broadway sessions from live Wayland."""
    env = os.environ if environ is None else environ
    if env.get("GDK_BACKEND", "").strip().lower() == "broadway":
        raw = f"broadway_{env.get('BROADWAY_DISPLAY', '0')}"
    else:
        raw = env.get("WAYLAND_DISPLAY") or "desktop"
    return _DISPLAY_ID_RE.sub("_", raw)


def load_css_providers(
    paths: Iterable[Path | str],
    *,
    existing: list[Gtk.CssProvider] | None = None,
    priority: int = Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION,
    strict: bool = False,
    logger: logging.Logger | None = None,
) -> list[Gtk.CssProvider]:
    """Load GTK3 CSS files atomically onto the default screen and replace ``existing``."""
    log = logger or _LOG
    screen = Gdk.Screen.get_default()
    if screen is None:
        return list(existing) if existing else []
    providers: list[Gtk.CssProvider] = []
    for raw_path in paths:
        path = Path(raw_path)
        if not path.is_file():
            continue
        provider = Gtk.CssProvider()
        if strict:
            provider.load_from_path(str(path))
        else:
            try:
                provider.load_from_path(str(path))
            except (GLib.Error, OSError, ValueError) as exc:
                log.debug("Skipping invalid theme CSS %s: %s", path, exc)
                continue
        providers.append(provider)
    for old in existing or ():
        Gtk.StyleContext.remove_provider_for_screen(screen, old)
    for provider in providers:
        Gtk.StyleContext.add_provider_for_screen(screen, provider, priority)
    return providers
