"""Custom Cairo widgets for Selandia Control Center (HiDPI, event-driven redraws).

- ``DraftingHero``: Per-category page banner with title, subtitle, status chips, and artwork
- ``PlateWidget``: Sidebar artwork card with category caption
- ``TelemetryWaveform``: 60-sample Cairo sparkline waveform (redraws on push)
- ``PhiGauge``: 270-degree arc gauge (redraws on set_value)
"""
from __future__ import annotations

from collections import OrderedDict, deque
import logging
import math
from pathlib import Path

import cairo
import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
gi.require_version("GdkPixbuf", "2.0")
gi.require_version("Pango", "1.0")
gi.require_version("PangoCairo", "1.0")
from gi.repository import Gdk, GdkPixbuf, GLib, Gtk, Pango, PangoCairo

from _ui_runtime import safe_source_remove, widget_alive
import domain_art
from i18n import tr
from navigation_catalog import PAGE_BY_KEY, PAGE_SUBTITLES, PAGES, resolve_route

_LOG = logging.getLogger(__name__)

PHI_INV = 0.61803398875
PHI_COMP = 1.0 - PHI_INV  # 0.381966...

_PIXBUF_CACHE: OrderedDict[tuple[str, int, int, int, float], GdkPixbuf.Pixbuf] = OrderedDict()
_PIXBUF_CACHE_MAX = 64
_PIXBUF_CACHE_MAX_BYTES = 48 * 1024 * 1024
_PIXBUF_CACHE_BYTES = 0

_FONT_HERO_COMPACT = Pango.FontDescription.from_string("JetBrainsMono Nerd Font ExtraLight 42")
_FONT_HERO_FULL = Pango.FontDescription.from_string("JetBrainsMono Nerd Font ExtraLight 55")
_FONT_WAVE_VAL = Pango.FontDescription.from_string("JetBrainsMono Nerd Font 8.5")
_FONT_GAUGE_VAL = Pango.FontDescription.from_string("JetBrainsMono Nerd Font 14")
_FONT_GAUGE_LBL = Pango.FontDescription.from_string("JetBrainsMono Nerd Font Bold 7.8")


def _pixbuf_nbytes(pix: GdkPixbuf.Pixbuf) -> int:
    try:
        return max(0, int(pix.get_rowstride()) * int(pix.get_height()))
    except (AttributeError, TypeError, ValueError):
        return 0


def _clear_pixbuf_cache() -> None:
    global _PIXBUF_CACHE_BYTES
    _PIXBUF_CACHE.clear()
    _PIXBUF_CACHE_BYTES = 0


def _lookup_rgba(widget: Gtk.Widget, name: str, fallback: tuple[float, float, float, float]) -> tuple[float, float, float, float]:
    ctx = widget.get_style_context()
    ok, color = ctx.lookup_color(name)
    if ok:
        return (color.red, color.green, color.blue, color.alpha)
    return fallback


def _load_cover_pixbuf(path: Path | None, width_px: int, height_px: int, *, align_y: float = 0.25) -> GdkPixbuf.Pixbuf | None:
    """Load and cover-crop an image to exact physical pixel size with LRU caching."""
    if path is None or width_px <= 2 or height_px <= 2 or not path.is_file():
        return None
    try:
        mtime_ns = path.stat().st_mtime_ns
    except OSError:
        return None
    key = (str(path), mtime_ns, width_px, height_px, round(align_y, 2))
    cached = _PIXBUF_CACHE.get(key)
    if cached is not None:
        _PIXBUF_CACHE.move_to_end(key)
        return cached
    try:
        src = GdkPixbuf.Pixbuf.new_from_file(str(path))
        sw, sh = src.get_width(), src.get_height()
        if sw <= 0 or sh <= 0:
            return None
        scale = max(width_px / sw, height_px / sh)
        scaled_w = max(width_px, int(math.ceil(sw * scale)))
        scaled_h = max(height_px, int(math.ceil(sh * scale)))
        scaled = src.scale_simple(scaled_w, scaled_h, GdkPixbuf.InterpType.BILINEAR)
        if scaled is None:
            return None
        ox = max(0, min(scaled_w - width_px, (scaled_w - width_px) // 2))
        oy = max(0, min(scaled_h - height_px, int(round((scaled_h - height_px) * align_y))))
        cropped = scaled.new_subpixbuf(ox, oy, width_px, height_px)
        # Copy out of subpixbuf so the oversized intermediate pixbuf can be freed.
        result = cropped.copy()
    except (GLib.Error, OSError, ValueError):
        return None
    global _PIXBUF_CACHE_BYTES
    nbytes = _pixbuf_nbytes(result)
    if key in _PIXBUF_CACHE:
        _PIXBUF_CACHE_BYTES = max(0, _PIXBUF_CACHE_BYTES - _pixbuf_nbytes(_PIXBUF_CACHE[key]))
    _PIXBUF_CACHE[key] = result
    _PIXBUF_CACHE_BYTES += nbytes
    while len(_PIXBUF_CACHE) > _PIXBUF_CACHE_MAX or (
        len(_PIXBUF_CACHE) > 1 and _PIXBUF_CACHE_BYTES > _PIXBUF_CACHE_MAX_BYTES
    ):
        _k, evicted = _PIXBUF_CACHE.popitem(last=False)
        _PIXBUF_CACHE_BYTES = max(0, _PIXBUF_CACHE_BYTES - _pixbuf_nbytes(evicted))
    return result


def _draw_crop_marks(cr: cairo.Context, x: float, y: float, w: float, h: float,
                     color: tuple[float, float, float, float], *, inset: float = 6.0, length: float = 8.0) -> None:
    cr.save()
    cr.set_source_rgba(*color)
    cr.set_line_width(1.0)
    x0, y0 = math.floor(x + inset) + 0.5, math.floor(y + inset) + 0.5
    x1, y1 = math.floor(x + w - inset) + 0.5, math.floor(y + h - inset) + 0.5
    # Top-left
    cr.move_to(x0, y0 + length)
    cr.line_to(x0, y0)
    cr.line_to(x0 + length, y0)
    # Top-right
    cr.move_to(x1 - length, y0)
    cr.line_to(x1, y0)
    cr.line_to(x1, y0 + length)
    # Bottom-left
    cr.move_to(x0, y1 - length)
    cr.line_to(x0, y1)
    cr.line_to(x0 + length, y1)
    # Bottom-right
    cr.move_to(x1 - length, y1)
    cr.line_to(x1, y1)
    cr.line_to(x1, y1 - length)
    cr.stroke()
    cr.restore()


def _draw_golden_arc(cr: cairo.Context, origin_x: float, bottom_y: float, radius: float,
                     color: tuple[float, float, float, float]) -> None:
    """Draw a 1px golden-spiral quarter-arc + nested subdivision anchored at bottom-left of art."""
    if radius < 16:
        return
    cr.save()
    cr.set_source_rgba(*color)
    cr.set_line_width(1.0)
    # Primary quarter-arc sweeping from left edge up to top of square
    cx = origin_x + radius
    cy = bottom_y
    cr.arc(cx, cy, radius, math.pi, 1.5 * math.pi)
    cr.stroke()
    # Secondary nested golden-ratio arc continuing rightwards
    r2 = radius * PHI_INV
    cr.arc(cx, cy - radius + r2, r2, 1.5 * math.pi, 2.0 * math.pi)
    cr.stroke()
    # Subtle Fibonacci square guide
    cr.set_source_rgba(color[0], color[1], color[2], color[3] * 0.55)
    cr.rectangle(math.floor(origin_x) + 0.5, math.floor(bottom_y - radius) + 0.5,
                 round(radius), round(radius))
    cr.stroke()
    cr.restore()


def _draw_ruler_ticks(cr: cairo.Context, x0: float, x1: float, y: float,
                      tick_color: tuple[float, float, float, float],
                      major_color: tuple[float, float, float, float],
                      *, downward: bool = True) -> None:
    cr.save()
    cr.set_line_width(1.0)
    direction = 1.0 if downward else -1.0
    start = math.floor(x0)
    end = math.floor(x1)
    # Batch minor and major ticks into two strokes instead of stroking each tick individually.
    minor_y = y + 4.0 * direction
    major_y = y + 8.0 * direction
    cr.set_source_rgba(*tick_color)
    pos, idx = start, 0
    while pos <= end:
        if idx % 5 != 0:
            px = pos + 0.5
            cr.move_to(px, y)
            cr.line_to(px, minor_y)
        pos += 8
        idx += 1
    cr.stroke()
    cr.set_source_rgba(*major_color)
    pos = start
    while pos <= end:
        px = pos + 0.5
        cr.move_to(px, y)
        cr.line_to(px, major_y)
        pos += 40
    cr.stroke()
    cr.restore()


class DraftingHero(Gtk.Overlay):
    """Per-category page header banner with live status chips and artwork.

    Left 38.2%: solid surface holding category label, page title, subtitle, and
    live binding status chips. Right 61.8%: HiDPI cover-scaled category artwork.
    """

    _COMPACT_BASE_HEIGHT = 128
    _COMPACT_SUMMARY_HEIGHT = 152
    _FULL_BASE_HEIGHT = 176
    _COPY_PAD_TOP = 14
    _COPY_PAD_BOTTOM = 12

    def __init__(self, page_key: str = "quick", *, compact: bool = False):
        super().__init__()
        self.get_style_context().add_class("drafting-hero")
        self._page_key = "quick"
        self._art_path: Path | None = None
        self._numeral = "01"
        self._compact = bool(compact)
        self._summary: dict = {}
        self._summary_sig: tuple | None = None
        self._live_unsub = None
        self._canvas_height: int = 0
        self._last_alloc_w: int = 0
        self._height_idle: int | None = None

        self._canvas = Gtk.DrawingArea()
        self._canvas.set_hexpand(True)
        self._canvas.connect("draw", self._on_draw)
        self.add(self._canvas)

        # Real GTK labels overlaid cleanly inside the left 38.2% solid column
        self._copy_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
        self._copy_box.get_style_context().add_class("drafting-hero-copy")
        self._copy_box.set_valign(Gtk.Align.CENTER)
        self._copy_box.set_halign(Gtk.Align.START)

        self.eyebrow_label = Gtk.Label(label="", xalign=0)
        self.eyebrow_label.get_style_context().add_class("hero-eyebrow")
        self.eyebrow_label.set_ellipsize(Pango.EllipsizeMode.END)
        self._copy_box.pack_start(self.eyebrow_label, False, False, 0)

        self.title_label = Gtk.Label(label="", xalign=0)
        self.title_label.get_style_context().add_class("settings-page-title")
        self.title_label.get_style_context().add_class("hero-title")
        self.title_label.set_ellipsize(Pango.EllipsizeMode.END)
        self._copy_box.pack_start(self.title_label, False, False, 0)

        self.subtitle_label = Gtk.Label(label="", xalign=0)
        self.subtitle_label.get_style_context().add_class("page-hero-subtitle")
        self.subtitle_label.set_line_wrap(True)
        self.subtitle_label.set_line_wrap_mode(Pango.WrapMode.WORD_CHAR)
        self.subtitle_label.set_lines(2)
        self.subtitle_label.set_ellipsize(Pango.EllipsizeMode.END)
        self._copy_box.pack_start(self.subtitle_label, False, False, 0)

        self.summary_box = Gtk.Box(spacing=5)
        self.summary_box.get_style_context().add_class("hero-summary-row")
        self.summary_box.set_margin_top(4)
        self.summary_box.set_no_show_all(True)
        self._copy_box.pack_start(self.summary_box, False, False, 0)

        self.add_overlay(self._copy_box)
        self.connect("get-child-position", self._on_child_position)
        self.connect("map", self._on_layout_metrics_changed)
        self.connect("style-updated", self._on_layout_metrics_changed)
        self.connect("size-allocate", self._on_size_allocate)
        self.connect("destroy", self._on_destroy)

        self._bind_live_summary()
        self.set_page(page_key)
        self._sync_canvas_height()

    def _bind_live_summary(self) -> None:
        try:
            import omni_ui
            live = getattr(omni_ui, "LIVE", None)
            if live is not None and hasattr(live, "connect_summary"):
                def _on_live_summary(page_key=None, summary=None):
                    if not widget_alive(self) or not self.get_parent():
                        return
                    if page_key is None or resolve_route(str(page_key))[0] == self._page_key:
                        if isinstance(summary, dict):
                            self.set_summary(summary)
                        elif hasattr(live, "summary"):
                            self.set_summary(live.summary(self._page_key))
                self._live_unsub = live.connect_summary(_on_live_summary)
        except (ImportError, AttributeError, RuntimeError) as exc:
            _LOG.debug("Unable to subscribe DraftingHero to live summary: %s", exc)

    def _on_destroy(self, *_args) -> None:
        if self._height_idle is not None:
            safe_source_remove(self._height_idle)
            self._height_idle = None
        if callable(self._live_unsub):
            try:
                self._live_unsub()
            except (RuntimeError, ValueError, TypeError) as exc:
                _LOG.debug("Unable to unsubscribe DraftingHero live summary: %s", exc)
            self._live_unsub = None

    def _copy_column_width(self, total_width: int) -> int:
        w = max(320, int(total_width))
        split_x = int(round(w * PHI_COMP))
        # Reserve clear right column for the thin display numeral + 21px gutter so no glyph crosses any label
        numeral_reserve = 76 if self._compact else 96
        return max(170, min(w - 24, split_x - numeral_reserve - 21))

    def _desired_canvas_height(self, total_width: int | None = None) -> int:
        base_h = self._COMPACT_BASE_HEIGHT if self._compact else self._FULL_BASE_HEIGHT
        if total_width is None or total_width <= 1:
            alloc_w = self.get_allocated_width()
            total_width = alloc_w if alloc_w > 1 else 640
        left_w = self._copy_column_width(total_width)
        vpad = self._COPY_PAD_TOP + self._COPY_PAD_BOTTOM
        if self._copy_box.get_visible():
            min_h, nat_h = self._copy_box.get_preferred_height_for_width(left_w)
            copy_h = max(min_h, nat_h)
            if copy_h > 0:
                return max(base_h, copy_h + vpad)
        if self._compact and self.summary_box.get_visible():
            return max(base_h, self._COMPACT_SUMMARY_HEIGHT)
        return base_h

    def _sync_canvas_height(self, total_width: int | None = None) -> int:
        if not widget_alive(self) or not widget_alive(self._canvas):
            return self._canvas_height
        target_h = self._desired_canvas_height(total_width)
        if target_h != self._canvas_height:
            self._canvas_height = target_h
            self._canvas.set_size_request(-1, target_h)
        return self._canvas_height

    def _on_layout_metrics_changed(self, *_args) -> None:
        self._sync_canvas_height()

    def _on_size_allocate(self, _widget, allocation) -> None:
        width = int(getattr(allocation, "width", 0) or 0)
        if width <= 1 or width == self._last_alloc_w:
            return
        self._last_alloc_w = width
        if self._desired_canvas_height(width) == self._canvas_height:
            return
        if self._height_idle is None:
            def _apply_height() -> bool:
                self._height_idle = None
                self._sync_canvas_height()
                return False
            self._height_idle = GLib.idle_add(_apply_height)

    def set_compact(self, compact: bool) -> None:
        self._compact = bool(compact)
        self._sync_canvas_height()
        self._canvas.queue_draw()

    def set_page(self, page_key: str) -> None:
        canonical, _ = resolve_route(page_key)
        self._page_key = canonical
        g_idx, _domain, g_en, g_zh = domain_art.group_meta(canonical)
        p_idx = domain_art.page_index(canonical)
        self._numeral = f"{p_idx:02d}"
        self._art_path = domain_art.hero_for(canonical)

        self.eyebrow_label.set_text(f"{g_idx:02d} · " + tr(g_en, g_zh))
        spec = PAGE_BY_KEY.get(canonical, PAGES[0])
        self.title_label.set_text(tr(spec[1], spec[2]))
        sub_pair = PAGE_SUBTITLES.get(canonical)
        self.subtitle_label.set_text(tr(*sub_pair) if sub_pair else "")

        summary = None
        try:
            import omni_ui
            live = getattr(omni_ui, "LIVE", None)
            if live is not None and hasattr(live, "summary"):
                summary = live.summary(canonical)
        except Exception:
            summary = None
        self.set_summary(summary)
        self._sync_canvas_height()
        self._canvas.queue_draw()

    def set_summary(self, summary: dict | None) -> None:
        if not widget_alive(self):
            return
        data = dict(summary) if isinstance(summary, dict) else {}
        bound = int(data.get("bound", 0) or 0)
        drift_keys = tuple(str(item) for item in (data.get("drift_keys") or ()))
        sig = (
            bound,
            int(data.get("live", 0) or 0),
            int(data.get("pref", 0) or 0),
            int(data.get("runtime", 0) or 0),
            int(data.get("drift", 0) or 0),
            int(data.get("reboot", 0) or 0),
            int(data.get("unknown", 0) or 0),
            drift_keys,
        )
        self._summary = data
        if sig == self._summary_sig:
            return
        self._summary_sig = sig
        for child in self.summary_box.get_children():
            child.destroy()
        if bound <= 0:
            self.summary_box.hide()
            self._sync_canvas_height()
            return
        chips = [(tr("Bound", "已绑定"), sig[0], "bound"), (tr("Live", "实时"), sig[1], "live")]
        for idx, (label_txt, kind) in enumerate((
            (tr("Saved", "已保存"), "pref"),
            (tr("Runtime", "运行态"), "runtime"),
            (tr("Modified", "有差异"), "drift"),
            (tr("Reboot", "需重启"), "reboot"),
            (tr("Unknown", "未知"), "unknown"),
        ), start=2):
            val = sig[idx]
            if val > 0:
                chips.append((label_txt, val, kind))
        for label_txt, val, kind in chips:
            chip = Gtk.Label(label=f"{label_txt} {val}")
            ctx = chip.get_style_context()
            ctx.add_class("hero-chip")
            ctx.add_class(kind)
            if kind == "drift" and drift_keys:
                chip.set_tooltip_text("\n".join(drift_keys))
            self.summary_box.pack_start(chip, False, False, 0)
        self.summary_box.set_no_show_all(False)
        self.summary_box.show_all()
        self.summary_box.set_no_show_all(True)
        self._sync_canvas_height()

    def _on_child_position(self, _overlay, widget, allocation) -> bool:
        if widget is not self._copy_box:
            return False
        alloc = self.get_allocation()
        w = max(320, alloc.width)
        h = max(120, alloc.height)
        allocation.x = 18
        allocation.y = self._COPY_PAD_TOP
        allocation.width = self._copy_column_width(w)
        allocation.height = max(84, h - self._COPY_PAD_TOP - self._COPY_PAD_BOTTOM)
        return True

    def _draw_art_region(
        self, cr: cairo.Context, split_x: int, right_w: int, w: int, h: int, scale: int,
        scrim: tuple[float, float, float, float], line_c: tuple[float, float, float, float],
    ) -> None:
        pb = _load_cover_pixbuf(self._art_path, right_w * scale, h * scale, align_y=0.30)
        if pb is not None:
            cr.save()
            cr.rectangle(split_x, 0, right_w, h)
            cr.clip()
            cr.scale(1.0 / scale, 1.0 / scale)
            Gdk.cairo_set_source_pixbuf(cr, pb, split_x * scale, 0)
            cr.paint()
            cr.restore()

            fade_end = split_x + max(48.0, w * 0.14)
            grad = cairo.LinearGradient(split_x, 0, fade_end, 0)
            grad.add_color_stop_rgba(0.0, scrim[0], scrim[1], scrim[2], 1.0)
            grad.add_color_stop_rgba(0.35, scrim[0], scrim[1], scrim[2], 0.62)
            grad.add_color_stop_rgba(1.0, scrim[0], scrim[1], scrim[2], 0.0)
            cr.set_source(grad)
            cr.rectangle(split_x, 0, fade_end - split_x, h)
            cr.fill()

            bgrad = cairo.LinearGradient(0, h - 22, 0, h)
            bgrad.add_color_stop_rgba(0.0, scrim[0], scrim[1], scrim[2], 0.0)
            bgrad.add_color_stop_rgba(1.0, scrim[0], scrim[1], scrim[2], 0.24)
            cr.set_source(bgrad)
            cr.rectangle(split_x, h - 22, right_w, 22)
            cr.fill()
            return
        # Missing curated asset fallback: drafting geometry only (never borrow another slot).
        cr.save()
        cr.set_source_rgba(*line_c)
        cr.set_line_width(1.0)
        for frac in (0.382, 0.618):
            gx = math.floor(split_x + right_w * frac) + 0.5
            cr.move_to(gx, 0)
            cr.line_to(gx, h)
        gy = math.floor(h * PHI_COMP) + 0.5
        cr.move_to(split_x, gy)
        cr.line_to(w, gy)
        cr.stroke()
        cr.restore()

    def _on_draw(self, widget: Gtk.DrawingArea, cr: cairo.Context) -> bool:
        w = widget.get_allocated_width()
        h = widget.get_allocated_height()
        if w <= 8 or h <= 8:
            return False
        scale = max(1, widget.get_scale_factor())

        scrim = _lookup_rgba(widget, "plate_scrim", _lookup_rgba(widget, "md3_surface", (0.055, 0.078, 0.094, 1.0)))
        line_c = _lookup_rgba(widget, "draft_line", (0.93, 0.97, 0.97, 0.10))
        strong_c = _lookup_rgba(widget, "draft_line_strong", (0.93, 0.97, 0.97, 0.26))
        tick_c = _lookup_rgba(widget, "ruler_tick", (0.93, 0.97, 0.97, 0.34))
        ink_c = _lookup_rgba(widget, "md3_on_surface", (0.93, 0.97, 0.97, 1.0))

        cr.set_source_rgba(scrim[0], scrim[1], scrim[2], 1.0)
        cr.rectangle(0, 0, w, h)
        cr.fill()

        split_x = int(round(w * PHI_COMP))
        right_w = max(1, w - split_x)
        self._draw_art_region(cr, split_x, right_w, w, h, scale, scrim, line_c)

        # Ultra-thin index numeral watermark (bottom-right of left column, clear of labels)
        cr.save()
        layout = PangoCairo.create_layout(cr)
        layout.set_font_description(_FONT_HERO_COMPACT if self._compact else _FONT_HERO_FULL)
        layout.set_text(self._numeral, -1)
        _ink_r, log_r = layout.get_pixel_extents()
        cr.move_to(max(12.0, split_x - log_r.width - 13.0), max(10.0, h - log_r.height - 10.0))
        cr.set_source_rgba(ink_c[0], ink_c[1], ink_c[2], 0.14)
        PangoCairo.show_layout(cr, layout)
        cr.restore()

        _draw_ruler_ticks(cr, 0, w, 0.5, tick_c, strong_c, downward=True)

        cr.save()
        sx = split_x + 0.5
        cr.set_source_rgba(*strong_c)
        cr.set_line_width(1.0)
        cr.move_to(sx, 0)
        cr.line_to(sx, h)
        cr.stroke()
        cr.set_source_rgba(*tick_c)
        cr.arc(sx, 14.5, 2.0, 0, 2 * math.pi)
        cr.fill()
        cr.restore()

        _draw_golden_arc(cr, split_x, h - 1.0, min(h * 0.72, right_w * 0.32), strong_c)
        _draw_crop_marks(cr, split_x, 0, right_w, h, tick_c, inset=8.0, length=7.0)

        cr.save()
        cr.set_source_rgba(*line_c)
        cr.set_line_width(1.0)
        cr.move_to(0, h - 0.5)
        cr.line_to(w, h - 0.5)
        cr.stroke()
        cr.restore()
        return False


class PlateWidget(Gtk.Box):
    """Sidebar artwork preview card with category caption and index tag."""

    def __init__(self, *, width: int = 216, height: int = 248):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=0)
        self.get_style_context().add_class("nav-plate")
        self.set_can_focus(False)
        self.set_hexpand(False)
        self._image_path: Path | None = None

        self._canvas = Gtk.DrawingArea()
        self._canvas.set_size_request(width, height)
        self._canvas.set_hexpand(False)
        self._canvas.set_vexpand(False)
        self._canvas.connect("draw", self._on_draw)
        self.pack_start(self._canvas, True, True, 0)

        band = Gtk.Box(spacing=6)
        band.get_style_context().add_class("nav-plate-caption")
        self._caption_label = Gtk.Label(label=tr("Overview", "概览"), xalign=0)
        self._caption_label.get_style_context().add_class("nav-plate-text")
        self._caption_label.set_ellipsize(Pango.EllipsizeMode.END)
        band.pack_start(self._caption_label, True, True, 0)

        self._tag_label = Gtk.Label(label="01")
        self._tag_label.get_style_context().add_class("nav-plate-index")
        band.pack_end(self._tag_label, False, False, 0)
        self.pack_start(band, False, False, 0)

    def set_image(self, path: Path | str | None, caption: str, index_tag: str = "01") -> None:
        self._image_path = Path(path) if path else None
        self._caption_label.set_text(caption)
        self._tag_label.set_text(index_tag)
        self._canvas.queue_draw()

    def _on_draw(self, widget: Gtk.DrawingArea, cr: cairo.Context) -> bool:
        w = widget.get_allocated_width()
        h = widget.get_allocated_height()
        if w <= 6 or h <= 6:
            return False
        scale = max(1, widget.get_scale_factor())
        bg = _lookup_rgba(widget, "md3_surface_container_low", (0.08, 0.11, 0.14, 1.0))
        line_c = _lookup_rgba(widget, "draft_line", (0.93, 0.97, 0.97, 0.10))
        tick_c = _lookup_rgba(widget, "ruler_tick", (0.93, 0.97, 0.97, 0.34))

        cr.set_source_rgba(bg[0], bg[1], bg[2], 1.0)
        cr.rectangle(0, 0, w, h)
        cr.fill()

        pb = _load_cover_pixbuf(self._image_path, w * scale, h * scale, align_y=0.18)
        if pb is not None:
            cr.save()
            cr.scale(1.0 / scale, 1.0 / scale)
            Gdk.cairo_set_source_pixbuf(cr, pb, 0, 0)
            cr.paint()
            cr.restore()
        else:
            # Drafting fallback geometry (never borrow another slot!)
            cr.save()
            cr.set_source_rgba(*line_c)
            cr.set_line_width(1.0)
            cr.move_to(0, h * PHI_COMP)
            cr.line_to(w, h * PHI_COMP)
            cr.move_to(w * PHI_COMP, 0)
            cr.line_to(w * PHI_COMP, h)
            cr.stroke()
            _draw_golden_arc(cr, 0, h, min(w, h) * 0.618, tick_c)
            cr.restore()

        _draw_crop_marks(cr, 0, 0, w, h, tick_c, inset=6.0, length=8.0)
        return False


class TelemetryWaveform(Gtk.DrawingArea):
    """60-sample golden-grid Cairo waveform; redraws strictly on ``push()``."""

    def __init__(self, color_rgb: tuple[float, float, float] | None = None,
                 max_points: int = 60, height: int = 64, *,
                 unit: str = "%", limit: float | None = None, caption: str = ""):
        super().__init__()
        self.get_style_context().add_class("telemetry-waveform")
        self._color = color_rgb
        self._points: deque[float] = deque(maxlen=max(2, int(max_points)))
        self._unit = unit
        self._limit = limit
        self._caption = caption
        self.set_size_request(110, height)
        self.set_hexpand(True)
        self.connect("draw", self._draw)

    def push(self, value: float | None) -> None:
        if value is None:
            return
        try:
            num = float(value)
        except (TypeError, ValueError):
            return
        if not math.isfinite(num):
            return
        self._points.append(max(0.0, min(100.0, num)))
        self.queue_draw()

    def _draw_grid(
        self, cr: cairo.Context, w: int, base_y: float, usable_h: float,
        line_c: tuple[float, float, float, float],
        tick_c: tuple[float, float, float, float],
        crimson: tuple[float, float, float, float],
    ) -> None:
        cr.save()
        cr.set_source_rgba(*line_c)
        cr.set_line_width(1.0)
        for pct in (0.0, 38.2, 61.8, 100.0):
            gy = math.floor(base_y - (pct / 100.0) * usable_h) + 0.5
            cr.move_to(0, gy)
            cr.line_to(w, gy)
        cr.stroke()

        max_pts = self._points.maxlen or 60
        step_x = w / max(1, max_pts - 1)
        cr.set_source_rgba(*tick_c)
        for sample_idx in range(0, max_pts, 5):
            tx = math.floor(sample_idx * step_x) + 0.5
            cr.move_to(tx, base_y)
            cr.line_to(tx, base_y + 4.0)
        cr.stroke()

        if self._limit is not None and 0.0 <= self._limit <= 100.0:
            ly = math.floor(base_y - (self._limit / 100.0) * usable_h) + 0.5
            cr.set_source_rgba(crimson[0], crimson[1], crimson[2], 0.55)
            cr.set_dash([4.0, 3.0])
            cr.move_to(0, ly)
            cr.line_to(w, ly)
            cr.stroke()
            cr.set_dash([])
        cr.restore()

    def _draw(self, widget: Gtk.DrawingArea, cr: cairo.Context) -> bool:
        w = widget.get_allocated_width()
        h = widget.get_allocated_height()
        if w <= 8 or h <= 8:
            return False

        ctx = widget.get_style_context()
        has_teal, teal_c = ctx.lookup_color("miku_teal")
        if has_teal:
            teal = (teal_c.red, teal_c.green, teal_c.blue, teal_c.alpha)
        elif self._color is not None:
            teal = (*self._color, 1.0)
        else:
            teal = _lookup_rgba(widget, "md3_primary", (0.224, 0.773, 0.733, 1.0))
        crimson = _lookup_rgba(widget, "miku_crimson", _lookup_rgba(widget, "md3_secondary", (1.0, 0.30, 0.59, 1.0)))
        line_c = _lookup_rgba(widget, "draft_line", (0.93, 0.97, 0.97, 0.10))
        tick_c = _lookup_rgba(widget, "ruler_tick", (0.93, 0.97, 0.97, 0.34))
        muted_c = _lookup_rgba(widget, "md3_on_surface_variant", (0.64, 0.77, 0.79, 1.0))

        pad_top = 4.0
        pad_bot = 6.0 if h >= 44 else 3.0
        usable_h = max(1.0, h - pad_top - pad_bot)
        base_y = h - pad_bot
        self._draw_grid(cr, w, base_y, usable_h, line_c, tick_c, crimson)

        if not self._points:
            return False

        values = list(self._points)
        if len(values) == 1:
            values = [values[0], values[0]]
        step = w / max(1, len(values) - 1)
        pts = [(i * step, base_y - (val / 100.0) * usable_h) for i, val in enumerate(values)]

        cr.save()
        cr.move_to(pts[0][0], base_y)
        for x, y in pts:
            cr.line_to(x, y)
        cr.line_to(pts[-1][0], base_y)
        cr.close_path()
        grad = cairo.LinearGradient(0, pad_top, 0, base_y)
        grad.add_color_stop_rgba(0.0, teal[0], teal[1], teal[2], 0.22)
        grad.add_color_stop_rgba(1.0, teal[0], teal[1], teal[2], 0.0)
        cr.set_source(grad)
        cr.fill()
        cr.restore()

        cr.save()
        cr.move_to(pts[0][0], pts[0][1])
        for x, y in pts[1:]:
            cr.line_to(x, y)
        cr.set_source_rgba(teal[0], teal[1], teal[2], 0.94)
        cr.set_line_width(1.5)
        cr.set_line_join(cairo.LINE_JOIN_ROUND)
        cr.stroke()

        lx, ly = pts[-1]
        dot_x = min(w - 3.5, max(3.5, lx))
        cr.set_source_rgba(crimson[0], crimson[1], crimson[2], 0.98)
        cr.arc(dot_x, ly, 3.0, 0, 2 * math.pi)
        cr.fill()

        if h >= 42:
            latest = self._points[-1]
            prefix = f"{self._caption} " if self._caption else ""
            layout = PangoCairo.create_layout(cr)
            layout.set_font_description(_FONT_WAVE_VAL)
            layout.set_text(f"{prefix}{latest:.0f}{self._unit}", -1)
            _ir, lr = layout.get_pixel_extents()
            cr.move_to(max(2.0, w - lr.width - 4.0), 2.0)
            cr.set_source_rgba(muted_c[0], muted_c[1], muted_c[2], 0.96)
            PangoCairo.show_layout(cr, layout)
        cr.restore()
        return False


class PhiGauge(Gtk.DrawingArea):
    """270-degree arc gauge widget; static redraw per sample."""

    def __init__(self, title: str, unit: str = "%", *,
                 max_value: float = 100.0, warn_threshold: float = 90.0, size: int = 94):
        super().__init__()
        self.get_style_context().add_class("phi-gauge")
        self._title = title
        self._unit = unit
        self._max_value = max(1.0, float(max_value))
        self._warn_threshold = float(warn_threshold)
        self._value: float | None = None
        self._display_text = "—"
        self.set_size_request(size, size)
        self.set_hexpand(True)
        self.connect("draw", self._draw)

    def set_value(self, value: float | None, display_text: str | None = None) -> None:
        if value is None:
            new_val = None
        else:
            try:
                num = float(value)
            except (TypeError, ValueError):
                return
            if not math.isfinite(num):
                return
            new_val = max(0.0, num)
        new_txt = display_text if display_text is not None else (f"{new_val:.0f}" if new_val is not None else "—")
        if new_val == self._value and new_txt == self._display_text:
            return
        self._value = new_val
        self._display_text = new_txt
        self.queue_draw()

    def _draw(self, widget: Gtk.DrawingArea, cr: cairo.Context) -> bool:
        w = widget.get_allocated_width()
        h = widget.get_allocated_height()
        if w <= 16 or h <= 16:
            return False

        teal = _lookup_rgba(widget, "miku_teal", _lookup_rgba(widget, "md3_primary", (0.224, 0.773, 0.733, 1.0)))
        crimson = _lookup_rgba(widget, "miku_crimson", _lookup_rgba(widget, "md3_secondary", (1.0, 0.30, 0.59, 1.0)))
        track_c = _lookup_rgba(widget, "draft_line_strong", (0.93, 0.97, 0.97, 0.24))
        tick_c = _lookup_rgba(widget, "ruler_tick", (0.93, 0.97, 0.97, 0.36))
        ink_c = _lookup_rgba(widget, "md3_on_surface", (0.93, 0.97, 0.97, 1.0))
        muted_c = _lookup_rgba(widget, "md3_on_surface_variant", (0.64, 0.77, 0.79, 1.0))

        cx = w / 2.0
        cy = h * 0.48
        radius = max(18.0, min(w, h) * 0.40)
        start_a = math.radians(135.0)
        sweep = math.radians(270.0)

        # 1. Hairline 270° track
        cr.save()
        cr.set_source_rgba(*track_c)
        cr.set_line_width(1.2)
        cr.arc(cx, cy, radius, start_a, start_a + sweep)
        cr.stroke()

        # 2. Ticks every 10% (batched into one stroke) + subtle radial reference tick
        cr.set_line_width(1.0)
        cr.set_source_rgba(*tick_c)
        for step in range(11):
            ang = start_a + sweep * (step / 10.0)
            inner = radius - (5.0 if step % 5 == 0 else 3.0)
            outer = radius + 1.5
            cos_a, sin_a = math.cos(ang), math.sin(ang)
            cr.move_to(cx + cos_a * inner, cy + sin_a * inner)
            cr.line_to(cx + cos_a * outer, cy + sin_a * outer)
        cr.stroke()
        # Accent reference tick
        ref_ang = start_a + math.radians(39.0)
        cr.set_source_rgba(crimson[0], crimson[1], crimson[2], 0.55)
        cr.move_to(cx + math.cos(ref_ang) * (radius - 6.0), cy + math.sin(ref_ang) * (radius - 6.0))
        cr.line_to(cx + math.cos(ref_ang) * (radius + 3.0), cy + math.sin(ref_ang) * (radius + 3.0))
        cr.stroke()

        # 3. Active value arc (teal; crimson >= warn_threshold)
        if self._value is not None:
            ratio = max(0.0, min(1.0, self._value / self._max_value))
            active_c = crimson if self._value >= self._warn_threshold else teal
            if ratio > 0.005:
                end_a = start_a + sweep * ratio
                cr.set_source_rgba(active_c[0], active_c[1], active_c[2], 0.96)
                cr.set_line_width(3.0)
                cr.set_line_cap(cairo.LINE_CAP_BUTT)
                cr.arc(cx, cy, radius, start_a, end_a)
                cr.stroke()
                # Endpoint dot
                cr.arc(cx + math.cos(end_a) * radius, cy + math.sin(end_a) * radius, 2.4, 0, 2 * math.pi)
                cr.fill()

        # 4. Center tabular numeral (21px)
        val_layout = PangoCairo.create_layout(cr)
        val_layout.set_font_description(_FONT_GAUGE_VAL)
        val_layout.set_text(self._display_text, -1)
        _ir, vlr = val_layout.get_pixel_extents()
        cr.move_to(cx - vlr.width / 2.0, cy - vlr.height / 2.0 - 2.0)
        cr.set_source_rgba(ink_c[0], ink_c[1], ink_c[2], 1.0)
        PangoCairo.show_layout(cr, val_layout)

        # 5. Bottom mono title + unit
        lbl_text = f"{self._title} · {self._unit}" if self._unit else self._title
        lbl_layout = PangoCairo.create_layout(cr)
        lbl_layout.set_font_description(_FONT_GAUGE_LBL)
        lbl_layout.set_text(lbl_text, -1)
        _ir2, llr = lbl_layout.get_pixel_extents()
        cr.move_to(cx - llr.width / 2.0, min(h - llr.height - 1.0, cy + radius * 0.56))
        cr.set_source_rgba(muted_c[0], muted_c[1], muted_c[2], 1.0)
        PangoCairo.show_layout(cr, lbl_layout)
        cr.restore()
        return False
