"""Lazy Control Center page construction with reversible show/hide hooks."""
from __future__ import annotations

from collections.abc import Callable, Iterable, Iterator, Mapping
from typing import Any

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk


class PageEntry:
    """The public page object and the widget actually installed in the stack."""

    __slots__ = ("content", "widget")

    def __init__(self, content: Any, widget: Gtk.Widget | None = None) -> None:
        self.content = content
        self.widget = widget if widget is not None else content


class PageSpec:
    __slots__ = ("key", "title", "factory")

    def __init__(self, key: str, title: str, factory: Callable[[], Any]) -> None:
        self.key = key
        self.title = title
        self.factory = factory


class PageHost:
    """Build a stack child on first selection, then keep its draft state alive."""

    def __init__(self, panel: Any, stack: Gtk.Stack, specs: Iterable[PageSpec]) -> None:
        spec_list = tuple(specs)
        self.panel = panel
        self.stack = stack
        self.specs: dict[str, PageSpec] = {spec.key: spec for spec in spec_list}
        self._order: dict[str, int] = {spec.key: idx for idx, spec in enumerate(spec_list)}
        self.entries: dict[str, PageEntry] = {}
        self.placeholders: dict[str, Gtk.Box] = {}
        self._building: set[str] = set()
        self.active: str | None = None
        self.disposed: bool = False
        for spec in spec_list:
            placeholder = Gtk.Box()
            self.placeholders[spec.key] = placeholder
            stack.add_titled(placeholder, spec.key, spec.title)
        self._visible_handler: int | None = stack.connect("notify::visible-child-name", self._visible_changed)

    def ensure(self, key: str) -> PageEntry:
        if self.disposed:
            raise RuntimeError("page host is disposed")
        entry = self.entries.get(key)
        if entry is not None:
            return entry
        if key in self._building:
            raise RuntimeError(f"re-entrant page construction for {key!r}")
        spec = self.specs.get(key)
        if spec is None:
            raise KeyError(key)
        self._building.add(key)
        try:
            built = spec.factory()
        finally:
            self._building.discard(key)
        if self.disposed:
            raise RuntimeError("page host is disposed")
        entry = built if isinstance(built, PageEntry) else PageEntry(built)
        was_visible = self.stack.get_visible_child_name() == key
        placeholder = self.placeholders.pop(key, None)
        if placeholder is not None:
            self.stack.remove(placeholder)
            destroy = getattr(placeholder, "destroy", None)
            if callable(destroy):
                destroy()
        self.stack.add_titled(entry.widget, key, spec.title)
        child_set_prop = getattr(self.stack, "child_set_property", None)
        if callable(child_set_prop) and key in self._order:
            try:
                child_set_prop(entry.widget, "position", self._order[key])
            except (TypeError, ValueError, RuntimeError):
                pass
        if hasattr(self.panel, "protect_scroll_controls"):
            self.panel.protect_scroll_controls(entry.widget)
        entry.widget.show_all()
        self.entries[key] = entry
        if was_visible and self.stack.get_visible_child_name() != key:
            self.stack.set_visible_child_name(key)
        if self.stack.get_visible_child_name() == key:
            self._visible_changed(self.stack, None)
        return entry

    def page(self, key: str) -> Any:
        return self.ensure(key).content

    def built(self, key: str) -> bool:
        return key in self.entries

    def _visible_changed(self, _stack: Gtk.Stack, _property: Any) -> None:
        if self.disposed:
            return
        name = self.stack.get_visible_child_name()
        if name not in self.entries:
            previous, self.active = self.active, None
            if previous is not None and hasattr(self.panel, "_page_hidden"):
                self.panel._page_hidden(previous)
            return
        if name == self.active:
            return
        previous, self.active = self.active, name
        if previous is not None and hasattr(self.panel, "_page_hidden"):
            self.panel._page_hidden(previous)
        # Constructed-but-unmapped pages must have no read sources. on_map
        # activates the selected page once real mapping exists.
        if (hasattr(self.panel, "page_visible") and self.panel.page_visible(name)
                and hasattr(self.panel, "_page_shown")):
            self.panel._page_shown(name)

    def dispose(self) -> None:
        if self.disposed:
            return
        self.disposed = True
        handler = getattr(self, "_visible_handler", None)
        if handler is not None:
            try:
                self.stack.disconnect(handler)
            except (TypeError, RuntimeError):
                pass
            self._visible_handler = None
        previous, self.active = self.active, None
        if previous is not None and hasattr(self.panel, "_page_hidden"):
            self.panel._page_hidden(previous)
        for key in tuple(self.entries):
            if hasattr(self.panel, "_page_dispose"):
                self.panel._page_dispose(key)
        self.entries.clear()
        self.placeholders.clear()


class PageMap(Mapping):
    """Compatibility mapping: indexing builds only the requested page."""

    def __init__(self, host: PageHost, keys: Iterable[str]) -> None:
        self.host = host
        self._keys = tuple(keys)

    def __getitem__(self, key: str) -> Any:
        if key not in self._keys:
            raise KeyError(key)
        return self.host.page(key)

    def __contains__(self, key: object) -> bool:
        return key in self._keys

    def __iter__(self) -> Iterator[str]:
        return iter(self._keys)

    def __len__(self) -> int:
        return len(self._keys)

    def values(self) -> list[Any]:
        return [self.host.page(key) for key in self._keys]

    def items(self) -> list[tuple[str, Any]]:
        return [(key, self.host.page(key)) for key in self._keys]
