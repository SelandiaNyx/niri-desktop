#!/usr/bin/env python3
"""Synchronize Niri appearance with GTK, portal, qt6ct and KDE preferences.

Only named settings are managed. A private journal records their original values;
restore preserves later user edits. Nothing is applied merely by importing this file.
"""
from __future__ import annotations

from contextlib import contextmanager
from copy import deepcopy
import importlib
import inspect
import json
import os
from pathlib import Path
import re

import font_scale
import subprocess
import sys

import appearance
import io_utils

SCHEMA = "org.gnome.desktop.interface"
CSS_FILES = ("gtk-3.0/gtk.css", "gtk-4.0/gtk.css")
# Generated Miku 01 accent sheets, linked from gtk.css by one managed @import.
MIKU_CSS_NAME = "selandia-miku.css"
MIKU_CSS_FILES = ("gtk-3.0/" + MIKU_CSS_NAME, "gtk-4.0/" + MIKU_CSS_NAME)
QT6CT_CONFIG = "qt6ct/qt6ct.conf"
QT6CT_PALETTE = "qt6ct/colors/selandia.conf"
RELATIVE_FILES = ("gtk-3.0/settings.ini", "gtk-4.0/settings.ini", "kdeglobals",
                  QT6CT_CONFIG, QT6CT_PALETTE, *CSS_FILES, *MIKU_CSS_FILES)
MIGRATED_CSS = "/* Selandia Niri: previous Matugen overrides are backed up in application-theme.json. */\n"
MIKU_IMPORT = ("/* >>> Selandia Miku 01 Studio accents (managed; removed by restore) >>> */\n"
               f"@import url(\"{MIKU_CSS_NAME}\");\n"
               "/* <<< Selandia Miku 01 Studio accents <<< */\n")
CSS_KINDS = ("matugen-css", "theme-css", "miku-css")
GSETTINGS_KEYS = ("color-scheme", "gtk-theme", "font-name", "monospace-font-name", "icon-theme")
# Optional sibling synchronizers run only for the live (default-path) desktop.
COMPANION_MODULES = ("fcitx5_theme", "terminal_theme", "mpv_theme")
_INI_HEADER_RE = re.compile(r"\s*\[(.+)\]\s*")
_GSETTINGS_ERR_RE = re.compile(r"CRITICAL|failed to commit", re.I)
_RGB_CSV_RE = re.compile(r"\d{1,3},\d{1,3},\d{1,3}")
_CSS_COMMENT_RE = re.compile(r"/\*.*?\*/", re.S)
_NON_NEWLINE_RE = re.compile(r"[^\n]")
_BREEZE_DECL_RE = re.compile(r"@define-color\s+([a-z_]+_breeze)\s+#[0-9a-fA-F]{6}\s*;")
_COLORS_CSS_IMPORT_RE = re.compile(
    r"(?m)^[ \t]*@import\s+(?:['\"]colors\.css['\"]|url\(\s*['\"]colors\.css['\"]\s*\))\s*;[ \t]*(?:\n|$)"
)


def config_directory() -> Path:
    return io_utils.xdg_config_home()


def journal_path() -> Path:
    return appearance.preferences_path().with_name("application-theme.json")


def _read(path: Path) -> str | None:
    if path.is_symlink() or path.exists() and not path.is_file():
        raise OSError(f"Non-regular configuration file / 配置文件不是普通文件: {path}")
    return path.read_text(encoding="utf-8") if path.exists() else None


def _lines(source: str):
    section = ""
    for line in source.splitlines(keepends=True):
        header = _INI_HEADER_RE.fullmatch(line)
        if header:
            section = header[1]
        key = None
        if not header and "=" in line and not line.lstrip().startswith(("#", ";")):
            key = line.split("=", 1)[0].strip()
        yield section, key, line


def _values(source: str, section: str, key: str) -> list[str]:
    return [line.split("=", 1)[1].strip() for group, name, line in _lines(source)
            if (group, name) == (section, key)]


def _set_values(source: str, section: str, key: str, values: list[str]) -> str:
    """Replace one INI key, including duplicate entries, keeping other lines exact."""
    result = []
    seen = False
    inserted = False
    previous = ""
    replacement = "".join(f"{key}={value}\n" for value in values)
    for group, name, line in _lines(source):
        if previous == section and group != section and not inserted:
            result.append(replacement)
            inserted = True
        if group == section:
            seen = True
        if (group, name) == (section, key):
            if not inserted:
                result.append(replacement)
                inserted = True
        else:
            result.append(line)
        previous = group
    if not inserted and values:
        if result and not result[-1].endswith("\n"):
            result.append("\n")
        if not seen:
            result.append(f"\n[{section}]\n")
        result.append(replacement)
    return "".join(result)


def _restore_owned(source: str, records: dict) -> tuple[str, list[str]]:
    skipped = []
    for section, keys in records.items():
        for key, record in keys.items():
            current = _values(source, section, key)
            if (current == [record["applied"]] or
                    "pending_applied" in record and current == record["pending_applied"]):
                source = _set_values(source, section, key, record["before"])
            else:
                skipped.append(f"{section}/{key}")
    return source, skipped


def _safe_parent(path: Path, root: Path):
    # Do not follow user-config symlinks or escape the expected tree.
    io_utils.safe_parent(path, root, label="configuration directory / 配置目录")


@contextmanager
def _lock(path: Path):
    with io_utils.file_lock(path.with_suffix(".lock")):
        yield


def _load_journal(path: Path, config_home: Path) -> dict:
    source = _read(path)
    if source is None:
        return {"version": 1, "config_home": str(config_home), "files": {}, "gsettings": {}}
    state = json.loads(source)
    if (not isinstance(state, dict) or state.get("version") != 1 or
            state.get("config_home") != str(config_home) or
            not isinstance(state.get("files"), dict) or
            not isinstance(state.get("gsettings"), dict) or
            set(state["files"]) - set(RELATIVE_FILES) or
            set(state["gsettings"]) - set(GSETTINGS_KEYS)):
        raise ValueError("Invalid application theme backup / 应用主题备份无效")
    try:
        for relative, record in state["files"].items():
            if not isinstance(record["before_text"], (str, type(None))) or not isinstance(record["applied_text"], str):
                raise ValueError
            if "pending_text" in record and not isinstance(record["pending_text"], (str, type(None))):
                raise ValueError
            kind = record.get("kind")
            if kind not in (None, *CSS_KINDS):
                raise ValueError
            if kind and relative not in (MIKU_CSS_FILES if kind == "miku-css" else CSS_FILES):
                raise ValueError
            if relative in MIKU_CSS_FILES and kind != "miku-css":
                raise ValueError
            for section, entries in record["keys"].items():
                if not isinstance(section, str):
                    raise ValueError
                for key, item in entries.items():
                    if not isinstance(key, str) or not isinstance(item["applied"], str):
                        raise ValueError
                    for values in (item["before"], item.get("pending_applied", [])):
                        if not isinstance(values, list) or not all(isinstance(value, str) for value in values):
                            raise ValueError
        for record in state["gsettings"].values():
            if not isinstance(record["before"], (str, type(None))) or not isinstance(record["applied"], str):
                raise ValueError
            if "pending_applied" in record and not isinstance(record["pending_applied"], str):
                raise ValueError
    except (KeyError, TypeError, AttributeError, ValueError) as error:
        raise ValueError("Invalid application theme backup / 应用主题备份无效") from error
    return state


class DesktopSettings:
    """GSettings serializations retain exact typed values and reset semantics."""
    def __init__(self):
        from gi.repository import Gio
        source = Gio.SettingsSchemaSource.get_default()
        schema = source.lookup(SCHEMA, True) if source else None
        if schema is None or not all(schema.has_key(key) for key in GSETTINGS_KEYS):
            raise RuntimeError("Missing gsettings-desktop-schemas / 缺少桌面设置架构")
        self.settings = Gio.Settings.new_full(schema, None, None)

    def get(self, key: str) -> str:
        return self._run(["gsettings", "get", SCHEMA, key]).strip()

    def user(self, key: str) -> str | None:
        value = self.settings.get_user_value(key)
        return value.print_(True) if value is not None else None

    def set(self, key: str, value: str | None):
        argv = ["gsettings", "reset", SCHEMA, key] if value is None else ["gsettings", "set", SCHEMA, key, value]
        self._run(argv)
        if value is not None and self.get(key) != value:
            raise RuntimeError(f"GSettings value was not persisted / 桌面设置未生效: {key}")

    @staticmethod
    def _run(argv: list[str]) -> str:
        result = subprocess.run(argv, text=True, capture_output=True, timeout=8)
        if result.returncode or _GSETTINGS_ERR_RE.search(result.stderr):
            raise RuntimeError(result.stderr.strip() or "GSettings command failed / 桌面设置命令失败")
        return result.stdout


def _variant(value: str) -> str:
    from gi.repository import GLib
    return GLib.Variant("s", value).print_(True)


def _notify_qt() -> list[str]:
    warnings = []
    # qt6ct watches its configuration directory and reloads after atomic writes.
    # Retain these signals for existing KDE applications during migration.
    for path, signal, arguments in (("/KGlobalSettings", "org.kde.KGlobalSettings.notifyChange", ["0", "0"]),
                                    ("/KDEPlatformTheme", "org.kde.KDEPlatformTheme.refreshFonts", [])):
        try:
            result = subprocess.run(["gdbus", "emit", "--session", "--object-path", path,
                                     "--signal", signal, *arguments], capture_output=True, text=True, timeout=5)
            if result.returncode:
                warnings.append("Restart existing Qt applications to refresh their appearance / 请重启已打开的 Qt 应用以更新外观")
                break
        except (OSError, subprocess.TimeoutExpired):
            warnings.append("Restart existing Qt applications to refresh their appearance / 请重启已打开的 Qt 应用以更新外观")
            break
    return warnings


def _hex_to_rgb_csv(color: str) -> str:
    return ",".join(str(int(color[i:i + 2], 16)) for i in (1, 3, 5))


def _hex_to_argb(color: str) -> str:
    return "#ff" + color.lstrip("#").lower()


def _csv_hex(value: str | None, fallback: str) -> str:
    if value and _RGB_CSV_RE.fullmatch(value):
        channels = [int(part) for part in value.split(",")]
        if all(channel <= 255 for channel in channels):
            return "#" + "".join(f"{channel:02x}" for channel in channels)
    return fallback


def _text_on(background: str, preferred: str, *fallbacks: str, minimum: float = 4.5) -> str:
    """Keep the preferred foreground when it passes, else the best-contrast fallback."""
    if appearance._contrast(preferred, background) >= minimum:
        return preferred
    return max((preferred, *fallbacks, "#000000", "#ffffff"),
               key=lambda color: appearance._contrast(color, background))


def _readable(color: str, toward: str, *backgrounds: str, minimum: float = 4.5) -> str:
    """Repair a text colour toward ``toward`` until it passes on every backdrop."""
    for background in backgrounds:
        color = appearance._contrast_mix(color, toward, background, minimum)
    if all(appearance._contrast(color, background) >= minimum for background in backgrounds):
        return color
    return _text_on(backgrounds[0], color)


def studio_tokens(settings: dict) -> dict:
    """Selandia Miku 01 Studio tokens for desktop apps (design spec §1).

    Everything derives from the active preset's palette()/semantic_roles(), so
    all presets, dark/light and eye-care modes work; nothing is hardcoded.
    Text tokens are contrast-repaired (body >= 7:1, dim >= 4.5:1).
    """
    values = appearance.validate_settings(settings)
    dark = values["color_mode"] == "dark"
    p = appearance.palette(values)
    r = appearance.semantic_roles(p, values["color_mode"])
    mix, composite, contrast = appearance._mix, appearance._composite, appearance._contrast
    bg, ink = r["surface"], r["on_surface"]
    low, l1 = r["surface_container_low"], r["surface_container"]
    l2, l3 = r["surface_container_high"], r["surface_container_highest"]
    view = low if dark else p.get("surface", bg)
    ink = _readable(ink, "#ffffff" if dark else "#000000", bg, view, l3, minimum=7.0)
    ink2 = ink if values["opacity"] < .40 else appearance._readable_secondary(r, values["opacity"])
    ink2 = _readable(ink2, ink, bg, view, l2)
    muted = p.get("muted", r["on_surface_variant"])
    ink3 = _readable(appearance._contrast_mix(mix(bg, muted, .5), muted, bg, 4.6), ink, bg, view, l1)
    teal = r["primary"]
    on_teal = _text_on(teal, r["on_primary"], bg, ink)
    teal_hi = p.get("accent_hover", teal)
    if contrast(on_teal, teal_hi) < 4.5:
        teal_hi = teal
    teal_wash = r["primary_container"]
    crimson = r["secondary"]
    hair_alpha = .10 if dark else .12
    tokens = {
        "preset": values["preset"], "mode": values["color_mode"], "dark": dark,
        "font": values["font"], "font_size": values["font_size"],
        "mono_font": values["mono_font"], "mono_size": values["mono_size"],
        "bg": bg, "sunken": r["surface_sunken"], "view": view, "low": low, "l1": l1, "l2": l2, "l3": l3,
        "ink": ink, "ink2": ink2, "ink3": ink3,
        "teal": teal, "on_teal": on_teal, "teal_hi": teal_hi,
        "teal_wash": teal_wash, "wash_fg": _text_on(teal_wash, ink, r["on_primary_container"], minimum=7.0),
        "crimson": crimson, "crimson_wash": r["secondary_container"],
        "link": _readable(teal, ink, view, bg),
        "visited": _readable(crimson, ink, view, bg, minimum=7.0),
        "error": r["error"], "on_error": _text_on(r["error"], r["on_error"], bg, ink),
        "error_container": r["error_container"],
        "success": p.get("success", teal), "warning": p.get("warning", crimson),
    }
    for name in ("error", "success", "warning"):
        tokens[name + "_text"] = _readable(tokens[name], ink, bg, view)
    tokens["on_success"] = _text_on(tokens["success"], bg, ink)
    tokens["on_warning"] = _text_on(tokens["warning"], bg, ink)
    for suffix, under in (("", bg), ("_view", view), ("_l1", l1), ("_l2", l2), ("_l3", l3)):
        tokens["hair" + suffix] = composite(ink, hair_alpha, under)
        tokens["hair_strong" + suffix] = composite(ink, .26, under)
        tokens["disabled" + suffix] = composite(ink, .45, under)
    return tokens


def _rgba_css(color: str, opacity: float) -> str:
    red, green, blue = (int(color[index:index + 2], 16) for index in (1, 3, 5))
    return f"rgba({red}, {green}, {blue}, {opacity:.2f})"


def _breeze_colors(t: dict) -> dict:
    """Every Breeze GTK ``@*_breeze`` named colour, remapped to studio roles."""
    insensitive_selected = appearance._mix(t["teal"], t["bg"], .5)
    unfocused_insensitive_selected = appearance._mix(t["teal_wash"], t["bg"], .5)
    colors = {
        "theme_fg_color": t["ink"], "theme_text_color": t["ink"],
        "theme_bg_color": t["bg"], "theme_base_color": t["view"], "content_view_bg": t["view"],
        "theme_view_hover_decoration_color": t["teal"],
        "theme_hovering_selected_bg_color": t["teal_hi"],
        "theme_selected_bg_color": t["teal"], "theme_selected_fg_color": t["on_teal"],
        "theme_view_active_decoration_color": t["teal"],
        "insensitive_selected_bg_color": insensitive_selected,
        "insensitive_bg_color": t["bg"], "insensitive_fg_color": t["disabled"],
        "insensitive_base_color": t["view"], "insensitive_base_fg_color": t["disabled_view"],
        "insensitive_selected_fg_color": t["on_teal"],
        "theme_unfocused_fg_color": t["ink"], "theme_unfocused_text_color": t["ink"],
        "theme_unfocused_bg_color": t["bg"], "theme_unfocused_base_color": t["view"],
        "theme_unfocused_selected_bg_color_alt": t["teal_wash"],
        "theme_unfocused_selected_bg_color": t["teal_wash"],
        "theme_unfocused_selected_fg_color": t["wash_fg"],
        "insensitive_unfocused_selected_bg_color": unfocused_insensitive_selected,
        "insensitive_unfocused_fg_color": t["disabled"],
        "insensitive_unfocused_bg_color": t["bg"],
        "insensitive_unfocused_selected_fg_color": t["disabled"],
        "theme_unfocused_view_text_color": t["ink2"], "theme_unfocused_view_bg_color": t["view"],
        "borders": t["hair_strong"], "unfocused_borders": t["hair"],
        "insensitive_borders": t["hair"], "unfocused_insensitive_borders": t["hair"],
        "link_color": t["link"], "link_visited_color": t["visited"],
        "theme_titlebar_background": t["l1"], "theme_titlebar_foreground": t["ink"],
        "theme_titlebar_background_light": t["l2"], "theme_titlebar_foreground_backdrop": t["ink2"],
        "theme_titlebar_background_backdrop": t["bg"],
        "theme_titlebar_foreground_insensitive": t["disabled_l1"],
        "theme_titlebar_foreground_insensitive_backdrop": t["disabled"],
        "tooltip_text": t["ink"], "tooltip_background": t["l3"], "tooltip_border": t["hair_strong_l3"],
    }
    colors.update({
        "theme_button_background_normal": t["l2"], "theme_button_background_backdrop": t["l2"],
        "theme_button_background_insensitive": t["l1"], "theme_button_background_backdrop_insensitive": t["l1"],
    })
    for state in ("", "_backdrop"):
        colors[f"theme_button_decoration_hover{state}"] = t["teal"]
        colors[f"theme_button_decoration_focus{state}"] = t["teal"]
        colors[f"theme_button_foreground{state}"] = t["ink"]
        colors[f"theme_button_foreground_active{state}"] = t["on_teal"]
        colors[f"theme_button_decoration_hover{state}_insensitive"] = t["hair_l1"]
        colors[f"theme_button_decoration_focus{state}_insensitive"] = t["hair_l1"]
        colors[f"theme_button_foreground{state}_insensitive"] = t["disabled_l1"]
        colors[f"theme_button_foreground_active{state}_insensitive"] = t["disabled_l1"]
    colors["theme_button_foreground_normal"] = colors.pop("theme_button_foreground")
    for name in ("warning", "error", "success"):
        for state in ("", "_backdrop"):
            colors[f"{name}_color{state}"] = t[name + "_text"]
            colors[f"{name}_color_insensitive{state}"] = appearance._composite(t[name + "_text"], .45, t["bg"])
    return colors


def _gtk_css(version: int, t: dict) -> str:
    """Render one GTK 3 / GTK 4 studio sheet: colour only, no animations, parser-clean."""
    breeze = _breeze_colors(t)
    lines = [
        f"/* Selandia Niri · GTK {version} ({t['preset']}, {t['mode']})",
        " * Generated by niri/shell/application_theme.py from the active Selandia preset.",
        " * gtk.css links this file with one managed @import; restore removes both.",
        " * Colour only: native Breeze / libadwaita geometry is kept. */",
        "",
        "/* Theme color tokens */",
    ]
    lines += [f"@define-color selandia_{name} {t[name]};" for name in (
        "bg", "view", "l1", "l2", "l3", "ink", "ink2", "ink3", "teal", "on_teal", "teal_wash",
        "crimson", "link", "visited", "hair", "hair_strong")]
    lines += ["", "/* Breeze named colours */"]
    lines += [f"@define-color {name}_breeze {value};" for name, value in breeze.items()]
    lines += ["", "/* GTK / Adwaita named colours */"]
    standard = ("theme_fg_color", "theme_text_color", "theme_bg_color", "theme_base_color",
                "theme_selected_bg_color", "theme_selected_fg_color", "insensitive_bg_color",
                "insensitive_fg_color", "insensitive_base_color", "theme_unfocused_fg_color",
                "theme_unfocused_text_color", "theme_unfocused_bg_color", "theme_unfocused_base_color",
                "theme_unfocused_selected_bg_color", "theme_unfocused_selected_fg_color",
                "borders", "unfocused_borders", "warning_color", "error_color", "success_color",
                "content_view_bg", "link_color")
    lines += [f"@define-color {name} {breeze[name]};" for name in standard]
    lines += [f"@define-color unfocused_insensitive_color {t['disabled']};",
              f"@define-color text_view_bg {t['view']};"]
    adw = {
        "accent_bg_color": t["teal"], "accent_fg_color": t["on_teal"], "accent_color": t["link"],
        "window_bg_color": t["bg"], "window_fg_color": t["ink"],
        "view_bg_color": t["view"], "view_fg_color": t["ink"],
        "headerbar_bg_color": t["l1"], "headerbar_fg_color": t["ink"],
        "headerbar_border_color": t["hair_l1"], "headerbar_backdrop_color": t["bg"],
        "headerbar_shade_color": t["hair"],
        "sidebar_bg_color": t["low"], "sidebar_fg_color": t["ink"], "sidebar_backdrop_color": t["low"],
        "sidebar_border_color": t["hair"], "sidebar_shade_color": t["hair"],
        "secondary_sidebar_bg_color": t["low"], "secondary_sidebar_fg_color": t["ink"],
        "secondary_sidebar_backdrop_color": t["low"], "secondary_sidebar_border_color": t["hair"],
        "secondary_sidebar_shade_color": t["hair"],
        "card_bg_color": t["l1"], "card_fg_color": t["ink"], "card_shade_color": t["hair"],
        "dialog_bg_color": t["l2"], "dialog_fg_color": t["ink"],
        "popover_bg_color": t["l3"], "popover_fg_color": t["ink"], "popover_shade_color": t["hair_l3"],
        "thumbnail_bg_color": t["l2"], "thumbnail_fg_color": t["ink"],
        "destructive_bg_color": t["error"], "destructive_fg_color": t["on_error"],
        "destructive_color": t["error_text"],
        "success_bg_color": t["success"], "success_fg_color": t["on_success"], "success_color": t["success_text"],
        "warning_bg_color": t["warning"], "warning_fg_color": t["on_warning"], "warning_color": t["warning_text"],
        "error_bg_color": t["error"], "error_fg_color": t["on_error"], "error_color": t["error_text"],
    }
    if version == 4:
        lines += ["", "/* libadwaita legacy named colours */"]
        lines += [f"@define-color {name} {value};" for name, value in adw.items()
                  if name not in ("warning_color", "error_color", "success_color")]
        lines += ["", "/* libadwaita 1.6+ variables (GTK4 / GNOME apps) */", ":root {"]
        lines += [f"  --{name.replace('_', '-')}: {value};" for name, value in adw.items()]
        lines += [f"  --border-color: {_rgba_css(t['ink'], .14)};", "}"]
        lines += [
            "",
            "/* Sidebar index tab: a 2px teal rule marks the active place */",
            ".navigation-sidebar > row:selected {",
            "  box-shadow: inset 2px 0 @selandia_teal;",
            "}",
        ]
    else:
        lines += [
            "",
            "/* Subtle divider under header bars */",
            "headerbar {",
            "  box-shadow: inset 0 -1px @selandia_hair;",
            "}",
            "",
            "/* Floating tooltip: opaque L3, hair-strong frame, one crimson spine */",
            "tooltip, tooltip.background {",
            "  background-color: @selandia_l3;",
            "  background-image: none;",
            "  color: @selandia_ink;",
            "  border: 1px solid " + t["hair_strong_l3"] + ";",
            "  border-left: 2px solid @selandia_crimson;",
            "  border-radius: 4px;",
            "}",
            "",
            "tooltip label {",
            "  color: @selandia_ink;",
            "}",
        ]
    return "\n".join(lines) + "\n"


def _qt6ct_palette(kde: dict, dark: bool, roles: dict | None = None) -> dict:
    """Map the installed Breeze surface colors + active Selandia accent roles to Qt 6's 22 QPalette roles.

    qt6ct reads three QStringLists in QPalette enum order (including NoRole and
    Accent). Keeping the scheme in our journal allows exact/individual-key undo.
    """
    background = "#ff202326" if dark else "#ffeff0f1"
    foreground = "#fffcfcfc" if dark else "#ff232629"

    def color(section, key, fallback):
        value = kde.get("Colors:" + section, {}).get(key, "")
        if _RGB_CSV_RE.fullmatch(value):
            channels = [int(part) for part in value.split(",")]
            if all(channel <= 255 for channel in channels):
                return "#ff" + "".join(f"{channel:02x}" for channel in channels)
        return fallback

    def mix(first, second, weight):
        return "#ff" + "".join(f"{round(int(first[index:index+2], 16) * (1-weight) + int(second[index:index+2], 16) * weight):02x}"
                               for index in (3, 5, 7))

    window = color("Window", "BackgroundNormal", background)
    window_text = color("Window", "ForegroundNormal", foreground)
    button = color("Button", "BackgroundNormal", window)
    base = color("View", "BackgroundNormal", "#ff1b1e20" if dark else "#ffffffff")
    text = color("View", "ForegroundNormal", foreground)
    if roles:
        selection = _hex_to_argb(roles["primary"])
        selection_text = _hex_to_argb(roles["on_primary"])
        link = _hex_to_argb(roles.get("link", roles["primary"]))
        visited = _hex_to_argb(roles.get("visited", roles["secondary"]))
    else:
        selection = color("Selection", "BackgroundNormal", "#ff3daee9")
        selection_text = color("Selection", "ForegroundNormal", "#ffffffff")
        link = color("View", "ForegroundLink", "#ff1d99f3" if dark else "#ff2980b9")
        visited = color("View", "ForegroundVisited", "#ff9b59b6")
    active = [window_text, button, mix(button, "#ffffffff", .25),
              mix(button, "#ffffffff", .12), mix(button, "#ff000000", .35),
              mix(button, "#ff000000", .18), text, "#ffffffff",
              color("Button", "ForegroundNormal", foreground), base, window, "#ff000000",
              selection, selection_text, link, visited,
              color("View", "BackgroundAlternate", window), window_text,
              color("Tooltip", "BackgroundNormal", window),
              color("Tooltip", "ForegroundNormal", foreground),
              color("View", "ForegroundInactive", mix(text, base, .45)), selection]
    disabled = list(active)
    for role, section, surface in ((0, "Window", window), (6, "View", base),
                                   (8, "Button", button), (19, "Tooltip", active[18])):
        disabled[role] = color(section, "ForegroundInactive", mix(active[role], surface, .55))
    disabled[12] = mix(selection, window, .65)
    disabled[13] = disabled[0]
    disabled[21] = disabled[12]
    return {"ColorScheme": {"active_colors": ", ".join(active),
                            "inactive_colors": ", ".join(active),
                            "disabled_colors": ", ".join(disabled)}}


def _targets(settings: dict, data_dir: Path, config_home: Path) -> tuple[dict, dict, list[str]]:
    return _plan(settings, data_dir, config_home)[:3]


def _plan(settings: dict, data_dir: Path, config_home: Path,
          studio: bool = False) -> tuple[dict, dict, list[str], dict]:
    """Return INI targets, GSettings, warnings and (studio only) the GTK sheets."""
    dark = settings["color_mode"] == "dark"
    gtk_name = "Breeze-Dark" if dark else "Breeze"
    warnings = []
    if not (data_dir / "themes" / gtk_name / "gtk-3.0/gtk.css").exists():
        gtk_name = "Adwaita-dark" if dark else "Adwaita"
        warnings.append("Breeze GTK theme unavailable; using Adwaita / Breeze GTK 主题缺失，使用 Adwaita")
    icon = "breeze-dark" if dark else "breeze"
    if not (data_dir / "icons" / icon / "index.theme").exists():
        icon = "Adwaita"
    # Interface size is logical pixels; GTK/Pango wants points. The terminal
    # size is already points and is passed through unchanged.
    font = font_scale.pango(settings["font"], settings["font_size"])
    mono = font_scale.pango_points(settings["mono_font"], settings["mono_size"])
    gtk = {"gtk-theme-name": gtk_name, "gtk-application-prefer-dark-theme": str(dark).lower(),
           "gtk-font-name": font, "gtk-icon-theme-name": icon}
    files = {"gtk-3.0/settings.ini": {"Settings": gtk},
             "gtk-4.0/settings.ini": {"Settings": {key: value for key, value in gtk.items() if key != "gtk-theme-name"}}}
    scheme = "BreezeDark" if dark else "BreezeLight"
    scheme_file = data_dir / "color-schemes" / (scheme + ".colors")
    kde = {"General": {"ColorScheme": scheme,
                       "font": font_scale.qt(settings["font"], settings["font_size"]),
                       "fixed": font_scale.qt_points(settings["mono_font"], settings["mono_size"])},
           "Icons": {"Theme": icon}, "KDE": {"widgetStyle": "Breeze"}}
    if scheme_file.exists():
        for section, key, line in _lines(scheme_file.read_text()):
            if key and section.startswith(("Colors:", "ColorEffects:")):
                kde.setdefault(section, {})[key] = line.split("=", 1)[1].strip()
    else:
        warnings.append("Breeze Qt color scheme is missing / 缺少 Breeze Qt 配色，请运行控制脚本 repair")
    preset_roles = appearance.semantic_roles(appearance.palette(settings), settings["color_mode"])
    accent_rgb = _hex_to_rgb_csv(preset_roles["primary"])
    on_accent_rgb = _hex_to_rgb_csv(preset_roles["on_primary"])
    kde.setdefault("Colors:Selection", {}).update({
        "BackgroundNormal": accent_rgb,
        "ForegroundNormal": on_accent_rgb,
        "DecorationFocus": accent_rgb,
        "DecorationHover": accent_rgb,
    })
    qt_roles = dict(preset_roles)
    tokens = studio_tokens(settings) if studio else None
    if tokens:
        # Studio: every Qt colour set comes from the Miku roles (spec §5.3),
        # so qt6ct and KDE apps share GTK's surfaces instead of Breeze carbon.
        _studio_kde(kde, tokens)
        qt_roles.update(primary=tokens["teal"], on_primary=tokens["on_teal"],
                        link=tokens["link"], visited=tokens["visited"])
    else:
        # Breeze surfaces: teal focus/hover frames plus contrast-guarded links.
        window = _csv_hex(kde.get("Colors:Window", {}).get("BackgroundNormal"), "#202326" if dark else "#eff0f1")
        view = _csv_hex(kde.get("Colors:View", {}).get("BackgroundNormal"), "#141618" if dark else "#ffffff")
        text = _csv_hex(kde.get("Colors:View", {}).get("ForegroundNormal"), "#fcfcfc" if dark else "#232629")
        link_rgb = _hex_to_rgb_csv(_readable(preset_roles["primary"], text, view, window))
        visited_rgb = _hex_to_rgb_csv(_readable(preset_roles["secondary"], text, view, window))
        for section in [name for name in kde if name.startswith("Colors:") and name != "Colors:Selection"]:
            kde[section].update({"DecorationFocus": accent_rgb, "DecorationHover": accent_rgb})
            if section in ("Colors:View", "Colors:Window"):
                kde[section].update({"ForegroundLink": link_rgb, "ForegroundVisited": visited_rgb})
    kde["General"]["AccentColor"] = accent_rgb
    files["kdeglobals"] = kde
    # QSettings treats unquoted commas as QStringList; fonts and paths must be
    # quoted strings, while palette arrays deliberately remain comma-separated.
    quote = lambda value: json.dumps(value, ensure_ascii=False)
    files[QT6CT_PALETTE] = _qt6ct_palette(kde, dark, roles=qt_roles)
    files[QT6CT_CONFIG] = {
        "Appearance": {"style": "Breeze", "custom_palette": "true",
                       "color_scheme_path": quote(str(config_home / QT6CT_PALETTE)),
                       "icon_theme": icon, "standard_dialogs": "xdgdesktopportal"},
        "Fonts": {"general": quote(kde["General"]["font"]),
                  "fixed": quote(kde["General"]["fixed"])}
    }
    desktop = {"color-scheme": _variant("prefer-dark" if dark else "prefer-light"),
               "gtk-theme": _variant(gtk_name), "font-name": _variant(font),
               "monospace-font-name": _variant(mono), "icon-theme": _variant(icon)}
    sheets = ({relative: _gtk_css(3 if relative.startswith("gtk-3.0") else 4, tokens) for relative in MIKU_CSS_FILES}
              if tokens else {})
    return files, desktop, warnings, sheets


def _studio_kde(kde: dict, t: dict):
    """Remap KDE colour sets (journaled keys only) to studio roles, contrast-guarded per surface."""
    sets = {"Colors:Window": (t["bg"], t["l1"]), "Colors:View": (t["view"], t["l1"]),
            "Colors:Button": (t["l2"], t["l3"]), "Colors:Tooltip": (t["l3"], t["l2"])}
    optional = {"Colors:Header": (t["l1"], t["bg"]), "Colors:Header][Inactive": (t["bg"], t["l1"]),
                "Colors:Complementary": (t["low"], t["l1"])}
    sets.update({name: value for name, value in optional.items() if name in kde})
    rgb = _hex_to_rgb_csv
    for section, (surface, alternate) in sets.items():
        kde.setdefault(section, {}).update({
            "BackgroundNormal": rgb(surface), "BackgroundAlternate": rgb(alternate),
            "ForegroundNormal": rgb(_readable(t["ink"], t["ink"], surface, minimum=7.0)),
            "ForegroundInactive": rgb(_readable(t["ink3"], t["ink"], surface)),
            "ForegroundActive": rgb(_readable(t["link"], t["ink"], surface)),
            "ForegroundLink": rgb(_readable(t["link"], t["ink"], surface)),
            "ForegroundVisited": rgb(_readable(t["visited"], t["ink"], surface, minimum=7.0)),
            "ForegroundNegative": rgb(_readable(t["error_text"], t["ink"], surface)),
            "ForegroundNeutral": rgb(_readable(t["warning_text"], t["ink"], surface)),
            "ForegroundPositive": rgb(_readable(t["success_text"], t["ink"], surface)),
            "DecorationFocus": rgb(t["teal"]), "DecorationHover": rgb(t["teal"]),
        })
    kde.setdefault("Colors:Selection", {}).update({
        "BackgroundNormal": rgb(t["teal"]), "BackgroundAlternate": rgb(t["teal_wash"]),
        "ForegroundNormal": rgb(t["on_teal"]), "ForegroundInactive": rgb(t["on_teal"]),
        "ForegroundActive": rgb(t["on_teal"]), "DecorationFocus": rgb(t["teal"]),
        "DecorationHover": rgb(t["teal"]),
    })


def _without_plasma_palette(source: str, path: Path) -> str:
    """Remove only the import of KDE's generated Breeze palette, not user CSS.

    A custom colors.css (selectors, other variables, external imports or a
    symlink) is deliberately left alone. The imported file itself is never edited.
    """
    try:
        palette = _read(path.with_name("colors.css"))
    except OSError:
        return source
    if not palette:
        return source
    palette = _CSS_COMMENT_RE.sub("", palette)
    names = set(_BREEZE_DECL_RE.findall(palette))
    if (len(names) < 20 or not {"theme_bg_color_breeze", "theme_fg_color_breeze",
                              "theme_base_color_breeze"} <= names or
            _BREEZE_DECL_RE.sub("", palette).strip()):
        return source
    # Mask comments without shifting offsets; even commented-out imports remain exact.
    masked = _CSS_COMMENT_RE.sub(lambda match: _NON_NEWLINE_RE.sub("x", match[0]), source)
    for match in reversed(list(_COLORS_CSS_IMPORT_RE.finditer(masked))):
        source = source[:match.start()] + source[match.end():]
    return source


def _has_custom_css(source: str) -> bool:
    return bool(source.replace(MIKU_IMPORT, "").replace(MIGRATED_CSS.strip(), "").strip())


def _miku_css_enabled(app_css: bool | None, journal: dict, live: bool = False) -> bool:
    """None enables studio styling on the live desktop and whenever the journal already links it."""
    if app_css is not None:
        return bool(app_css)
    return live or any(journal["files"].get(relative, {}).get("kind") == "miku-css" for relative in MIKU_CSS_FILES)


def _is_live(config_home, state_path) -> bool:
    return config_home is None and state_path is None


def _companions(action: str, settings: dict | None = None) -> tuple[dict, list[str]]:
    """Best-effort call into optional sibling theme modules (fcitx5, terminal, mpv).

    Each module is optional; absence or failure never aborts the GTK/Qt sync.
    """
    report, warnings = {}, []
    for name in COMPANION_MODULES:
        try:
            module = importlib.import_module(name)
            function = getattr(module, action)
        except (ImportError, AttributeError):
            report[name] = {"status": "unavailable"}
            continue
        try:
            parameters = inspect.signature(function).parameters
            if action == "apply" and settings is not None and (
                    "settings" in parameters or any(p.kind in (p.POSITIONAL_ONLY, p.POSITIONAL_OR_KEYWORD)
                                                    for p in parameters.values())):
                result = function(settings)
            else:
                result = function()
            report[name] = {"status": "ok", "result": result}
            if isinstance(result, dict):
                warnings.extend(f"{name}: {warning}" for warning in result.get("warnings", []) or [])
        except Exception as error:  # noqa: BLE001 - companions are strictly best effort
            report[name] = {"status": "failed", "error": str(error)}
            warnings.append(f"{name} {action} failed / 同步失败: {error}")
    return report, warnings


def _custom_css_warnings(config_home: Path) -> list[str]:
    present = []
    for version in ("gtk-3.0", "gtk-4.0"):
        css_path = config_home / version / "gtk.css"
        try:
            text = _read(css_path)
        except (OSError, UnicodeDecodeError):
            continue
        if text is not None and _has_custom_css(text):
            present.append(str(css_path))
    return (["Custom GTK CSS may override application colors / 自定义 GTK CSS 可能覆盖应用颜色: " + ", ".join(present)]
            if present else [])


def apply_mode(settings: dict, *, config_home: Path | None = None, state_path: Path | None = None,
               data_dir: Path = Path("/usr/share"), desktop=None, notify=True,
               app_css: bool | None = None, companions: bool | None = None) -> dict:
    """Apply settings transactionally; return component status and any limitations.

    ``app_css``: True links the generated Miku 01 GTK accent sheets, False unlinks
    them, None keeps whatever the journal already manages. ``companions``: run the
    optional fcitx5/terminal/mpv synchronizers after a successful commit; None
    means "only for the live desktop" (no explicit config_home/state_path).
    """
    live = _is_live(config_home, state_path)
    values = appearance.validate_settings(settings)
    home = Path(config_home or config_directory()).absolute()
    state_path = Path(state_path or journal_path()).absolute()
    desktop = desktop if desktop is not None else DesktopSettings()
    with _lock(state_path):
        old = _load_journal(state_path, home)
        link_css = _miku_css_enabled(app_css, old, live=live)
        targets, desired_gs, warnings, sheets = _plan(values, data_dir, home, studio=link_css)
        updated = {"version": 1, "config_home": str(home), "mode": values["color_mode"], "files": {}, "gsettings": {}}
        writes = {}
        originals = {}
        for relative, sections in targets.items():
            path = home / relative
            _safe_parent(path, home)
            before = _read(path)
            originals[path] = before
            source = before or ""
            previous = old["files"].get(relative)
            restoration = before
            if previous:
                if (source == previous["applied_text"] or
                        "pending_text" in previous and source == previous["pending_text"]):
                    restoration = previous["before_text"]
                else:
                    restoration = _restore_owned(source, previous["keys"])[0]
            keys = {}
            for section, entries in sections.items():
                for key, value in entries.items():
                    keys.setdefault(section, {})[key] = {"before": _values(restoration or "", section, key), "applied": value}
                    source = _set_values(source, section, key, [value])
            updated["files"][relative] = {"before_text": restoration, "applied_text": source, "keys": keys}
            writes[path] = source.encode()
        migrated_css = []
        linked_css = []
        for relative in CSS_FILES:
            path = home / relative
            before = _read(path)
            previous = old["files"].get(relative)
            owned = previous and (before == previous["applied_text"] or
                                  "pending_text" in previous and before == previous["pending_text"])
            source = _without_plasma_palette(before, path) if before is not None else None
            if source is not None and "GTK colors generated with Matugen" in source[:512]:
                source = MIGRATED_CSS
            # Only an absent or Selandia-owned (comment-only) gtk.css is linked;
            # user-authored GTK CSS is never edited.
            base = source.replace(MIKU_IMPORT, "") if source is not None else None
            has_import = source is not None and MIKU_IMPORT in source
            custom = _has_custom_css(base or "")
            # A gtk.css that the user extended but which still carries our import
            # keeps receiving fresh sheets without being edited again.
            linkable = link_css and (not custom or has_import)
            if linkable and not custom:
                source = MIKU_IMPORT + (base or "")
            elif not link_css and has_import:
                source = base
            if source is not None and (owned or source != before):
                _safe_parent(path, home)
                restoration = previous["before_text"] if owned else before
                updated["files"][relative] = {"before_text": restoration, "applied_text": source,
                                               "keys": {}, "kind": "theme-css"}
                writes[path] = source.encode()
                originals[path] = before
                if before is not None and (base if base is not None else "") != before.replace(MIKU_IMPORT, ""):
                    migrated_css.append(relative)
            elif previous:
                updated["files"][relative] = previous
            sheet = relative.replace("gtk.css", MIKU_CSS_NAME)
            previous_sheet = old["files"].get(sheet)
            if linkable:
                sheet_path = home / sheet
                _safe_parent(sheet_path, home)
                sheet_before = _read(sheet_path)
                sheet_owned = previous_sheet and (sheet_before == previous_sheet["applied_text"] or
                                                  "pending_text" in previous_sheet and
                                                  sheet_before == previous_sheet["pending_text"])
                updated["files"][sheet] = {"before_text": previous_sheet["before_text"] if sheet_owned else sheet_before,
                                           "applied_text": sheets[sheet], "keys": {}, "kind": "miku-css"}
                # The sheet is committed before gtk.css so the @import never dangles.
                writes = {sheet_path: sheets[sheet].encode(), **writes}
                originals[sheet_path] = sheet_before
                linked_css.append(relative)
            elif previous_sheet:
                updated["files"][sheet] = previous_sheet
            if link_css and not linkable:
                warnings.append("Selandia GTK accents not linked because gtk.css has custom rules; add "
                                f"@import url(\"{MIKU_CSS_NAME}\"); yourself / gtk.css 含自定义规则，未自动链接同步主题样式: {path}")
            if source and _has_custom_css(source):
                warnings.append(f"Custom GTK CSS may override application colors / 自定义 GTK CSS 可能覆盖应用颜色: {path}")
        before_gs = {}
        effective_gs = {}
        for key, value in desired_gs.items():
            before_gs[key] = desktop.user(key)
            effective_gs[key] = desktop.get(key)
            previous = old["gsettings"].get(key)
            owned = previous and (effective_gs[key] == previous["applied"] or
                                  effective_gs[key] == previous.get("pending_applied"))
            before = previous["before"] if owned else before_gs[key]
            updated["gsettings"][key] = {"before": before, "applied": value}
        previous_state = _read(state_path)
        # During a transaction either the old or new managed value can still be
        # present. Record both until all writes finish, then discard the old one
        # so later user edits are never mistaken for an interrupted commit.
        pending = deepcopy(updated)
        for relative, record in pending["files"].items():
            if home / relative not in originals:
                continue
            record["pending_text"] = originals[home / relative]
            for section, entries in record["keys"].items():
                for key, item in entries.items():
                    item["pending_applied"] = _values(record["pending_text"] or "", section, key)
        for key, record in pending["gsettings"].items():
            record["pending_applied"] = effective_gs[key]
        appearance._commit({state_path: (json.dumps(pending, ensure_ascii=False, indent=2) + "\n").encode()}, private=state_path)
        changed_gs = []
        try:
            appearance._commit(writes)
            for key, value in desired_gs.items():
                changed_gs.append(key)
                desktop.set(key, value)
            appearance._commit({state_path: (json.dumps(updated, ensure_ascii=False, indent=2) + "\n").encode()}, private=state_path)
        except BaseException:
            rollback_incomplete = False
            for key in reversed(changed_gs):
                try:
                    desktop.set(key, before_gs[key])
                except Exception:
                    rollback_incomplete = True
            for path, text in originals.items():
                try:
                    if text is None:
                        path.unlink(missing_ok=True)
                    else:
                        appearance._commit({path: text.encode()})
                except OSError:
                    rollback_incomplete = True
            if rollback_incomplete:
                # Keep the pending journal on rollback failure so restore can finish.
                raise RuntimeError("Application theme rollback incomplete; run restore / 应用主题回滚未完成，请运行 restore")
            if previous_state is None:
                state_path.unlink(missing_ok=True)
            else:
                appearance._commit({state_path: previous_state.encode()}, private=state_path)
            raise
    if notify:
        warnings += _notify_qt()
    report = {"mode": values["color_mode"], "applied": ["GTK 3", "GTK 4 / portal", "Qt 6 / qt6ct", "KDE applications"],
              "migrated_css": migrated_css, "miku_css": linked_css, "warnings": warnings,
              "restart_hint": "Applications with their own theme override may need adjustment or restart / 应用内独立主题可能需要调整或重启"}
    if companions if companions is not None else live:
        report["companions"], companion_warnings = _companions("apply", values)
        warnings.extend(companion_warnings)
    return report


def apply_saved(**options) -> dict:
    """Apply the saved appearance with Miku GTK accents and the full companion pipeline."""
    options.setdefault("app_css", True)
    options.setdefault("companions", True)
    return apply_mode(appearance.load_settings(), **options)


def restore(*, config_home: Path | None = None, state_path: Path | None = None, desktop=None, notify=True,
            companions: bool | None = None) -> dict:
    """Restore managed values while retaining edits made after the last apply."""
    if companions if companions is not None else _is_live(config_home, state_path):
        result = _restore_files(config_home=config_home, state_path=state_path, desktop=desktop, notify=notify)
        result["companions"], companion_warnings = _companions("restore")
        result["warnings"] = list(result["warnings"]) + companion_warnings
        return result
    return _restore_files(config_home=config_home, state_path=state_path, desktop=desktop, notify=notify)


def _restore_files(*, config_home: Path | None, state_path: Path | None, desktop, notify: bool) -> dict:
    home = Path(config_home or config_directory()).absolute()
    state_path = Path(state_path or journal_path()).absolute()
    if not state_path.exists():
        return {"restored": [], "preserved": [], "warnings": []}
    desktop = desktop if desktop is not None else DesktopSettings()
    with _lock(state_path):
        if not state_path.exists():
            return {"restored": [], "preserved": [], "warnings": []}
        state = _load_journal(state_path, home)
        restored, preserved = [], []
        for relative, record in state["files"].items():
            path = home / relative
            _safe_parent(path, home)
            current = _read(path)
            if current is None:
                preserved.append(relative)
                continue
            if (current == record["applied_text"] or
                    "pending_text" in record and current == record["pending_text"]):
                result = record["before_text"]
            elif record.get("kind") in CSS_KINDS:
                # Edited after apply: keep the user's text, but drop our managed
                # @import so it never points at a sheet removed below.
                if relative in CSS_FILES and MIKU_IMPORT in current:
                    appearance._commit({path: current.replace(MIKU_IMPORT, "").encode()})
                preserved.append(relative)
                continue
            else:
                result, skipped = _restore_owned(current, record["keys"])
                preserved.extend(f"{relative}: {key}" for key in skipped)
            if result is None:
                path.unlink(missing_ok=True)
            elif result != current:
                appearance._commit({path: result.encode()})
            restored.append(relative)
        for key, record in state["gsettings"].items():
            current = desktop.get(key)
            if current == record["applied"] or current == record.get("pending_applied"):
                desktop.set(key, record["before"])
                restored.append("GSettings: " + key)
            else:
                preserved.append("GSettings: " + key)
        state_path.unlink(missing_ok=True)
    return {"restored": restored, "preserved": preserved, "warnings": _notify_qt() if notify else []}


def read_state(*, config_home: Path | None = None, state_path: Path | None = None, desktop=None) -> dict:
    home = Path(config_home or config_directory()).absolute()
    state = Path(state_path or journal_path()).absolute()
    warnings = _custom_css_warnings(home)
    try:
        desktop = desktop if desktop is not None else DesktopSettings()
        settings = {key: desktop.get(key) for key in GSETTINGS_KEYS}
    except (OSError, RuntimeError, subprocess.TimeoutExpired) as error:
        settings = {}
        warnings.append(str(error))
    return {"managed": state.exists(), "settings": settings, "warnings": warnings}


def main() -> int:
    if sys.argv[1:] not in (["apply-saved"], ["restore"], ["status"]):
        print("Usage: application_theme.py {apply-saved|restore|status}", file=sys.stderr)
        return 2
    try:
        action = sys.argv[1]
        if action == "apply-saved":
            result = apply_saved()
        elif action == "restore":
            result = restore()
        else:
            result = read_state()
        print(json.dumps(result, ensure_ascii=False, indent=2, default=str))
        return 0
    except (OSError, ValueError, RuntimeError, subprocess.TimeoutExpired) as error:
        print(f"Application theme failed / 应用主题操作失败: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
