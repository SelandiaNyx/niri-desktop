#!/usr/bin/env python3
"""Selandia Niri · Fcitx5 classicui dynamic theme (``selandia-miku``).

Generates an input-method candidate panel whose every
colour is derived from ``appearance.palette()`` / ``semantic_roles()``, so it
follows all presets, dark/light, eye-care and wallpaper colours.

All artwork is generated SVG.  Fcitx5 >= 5.1.13 renders theme SVGs through
librsvg into cairo *recording surfaces* (vector) and snaps the nine-slice grid
to device pixels, so nothing is ever upscaled.  On top of that the geometry is
laid out in *device* pixels for the detected output scale (DP-6 = 1.25x): the
panel edge sits on a whole device pixel, hairlines are exactly one device pixel
and the spine is a whole number of device pixels — razor sharp, no AA smear.

Only named ``classicui.conf`` keys are managed.  Their original values are
journaled in ``$XDG_STATE_HOME/selandia-niri/fcitx5-theme.json`` (mode 0600) and
``restore()`` puts them back, keeping any later user edits.  In the data
directory nothing outside ``fcitx5/themes/selandia-miku/`` is ever written (Rime
user dictionaries and YAML are never touched).  Nothing runs on import.

CLI::

    fcitx5_theme.py apply-saved              # theme from saved appearance + reload
    fcitx5_theme.py restore                  # undo everything
    fcitx5_theme.py preview OUT.png [SCALE]  # faithful offline panel render
"""
from __future__ import annotations

from copy import deepcopy
import functools
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys

import appearance
import font_scale
import io_utils
from theme_palettes import _composite, _contrast_mix, _mix

THEME_NAME = "selandia-miku"
STATE_VERSION = 1
CLASSICUI_RELATIVE = Path("fcitx5/conf/classicui.conf")
THEMES_RELATIVE = Path("fcitx5/themes")
SUBPROCESS_TIMEOUT = 3
CJK_FAMILY = "Noto Sans CJK SC"

# ── Geometry in logical px (spec §4). 8 and 16 land on whole device px at 1.25x. ──
SHADOW = 8                                   # transparent ring holding the soft shadow
RADIUS = 4                                   # panel/tooltip radius (MD3_SHAPE["pill"])
PANEL_SIZE = (48, 48)                        # intrinsic SVG size; body = SHADOW inset
SLICE = {"Left": 16, "Right": 16, "Top": 16, "Bottom": 16}
SHADOW_MARGIN = {"Left": SHADOW, "Right": SHADOW, "Top": SHADOW, "Bottom": SHADOW}
CONTENT_MARGIN = {"Left": SHADOW + 13, "Right": SHADOW + 8, "Top": SHADOW + 5, "Bottom": SHADOW + 5}
MENU_CONTENT_MARGIN = {"Left": SHADOW + 13, "Right": SHADOW + 5, "Top": SHADOW + 5, "Bottom": SHADOW + 5}
TEXT_MARGIN = {"Left": 8, "Right": 8, "Top": 5, "Bottom": 5}
HIGHLIGHT_SIZE = (16, 16)
HIGHLIGHT_RADIUS = 3                         # spec: badge/highlight radius
HIGHLIGHT_SLICE = {"Left": 5, "Right": 5, "Top": 5, "Bottom": 5}
PAGE_BUTTON_SIZE = (16, 16)
PAGE_CLICK_MARGIN = {"Left": 5, "Right": 5, "Top": 4, "Bottom": 4}
SHADOW_RINGS = 6
SHADOW_OFFSET = 1.6

THEME_FILES = ("theme.conf", "panel.svg", "highlight.svg", "menu-highlight.svg",
               "prev.svg", "next.svg", "arrow.svg", "check.svg")


# ─────────────────────────────── paths ────────────────────────────────

def config_directory() -> Path:
    return io_utils.xdg_config_home()


def data_directory() -> Path:
    return io_utils.xdg_data_home()


def journal_path() -> Path:
    return appearance.preferences_path().with_name("fcitx5-theme.json")


def _paths(config_home, data_home, state_path) -> tuple[Path, Path, Path, Path, Path]:
    config_home = Path(config_home or config_directory()).absolute()
    data_home = Path(data_home or data_directory()).absolute()
    state = Path(state_path or journal_path()).absolute()
    return (config_home, data_home, config_home / CLASSICUI_RELATIVE,
            data_home / THEMES_RELATIVE / THEME_NAME, state)


def _refuse_symlinks(path: Path, root: Path) -> None:
    """Refuse symlinked components strictly below *root* (root itself is the user's choice)."""
    io_utils.refuse_symlinks_under(path, root, label="Fcitx5 path")


def _read_regular(path: Path) -> bytes | None:
    if path.is_symlink() or path.exists() and not path.is_file():
        raise OSError(f"Non-regular file / 不是普通文件: {path}")
    return path.read_bytes() if path.exists() else None


def _atomic_write(path: Path, data: bytes, mode: int) -> None:
    io_utils.atomic_write_bytes(path, data, mode=mode, fsync_dir=True, reject_symlink=True, mkdir_parents=False)


def _mkdirs(path: Path, root: Path) -> None:
    _refuse_symlinks(path, root)
    path.mkdir(parents=True, exist_ok=True)
    _refuse_symlinks(path, root)


def _lock(state: Path):
    return io_utils.file_lock(state.with_suffix(".lock"))


def _digest(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


# ──────────────────────────── environment ─────────────────────────────

def _run(command: list[str]) -> subprocess.CompletedProcess | None:
    """Bounded, shell-free helper; ``None`` when the tool is missing or misbehaves."""
    executable = shutil.which(command[0])
    if not executable:
        return None
    try:
        return subprocess.run([executable, *command[1:]], capture_output=True, text=True,
                              timeout=SUBPROCESS_TIMEOUT, check=False)
    except (OSError, subprocess.SubprocessError):
        return None


def output_scale() -> float:
    """Largest logical scale among niri outputs (DP-6 → 1.25); 1.0 when unknown."""
    if not os.environ.get("NIRI_SOCKET"):
        return 1.0
    result = _run(["niri", "msg", "--json", "outputs"])
    try:
        outputs = json.loads(result.stdout) if result and result.returncode == 0 else {}
        scales = [float((item.get("logical") or {}).get("scale") or 0) for item in outputs.values()]
    except (ValueError, TypeError, AttributeError):
        scales = []
    scales = [value for value in scales if math.isfinite(value) and .5 <= value <= 4]
    return max(scales, default=1.0)


@functools.cache
def cjk_family_available() -> bool:
    result = _run(["fc-list", CJK_FAMILY, "family"])
    return bool(result and result.returncode == 0 and result.stdout.strip())


def _scale(scale: float | None) -> float:
    value = output_scale() if scale is None else float(scale)
    if not math.isfinite(value) or not .5 <= value <= 4:
        raise ValueError("Output scale must be 0.5–4 / 输出缩放须为 0.5–4")
    return round(value, 4)


# ─────────────────────────────── tokens ───────────────────────────────

def _settings(settings: dict | None) -> dict:
    return appearance.validate_settings(appearance.load_settings() if settings is None else settings)


def tokens(settings: dict | None = None) -> dict:
    """Resolved spec-§1 tokens for the panel (all opaque ``#rrggbb``) plus fonts."""
    values = _settings(settings)
    mode = values["color_mode"]
    dark = mode == "dark"
    context = appearance._render_context(values)
    palette, roles = context["p"], context["r"]
    paper = roles["surface_container_highest"]                     # L3: popovers, menus, IME
    ink = _contrast_mix(roles["on_surface"], "#ffffff" if dark else "#000000", paper, 7.0)
    ink2 = _contrast_mix(roles["on_surface_variant"], ink, paper, 7.0)
    ink3 = _contrast_mix(_mix(paper, palette["muted"], .5), palette["muted"], paper, 4.6)
    ink3 = _contrast_mix(ink3, ink, paper, 4.6)
    teal = roles["primary"]
    on_teal = _contrast_mix(roles["on_primary"], "#000000" if dark else "#ffffff", teal, 7.0)
    wash = _contrast_mix(roles["primary_container"], paper, ink, 7.0)  # selection; ink stays AAA
    family, size = values["font"], values["font_size"]
    ime_family = CJK_FAMILY if family == appearance.DEFAULTS["font"] and cjk_family_available() else family
    return {
        "mode": mode,
        "preset": values["preset"],
        "paper": paper,
        "ink": ink,
        "ink2": ink2,
        "ink3": ink3,
        "hair": _composite(ink, .10 if dark else .12, paper),
        "hair_strong": _composite(ink, .26, paper),
        "teal": teal,
        "on_teal": on_teal,
        "teal_wash": wash,
        "teal_bar": _contrast_mix(teal, ink, wash, 3.0),            # WCAG 1.4.11 non-text 3:1
        "crimson": _contrast_mix(roles["secondary"], ink, paper, 3.0),
        "shadow_opacity": .35 if dark else .14,
        "highlight_label": _contrast_mix(ink2, ink, wash, 7.0),
        "highlight_comment": _contrast_mix(ink3, ink, wash, 4.6),
        # Candidates sit one 2px design step above the UI size for Hanzi legibility
        # (14px UI → 16px → 12pt); Noto Sans CJK SC keeps Hanzi metrics consistent.
        "font": font_scale.pango(ime_family, size + 2),
        "menu_font": f"{family} {font_scale.points(size):g}",
        "tray_font": f"{family} Bold {font_scale.whole_points(size)}",
    }


# ──────────────────────────────── SVG ─────────────────────────────────

def _n(value: float) -> str:
    text = f"{value:.4f}".rstrip("0").rstrip(".")
    return "0" if text in ("", "-0") else text


def _device(logical: float, scale: float) -> float:
    """A length rounded to whole device pixels (≥ 1), expressed in logical px."""
    return max(1, math.floor(logical * scale + .5)) / scale


def _svg(width: int, height: int, body: str) -> bytes:
    return ('<?xml version="1.0" encoding="UTF-8"?>\n'
            f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" '
            f'viewBox="0 0 {width} {height}">\n{body}</svg>\n').encode()


def _round_rect(x0: float, y0: float, x1: float, y1: float, radius: float) -> str:
    r = max(0.0, min(radius, (x1 - x0) / 2, (y1 - y0) / 2))
    if r == 0:
        return f"M{_n(x0)} {_n(y0)}H{_n(x1)}V{_n(y1)}H{_n(x0)}Z"
    return (f"M{_n(x0 + r)} {_n(y0)}H{_n(x1 - r)}A{_n(r)} {_n(r)} 0 0 1 {_n(x1)} {_n(y0 + r)}"
            f"V{_n(y1 - r)}A{_n(r)} {_n(r)} 0 0 1 {_n(x1 - r)} {_n(y1)}"
            f"H{_n(x0 + r)}A{_n(r)} {_n(r)} 0 0 1 {_n(x0)} {_n(y1 - r)}"
            f"V{_n(y0 + r)}A{_n(r)} {_n(r)} 0 0 1 {_n(x0 + r)} {_n(y0)}Z")


def _filled_shadow(x0: float, y0: float, x1: float, y1: float, radius: float,
                   rings: int, offset: float, opacity: float) -> str:
    """Gap-free concentric filled vector shadow (no raster blur filter)."""
    layers = []
    previous = 0.0
    for step in range(rings, 0, -1):
        d = float(step)
        t = 1.0 - (step - .5) / rings
        target = opacity * (t ** 2.2)
        alpha = max(0.0, (target - previous) / max(1e-6, 1.0 - previous))
        previous = target
        layers.append(f'  <path d="{_round_rect(x0 - d, y0 - d + offset, x1 + d, y1 + d + offset, radius + d)}"'
                      f' fill="#000000" fill-opacity="{_n(alpha)}"/>\n')
    return "".join(layers)


def _panel_svg(t: dict, scale: float) -> bytes:
    """Opaque L3 paper, 1-device-px hair-strong frame, 2px crimson left spine, one soft shadow.

    Nine-slice safety: everything crossing a stretched edge tile is uniform along
    the stretch axis; the rounded corners live entirely inside fixed corner tiles.
    """
    width, height = PANEL_SIZE
    x0, y0, x1, y1 = SHADOW, SHADOW, width - SHADOW, height - SHADOW
    hair = _device(1, scale)
    spine = _device(2, scale)
    body = (
        _filled_shadow(x0, y0, x1, y1, RADIUS, SHADOW_RINGS, SHADOW_OFFSET, t["shadow_opacity"])
        + f'  <clipPath id="paper"><path d="{_round_rect(x0, y0, x1, y1, RADIUS)}"/></clipPath>\n'
        + f'  <path d="{_round_rect(x0, y0, x1, y1, RADIUS)}" fill="{t["paper"]}"/>\n'
        + f'  <path d="{_round_rect(x0 + hair / 2, y0 + hair / 2, x1 - hair / 2, y1 - hair / 2, RADIUS - hair / 2)}"'
          f' fill="none" stroke="{t["hair_strong"]}" stroke-width="{_n(hair)}"/>\n'
        + f'  <rect clip-path="url(#paper)" x="{x0}" y="{y0}" width="{_n(spine)}" height="{y1 - y0}" fill="{t["crimson"]}"/>\n'
    )
    return _svg(width, height, body)


def _highlight_svg(t: dict, scale: float, bar: bool) -> bytes:
    """Teal-wash r3 selection; candidates add the 2px accent bottom indicator."""
    width, height = HIGHLIGHT_SIZE
    body = (f'  <clipPath id="wash"><path d="{_round_rect(0, 0, width, height, HIGHLIGHT_RADIUS)}"/></clipPath>\n'
            f'  <path d="{_round_rect(0, 0, width, height, HIGHLIGHT_RADIUS)}" fill="{t["teal_wash"]}"/>\n')
    if bar:
        margin = HIGHLIGHT_SLICE["Bottom"]
        tile_device = math.ceil(margin * scale)
        bar_device = max(2, math.floor(2 * scale))
        thickness = bar_device * margin / tile_device
        body += (f'  <rect clip-path="url(#wash)" x="0" y="{_n(height - thickness)}" width="{width}" '
                 f'height="{_n(thickness)}" fill="{t["teal_bar"]}"/>\n')
    return _svg(width, height, body)


def _stroke_svg(color: str, path: str, size: tuple[int, int]) -> bytes:
    return _svg(*size, f'  <path d="{path}" fill="none" stroke="{color}" stroke-width="1.5" '
                       f'stroke-linecap="round" stroke-linejoin="round"/>\n')


def _section(name: str, values: dict) -> str:
    return f"[{name}]\n" + "".join(f"{key}={value}\n" for key, value in values.items()) + "\n"


def _theme_conf(t: dict, settings: dict, scale: float) -> str:
    preset = appearance.PRESETS[settings["preset"]]
    is_miku = settings["preset"].startswith("miku_")
    raw_label = preset["label"]
    label_en = preset.get("label_en") or raw_label.split(" · ")[0]
    label_zh = preset.get("label_zh") or raw_label.split(" · ")[-1]
    for suffix in (" (Dark)", " (Light)"):
        if label_en.endswith(suffix):
            label_en = label_en[:-len(suffix)]
            break
    for suffix in ("（深色）", "（浅色）"):
        if label_zh.endswith(suffix):
            label_zh = label_zh[:-len(suffix)]
            break
    mode_zh = "深色" if t["mode"] == "dark" else "浅色"
    name_en = "Selandia Miku" if is_miku else "Selandia Sync"
    name_zh = "Selandia 初音配色" if is_miku else "Selandia 同步配色"
    zero = {"Left": 0, "Right": 0, "Top": 0, "Bottom": 0}
    sections = [
        ("Metadata", {
            "Name": name_en,
            "Name[zh_CN]": name_zh,
            "Version": 1,
            "Author": "Selandia Niri",
            "Description": f"Selandia Fcitx5 theme · {label_en} ({t['mode']}, {scale:g}x)",
            "Description[zh_CN]": f"Selandia 同步输入法主题 · {label_zh}（{mode_zh}，{scale:g}x）",
            "ScaleWithDPI": "True",
        }),
        ("InputPanel", {
            "NormalColor": t["ink"],
            "HighlightCandidateColor": t["ink"],
            "HighlightColor": t["on_teal"],
            "HighlightBackgroundColor": t["teal"],
            "LabelTextSizeFactor": 100,
            "CommentTextSizeFactor": 75,
            "EnableBlur": "False",
            "FullWidthHighlight": "False",
            "PageButtonAlignment": "Last Candidate",
        }),
        # Fcitx5 >= 5.1 Option<std::optional<Color>> unmarshalls from a child [Section]/Value key.
        ("InputPanel/CandidateLabelColor", {"Value": t["ink2"]}),
        ("InputPanel/HighlightCandidateLabelColor", {"Value": t["highlight_label"]}),
        ("InputPanel/CandidateCommentColor", {"Value": t["ink3"]}),
        ("InputPanel/HighlightCandidateCommentColor", {"Value": t["highlight_comment"]}),
        ("InputPanel/Background", {"Image": "panel.svg", "Color": t["paper"],
                                   "BorderColor": t["hair_strong"], "BorderWidth": 1}),
        ("InputPanel/Background/Margin", SLICE),
        ("InputPanel/Highlight", {"Image": "highlight.svg", "Color": t["teal_wash"]}),
        ("InputPanel/Highlight/Margin", HIGHLIGHT_SLICE),
        ("InputPanel/Highlight/HighlightClickMargin", zero),
        ("InputPanel/ContentMargin", CONTENT_MARGIN),
        ("InputPanel/TextMargin", TEXT_MARGIN),
        ("InputPanel/ShadowMargin", SHADOW_MARGIN),
        ("InputPanel/PrevPage", {"Image": "prev.svg"}),
        ("InputPanel/PrevPage/ClickMargin", PAGE_CLICK_MARGIN),
        ("InputPanel/NextPage", {"Image": "next.svg"}),
        ("InputPanel/NextPage/ClickMargin", PAGE_CLICK_MARGIN),
        ("Menu", {"NormalColor": t["ink"], "HighlightCandidateColor": t["ink"], "Spacing": 0}),
        ("Menu/Background", {"Image": "panel.svg", "Color": t["paper"],
                             "BorderColor": t["hair_strong"], "BorderWidth": 1}),
        ("Menu/Background/Margin", SLICE),
        ("Menu/ContentMargin", MENU_CONTENT_MARGIN),
        ("Menu/Highlight", {"Image": "menu-highlight.svg", "Color": t["teal_wash"]}),
        ("Menu/Highlight/Margin", HIGHLIGHT_SLICE),
        ("Menu/Separator", {"Color": t["hair"]}),
        ("Menu/CheckBox", {"Image": "check.svg"}),
        ("Menu/SubMenu", {"Image": "arrow.svg"}),
        ("Menu/TextMargin", TEXT_MARGIN),
    ]
    return ("# Selandia Niri · generated by niri/shell/fcitx5_theme.py — re-run apply-saved instead of editing.\n\n"
            + "".join(_section(name, values) for name, values in sections))


def render_theme(settings: dict | None = None, *, scale: float = 1.0) -> dict[str, bytes]:
    """All theme files (``theme.conf`` + SVG artwork) for *settings* at output *scale*."""
    values = _settings(settings)
    scale = _scale(scale)
    t = tokens(values)
    w, h = PAGE_BUTTON_SIZE
    cx, cy = w / 2, h / 2
    files = {
        "theme.conf": _theme_conf(t, values, scale).encode(),
        "panel.svg": _panel_svg(t, scale),
        "highlight.svg": _highlight_svg(t, scale, bar=True),
        "menu-highlight.svg": _highlight_svg(t, scale, bar=False),
        "prev.svg": _stroke_svg(t["ink2"], f"M{_n(cx + 2)} {_n(cy - 4)}L{_n(cx - 2)} {_n(cy)}L{_n(cx + 2)} {_n(cy + 4)}", (w, h)),
        "next.svg": _stroke_svg(t["ink2"], f"M{_n(cx - 2)} {_n(cy - 4)}L{_n(cx + 2)} {_n(cy)}L{_n(cx - 2)} {_n(cy + 4)}", (w, h)),
        "arrow.svg": _stroke_svg(t["ink2"], "M3 3L6 6.5L3 10", (9, 13)),
        "check.svg": _stroke_svg(t["ink2"], "M7 12.5L10.5 16L17 8.5", (24, 24)),
    }
    assert tuple(files) == THEME_FILES
    return files


# ─────────────────────────── classicui.conf ───────────────────────────

def _quote(value: str) -> str:
    if value and not any(char in value for char in ' "\\\t'):
        return value
    return '"' + value.replace("\\", "\\\\").replace('"', '\\"') + '"'


def managed_values(settings: dict | None = None) -> dict[str, str]:
    t = tokens(settings)
    return {
        "Theme": THEME_NAME,
        "DarkTheme": THEME_NAME,
        "UseDarkTheme": "False",
        "UseAccentColor": "False",
        "PerScreenDPI": "True",
        "EnableFractionalScale": "True",
        "UseInputMethodLanguageToDisplayText": "True",
        "PreferTextIcon": "False",
        "Font": _quote(t["font"]),
        "MenuFont": _quote(t["menu_font"]),
        "TrayFont": _quote(t["tray_font"]),
    }


# Seeded only while the user has never chosen a value themselves.
DEFAULT_ONLY = {"Vertical Candidate List": "False"}


def _top_level(source: str) -> list[tuple[int, str]]:
    """(line index, key) for top-level ``key=value`` lines before any [section]."""
    found = []
    for index, line in enumerate(source.splitlines()):
        stripped = line.strip()
        if stripped.startswith("[") and stripped.endswith("]"):
            break
        if "=" in line and not stripped.startswith(("#", ";")):
            found.append((index, line.split("=", 1)[0].strip()))
    return found


def read_value(source: str, key: str) -> str | None:
    lines = source.splitlines()
    for index, name in _top_level(source):
        if name == key:
            return lines[index].split("=", 1)[1].strip()
    return None


def set_value(source: str, key: str, value: str | None) -> str:
    """Set/remove one top-level key, de-duplicating it and keeping every other byte."""
    lines = source.splitlines(keepends=True)
    hits = [index for index, name in _top_level(source) if name == key]
    replacement = f"{key}={value}\n" if value is not None else ""
    if hits:
        lines[hits[0]] = replacement
        for index in reversed(hits[1:]):
            del lines[index]
        return "".join(lines)
    if value is None:
        return source
    insert = len(lines)
    for index, line in enumerate(lines):
        stripped = line.strip()
        if stripped.startswith("[") and stripped.endswith("]"):
            insert = index
            break
    if insert and not lines[insert - 1].endswith("\n"):
        lines[insert - 1] += "\n"
    lines.insert(insert, replacement)
    return "".join(lines)


def _meaningful(source: str) -> bool:
    return any(line.strip() and not line.strip().startswith(("#", ";")) for line in source.splitlines())


# ───────────────────────────── journal ────────────────────────────────

def _valid_theme_filename(name: object) -> bool:
    return isinstance(name, str) and name in THEME_FILES


def _load_journal(state: Path) -> dict | None:
    raw = _read_regular(state)
    if raw is None:
        return None
    try:
        journal = json.loads(raw)
    except ValueError as error:
        raise OSError(f"Corrupt Fcitx5 theme journal / 输入法主题日志损坏: {state}") from error
    if not isinstance(journal, dict) or journal.get("version") != STATE_VERSION:
        raise OSError(f"Unsupported Fcitx5 theme journal / 输入法主题日志版本不支持: {state}")
    classicui = journal.get("classicui")
    theme_dir = journal.get("theme_dir")
    if (not isinstance(classicui, dict) or not isinstance(classicui.get("path"), str)
            or not isinstance(classicui.get("keys"), dict)
            or not isinstance(theme_dir, dict) or not isinstance(theme_dir.get("path"), str)
            or not isinstance(theme_dir.get("files"), dict)):
        raise OSError(f"Malformed Fcitx5 theme journal / 输入法主题日志结构无效: {state}")
    for key, rec in classicui["keys"].items():
        if (not isinstance(key, str) or not isinstance(rec, dict)
                or "before" not in rec or "applied" not in rec
                or not isinstance(rec["before"], (str, type(None)))
                or not isinstance(rec["applied"], str)
                or ("pending_applied" in rec and not isinstance(rec["pending_applied"], (str, type(None))))):
            raise OSError(f"Malformed Fcitx5 classicui journal entry / 输入法配置日志条目无效: {state}")
    for name, digest in theme_dir["files"].items():
        if not _valid_theme_filename(name) or not isinstance(digest, str):
            raise OSError(f"Invalid Fcitx5 theme file entry in journal / 日志含非法主题文件名: {name!r}")
    return journal


def _save_journal(state: Path, journal: dict) -> None:
    _atomic_write(state, (json.dumps(journal, ensure_ascii=False, indent=2) + "\n").encode(), 0o600)


# ───────────────────────────── reload ─────────────────────────────────

def reload_fcitx() -> str:
    """Ask a *running* Fcitx5 to reload classicui + theme files; never starts or restarts it."""
    reloaders = (
        ["busctl", "--user", "call", "org.fcitx.Fcitx5", "/controller",
         "org.fcitx.Fcitx.Controller1", "ReloadAddonConfig", "s", "classicui"],
        ["gdbus", "call", "--session", "--dest", "org.fcitx.Fcitx5",
         "--object-path", "/controller",
         "--method", "org.fcitx.Fcitx.Controller1.ReloadAddonConfig", "classicui"],
        ["fcitx5-remote", "-r"],
    )
    available = [command for command in reloaders if shutil.which(command[0])]
    if not available:
        return "unavailable"
    running = _run(["pgrep", "-u", str(os.getuid()), "-x", "fcitx5"])
    if not running or running.returncode != 0:
        return "not-running"
    for command in available:
        result = _run(command)
        if result and result.returncode == 0:
            return "reloaded"
    return "failed"


# ───────────────────────────── public API ─────────────────────────────

def apply(settings: dict | None = None, *, config_home: Path | None = None, data_home: Path | None = None,
          state_path: Path | None = None, reload: bool = True, scale: float | None = None) -> dict:
    """Generate ``selandia-miku`` and select it in ``classicui.conf`` (journaled, reversible).

    *settings* defaults to the saved appearance; *scale* defaults to the largest niri
    output scale so hairlines land on whole device pixels.
    """
    values = _settings(settings)
    scale = _scale(scale)
    config_home, data_home, classicui, theme_dir, state = _paths(config_home, data_home, state_path)
    files = render_theme(values, scale=scale)
    _refuse_symlinks(classicui, config_home)
    _refuse_symlinks(theme_dir, data_home)
    with _lock(state):
        previous_journal_raw = _read_regular(state)
        journal = _load_journal(state) or {
            "version": STATE_VERSION, "theme": THEME_NAME,
            "classicui": {"path": str(classicui), "created": not classicui.exists(), "keys": {}},
            "theme_dir": {"path": str(theme_dir), "created": not theme_dir.exists(), "files": {}},
        }
        if (journal["classicui"]["path"], journal["theme_dir"]["path"]) != (str(classicui), str(theme_dir)):
            raise OSError("Journal belongs to other Fcitx5 paths; restore it first / 日志属于其他路径，请先恢复")
        journal = deepcopy(journal)

        raw = _read_regular(classicui)
        source = raw.decode("utf-8") if raw is not None else ""
        classicui_mode = stat.S_IMODE(classicui.stat().st_mode) if raw is not None else 0o600
        records = journal["classicui"]["keys"]
        wanted = managed_values(values)
        for key, value in DEFAULT_ONLY.items():
            current = read_value(source, key)
            rec = records.get(key)
            owned = rec is not None and (current == rec["applied"] or
                                         "pending_applied" in rec and current == rec["pending_applied"])
            if current is None or owned:
                wanted[key] = value
        pending_currents: dict[str, str | None] = {}
        for key, value in wanted.items():
            current = read_value(source, key)
            pending_currents[key] = current
            record = records.get(key)
            owned = record is not None and (current == record["applied"] or
                                            "pending_applied" in record and current == record["pending_applied"])
            if not owned:
                records[key] = {"before": current, "applied": value}   # first apply or user edited since
            else:
                record["applied"] = value
                record.pop("pending_applied", None)
        updated = source
        for key, value in wanted.items():
            updated = set_value(updated, key, value)

        written = journal["theme_dir"]["files"]
        stale = {name: digest for name, digest in written.items() if name not in files}
        written.update({name: _digest(data) for name, data in files.items()})

        # Two-phase journal: save pending state before mutations, rollback on error, then finalize.
        pending = deepcopy(journal)
        for key, prev_val in pending_currents.items():
            pending["classicui"]["keys"][key]["pending_applied"] = prev_val
        pending_files: dict[str, list[str]] = {}
        original_files: dict[Path, tuple[bytes | None, int]] = {}
        for name in (*files, *stale):
            target = theme_dir / name
            old_bytes = _read_regular(target)
            old_mode = stat.S_IMODE(target.stat().st_mode) if old_bytes is not None else 0o644
            original_files[target] = (old_bytes, old_mode)
            if old_bytes is not None:
                pending_files[name] = [_digest(old_bytes)]
        if pending_files:
            pending["theme_dir"]["pending_files"] = pending_files
        _save_journal(state, pending)

        theme_dir_existed = theme_dir.exists()
        changed_files = []
        classicui_written = False
        try:
            _mkdirs(theme_dir, data_home)
            for name, data in files.items():
                target = theme_dir / name
                if original_files[target][0] != data:
                    _atomic_write(target, data, 0o644)
                    changed_files.append(name)
            for name, digest in stale.items():
                target = theme_dir / name
                old = original_files[target][0]
                if old is not None and _digest(old) == digest:
                    target.unlink(missing_ok=True)
                written.pop(name, None)

            changed_keys = [key for key, value in wanted.items() if read_value(source, key) != value]
            if updated != source or raw is None:
                _mkdirs(classicui.parent, config_home)
                _atomic_write(classicui, updated.encode("utf-8"), classicui_mode)
                classicui_written = True
            journal["theme_dir"].pop("pending_files", None)
            _save_journal(state, journal)
        except BaseException:
            rollback_incomplete = False
            if classicui_written:
                try:
                    if raw is None:
                        classicui.unlink(missing_ok=True)
                    else:
                        _atomic_write(classicui, raw, classicui_mode)
                except OSError:
                    rollback_incomplete = True
            for target, (old_bytes, old_mode) in original_files.items():
                try:
                    if old_bytes is None:
                        target.unlink(missing_ok=True)
                    elif _read_regular(target) != old_bytes:
                        _atomic_write(target, old_bytes, old_mode)
                except OSError:
                    rollback_incomplete = True
            if not theme_dir_existed and theme_dir.is_dir():
                try:
                    if not any(theme_dir.iterdir()):
                        theme_dir.rmdir()
                except OSError:
                    pass
            if not rollback_incomplete:
                try:
                    if previous_journal_raw is None:
                        state.unlink(missing_ok=True)
                    else:
                        _atomic_write(state, previous_journal_raw, 0o600)
                except OSError:
                    pass
            raise
    status = reload_fcitx() if reload else "skipped"
    return {"theme": THEME_NAME, "theme_dir": str(theme_dir), "classicui": str(classicui), "state": str(state),
            "files": sorted(files), "changed_files": changed_files, "changed_keys": changed_keys,
            "reload": status, "preset": values["preset"], "mode": values["color_mode"], "scale": scale}


def apply_saved(**options) -> dict:
    return apply(None, **options)


def restore(*, config_home: Path | None = None, data_home: Path | None = None,
            state_path: Path | None = None, reload: bool = True) -> dict:
    """Undo ``apply()``: original classicui keys back, generated theme removed; later user edits kept."""
    config_home, data_home, classicui, theme_dir, state = _paths(config_home, data_home, state_path)
    with _lock(state):
        journal = _load_journal(state)
        if journal is None:
            return {"restored": False, "reason": "not-applied", "skipped": [], "reload": "skipped"}
        if (journal["classicui"]["path"], journal["theme_dir"]["path"]) != (str(classicui), str(theme_dir)):
            raise OSError("Journal belongs to other Fcitx5 paths; pass matching roots / 日志属于其他路径")
        _refuse_symlinks(classicui, config_home)
        _refuse_symlinks(theme_dir, data_home)
        skipped = []

        raw = _read_regular(classicui)
        if raw is not None:
            source = raw.decode("utf-8")
            updated = source
            for key, record in journal["classicui"]["keys"].items():
                current = read_value(updated, key)
                if (current == record["applied"] or
                        "pending_applied" in record and current == record["pending_applied"]):
                    updated = set_value(updated, key, record["before"])
                elif current != record["before"]:
                    skipped.append(f"classicui.conf/{key}")
            if journal["classicui"].get("created") and not _meaningful(updated):
                classicui.unlink()
            elif updated != source:
                _atomic_write(classicui, updated.encode("utf-8"), stat.S_IMODE(classicui.stat().st_mode))

        if theme_dir.is_dir():
            pending_files = journal["theme_dir"].get("pending_files")
            if not isinstance(pending_files, dict):
                pending_files = {}
            for name, digest in journal["theme_dir"]["files"].items():
                if not _valid_theme_filename(name):
                    raise OSError(f"Invalid Fcitx5 theme file entry in journal / 日志含非法主题文件名: {name!r}")
                target = theme_dir / name
                data = _read_regular(target)
                if data is None:
                    continue
                actual = _digest(data)
                allowed_digests = {digest}
                extra = pending_files.get(name)
                if isinstance(extra, list):
                    allowed_digests.update(d for d in extra if isinstance(d, str))
                if actual in allowed_digests:
                    target.unlink()
                else:
                    skipped.append(f"themes/{THEME_NAME}/{name}")
            if journal["theme_dir"].get("created") and not any(theme_dir.iterdir()):
                theme_dir.rmdir()
        state.unlink()
    status = reload_fcitx() if reload else "skipped"
    return {"restored": True, "skipped": skipped, "reload": status,
            "classicui": str(classicui), "theme_dir": str(theme_dir)}


# ─────────────────────────── offline preview ──────────────────────────

def render_preview(output: Path, settings: dict | None = None, *, scale: float = 1.25,
                   candidates: list[tuple[str, str, str]] | None = None,
                   preedit: str = "chu yin wei lai", highlight: int = 0) -> Path:
    """Render the panel the way classicui paints it — librsvg vector nine-slice on a
    device-pixel-snapped grid, Pango text, horizontal list — to a PNG at *scale*."""
    import cairo
    import gi
    gi.require_version("Rsvg", "2.0")
    gi.require_version("Pango", "1.0")
    gi.require_version("PangoCairo", "1.0")
    gi.require_foreign("cairo")
    from gi.repository import Pango, PangoCairo, Rsvg

    values = _settings(settings)
    scale = _scale(scale)
    t = tokens(values)
    files = render_theme(values, scale=scale)
    candidates = candidates or [("1.", "初音未来", ""), ("2.", "初音", "chū yīn"), ("3.", "出音", ""),
                                ("4.", "除音", ""), ("5.", "ミク", "miku")]
    patterns = {}

    def pattern(name):
        if name not in patterns:
            handle = Rsvg.Handle.new_from_data(files[name])
            _ok, w, h = handle.get_intrinsic_size_in_pixels()
            w, h = math.ceil(w), math.ceil(h)
            recording = cairo.RecordingSurface(cairo.CONTENT_COLOR_ALPHA, cairo.Rectangle(0, 0, w, h))
            viewport = Rsvg.Rectangle()
            viewport.x, viewport.y, viewport.width, viewport.height = 0, 0, w, h
            handle.render_document(cairo.Context(recording), viewport)
            patterns[name] = (cairo.SurfacePattern(recording), w, h)
        return patterns[name]

    def snap(value, ceil):
        return (math.ceil(value * scale - 1e-3) if ceil else math.floor(value * scale + 1e-3)) / scale

    def nine(cr, name, margin, x, y, width, height):            # mirrors classicui paintTile()
        source, sw, sh = pattern(name)
        ml, mt, mr, mb = margin["Left"], margin["Top"], margin["Right"], margin["Bottom"]
        gx = [snap(v, i % 2) for i, v in enumerate((x, x + ml, x + width - mr, x + width))]
        gy = [snap(v, i % 2) for i, v in enumerate((y, y + mt, y + height - mb, y + height))]
        sx, sy = (0, ml, sw - mr, sw), (0, mt, sh - mb, sh)
        for iy in range(3):
            for ix in range(3):
                dw, dh = gx[ix + 1] - gx[ix], gy[iy + 1] - gy[iy]
                tw, th = sx[ix + 1] - sx[ix], sy[iy + 1] - sy[iy]
                if min(dw, dh, tw, th) <= 0:
                    continue
                cr.save()
                cr.rectangle(gx[ix], gy[iy], dw, dh)
                cr.clip()
                cr.translate(gx[ix], gy[iy])
                cr.scale(dw / tw, dh / th)
                cr.translate(-sx[ix], -sy[iy])
                cr.set_source(source)
                cr.paint()
                cr.restore()

    def place(cr, name, x, y):
        source, w, h = pattern(name)
        cr.save()
        cr.translate(x, y)
        cr.rectangle(0, 0, w, h)
        cr.clip()
        cr.set_source(source)
        cr.paint()
        cr.restore()

    def rgb(color):
        return tuple(int(color[i:i + 2], 16) / 255 for i in (1, 3, 5))

    font = Pango.FontDescription.from_string(t["font"])
    probe = cairo.Context(cairo.ImageSurface(cairo.FORMAT_ARGB32, 1, 1))

    def layout(cr, text, factor=100):
        item = PangoCairo.create_layout(cr)
        desc = font.copy()
        desc.set_size(int(font.get_size() * factor / 100))
        item.set_font_description(desc)
        item.set_text(text, -1)
        return item

    metrics = PangoCairo.create_context(probe).get_metrics(font, Pango.Language.from_string("zh-cn"))
    font_height = math.ceil(Pango.units_to_double(metrics.get_ascent() + metrics.get_descent()))
    tm, cm, hm = TEXT_MARGIN, CONTENT_MARGIN, HIGHLIGHT_SLICE
    parts = []
    for label, text, comment in candidates:
        row = [(label, "label", 100), (text, "text", 100)]
        if comment:
            row.append((" " + comment, "comment", 75))
        parts.append([(piece, kind, factor, layout(probe, piece, factor).get_pixel_size()[0])
                      for piece, kind, factor in row])
    widths = [sum(item[3] for item in row) for row in parts]
    row_height = font_height + tm["Top"] + tm["Bottom"]
    upper = layout(probe, preedit).get_pixel_size()[0] + tm["Left"] + tm["Right"]
    lower = sum(w + tm["Left"] + tm["Right"] for w in widths) + 2 * PAGE_BUTTON_SIZE[0]
    width = cm["Left"] + max(upper, lower) + cm["Right"]
    height = cm["Top"] + 2 * row_height + cm["Bottom"]
    pad = 16
    canvas_w, canvas_h = width + 2 * pad, height + 2 * pad
    surface = cairo.ImageSurface(cairo.FORMAT_ARGB32, math.ceil(canvas_w * scale), math.ceil(canvas_h * scale))
    surface.set_device_scale(scale, scale)
    cr = cairo.Context(surface)
    cr.set_source_rgb(*rgb(appearance.semantic_roles(appearance.palette(values), values["color_mode"])["surface"]))
    cr.paint()
    cr.translate(pad, pad)
    nine(cr, "panel.svg", SLICE, 0, 0, width, height)

    def draw(text, x, y, color, factor=100):
        item = layout(cr, text, factor)
        cr.set_source_rgb(*rgb(color))
        cr.move_to(x, y + (font_height - item.get_pixel_size()[1]) / 2)
        PangoCairo.show_layout(cr, item)

    top = cm["Top"] + tm["Top"]
    left = cm["Left"] + tm["Left"]
    split = preedit.rfind(" ") + 1                            # last syllable = active segment
    head = layout(cr, preedit[:split]).get_pixel_size()[0]
    whole = layout(cr, preedit).get_pixel_size()[0]
    cr.set_source_rgb(*rgb(t["teal"]))
    cr.rectangle(left + head, top, whole - head, font_height)
    cr.fill()
    draw(preedit[:split], left, top, t["ink"])
    draw(preedit[split:], left + head, top, t["on_teal"])
    cr.set_source_rgb(*rgb(t["ink"]))
    cr.set_line_width(2)
    cr.move_to(left + whole + 1, top)
    cr.line_to(left + whole + 1, top + font_height)
    cr.stroke()
    x, y = cm["Left"], cm["Top"] + row_height + tm["Top"]
    for index, row in enumerate(parts):
        inner = x + tm["Left"]
        selected = index == highlight
        if selected:
            nine(cr, "highlight.svg", hm, inner - hm["Left"], y - hm["Top"],
                 widths[index] + hm["Left"] + hm["Right"], font_height + hm["Top"] + hm["Bottom"])
        cursor = inner
        for piece, kind, factor, piece_width in row:
            color = {"label": t["highlight_label" if selected else "ink2"],
                     "text": t["ink"],
                     "comment": t["highlight_comment" if selected else "ink3"]}[kind]
            draw(piece, cursor, y, color, factor)
            cursor += piece_width
        x += widths[index] + tm["Left"] + tm["Right"]
    button_y = y + (font_height - PAGE_BUTTON_SIZE[1]) / 2
    cr.push_group()
    place(cr, "prev.svg", x, button_y)
    cr.pop_group_to_source()
    cr.paint_with_alpha(.3)                                   # first page: prev disabled, as classicui
    place(cr, "next.svg", x + PAGE_BUTTON_SIZE[0], button_y)
    output = Path(output)
    output.parent.mkdir(parents=True, exist_ok=True)
    surface.write_to_png(str(output))
    return output


# ─────────────────────────────── CLI ──────────────────────────────────

USAGE = "Usage: fcitx5_theme.py apply-saved | restore | preview OUT.png [SCALE]"


def main(argv: list[str] | None = None) -> int:
    args = sys.argv[1:] if argv is None else list(argv)
    try:
        if args == ["apply-saved"]:
            result = apply_saved()
            print(f"Fcitx5 theme applied ({result['preset']}, {result['mode']}, {result['scale']:g}x, "
                  f"reload: {result['reload']}) · 已应用输入法主题")
            return 0
        if args == ["restore"]:
            result = restore()
            note = f"; kept user edits: {', '.join(result['skipped'])}" if result["skipped"] else ""
            print(("Fcitx5 theme restored" if result["restored"] else "Fcitx5 theme was not applied")
                  + f"{note} · 已恢复输入法主题")
            return 0
        if len(args) in (2, 3) and args[0] == "preview":
            print(render_preview(Path(args[1]), scale=float(args[2]) if len(args) == 3 else 1.25))
            return 0
    except (OSError, ValueError, TypeError, KeyError) as error:
        print(f"Fcitx5 theme failed · 输入法主题失败: {error}", file=sys.stderr)
        return 1
    print(USAGE, file=sys.stderr)
    return 2


if __name__ == "__main__":
    raise SystemExit(main())
