"""Selandia Niri · Component Theme Renderers (GTK3, GTK4, Niri KDL, Eww, SwayLock, Alacritty).

Surface hierarchy and contrast rules:
- Flat surfaces with 1px neutral @draft_line borders
- Tone-step elevation (L0 window/page -> L1 card -> L2 popover/sheet; L-1 sunken wells)
- Opaque tooltips and zero infinite idle CSS animations
"""
from __future__ import annotations

import colorsys
import json
import logging
from pathlib import Path
import re

import font_scale
from theme_palettes import (
    BASE,
    MD3_SHAPE,
    _alpha,
    _composite,
    _contrast,
    _contrast_mix,
    _font_sizes,
    _luminance,
    _mix,
    _readable_secondary,
    _rgba,
    _role_definitions,
    palette,
    semantic_roles,
    validate_settings,
)

GENERATED_FILES = (
    "panel.css",
    "swaync.css",
    "theme.kdl",
    "swaylock.conf",
    "eww.css",
    "anyrun.css",
    "alacritty.toml",
)

SWAYNC_OUTER_WIDTH = 420
SWAYNC_CONTENT_INSET = 16
SWAYNC_CONTENT_BORDER = 1
SWAYNC_CONTENT_WIDTH = SWAYNC_OUTER_WIDTH - 2 * (SWAYNC_CONTENT_INSET + SWAYNC_CONTENT_BORDER)
SWAYNC_TOP_GAP = 12

_LOG = logging.getLogger(__name__)
_INI_SECTION_RE = re.compile(r"\s*\[([^]]+)\]\s*")


def _scope_panel_css(css: str) -> str:
    lines = []
    for line in css.splitlines():
        if "{" in line and not line.startswith(("/*", "@")):
            selectors, contents = line.split("{", 1)
            line = ", ".join("window.glass-window " + item.strip()
                             for item in selectors.split(",")) + " {" + contents
        lines.append(line)
    return "\n".join(lines) + "\n"


def _dialog_css(roles: dict) -> str:
    bg, surface, ink = roles["surface"], roles["surface_container_high"], roles["on_surface"]
    accent, outline = roles["primary"], roles["outline"]
    on_primary, error = roles["on_primary"], roles["error"]
    return f"""/* Native dialogs & solid opaque architectural tooltips (100% non-transparent). */
dialog {{ background: {bg}; color: {ink}; }}
dialog headerbar {{ background: {surface}; color: {ink}; border-bottom: 1px solid {outline}; box-shadow: none; }}
dialog label {{ color: inherit; text-shadow: none; }}
dialog button {{ background: {surface}; color: {ink}; border: 1px solid {outline}; border-radius: {MD3_SHAPE['button']}px; box-shadow: none; text-shadow: none; padding: 7px 14px; }}
dialog button:hover {{ background: {roles['primary_container']}; color: {roles['on_primary_container']}; border-color: {accent}; }}
dialog button:disabled {{ opacity: 1; color: {_rgba(ink, .45)}; background: transparent; border-color: @draft_line_strong; box-shadow: none; }}
dialog button.suggested-action {{ background: {accent}; color: {on_primary}; border-color: {accent}; font-weight: 700; }}
dialog button.destructive-action {{ background: {roles['error_container']}; color: {error}; border-color: {error}; }}
dialog button:focus, dialog entry:focus {{ outline: 2px solid {accent}; outline-offset: -2px; }}
dialog entry, dialog spinbutton {{ background: {surface}; color: {ink}; caret-color: {accent}; border: 1px solid {outline}; border-radius: {MD3_SHAPE['pill']}px; box-shadow: none; padding: 7px 12px; }}
dialog entry selection {{ background: {roles['primary_container']}; color: {roles['on_primary_container']}; }}
dialog .view, dialog treeview, dialog viewport {{ background: {bg}; color: {ink}; }}
dialog .view:selected, dialog treeview:selected {{ background: {roles['primary_container']}; color: {roles['on_primary_container']}; }}
dialog textview, dialog textview text {{ background: {surface}; color: {ink}; }}
dialog separator {{ background: {outline}; }}
tooltip, tooltip.background, window.tooltip, window.tooltip.background {{
    background-color: {roles['surface_container_highest']};
    background-image: none;
    color: {ink};
    border: 1px solid @draft_line_strong;
    border-left: 2px solid {roles['secondary']};
    border-radius: 4px;
    box-shadow: 0 12px 28px rgba(0, 0, 0, 0.44);
    padding: 0;
    opacity: 1;
}}
tooltip > box, window.tooltip > box, window.tooltip decoration {{
    background-color: {roles['surface_container_highest']};
    background-image: none;
    border-radius: 3px;
    padding: 6px 11px;
}}
tooltip label, window.tooltip label {{
    color: {ink};
    background-color: transparent;
    font-weight: 600;
    text-shadow: none;
}}
"""


def _replace_ini(source: str, section: str, values: dict) -> str:
    lines = source.splitlines()
    active = ""
    left = dict(values)
    output = []
    section_seen = section == ""
    for line in lines:
        match = _INI_SECTION_RE.fullmatch(line)
        if match:
            if active == section:
                output.extend(f"{key}={value}" for key, value in left.items())
                left.clear()
            active = match[1]
            section_seen |= active == section
        if active == section and "=" in line and not line.lstrip().startswith(("#", ";")):
            key = line.split("=", 1)[0].strip()
            if key in values:
                line = f"{key}={values[key]}"
                left.pop(key, None)
        output.append(line)
    if left:
        if section and not section_seen:
            output.extend(("", f"[{section}]"))
        output.extend(f"{key}={value}" for key, value in left.items())
    return "\n".join(output) + "\n"


def _render_context(settings: dict, base: Path | None = None) -> dict:
    values = validate_settings(settings)
    base = Path(base or BASE)
    p = palette(values)
    bg, surface, ink, muted = (p[key] for key in ("background", "surface", "ink", "muted"))
    accent, secondary, border = (p[key] for key in ("accent", "secondary", "border"))
    surface_raised = p.get("surface_raised", surface)
    surface_sunken = p.get("surface_sunken", bg)
    faint = p.get("faint", border)
    danger = p.get("danger", p.get("error", "#ff6b8b"))
    on_accent = p.get("on_accent", bg)
    accent_hover = p.get("accent_hover", secondary)
    border_subtle = p.get("border_subtle", _rgba(ink, 0.08))
    opacity, size = values["opacity"], values["font_size"]
    roles = semantic_roles(p, values["color_mode"])
    if opacity < .40:
        muted = ink
        roles = {**roles, "on_surface_variant": ink}
    else:
        roles = {**roles, "on_surface_variant": _readable_secondary(roles, opacity)}
    font, mono = values["font"], values["mono_font"]
    fallbacks = ["Adwaita Sans", "Noto Sans CJK SC", "Noto Sans", "sans-serif"]
    family = ", ".join([f'"{font}"'] + [f'"{f}"' if f != "sans-serif" else f for f in fallbacks if f != font])
    mono_fallbacks = ["JetBrainsMono Nerd Font", "Adwaita Mono", "Noto Sans Mono CJK SC", "monospace"]
    mono_family = ", ".join([f'"{mono}"'] + [f'"{f}"' if f != "monospace" else f for f in mono_fallbacks if f != mono])
    spec_named = [f'"{mono}"'] + [f'"{f}"' for f in mono_fallbacks if f != mono and f != "monospace"]
    spec_named += [f'"{font}"'] + [f'"{f}"' for f in fallbacks if f != font and f != "sans-serif"]
    spec_family = ", ".join(dict.fromkeys(spec_named)) + ", monospace, sans-serif"
    type_sizes = _font_sizes(size)

    def px(role):
        return f"{type_sizes[role]:g}px"

    r = roles
    rgba = _rgba
    css_header = "/* Generated by Selandia Niri appearance engine; configure via Control Center. */\n"
    aliases = f"""@define-color ink {ink};
@define-color muted {r['on_surface_variant']};
@define-color faint {faint};
@define-color cyan {accent};
@define-color violet {secondary};
@define-color accent {r['primary']};
@define-color secondary {r['secondary']};
@define-color accent_hover {accent_hover};
@define-color surface {surface};
@define-color surface_raised {surface_raised};
@define-color surface_sunken {surface_sunken};
@define-color bg {bg};
@define-color border {border};
@define-color border_subtle {border_subtle};
@define-color on_accent {r['on_primary']};
@define-color danger {r['error']};
@define-color success {p['success']};
@define-color warning {p['warning']};
"""
    dark_mode = values["color_mode"] == "dark"
    rim_alpha = .24 if dark_mode else .20
    card_alpha = min(.96, max(opacity, .88)) if opacity >= .40 else opacity
    ctrl_alpha = min(.96, max(opacity, .86)) if opacity >= .40 else opacity
    top_edge = rgba(r['on_surface'], .07 if dark_mode else .05)
    card_edge = rgba(r['on_surface'], .06 if dark_mode else .04)
    grad_accent = f"linear-gradient(135deg, {r['primary']}, {r['secondary']})"
    grad_bar = f"linear-gradient(90deg, {r['primary']}, {r['primary']})"
    outline = "text-shadow: -1px 0 " + bg + ", 1px 0 " + bg + ", 0 -1px " + bg + ", 0 1px " + bg + ";" if opacity < .40 else ""
    context = dict(locals())
    context.pop("settings")
    return context


def _render_panel(*, accent_hover, aliases, bg, card_alpha, card_edge, css_header, ctrl_alpha, dark_mode,
                  family, grad_accent, grad_bar, ink, mono_family, opacity, px, r, rgba, rim_alpha, size,
                  spec_family, top_edge, type_sizes) -> str:
    """Render ``panel.css`` for GTK3 Control Center and drawers."""
    panel = css_header + _role_definitions(r) + aliases + f"""* {{ font-family: {family}; font-size: {size:g}px; }}
.glass-surface {{ color: {r['on_surface']}; background-color: {rgba(r['surface'], opacity)};
    background-image: none;
    border: 1px solid @draft_line_strong; border-radius: {MD3_SHAPE['window']}px;
    box-shadow: inset 0 1px {top_edge}, 0 24px 60px {r['shadow']}; }}
.panel-header {{ padding: 13px 21px; border-bottom: 1px solid @draft_line;
    background-color: {rgba(r['surface'], min(.98, opacity))};
    background-image: none; }}
.panel-content {{ padding: 13px 21px 21px; }}
.panel-title {{ color: {r['on_surface']}; font-size: {px('headline')}; font-weight: 700; letter-spacing: -.2px; }}
.subtitle, .hint, .control-label {{ color: {r['on_surface_variant']}; font-size: {px('body')}; }}
.eyebrow, .section-title, .message-role {{ color: {r['on_surface_variant']}; font-family: {mono_family}; font-size: {px('overline')}; font-weight: 700; letter-spacing: 1.5px; }}
.clock {{ color: {r['on_surface']}; font-family: {mono_family}; font-size: {px('display')}; font-weight: 300; letter-spacing: -.6px; font-feature-settings: "tnum"; }}
.card, .message, .metric-card, .pulse-card, .application-audio {{ padding: 13px 21px;
    border: 1px solid @draft_line;
    background-color: {rgba(r['surface_container'], card_alpha)};
    background-image: none;
    border-radius: {MD3_SHAPE['card']}px;
    box-shadow: none; }}
button {{ color: {r['on_surface']}; background-color: {rgba(r['surface_container_high'], ctrl_alpha)};
    background-image: none;
    border: 1px solid @draft_line_strong; border-radius: {MD3_SHAPE['button']}px; padding: 6px 13px;
    box-shadow: none; text-shadow: none;
    transition: background-color 120ms ease-out, border-color 120ms ease-out, color 120ms ease-out; }}
button:hover {{ color: {r['on_primary_container']}; background-color: {r['primary_container']}; border-color: @miku_teal;
    box-shadow: none; border-radius: {MD3_SHAPE['button']}px; }}
button:checked, button:active {{ color: {r['on_primary_container']}; background-color: {r['primary_container']};
    border-color: @miku_teal; border-radius: {MD3_SHAPE['button']}px; }}
button:focus, button:focus-within {{ outline: none; border-color: @miku_teal; box-shadow: inset 0 0 0 2px @miku_teal; }}
button:disabled {{ opacity: 1; color: {rgba(r['on_surface'], .45)}; background-color: transparent; background-image: none; border-color: @draft_line_strong; box-shadow: none; }}
button:disabled label, button:disabled image {{ color: {rgba(r['on_surface'], .45)}; opacity: 1; }}
button.flat, button.md3-text-button {{ color: {r['primary']}; background-color: transparent;
    background-image: none; border-color: transparent; box-shadow: none; }}
button.flat:hover, button.md3-text-button:hover {{ color: {r['on_primary_container']};
    background-color: {rgba(r['primary'], .12)}; border-color: @draft_line; box-shadow: none; }}
button.flat:checked, button.md3-text-button:checked {{ color: {r['on_primary_container']};
    background-color: {r['primary_container']}; border-color: @miku_teal; }}
button.accent-button {{ color: {r['on_primary']}; background-color: {r['primary']};
    background-image: none;
    border: 1px solid {r['primary']}; font-weight: 700; box-shadow: none; }}
button.accent-button:hover {{ background-color: {accent_hover}; border-color: {accent_hover}; box-shadow: none; }}
button.accent-button:focus {{ box-shadow: inset 0 0 0 2px {r['on_primary']}; }}
button.power-button {{ color: {r['error']}; border-color: {rgba(r['error'], .45)}; background-color: transparent; background-image: none; }}
button.power-button:hover {{ color: {r['on_error_container']}; border-color: {r['error']}; background-color: {r['error_container']}; box-shadow: none; }}
button.small-button {{ font-size: {px('caption')}; padding: 4px 10px; border-radius: {MD3_SHAPE['button']}px; }}
button.tool-button {{ padding: 6px 8px; font-size: {px('caption')}; }}
button.close-button {{ min-width: 28px; min-height: 28px; padding: 0; border-radius: {MD3_SHAPE['badge']}px;
    color: {r['on_surface_variant']}; background-color: transparent; background-image: none;
    border: 1px solid @draft_line; box-shadow: none; font-size: {type_sizes['title_large']:g}px; }}
button.close-button:hover {{ color: {r['on_error']}; background-color: {r['secondary']}; border-color: {r['secondary']}; }}
button.close-button:checked, button.close-button:active {{ border-radius: {MD3_SHAPE['badge']}px; }}
.control-tabs {{ padding: 2px; border: 1px solid @draft_line; border-radius: {MD3_SHAPE['button']}px;
    background-color: {rgba(r['surface_container_low'], card_alpha)}; }}
.control-tabs button {{ color: {r['on_surface_variant']}; background: transparent; background-image: none; border-color: transparent;
    border-radius: {MD3_SHAPE['badge']}px; box-shadow: none; padding: 5px 10px; font-size: {px('caption')}; font-weight: 700; }}
.control-tabs button:hover {{ color: {r['on_surface']}; background-color: {r['surface_container']}; }}
.control-tabs button:checked, .control-tabs button:active, .control-tabs button:selected {{ color: {r['primary']};
    border-radius: {MD3_SHAPE['badge']}px; background-color: {r['surface_container_high']};
    border-color: @draft_line; border-bottom: 2px solid @miku_teal; font-weight: 700; }}
.scale, scale {{ padding: 8px 2px; }}
scale trough {{ min-height: 2px; border: none; border-radius: 0; background-color: @draft_line_strong;
    background-image: repeating-linear-gradient(90deg, @ruler_tick 0px, @ruler_tick 1px, transparent 1px, transparent 13px); }}
scale highlight {{ min-height: 2px; border: none; border-radius: 0; background-color: @miku_teal; background-image: none; }}
scale slider {{ min-width: 12px; min-height: 12px; margin: -5px; border: 1.5px solid @miku_teal;
    border-radius: 3px; background-color: {r['surface'] if not dark_mode else r['on_surface']}; background-image: none; box-shadow: none; }}
scale:focus trough {{ outline: none; box-shadow: 0 0 0 2px {rgba(r['primary'], .45)}; }}
scale:disabled {{ opacity: .38; }}
switch {{ background-color: {rgba(r['surface_sunken'], .96)}; border: 1px solid @draft_line_strong; border-radius: 3px; box-shadow: none; }}
switch:checked {{ background-color: @miku_teal; border-color: @miku_teal; background-image: none; }}
switch slider {{ background-color: {r['on_surface'] if dark_mode else r['surface']}; border-radius: 2px; box-shadow: none; }}
progressbar trough, .metric-progress trough {{ min-height: 4px; border: 1px solid @draft_line; border-radius: 1px;
    background-color: {rgba(r['surface_sunken'], .96)}; background-image: none; }}
progressbar progress, .metric-progress progress {{ min-height: 4px; border: none; border-radius: 1px;
    background-color: @miku_teal; background-image: none; }}
.metric-value, .network-rate, .quick-slider-value, .pulse-value {{ font-family: {mono_family}; font-feature-settings: "tnum"; }}
.spec-value {{ font-family: {spec_family}; }}
.metric-value, .network-rate {{ color: {r['primary']}; font-weight: 700; letter-spacing: -.3px; }}
.metric-value {{ font-size: {type_sizes['headline']:g}px; }}
.network-rate {{ font-size: {type_sizes['title_large']:g}px; }}
entry, spinbutton {{ color: {r['on_surface']}; caret-color: @miku_teal; border: 1px solid @draft_line_strong;
    border-radius: {MD3_SHAPE['pill']}px; padding: 7px 11px; background-color: {rgba(r['surface_sunken'], ctrl_alpha)};
    box-shadow: none; }}
entry:focus, spinbutton:focus {{ outline: none; border-color: @miku_teal; box-shadow: inset 0 0 0 1px @miku_teal; }}
entry selection, textview text selection {{ background-color: {r['primary_container']}; color: {r['on_primary_container']}; }}
spinbutton button {{ border: none; background: transparent; background-image: none; box-shadow: none; border-radius: {MD3_SHAPE['badge']}px; padding: 4px 8px; }}
menu, tooltip, tooltip.background, window.tooltip, window.tooltip.background {{ color: {r['on_surface']}; background-color: {r['surface_container_highest']}; background-image: none;
    border: 1px solid @draft_line_strong; border-left: 2px solid @miku_crimson; border-radius: 4px; padding: 6px; opacity: 1;
    box-shadow: 0 12px 30px {r['shadow']}; }}
tooltip > box, window.tooltip > box {{ background-color: {r['surface_container_highest']}; background-image: none; border-radius: 3px; padding: 6px 10px; }}
tooltip label, window.tooltip label {{ color: {r['on_surface']}; font-weight: 600; text-shadow: none; }}
menuitem {{ padding: 7px 10px; border-radius: {MD3_SHAPE['badge']}px; }}
menuitem:hover {{ color: {r['on_primary_container']}; background-color: {r['primary_container']}; }}
list.wallpaper-list {{ background: transparent; color: {r['on_surface']}; }}
list.wallpaper-list row {{ border: 1px solid @draft_line; border-radius: {MD3_SHAPE['button']}px;
    margin: 2px 0; background: {rgba(r['surface_container'], card_alpha)}; color: {r['on_surface']}; padding: 7px 10px; }}
list.wallpaper-list row:hover {{ background: {rgba(r['surface_container_high'], card_alpha)}; border-color: @draft_line_strong; }}
list.wallpaper-list row:selected, list.wallpaper-list row:active {{ border-radius: {MD3_SHAPE['button']}px;
    background: {r['surface_container_high']}; border-color: @draft_line_strong; border-left: 2px solid @miku_crimson;
    color: {r['on_surface']}; font-weight: 700; }}
flowbox.wallpaper-grid {{ background: transparent; padding: 4px; }}
flowbox.wallpaper-grid flowboxchild, .wallpaper-tile {{ padding: 8px; border: 1px solid @draft_line;
    border-radius: {MD3_SHAPE['card']}px; background-color: {rgba(r['surface_container'], card_alpha)}; box-shadow: none; }}
flowbox.wallpaper-grid flowboxchild:hover, .wallpaper-tile:hover {{ background-color: {rgba(r['surface_container_high'], card_alpha)}; border-color: @draft_line_strong; }}
flowbox.wallpaper-grid flowboxchild:selected, .wallpaper-tile:selected {{ border-radius: {MD3_SHAPE['card']}px;
    background-image: none; border-color: @miku_teal; background-color: {r['primary_container']}; box-shadow: none; }}
.audio-stream-row {{ padding: 11px 13px; border: 1px solid @draft_line; border-radius: {MD3_SHAPE['card']}px;
    background-color: {rgba(r['surface_container'], card_alpha)}; }}
.audio-stream-row button:checked {{ border-radius: {MD3_SHAPE['button']}px; background-color: {r['primary_container']};
    border-color: @miku_teal; color: {r['on_primary_container']}; }}
.system-inventory {{ color: {r['on_surface']}; font-size: {size:g}px; }}
label.system-summary {{ font-family: {mono_family}; color: {r['on_surface']}; }}
.keycap {{ font-family: {mono_family}; font-size: {px('caption')}; color: {r['on_surface']}; font-weight: 700;
    background-color: {r['surface_sunken']}; background-image: none;
    border: 1px solid @draft_line_strong;
    border-radius: {MD3_SHAPE['badge']}px; padding: 3px 8px; box-shadow: none; text-shadow: none; }}
.shortcut-description, .welcome-copy, .message-text {{ color: {r['on_surface']}; font-size: {px('body')}; }}
.user-message {{ background-color: {r['primary_container']}; background-image: none;
    border: 1px solid @draft_line; border-right: 2px solid @miku_teal; }}
.assistant-message {{ background-color: {rgba(r['surface_container'], card_alpha)};
    border: 1px solid @draft_line; border-left: 2px solid @miku_crimson; }}
.composer {{ padding: 10px 13px; border: 1px solid @draft_line_strong; border-radius: {MD3_SHAPE['card']}px;
    background-color: {rgba(r['surface_sunken'], card_alpha)}; box-shadow: none; }}
textview, textview text {{ color: {r['on_surface']}; caret-color: @miku_teal; background: transparent; }}
.media-title {{ color: {r['on_surface']}; font-size: {px('title_medium')}; font-weight: 700; }}
.empty-state {{ color: {r['on_surface_variant']}; padding: 34px; }}
.provider-status, .value {{ color: {r['primary']}; font-family: {mono_family}; font-size: {px('caption')}; font-weight: 700; }}
.status {{ color: {r['primary']}; font-size: {px('body')}; font-weight: 600; }}
.status.error {{ color: {r['error']}; }}
.welcome-icon {{ color: {r['secondary']}; font-size: {type_sizes['headline']:g}px; margin-bottom: 4px; }}
.welcome-title {{ color: {r['on_surface']}; font-size: {px('headline')}; font-weight: 700; letter-spacing: -.3px; }}
combobox button {{ padding: 6px 11px; }}
combobox arrow {{ color: {r['on_surface_variant']}; }}
scrollbar {{ background: transparent; opacity: 1; }}
scrollbar trough {{ background: transparent; }}
scrollbar slider {{ background-color: @draft_line_strong; border-radius: 1px; }}
scrollbar slider:hover {{ background-color: {rgba(r['primary'], .70)}; }}
scrollbar slider:active {{ background-color: @miku_teal; }}
scrolledwindow, viewport {{ background: transparent; border: none; }}
row:focus {{ outline: none; box-shadow: inset 0 -1px 0 @draft_line_strong; }}
.glass-calendar {{ background-color: transparent; border-color: @draft_line; }}
.calendar-page {{ padding: 13px; }}
.calendar-page .calendar-card, .calendar-page .calendar-footer {{ padding: 13px; }}
.calendar-card .glass-calendar {{ background: transparent; border: none; padding: 0; }}
.calendar-page.calendar-narrow .glass-calendar .calendar-title {{ font-size: {px('title_medium')}; }}
.calendar-page.calendar-narrow .glass-calendar button.calendar-day-btn {{ min-width: 0; padding: 4px 0; }}
.calendar-date {{ color: {r['on_surface']}; font-family: {mono_family}; font-size: {px('headline')}; font-weight: 700; letter-spacing: -.2px; }}
button.calendar-primary {{ color: {r['on_primary']}; background-color: {r['primary']}; background-image: none;
    border: 1px solid {r['primary']}; font-weight: 700; min-height: 34px; padding: 0 16px;
    border-radius: {MD3_SHAPE['button']}px; box-shadow: none; }}
button.calendar-primary:hover {{ color: {r['on_primary']}; background-color: {accent_hover}; border-color: {accent_hover}; box-shadow: none; }}
button.calendar-primary:checked, button.calendar-primary:active {{ color: {r['on_primary']}; background-color: {r['primary']}; border-color: {r['primary']}; }}
button.calendar-secondary {{ color: {r['on_surface']}; background-color: {rgba(r['surface_container_high'], ctrl_alpha)};
    border: 1px solid @draft_line_strong; font-weight: 600; min-height: 34px; padding: 0 16px;
    border-radius: {MD3_SHAPE['button']}px; }}
button.calendar-secondary:hover {{ color: {r['on_primary_container']}; background-color: {r['primary_container']}; border-color: @miku_teal; }}
button.calendar-secondary:checked, button.calendar-secondary:active {{ color: {r['on_primary_container']}; background-color: {r['primary_container']}; border-color: @miku_teal; }}
.glass-calendar .calendar-header {{ color: {r['on_surface']}; border-bottom: 1px solid @draft_line;
    padding-bottom: 8px; margin-bottom: 6px; }}
.glass-calendar .calendar-title {{ color: {r['on_surface']}; font-size: {px('headline')}; font-weight: 600; letter-spacing: -.2px; }}
.glass-calendar .calendar-week-num {{ color: {r['on_surface_variant']}; font-family: {mono_family}; font-size: {px('caption')}; padding: 0 4px; }}
.glass-calendar .calendar-empty-cell {{ color: transparent; background-color: transparent; }}
.glass-calendar .calendar-weekday-header, .glass-calendar .calendar-week-header {{ color: {r['on_surface_variant']};
    font-family: {mono_family}; font-size: {px('caption')}; font-weight: 700; padding: 4px 0; }}
.glass-calendar button.calendar-nav-btn {{ color: {r['on_surface']}; background: transparent;
    border: 1px solid @draft_line; box-shadow: none; padding: 2px 4px; min-width: 28px;
    min-height: 28px; border-radius: {MD3_SHAPE['badge']}px; }}
.glass-calendar button.calendar-nav-btn:checked, .glass-calendar button.calendar-nav-btn:active {{ color: {r['on_primary']};
    background-color: @miku_teal; border-color: @miku_teal; }}
.glass-calendar button.calendar-nav-btn:hover {{ color: {r['on_primary_container']}; background-color: {r['primary_container']}; border-color: @miku_teal; }}
.glass-calendar button.calendar-day-btn {{ background: transparent; background-image: none; border: 1px solid transparent; box-shadow: none;
    padding: 4px 2px; min-width: 32px; min-height: 30px; border-radius: {MD3_SHAPE['badge']}px;
    font-family: {mono_family}; font-size: {px('body')}; font-weight: 600; color: {r['on_surface']}; font-feature-settings: "tnum"; }}
.glass-calendar button.calendar-day-btn:hover {{ background-color: {r['surface_container_high']}; border-color: @draft_line_strong; }}
.glass-calendar button.calendar-day-btn.today {{ border: 1.5px solid @miku_teal; color: {r['primary']};
    background-color: transparent; border-radius: 3px; font-weight: 800; }}
.glass-calendar button.calendar-day-btn.selected {{ background-image: none; background-color: @miku_teal;
    border-color: @miku_teal; color: {r['on_primary']}; font-weight: 800; box-shadow: none; }}
.glass-calendar button.calendar-day-btn.today.selected {{ color: {r['on_primary']}; background-color: @miku_teal;
    border: 1.5px solid @miku_crimson; }}
.glass-calendar button.calendar-day-btn.selected label {{ color: {r['on_primary']}; text-shadow: none; font-weight: 800; }}
.glass-calendar button:focus {{ outline: none; box-shadow: inset 0 0 0 2px @miku_teal; }}
"""
    if opacity < .40:
        panel += f"""/* Low-opacity legibility */
label {{ color: {ink}; text-shadow: 1px 0 0 {bg}, -1px 0 0 {bg}, 0 1px 0 {bg}, 0 -1px 0 {bg}; }}
.card, .message, .metric-card {{ border-color: {r['outline']}; }}
.panel-header, .control-tabs {{ border-color: {r['outline']}; }}
separator {{ background-color: {r['outline']}; }}
"""
    panel = _scope_panel_css(panel) + _dialog_css(r)
    panel += f"""window.glass-window.control-center-window .glass-surface {{
    border-color: @draft_line_strong;
    background-image: none;
    box-shadow: inset 0 1px {top_edge}, 0 24px 60px {r['shadow']};
}}
window.glass-window.power-menu-window .glass-surface {{
    border-color: @draft_line_strong;
    background-image: none;
    box-shadow: inset 0 1px {top_edge}, 0 22px 54px {r['shadow']};
}}
"""
    return panel


def _render_swaync(*, accent, bg, card_alpha, card_edge, css_header, ctrl_alpha, dark_mode, family, grad_accent,
                   grad_bar, mono_family, opacity, px, r, rgba, rim_alpha, size, top_edge, values) -> str:
    """Render ``swaync.css`` (GTK4); show Miku header image only on Miku presets."""
    is_miku = str(values.get("preset", "")).startswith("miku_")
    cc_bg_art = (
        f"background-image:\n"
        f"        linear-gradient(90deg, {r['surface']} 0%, {r['surface']} 44%, {rgba(r['surface'], 0.0)} 78%),\n"
        f"        url(\"../assets/miku/miku-blueprint-peek.png\");\n"
        f"    background-repeat: no-repeat, no-repeat;\n"
        f"    background-position: left top, right top;\n"
        f"    background-size: 100% 96px, 137px 96px;"
        if is_miku else "background-image: none;"
    )
    return '@import "../swaync/style.css";\n' + css_header + _role_definitions(r) + f"""@define-color bg {bg};
@define-color cyan {accent};
@define-color cc-bg {rgba(r['surface'], opacity)};
@define-color noti-bg {rgba(r['surface_container'], max(.90, opacity))};
@define-color noti-border-color @draft_line;
@define-color text-color {r['on_surface']};
@define-color text-color-disabled {r['on_surface_variant']};
* {{ font-family: {family}; font-size: {size:g}px; color: {r['on_surface']}; }}
.control-center {{ background-color: {rgba(r['surface'], opacity)};
    {cc_bg_art}
    color: {r['on_surface']};
    border: 1px solid @draft_line_strong;
    border-radius: {MD3_SHAPE['window']}px; padding: 13px;
    box-shadow: inset 0 1px {top_edge}, 0 20px 52px {r['shadow']}; }}
.notification {{ background-color: {rgba(r['surface_container'], max(.92, opacity))};
    background-image: none;
    border: 1px solid @draft_line;
    border-radius: {MD3_SHAPE['card']}px; padding: 10px 13px;
    box-shadow: none; }}
.notification:hover {{ background-color: {rgba(r['surface_container_high'], .98)};
    border-color: @draft_line_strong; }}
.summary, .widget-title {{ color: {r['on_surface']}; font-weight: 700; }}
.body, .widget-dnd {{ color: {r['on_surface']}; }}
.time, .app-name {{ color: {r['on_surface_variant']}; font-family: {mono_family}; font-size: {px('caption')}; font-weight: 700; letter-spacing: .06em; }}
.notification-row .notification-background .notification.critical {{ border-color: @draft_line_strong; border-left: 2px solid @miku_crimson; background-color: {r['surface_container_high']}; }}
.notification-group:focus .notification, .notification-row:focus .notification,
.notification-row:focus-within .notification {{ outline: 2px solid @miku_teal; outline-offset: -2px; }}
.widget-dnd {{ background-color: {rgba(r['surface_container'], card_alpha)}; border: 1px solid @draft_line;
    border-radius: {MD3_SHAPE['card']}px; box-shadow: none; }}
button {{ color: {r['on_surface']}; background-color: {rgba(r['surface_container_high'], ctrl_alpha)};
    border: 1px solid @draft_line_strong; border-radius: {MD3_SHAPE['button']}px; box-shadow: none; text-shadow: none;
    transition: background-color 120ms ease-out, border-color 120ms ease-out; }}
button:hover {{ color: {r['on_primary_container']}; background-color: {r['primary_container']}; border-color: @miku_teal; }}
button:checked, button:active {{ color: {r['on_primary_container']}; background-color: {r['primary_container']}; border-color: @miku_teal; }}
button:disabled {{ opacity: 1; color: {rgba(r['on_surface'], .45)}; background-color: transparent; background-image: none; border-color: @draft_line_strong; box-shadow: none; }}
button:disabled label, button:disabled image {{ color: {rgba(r['on_surface'], .45)}; opacity: 1; }}
button:focus {{ outline: none; box-shadow: inset 0 0 0 2px @miku_teal; }}
button.suggested-action {{ background-color: @miku_teal; background-image: none; color: {r['on_primary']}; border-color: @miku_teal; font-weight: 700; }}
.notification-default-action {{ background: transparent; }}
.close-button {{ background-color: transparent; border: 1px solid @draft_line; border-radius: {MD3_SHAPE['badge']}px; }}
.close-button:hover {{ background-color: {rgba(r['secondary'], .20)}; border-color: @miku_crimson; color: @miku_crimson; }}
switch {{ background-color: {rgba(r['surface_sunken'], .94)}; border: 1px solid @draft_line_strong; border-radius: 3px; }}
switch:checked {{ background-color: @miku_teal; background-image: none; border-color: @miku_teal; }}
switch slider {{ background-color: {r['on_surface'] if dark_mode else r['surface']}; border-radius: 2px; box-shadow: none; }}
scrollbar slider {{ background-color: @draft_line_strong; border-radius: 1px; }}
"""


def _render_kdl(*, accent, bg, border, danger, ink, opacity, secondary, surface_sunken) -> str:
    """Render ``theme.kdl`` (palette overrides only; layout struts & ring widths stay in conf/layout.kdl)."""
    return f'''// Generated Selandia Niri palette overrides. Keep layout preferences in conf/layout.kdl.
layout {{
    // Keep workspace background transparent so place-within-backdrop wallpapers stay visible outside Overview.
    background-color "transparent"
    focus-ring {{
        active-gradient from="{accent}" to="{secondary}" angle=135
        inactive-color "{border}66"
        urgent-color "{danger}"
    }}
    tab-indicator {{
        active-gradient from="{accent}" to="{secondary}" angle=90
        inactive-color "{ink}28"
    }}
}}
overview {{ backdrop-color "{surface_sunken}"; }}
recent-windows {{
    highlight {{
        active-color "{accent}cc"
        urgent-color "{danger}cc"
    }}
}}
window-rule {{
    match app-id=r#"^org\\.selandia\\.Glass$"# title="^Selandia · control$"
    background-effect {{ noise {0 if opacity < .40 else .02}; }}
    shadow {{ on; softness 34; spread 2; offset x=0 y=10; color "{bg}88"; }}
}}
layer-rule {{
    match namespace="^selandia-.*$"
    background-effect {{ noise {0 if opacity < .40 else .02}; }}
}}
layer-rule {{
    match namespace="^(launcher|anyrun|selandia-.*)$"
    shadow {{ on; softness 38; spread 2; offset x=0 y=12; color "{bg}88"; }}
}}
layer-rule {{
    match namespace="^(selandia-bar-.*|selandia-island)$"
    shadow {{ off; }}
    background-effect {{ blur false; xray false; saturation 1.0; noise 0; }}
}}
'''


def _render_lock(*, accent, base, bg, border, danger, dark_mode, font, ink, opacity, secondary, size, surface) -> str:
    """Render standard-swaylock-compatible ``swaylock.conf`` with curated Hatsune Miku artwork."""
    use_bg_art = True
    show_failed = True
    try:
        import frontend_state
        use_bg_art = bool(frontend_state.get("power.lock_blur", True))
        show_failed = bool(frontend_state.get("power.lock_show_failed", True))
    except (ImportError, OSError, ValueError, TypeError) as exc:
        _LOG.debug("Falling back to default swaylock preferences: %s", exc)
    img_path = "~/.config/niri/assets/miku/miku-lock-dark.png" if dark_mode else "~/.config/niri/assets/miku/miku-lock-light.png"
    rendered = _replace_ini((base / "swaylock/config").read_text(), "", {
        "color": bg[1:],
        "image": img_path,
        "scaling": "fill" if use_bg_art else "solid_color",
        "font": font,
        "font-size": font_scale.whole_points(font_scale.lock_pixels(size)),
        "inside-color": _alpha(bg, max(.90, opacity)),
        "ring-color": border[1:],
        "text-color": ink[1:],
        "key-hl-color": accent[1:],
        "bs-hl-color": secondary[1:],
        "inside-ver-color": _alpha(surface, .94),
        "ring-ver-color": accent[1:],
        "text-ver-color": ink[1:],
        "inside-wrong-color": _alpha(surface, .94),
        "ring-wrong-color": danger[1:],
        "text-wrong-color": ink[1:],
    })
    lines = [ln for ln in rendered.splitlines() if ln.strip() != "show-failed-attempts"]
    if show_failed:
        lines.append("show-failed-attempts")
    return "\n".join(lines) + "\n"


def _render_eww(*, accent, bg, css_header, dark_mode, family, grad_accent, grad_bar, mono_family, opacity,
                outline, p, r, rgba, rim_alpha, size, surface, top_edge) -> str:
    """Render ``eww.css`` for top bar capsules, center island and tooltips."""
    icon_px = max(10.5, round(size * .76, 2))
    val_px = max(11.5, round(size * .86, 2))
    date_px = max(10.5, round(size * .76, 2))
    seg_bg = rgba(r['surface'], opacity) if dark_mode else rgba(r['surface_container_low'], opacity)
    isl_bg = rgba(r['surface'], opacity) if dark_mode else rgba(r['surface_container'], opacity)
    return css_header + _role_definitions(r) + f"""@define-color bg {bg};
@define-color cyan {accent};
@define-color surface {surface};
@define-color accent {r['primary']};
@define-color secondary {r['secondary']};
@define-color on_accent {r['on_primary']};
* {{ font-family: {family}; font-size: {size:g}px; color: {r['on_surface']}; }}
window.background, window, .background {{ background-color: rgba(0, 0, 0, 0); background-image: none; border: none; box-shadow: none; }}
tooltip, tooltip.background, window.tooltip, window.tooltip.background {{
    background-color: {r['surface_container_highest']};
    background-image: none;
    color: {r['on_surface']};
    border: 1px solid @draft_line_strong;
    border-left: 2px solid @miku_crimson;
    border-radius: 4px;
    box-shadow: 0 12px 30px rgba(0, 0, 0, 0.50);
    padding: 0;
    opacity: 1;
}}
tooltip > box, tooltip box, window.tooltip > box, window.tooltip decoration {{
    background-color: {r['surface_container_highest']};
    background-image: none;
    border-radius: 3px;
    padding: 6px 11px;
    margin: 0;
}}
tooltip label, window.tooltip label {{
    color: {r['on_surface']};
    background-color: transparent;
    font-weight: 600;
    text-shadow: none;
}}
menu, window.popup, window.popup > menu {{
    background-color: {r['surface_container_highest']};
    background-image: none;
    color: {r['on_surface']};
    border: 1px solid @draft_line_strong;
    border-radius: 6px;
    padding: 5px;
    box-shadow: 0 12px 30px rgba(0, 0, 0, 0.48);
}}
menuitem {{ padding: 6px 10px; border-radius: 3px; color: {r['on_surface']}; }}
menuitem:hover {{ background-color: {r['primary_container']}; color: {r['on_primary_container']}; }}
.bar-host {{ background-color: rgba(0, 0, 0, 0); background-image: none; border: none; box-shadow: none; }}
.segment {{ background-color: {seg_bg};
    background-image: none;
    border: 1px solid @draft_line_strong;
    border-radius: 6px; padding: 2px 8px;
    box-shadow: none; }}
button {{ background: transparent; border: none; box-shadow: none; }}
.pill {{ color: {r['on_surface']}; background: transparent; border: 1px solid transparent; border-radius: 3px; padding: 3px 7px; transition: background-color 120ms ease-out, color 120ms ease-out; }}
.segment .pill * {{ background-color: transparent; background-image: none; box-shadow: none; }}
.segment .pill, .segment .workspace {{ background: transparent; border: 1px solid transparent; }}
.segment .pill.launcher-btn {{ color: {r['on_surface']}; background: {rgba(r['surface_container'], .92)};
    border: 1px solid @draft_line_strong; border-left: 2px solid @miku_crimson;
    border-radius: 3px; padding: 2px 5px; font-weight: 700; }}
.segment .pill.launcher-btn:hover {{ background: {r['primary_container']}; border-color: @miku_teal; border-left-color: @miku_crimson; }}
.launcher-avatar {{ border-radius: 2px; }}
.segment .pill.control-btn {{ color: {r['on_surface']}; }}
.segment .pill.bt-btn {{ color: {r['on_surface_variant']}; }}
.segment .pill.bt-btn.active {{ color: @miku_teal; }}
.segment .pill.perf-btn {{ background-color: {rgba(r['surface_container'], .95)};
    border: 1px solid @draft_line; border-radius: 3px; padding: 2px 8px; font-weight: 700; }}
.segment .pill.perf-btn.perf-eco {{ border-color: {p['success']}; color: {p['success']}; }}
.segment .pill.perf-btn.perf-eco .perf-pill-icon {{ color: {p['success']}; }}
.segment .pill.perf-btn.perf-balanced {{ border-color: @draft_line_strong; color: @miku_teal; }}
.segment .pill.perf-btn.perf-balanced .perf-pill-icon {{ color: @miku_teal; }}
.segment .pill.perf-btn.perf-performance {{ border-color: {p['warning']}; color: {p['warning']}; }}
.segment .pill.perf-btn.perf-performance .perf-pill-icon {{ color: {p['warning']}; }}
.segment .pill.perf-btn.perf-gaming {{ border-color: @miku_crimson; color: @miku_crimson; }}
.segment .pill.perf-btn.perf-gaming .perf-pill-icon {{ color: @miku_crimson; }}
.perf-pill-label {{ color: {r['on_surface']}; font-family: {mono_family}; font-size: {val_px:g}px; font-weight: 700; }}
.perf-auto-tag {{ color: @miku_teal; font-family: {mono_family}; font-size: {max(9.5, round(size * .68, 2)):g}px; font-weight: 700; letter-spacing: .08em; }}
.island-perf-glyph {{ color: @miku_teal; font-size: {round(size * 1.2, 2):g}px; font-weight: 700; }}
.island button.island-perf-chip {{ padding: 3px 10px; border: 1px solid @draft_line_strong; background-color: {rgba(r['surface_container'], .95)}; font-family: {mono_family}; font-size: {val_px:g}px; border-radius: 3px; }}
.segment .pill.audio-btn.muted {{ color: {r['error']}; background: {rgba(r['error'], .14)}; }}
.segment .pill.resources, .segment .pill.current-app {{
    background-color: {rgba(r['surface_container'], .92)};
    background-image: none;
    border: 1px solid @draft_line;
    border-radius: 4px; padding: 2px 9px; margin: 0 2px; }}
.segment .pill.current-app {{ padding: 0; }}
.segment .pill.current-app > box {{ padding: 2px 9px; }}
.app-dot {{ color: @miku_teal; font-size: {max(9.0, round(size * .66, 2)):g}px; margin-right: 4px; }}
.app-label {{ font-weight: 600; color: {r['on_surface']}; }}
.segment .pill.resources:hover, .segment .pill.current-app:hover {{
    color: {r['on_primary_container']}; background: {r['primary_container']}; border-color: @miku_teal; }}
.segment .pill.resources:active, .segment .pill.resources:checked,
.segment .pill.current-app:active, .segment .pill.current-app:checked {{ color: {r['on_primary']}; background: @miku_teal; }}
.segment .pill.resources:focus, .segment .pill.current-app:focus {{ outline: none; box-shadow: inset 0 0 0 2px @miku_teal; }}
.workspace {{ color: {r['on_surface_variant']}; font-family: {mono_family}; background: transparent;
    border: none; border-bottom: 2px solid transparent; border-radius: 2px; padding: 3px 7px; min-width: 24px; font-weight: 600;
    font-feature-settings: "tnum";
    transition: background-color 120ms ease-out, color 120ms ease-out, border-color 120ms ease-out; }}
.workspace:hover, .pill:hover {{ color: {r['on_surface']}; background: {r['surface_container']}; border-radius: 3px; }}
.workspace.active, .workspace:active {{ color: {r['on_surface']}; background: {r['surface_container']};
    border: none; border-bottom: 2px solid @miku_teal;
    border-radius: 2px; font-weight: 800; min-width: 28px; padding: 3px 8px; box-shadow: none; }}
.ws-dot {{ color: @miku_crimson; font-size: 8px; margin-left: 2px; }}
.pill:active, .pill:checked {{ color: {r['on_primary']}; background: @miku_teal; }}
.pill:active label, .pill:checked label {{ color: {r['on_primary']}; }}
.compact .pill, .compact .workspace {{ padding: 2px 5px; }}
.segment .pill, .segment .pill:hover, .segment .pill:active, .segment .pill:checked {{ border-radius: 4px; }}
.separator {{ background-color: @draft_line_strong; min-width: 1px; margin: 7px 4px; }}
.resource-row {{ background: transparent; }}
.resource {{ padding: 0 4px; border-bottom: 2px solid @draft_line; }}
.resource.cpu {{ border-bottom-color: @miku_teal; }}
.resource.ram {{ border-bottom-color: @draft_line_strong; }}
.resource.gpu {{ border-bottom-color: {p['success']}; }}
.resource.temp {{ border-bottom-color: {p['warning']}; }}
.resource-icon {{ color: {r['on_surface_variant']}; font-family: {mono_family}; font-size: {icon_px:g}px; font-weight: 700; margin-right: 3px; }}
.pill.network-btn .resource-icon {{ color: @miku_teal; }}
.resource-value {{ color: {r['on_surface']}; font-family: {mono_family}; font-size: {val_px:g}px; font-weight: 700; font-feature-settings: "tnum"; }}
.clock-time {{ color: {r['on_surface']}; font-family: {mono_family}; font-size: {round(size * 1.24, 2):g}px; font-weight: 300; letter-spacing: -0.4px; font-feature-settings: "tnum"; }}
.clock-date {{ color: {r['on_surface_variant']}; font-family: {mono_family}; font-size: {date_px:g}px; font-weight: 600; letter-spacing: .05em; margin-top: 0; }}
.island {{ background-color: {isl_bg};
    background-image: url("../assets/miku/miku-01-mark.svg");
    background-repeat: no-repeat; background-position: 96% center; background-size: 32px 16px;
    border: 1px solid @draft_line_strong;
    border-radius: 6px; padding: 5px 12px;
    box-shadow: none; transition: border-color 140ms ease-out; }}
.island.playing, .island.expanded {{ border-color: @miku_teal; box-shadow: none; }}
.island.expanded .clock-time {{ font-size: {round(size * 2.4, 2):g}px; font-weight: 300; }}
.island-idle-row {{ background: transparent; padding-right: 34px; }}
.island-idle-icon {{ color: @miku_teal; font-size: {round(size * 1.0, 2):g}px; font-weight: 700; }}
.island.playing .island-idle-icon {{ color: @miku_crimson; }}
.island-clock {{ padding: 1px 6px; border-radius: 3px; background-color: transparent; border: 1px solid transparent; }}
.island-clock:hover {{ background-color: {r['surface_container_high']}; border-color: @draft_line; }}
.island-title {{ color: {r['on_surface']}; font-weight: 700; }}
.island-eyebrow {{ color: {r['on_surface_variant']}; font-family: {mono_family}; font-size: {date_px:g}px; font-weight: 700; letter-spacing: .08em; }}
.island-summary {{ color: {r['on_surface_variant']}; font-size: {val_px:g}px; }}
.island-cover {{ border-radius: 3px; border: 1px solid @draft_line_strong; padding: 2px; background: {rgba(r['surface_sunken'], .85)}; }}
.island button {{ color: {r['on_surface']}; padding: 4px 8px; border-radius: 3px; font-weight: 700; }}
.island button:hover {{ color: {r['on_primary_container']}; background: {r['primary_container']}; border-radius: 3px; }}
.island button:active {{ color: {r['on_primary']}; background: @miku_teal; border-radius: 3px; }}
.island button.island-play {{ color: {r['on_primary']}; background: @miku_teal; padding: 4px 12px; box-shadow: none; }}
.island button.island-play label {{ color: {r['on_primary']}; }}
.island .pill {{ background: transparent; border-color: transparent; border-radius: 3px; }}
.island .pill:checked {{ color: {r['on_primary']}; background: @miku_teal; border-radius: 3px; }}
.island:not(.expanded) {{ min-height: 30px; padding: 3px 12px; }}
.island:not(.expanded) button {{ min-height: 0; }}
.island label {{ font-weight: 600; letter-spacing: 0.02em; }}
{f"label {{ {outline} }}\n" if outline else ""}progressbar trough, scale trough {{
    background-color: {rgba(r['surface_sunken'], .96)};
    background-image: repeating-linear-gradient(90deg, @ruler_tick 0px, @ruler_tick 1px, transparent 1px, transparent 10px);
    border: 1px solid @draft_line_strong;
    border-radius: 1px; min-height: 6px; margin: 4px 0; }}
progressbar progress, scale highlight {{ background: @miku_teal; background-image: none; border-radius: 1px; min-height: 6px; }}
scale slider {{ background: {r['on_surface'] if dark_mode else r['surface']}; border: 1.5px solid @miku_teal; border-radius: 3px; min-width: 12px; min-height: 12px; box-shadow: none; margin: -4px 0; }}
button:focus, .pill:focus, .workspace:focus {{ outline: none; box-shadow: inset 0 0 0 2px @miku_teal; }}
.reduce-motion, .reduce-motion * {{ transition: none; animation: none; }}
"""


def _render_anyrun(*, accent, bg, css_header, ctrl_alpha, dark_mode, family, mono_family, opacity, outline, r, rgba,
                   rim_alpha, size, top_edge, values) -> str:
    """Render Hatsune Miku 01 Architectural ``anyrun.css`` (GTK4 Spotlight Launcher); gate Miku banner to Miku presets."""
    launcher_px = font_scale.anyrun_pixels(size)
    is_miku = str(values.get("preset", "")).startswith("miku_")
    banner_css = (
        f"background-image:\n"
        f"        linear-gradient(180deg, {rgba(r['surface'], 0.06)} 0%, {rgba(r['surface'], 0.45)} 74%, {r['surface']} 100%),\n"
        f"        url(\"../assets/miku/miku-surface-anyrun.png\");\n"
        f"    background-repeat: no-repeat, no-repeat;\n"
        f"    background-position: center top, center top;\n"
        f"    background-size: 100% 110px, 100% 110px;\n"
        f"    padding: 120px 16px 16px 16px;"
        if is_miku else "background-image: none;\n    padding: 16px;"
    )
    return css_header + _role_definitions(r) + f"""@define-color bg {bg};
@define-color cyan {accent};
* {{ font-family: {family}; font-size: {launcher_px:g}px; color: {r['on_surface']}; }}
window {{ background: transparent; }}
box.main {{ background-color: {rgba(r['surface'], opacity)};
    {banner_css}
    border: 1px solid @draft_line_strong;
    border-radius: {MD3_SHAPE['window']}px;
    margin: 16px;
    box-shadow: 0 22px 56px {r['shadow']}; }}
text {{ color: {r['on_surface']}; background: transparent; caret-color: @miku_teal;
    padding: 9px 4px; border: none; border-bottom: 1px solid @draft_line_strong; border-radius: 0; min-height: 34px;
    box-shadow: none; }}
text:focus {{ outline: none; border-bottom: 2px solid @miku_teal; box-shadow: none; }}
.matches, list, row {{ background: transparent; }}
row {{ color: {r['on_surface']}; border: none; border-bottom: 1px solid @draft_line; border-left: 2px solid transparent; border-radius: 3px; padding: 8px 12px; margin: 1px 0; }}
row:hover {{ color: {r['on_surface']}; background: {r['surface_container']}; border-left-color: @draft_line_strong; }}
row:selected, row:active, .match:selected {{ color: {r['on_surface']};
    background-color: {r['surface_container_high']};
    background-image: none;
    border-bottom: 1px solid @draft_line_strong; border-left: 2px solid @miku_crimson;
    border-radius: 3px; font-weight: 700; }}
{f"label {{ {outline} }}\n" if outline else ""}"""


def _hex_to_rgb01(color: str) -> tuple[float, float, float]:
    return tuple(int(color[i:i + 2], 16) / 255.0 for i in (1, 3, 5))


def _rgb01_to_hex(rgb: tuple[float, float, float]) -> str:
    return "#" + "".join(f"{max(0, min(255, round(c * 255))):02x}" for c in rgb)


def _shift_hsl(color: str, *, d_hue: float = 0.0, d_light: float = 0.0, d_sat: float = 0.0) -> str:
    h, l, s = colorsys.rgb_to_hls(*_hex_to_rgb01(color))
    h = (h + d_hue) % 1.0
    l = max(0.18, min(0.88, l + d_light))
    s = max(0.15, min(0.95, s + d_sat))
    return _rgb01_to_hex(colorsys.hls_to_rgb(h, l, s))


def _hue_gap(first: float, second: float) -> float:
    gap = abs(first - second) % 1.0
    return min(gap, 1.0 - gap)


# ANSI hue windows (HLS hue 0..1). Palette colours inside a window are reused (then AAA-repaired) so
# the terminal speaks the same Miku teal / 01 crimson as the shell; empty windows are synthesised.
_ANSI_HUES = {"blue": (0.55, 0.69, 0.605), "cyan": (0.46, 0.545, 0.495), "magenta": (0.74, 0.975, 0.89)}
ANSI_TEXT_CONTRAST = 7.0


def _ink_tiers(*, bg: str, ink: str, p: dict) -> dict:
    """Text contrast tiers shared by terminal surfaces (Alacritty, fish, bash, btop, cava)."""
    muted = p.get("muted", ink)
    return {
        "ink3": _contrast_mix(_mix(bg, muted, 0.50), muted, bg, 4.6),
        "hair": _composite(ink, 0.10 if _luminance(bg) < 0.5 else 0.12, bg),
        "hair_strong": _composite(ink, 0.26, bg),
    }


def _ansi_16(*, accent: str, bg: str, danger: str, dark_mode: bool, ink: str, p: dict, secondary: str) -> tuple[dict, dict]:
    """Derive a full 16-color ANSI terminal palette with distinct, AAA-legible hue channels.

    - blue (~0.60), cyan (~0.50) and magenta (~0.89) never collide, so ls/git/diff stay semantic
      even for presets whose accent is pink (Sakura) or whose secondary is teal (Snow);
    - red is nudged warmer whenever the danger hue sits beside the crimson/magenta signature;
    - the six chromatic slots keep WCAG AAA 7:1 on the terminal background (bright variants never
      drop below their normal slot) and bright black is the 4.6:1 drafting-gray dim tier ``ink-3``
      so autosuggestions/comments never masquerade as real text.
    """
    _, accent_l, accent_s = colorsys.rgb_to_hls(*_hex_to_rgb01(accent))
    synth_l = max(0.58, min(0.72, accent_l)) if dark_mode else max(0.30, min(0.42, accent_l))
    synth_s = max(0.50, min(0.80, accent_s)) if dark_mode else max(0.55, min(0.85, accent_s))
    hover = p.get("accent_hover", accent)
    candidates = {"blue": (accent, secondary, hover), "cyan": (accent, secondary, hover),
                  "magenta": (secondary, accent, hover)}

    def legible(color: str, minimum: float = ANSI_TEXT_CONTRAST) -> str:
        return _contrast_mix(color, ink, bg, minimum)

    chosen = {}
    for name, (low, high, target) in _ANSI_HUES.items():
        for color in candidates[name]:
            hue, _, sat = colorsys.rgb_to_hls(*_hex_to_rgb01(color))
            if low <= hue <= high and sat >= 0.25 and color not in chosen.values():
                chosen[name] = color
                break
        else:
            chosen[name] = _rgb01_to_hex(colorsys.hls_to_rgb(target, synth_l, synth_s))
    red = danger
    red_h, red_l, red_s = colorsys.rgb_to_hls(*_hex_to_rgb01(danger))
    magenta_h = colorsys.rgb_to_hls(*_hex_to_rgb01(chosen["magenta"]))[0]
    if _hue_gap(red_h, magenta_h) < 0.06:
        # Keep red unmistakably "red" (diff deletions, errors) beside the 01 crimson.
        warmer = 1 if (red_h - magenta_h) % 1.0 < 0.5 else -1
        red = _rgb01_to_hex(colorsys.hls_to_rgb((magenta_h + warmer * 0.07) % 1.0, red_l, red_s))
    chromatic = ("red", "green", "yellow", "blue", "magenta", "cyan")
    normal = {
        "black": p.get("surface_raised", bg) if dark_mode else ink,
        "red": legible(red),
        "green": legible(p["success"]),
        "yellow": legible(p["warning"]),
        "blue": legible(chosen["blue"]),
        "magenta": legible(chosen["magenta"]),
        "cyan": legible(chosen["cyan"]),
        "white": ink if dark_mode else p.get("muted", bg),
    }
    dl = 0.09 if dark_mode else -0.07
    bright = {"black": _ink_tiers(bg=bg, ink=ink, p=p)["ink3"]}
    for name in chromatic:
        floor = max(ANSI_TEXT_CONTRAST, _contrast(normal[name], bg))
        shifted = legible(_shift_hsl(normal[name], d_light=dl, d_sat=0.05), floor)
        if shifted == normal[name]:
            shifted = legible(_mix(normal[name], ink, 0.18), floor)
        bright[name] = shifted
    bright["white"] = "#ffffff" if dark_mode else _shift_hsl(ink, d_light=-0.06)
    return normal, bright


def _render_alacritty(*, accent, bg, danger, dark_mode, ink, mono, opacity, p, r, secondary, values) -> str:
    """Render ``alacritty.toml`` with active palette surfaces, beam cursor, selection and 16-color ANSI palette."""
    normal, bright = _ansi_16(accent=accent, bg=bg, danger=danger, dark_mode=dark_mode, ink=ink, p=p, secondary=secondary)
    l2, l3 = r["surface_container_high"], r["surface_container_highest"]
    ink2 = _contrast_mix(r["on_surface_variant"], ink, l2, 7.0)
    teal = r["primary"]
    on_teal = r["on_primary"]
    crimson = _contrast_mix(r["secondary"], ink, bg, 4.5)
    teal_wash = _contrast_mix(r["primary_container"], bg, ink, 7.0)
    crimson_wash = _contrast_mix(r["secondary_container"], bg, ink, 7.0)
    hint_ink = _contrast_mix(ink, ink, l3, 7.0)
    blinking = "Off" if values["reduced_motion"] else "On"
    label = f"{values['preset']} · {values['color_mode']} · eye-care {values['eye_care']}"
    return f'''# Generated by Selandia Niri appearance engine; configure via Control Center.
# Theme · {label}
[general]
live_config_reload = true
[window]
opacity = {opacity:g}
padding = {{ x = 13, y = 8 }}
dynamic_padding = true
[font]
size = {values['mono_size']:g}
offset = {{ x = 0, y = 2 }}
glyph_offset = {{ x = 0, y = 1 }}
builtin_box_drawing = true
[font.normal]
family = {json.dumps(mono)}
[cursor]
blink_interval = 600
blink_timeout = 5
unfocused_hollow = true
thickness = 0.15
[cursor.style]
shape = "Beam"
blinking = "{blinking}"
[colors]
draw_bold_text_with_bright_colors = false
transparent_background_colors = false
[colors.primary]
background = "{bg}"
foreground = "{ink}"
[colors.cursor]
cursor = "{teal}"
text = "{bg}"
[colors.vi_mode_cursor]
cursor = "{crimson}"
text = "{bg}"
[colors.selection]
background = "{teal_wash}"
text = "{ink}"
[colors.search.matches]
foreground = "{ink}"
background = "{crimson_wash}"
[colors.search.focused_match]
foreground = "{on_teal}"
background = "{teal}"
[colors.hints.start]
foreground = "{on_teal}"
background = "{teal}"
[colors.hints.end]
foreground = "{hint_ink}"
background = "{l3}"
[colors.line_indicator]
foreground = "{ink2}"
background = "{l2}"
[colors.footer_bar]
foreground = "{ink2}"
background = "{l2}"
[colors.normal]
black = "{normal['black']}"
red = "{normal['red']}"
green = "{normal['green']}"
yellow = "{normal['yellow']}"
blue = "{normal['blue']}"
magenta = "{normal['magenta']}"
cyan = "{normal['cyan']}"
white = "{normal['white']}"
[colors.bright]
black = "{bright['black']}"
red = "{bright['red']}"
green = "{bright['green']}"
yellow = "{bright['yellow']}"
blue = "{bright['blue']}"
magenta = "{bright['magenta']}"
cyan = "{bright['cyan']}"
white = "{bright['white']}"
'''


RENDERERS = {
    "panel.css": _render_panel,
    "swaync.css": _render_swaync,
    "theme.kdl": _render_kdl,
    "swaylock.conf": _render_lock,
    "eww.css": _render_eww,
    "anyrun.css": _render_anyrun,
    "alacritty.toml": _render_alacritty,
}
