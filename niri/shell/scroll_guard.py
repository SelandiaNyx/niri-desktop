"""Consume wheel events before unfocused nested selector widgets can edit values."""
from __future__ import annotations

import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk, Gtk

_CONTROL_TYPES = (Gtk.ComboBox, Gtk.Scale, Gtk.SpinButton)
_DISCRETE_DELTAS = {
    Gdk.ScrollDirection.UP: -1.0,
    Gdk.ScrollDirection.DOWN: 1.0,
}


def _control(widget: Gtk.Widget | None) -> Gtk.Widget | None:
    current = widget
    while current is not None:
        if isinstance(current, _CONTROL_TYPES):
            return current
        current = current.get_parent()
    return None


def handle(widget: Gtk.Widget, event) -> bool:
    if event.type != Gdk.EventType.SCROLL:
        return False
    control = _control(widget)
    if control is None:
        return False
    # A popup is a separate list: its own scrolling remains available.
    if isinstance(control, Gtk.ComboBox) and control.get_property("popup-shown"):
        return False
    # Explicitly focused Scale/SpinButton allows intentional wheel fine-tuning.
    if isinstance(control, (Gtk.Scale, Gtk.SpinButton)) and control.has_focus():
        return False
    parent = control.get_parent()
    while parent is not None and not isinstance(parent, Gtk.ScrolledWindow):
        parent = parent.get_parent()
    if parent is not None:
        dx = 0.0
        delta = _DISCRETE_DELTAS.get(event.direction, 0.0)
        if event.direction == Gdk.ScrollDirection.SMOOTH:
            _, dx, delta = event.get_scroll_deltas()
        elif event.direction in (Gdk.ScrollDirection.LEFT, Gdk.ScrollDirection.RIGHT):
            return False
        if delta == 0 and dx != 0:
            return False
        adjustment = parent.get_vadjustment()
        if adjustment is None:
            return True
        low = adjustment.get_lower()
        page = adjustment.get_page_size()
        step = max(40.0, min(96.0, page * 0.12)) if page > 0 else 48.0
        high = max(low, adjustment.get_upper() - page)
        adjustment.set_value(min(high, max(low, adjustment.get_value() + delta * step)))
    return True


def _protect_node(widget: Gtk.Widget, in_control: bool) -> None:
    inside = in_control or isinstance(widget, _CONTROL_TYPES)
    already_seen = getattr(widget, "_selandia_scroll_guard", False)
    already_hooked = getattr(widget, "_selandia_scroll_hooked", False)
    if already_seen and (not inside or already_hooked):
        return
    widget._selandia_scroll_guard = True
    if inside and not already_hooked:
        widget._selandia_scroll_hooked = True
        # ::event runs before ::scroll-event and before the default handler. Watching
        # every descendant inside a selector matters: ComboBox routes input to an internal button.
        widget.connect("event", handle)
        # Also cover callers and backends which dispatch the specific signal.
        widget.connect("scroll-event", handle)
    if isinstance(widget, Gtk.Container):
        if not already_seen:
            widget.connect(
                "add",
                lambda container, child: _protect_node(
                    child, bool(getattr(container, "_selandia_scroll_hooked", False))
                ),
            )
        # get_children() excludes GTK's internal ComboBox button; forall()
        # reaches the widget that actually receives pointer events.
        widget.forall(lambda child, flag=inside: _protect_node(child, flag))


def protect(widget: Gtk.Widget) -> None:
    """Protect selector controls in ``widget`` without hooking unrelated widgets' ::event signals."""
    _protect_node(widget, _control(widget) is not None)
