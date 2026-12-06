"""Selandia Niri theme palettes, semantic color roles, and WCAG AAA contrast engine."""
from __future__ import annotations

import colorsys
from functools import lru_cache
import math
from pathlib import Path
import re
import unicodedata

from i18n import tr, tr_legacy

BASE = Path(__file__).resolve().parent.parent
_SEED_HEX_RE = re.compile(r"#[0-9a-fA-F]{6}")
_LINEAR_LUT = tuple(
    (i / 255) / 12.92 if (i / 255) <= .04045 else (((i / 255) + .055) / 1.055) ** 2.4
    for i in range(256)
)

PRESETS = {
    "glacier": {"label_en": "Glacier", "label_zh": "冰川蓝", "label": "Glacier", "background": "#090d16", "surface": "#111827",
                "surface_raised": "#192338", "surface_sunken": "#060910",
                "ink": "#f1f6ff", "muted": "#9ab0cc", "faint": "#3b4c66",
                "accent": "#5ee7ff", "secondary": "#a78bfa", "accent_hover": "#80efff", "on_accent": "#04131c",
                "border": "#6482a8", "border_subtle": "rgba(241, 246, 255, 0.08)",
                "success": "#34d399", "warning": "#fbbf24", "error": "#fb7185", "danger": "#fb7185"},
    "violet": {"label_en": "Violet", "label_zh": "暮紫", "label": "Violet", "background": "#130d24", "surface": "#201738",
               "surface_raised": "#2d214d", "surface_sunken": "#0c0818",
               "ink": "#f7f0ff", "muted": "#baa6d4", "faint": "#5a4678",
               "accent": "#c084fc", "secondary": "#f472b6", "accent_hover": "#d8b4fe", "on_accent": "#160a26",
               "border": "#a78bcc", "border_subtle": "rgba(247, 240, 255, 0.08)",
               "success": "#5eead4", "warning": "#fcd34d", "error": "#fda4af", "danger": "#fda4af"},
    "graphite": {"label_en": "Graphite", "label_zh": "石墨金", "label": "Graphite", "background": "#131418", "surface": "#1f2128",
                 "surface_raised": "#2b2e37", "surface_sunken": "#0c0d10",
                 "ink": "#f5f3ed", "muted": "#b4b1a8", "faint": "#57595f",
                 "accent": "#f5cb7a", "secondary": "#5eead4", "accent_hover": "#fadba0", "on_accent": "#1a1406",
                 "border": "#9e988c", "border_subtle": "rgba(245, 243, 237, 0.08)",
                 "success": "#6ee7b7", "warning": "#fbbf24", "error": "#fca5a5", "danger": "#fca5a5"},
}

LIGHT_PRESETS = {
    "glacier": {"background": "#eef4fc", "surface": "#ffffff",
                "surface_raised": "#e3edf9", "surface_sunken": "#dde7f5",
                "ink": "#0f172a", "muted": "#4b5d73", "faint": "#c2d0e3",
                "accent": "#0284c7", "secondary": "#6366f1", "accent_hover": "#0369a1", "on_accent": "#ffffff",
                "border": "#9cb4d1", "border_subtle": "rgba(15, 23, 42, 0.07)",
                "success": "#0d8456", "warning": "#b45309", "error": "#e11d48", "danger": "#e11d48"},
    "violet": {"background": "#f4effd", "surface": "#ffffff",
               "surface_raised": "#eae1fb", "surface_sunken": "#e4d8f8",
               "ink": "#251838", "muted": "#675382", "faint": "#cabbe0",
               "accent": "#7c3aed", "secondary": "#db2777", "accent_hover": "#6d28d9", "on_accent": "#ffffff",
               "border": "#a48bc9", "border_subtle": "rgba(37, 24, 56, 0.07)",
               "success": "#0f766e", "warning": "#a16207", "error": "#be123c", "danger": "#be123c"},
    "graphite": {"background": "#f3f2ee", "surface": "#ffffff",
                 "surface_raised": "#e9e7e0", "surface_sunken": "#e2dfd7",
                 "ink": "#222420", "muted": "#5d6058", "faint": "#c5c5bc",
                 "accent": "#9a6715", "secondary": "#0f766e", "accent_hover": "#7c5210", "on_accent": "#ffffff",
                 "border": "#9e9c92", "border_subtle": "rgba(34, 36, 32, 0.07)",
                 "success": "#15803d", "warning": "#a16207", "error": "#b91c1c", "danger": "#b91c1c"},
}

for _name, _len, _lzh, _dbg, _dsurf, _draised, _dsunken, _dborder, _dink, _dmuted, _lbg, _lsurf, _lraised, _acc, _sec, _lacc, _lsec in (
    ("aurora", "Aurora", "极光绿", "#101e24", "#182d35", "#223d48", "#0b151a", "#5f96a3", "#eaf5f7", "#b5d1d8", "#eaf4f3", "#f6fbfa", "#dcece9", "#5eead4", "#60a5fa", "#0d7a69", "#2563eb"),
    ("ocean", "Ocean", "深海蓝", "#101b2d", "#182843", "#22385c", "#0b1320", "#6489bb", "#ecf3fc", "#b7cae2", "#ebf2fb", "#f7faff", "#dce8f8", "#38bdf8", "#2dd4bf", "#0369a1", "#0e7490"),
    ("rose", "Rose", "蔷薇粉", "#231620", "#33202f", "#452d40", "#180f16", "#b27ba6", "#f5eaf0", "#cfb5c4", "#f8edf2", "#fdf7fa", "#f1dde6", "#fda4af", "#d8b4fe", "#be185d", "#7e22ce"),
    ("amber", "Amber", "琥珀棕", "#211912", "#31251b", "#423325", "#17110c", "#b0906c", "#f5ede2", "#cebeaa", "#f7f0e4", "#fcf8f1", "#efe3cf", "#fcd34d", "#fb923c", "#b45309", "#c2410c"),
    ("forest", "Forest", "森林绿", "#142019", "#1e3025", "#294032", "#0e1712", "#6e9b80", "#ebf4ee", "#b4ccb9", "#edf5ee", "#f7fbf7", "#deeadd", "#6ee7b7", "#bef264", "#15803d", "#65a30d"),
    ("pearl", "Pearl", "珍珠灰", "#191d2a", "#252b3e", "#323b52", "#12151f", "#8491b5", "#f0f2fa", "#bfc6dc", "#f1f3fa", "#fafbfe", "#e4e8f6", "#93c5fd", "#f0abfc", "#3b5bdb", "#9c36b5"),
):
    PRESETS[_name] = {**PRESETS["glacier"], "label_en": _len, "label_zh": _lzh, "label": _len, "background": _dbg,
                      "surface": _dsurf, "surface_raised": _draised, "surface_sunken": _dsunken,
                      "ink": _dink, "muted": _dmuted, "border": _dborder,
                      "accent": _acc, "secondary": _sec, "accent_hover": _sec}
    LIGHT_PRESETS[_name] = {**LIGHT_PRESETS["glacier"], "background": _lbg, "surface": _lsurf,
                            "surface_raised": _lraised, "surface_sunken": _lraised,
                            "accent": _lacc, "secondary": _lsec, "accent_hover": _lsec}

# Curated Miku and pastel theme presets (first-class defaults)
ANIME_PRESETS = {
    "miku_blueprint": (
        ("Miku Teal (Dark)", "初音青（深色）"),
        # Dark slate surface + #39C5BB teal accent + #FF4D97 secondary accent
        {"background": "#0e1418", "surface": "#141d23", "surface_raised": "#1c2932", "surface_sunken": "#080c0f",
         "ink": "#edf8f8", "muted": "#a2c5ca", "faint": "#3e5760", "accent": "#39c5bb", "secondary": "#ff4d97",
         "accent_hover": "#5ce1e6", "on_accent": "#061617", "border": "#58a8a4",
         "border_subtle": "rgba(237, 248, 248, 0.10)", "success": "#4adeb2", "warning": "#ffd166",
         "error": "#ff6b8b", "danger": "#ff6b8b"},
        # Light slate surface paired with deep teal accent
        {"background": "#f3f7f8", "surface": "#ffffff", "surface_raised": "#e3eff0", "surface_sunken": "#e9f2f3",
         "ink": "#122026", "muted": "#3d5862", "faint": "#b8d0d4", "accent": "#085f5a", "secondary": "#c8186d",
         "accent_hover": "#064c48", "on_accent": "#ffffff", "border": "#6ba8a8",
         "border_subtle": "rgba(18, 32, 38, 0.08)", "success": "#0a6e51", "warning": "#9a5b00",
         "error": "#be123c", "danger": "#be123c"},
    ),
    "miku_cyber": (
        ("Miku Neon (Dark)", "初音霓虹（深色）"),
        {"background": "#0b1015", "surface": "#121a22", "surface_raised": "#1a2631", "surface_sunken": "#06090c",
         "ink": "#eef8fc", "muted": "#9ec2d1", "faint": "#3c5263", "accent": "#5ce1e6", "secondary": "#ff3e8b",
         "accent_hover": "#8cf0f5", "on_accent": "#05141a", "border": "#5da5b5",
         "border_subtle": "rgba(238, 248, 252, 0.10)", "success": "#4ce6be", "warning": "#ffd670",
         "error": "#ff6b8a", "danger": "#ff6b8a"},
        {"background": "#eff6f9", "surface": "#ffffff", "surface_raised": "#deedf2", "surface_sunken": "#e6f1f5",
         "ink": "#0f1e29", "muted": "#385263", "faint": "#b5cdd9", "accent": "#085e73", "secondary": "#c41567",
         "accent_hover": "#064b5c", "on_accent": "#ffffff", "border": "#6c9eb0",
         "border_subtle": "rgba(15, 30, 41, 0.08)", "success": "#0b7054", "warning": "#9a5b00",
         "error": "#b8143b", "danger": "#b8143b"},
    ),
    "miku_snow": (
        ("Snow Miku (Light)", "雪初音（浅色）"),
        {"background": "#0f1824", "surface": "#162334", "surface_raised": "#1f3148", "surface_sunken": "#09101a",
         "ink": "#eef6ff", "muted": "#b2cde6", "faint": "#445f7d", "accent": "#7dd3fc", "secondary": "#6ee7e0",
         "accent_hover": "#bae6fd", "on_accent": "#071a2b", "border": "#6f9ec9",
         "border_subtle": "rgba(238, 246, 255, 0.10)", "success": "#6ee7b7", "warning": "#ffd878",
         "error": "#ff8aa0", "danger": "#ff8aa0"},
        {"background": "#eef5fb", "surface": "#fafdff", "surface_raised": "#dcebf8", "surface_sunken": "#e5f0fa",
         "ink": "#0e1f33", "muted": "#364f6b", "faint": "#b8cfe6", "accent": "#095a9c", "secondary": "#0c6e78",
         "accent_hover": "#07477d", "on_accent": "#ffffff", "border": "#7fa5c9",
         "border_subtle": "rgba(14, 31, 51, 0.08)", "success": "#0b7a4b", "warning": "#9a5b00",
         "error": "#b8143b", "danger": "#b8143b"},
    ),
    "miku_sakura": (
        ("Sakura Miku (Dark)", "樱初音（深色）"),
        {"background": "#1d141a", "surface": "#281c24", "surface_raised": "#372632", "surface_sunken": "#130c11",
         "ink": "#faf0f4", "muted": "#dbc2ce", "faint": "#634857", "accent": "#ff8cb8", "secondary": "#5ce1d6",
         "accent_hover": "#ffb0cf", "on_accent": "#2d0919", "border": "#c484a1",
         "border_subtle": "rgba(250, 240, 244, 0.10)", "success": "#6be6c0", "warning": "#ffd479",
         "error": "#ff8599", "danger": "#ff8599"},
        {"background": "#faf0f4", "surface": "#fffafc", "surface_raised": "#f2dee7", "surface_sunken": "#f5e6ed",
         "ink": "#29141f", "muted": "#59384a", "faint": "#dfc0cf", "accent": "#b51657", "secondary": "#0a6b65",
         "accent_hover": "#941046", "on_accent": "#ffffff", "border": "#cf8aa8",
         "border_subtle": "rgba(41, 20, 31, 0.08)", "success": "#0b7a4b", "warning": "#9a5b00",
         "error": "#b8143b", "danger": "#b8143b"},
    ),
    "gemini": (("Indigo", "靛蓝"),
               {"background": "#1b1728", "surface": "#241f35", "surface_raised": "#312a47", "surface_sunken": "#13101d",
                "ink": "#efeaf8", "muted": "#cfc5e4", "faint": "#5a5078", "accent": "#9da8ff", "secondary": "#ff8dc7",
                "accent_hover": "#b8c0ff", "on_accent": "#16112b", "border": "#968ec9",
                "border_subtle": "rgba(239, 234, 248, 0.10)", "success": "#7ce0be", "warning": "#ffd878",
                "error": "#ff8aa0", "danger": "#ff8aa0"},
               {"background": "#f4f1fa", "surface": "#fbf9fe", "surface_raised": "#e7e1f7", "surface_sunken": "#ece7f8",
                "ink": "#1f1833", "muted": "#4b4166", "faint": "#cbc2e4", "accent": "#4d46b8", "secondary": "#b51f6e",
                "accent_hover": "#3d379c", "on_accent": "#fbf9fe", "border": "#9990cc",
                "border_subtle": "rgba(31, 24, 51, 0.08)", "success": "#0b7a4b", "warning": "#9a5b00",
                "error": "#b8143b", "danger": "#b8143b"}),
    "sakura": (("Sakura Pink", "樱花粉"),
               {"background": "#201720", "surface": "#2b202b", "surface_raised": "#3a2b3a", "surface_sunken": "#160f16",
                "ink": "#f5e9ef", "muted": "#d9c2ce", "faint": "#634b5c", "accent": "#ff8fbf", "secondary": "#8fd3ff",
                "accent_hover": "#ffb3d4", "on_accent": "#340a1e", "border": "#c98aa8",
                "border_subtle": "rgba(245, 233, 239, 0.10)", "success": "#7ce0be", "warning": "#ffd479",
                "error": "#ff8a9a", "danger": "#ff8a9a"},
               {"background": "#f8eef2", "surface": "#fff8fa", "surface_raised": "#f2dde6", "surface_sunken": "#f3e3ea",
                "ink": "#2a1421", "muted": "#5a394b", "faint": "#e0bdd0", "accent": "#b81858", "secondary": "#026aa8",
                "accent_hover": "#991248", "on_accent": "#fff8fa", "border": "#d48cad",
                "border_subtle": "rgba(42, 20, 33, 0.08)", "success": "#0b7a4b", "warning": "#9a5b00",
                "error": "#b8143b", "danger": "#b8143b"}),
    "sora": (("Sky Blue", "晴空蓝"),
             {"background": "#151d2b", "surface": "#1d283b", "surface_raised": "#27364f", "surface_sunken": "#0e141f",
              "ink": "#ebf2fb", "muted": "#c4d5ea", "faint": "#475c7a", "accent": "#7cc8ff", "secondary": "#ffa6c9",
              "accent_hover": "#a6dbff", "on_accent": "#071f36", "border": "#7f9fc9",
              "border_subtle": "rgba(235, 242, 251, 0.10)", "success": "#7ce0be", "warning": "#ffd479",
              "error": "#ff8a9a", "danger": "#ff8a9a"},
             {"background": "#eef4fb", "surface": "#f9fcff", "surface_raised": "#dfeafa", "surface_sunken": "#e5eef9",
              "ink": "#101f33", "muted": "#364d68", "faint": "#b8cce5", "accent": "#0a5ea8", "secondary": "#b81858",
              "accent_hover": "#084c8a", "on_accent": "#f9fcff", "border": "#8aadcf",
              "border_subtle": "rgba(16, 31, 51, 0.08)", "success": "#0b7a4b", "warning": "#9a5b00",
              "error": "#b8143b", "danger": "#b8143b"}),
    "lavender": (("Lavender", "薰衣草紫"),
                 {"background": "#1b1726", "surface": "#262036", "surface_raised": "#332b48", "surface_sunken": "#120f1b",
                  "ink": "#f1ebf9", "muted": "#d3c6e8", "faint": "#5a4d7d", "accent": "#c7a6ff", "secondary": "#ffb0d0",
                  "accent_hover": "#dac4ff", "on_accent": "#231045", "border": "#a48bcc",
                  "border_subtle": "rgba(241, 235, 249, 0.10)", "success": "#7ce0be", "warning": "#ffd479",
                  "error": "#ff8a9a", "danger": "#ff8a9a"},
                 {"background": "#f3effa", "surface": "#fbf9ff", "surface_raised": "#e7def9", "surface_sunken": "#ece4fa",
                  "ink": "#211636", "muted": "#4b3d6b", "faint": "#cec1ea", "accent": "#643bba", "secondary": "#b21558",
                  "accent_hover": "#512d9c", "on_accent": "#fbf9ff", "border": "#a692d4",
                  "border_subtle": "rgba(33, 22, 54, 0.08)", "success": "#0b7a4b", "warning": "#9a5b00",
                  "error": "#b8143b", "danger": "#b8143b"}),
    "mint": (("Mint Green", "薄荷绿"),
             {"background": "#14201c", "surface": "#1c2d27", "surface_raised": "#263c35", "surface_sunken": "#0e1714",
              "ink": "#e9f5f0", "muted": "#c2dfd4", "faint": "#43695b", "accent": "#7fe8c4", "secondary": "#ffb38a",
              "accent_hover": "#a6f0d6", "on_accent": "#07261c", "border": "#79b8a1",
              "border_subtle": "rgba(233, 245, 240, 0.10)", "success": "#7ce0be", "warning": "#ffd479",
              "error": "#ff8a9a", "danger": "#ff8a9a"},
             {"background": "#edf6f2", "surface": "#f8fcfa", "surface_raised": "#daeee5", "surface_sunken": "#e2f2eb",
              "ink": "#0e261d", "muted": "#315044", "faint": "#b5dbcc", "accent": "#0a7453", "secondary": "#ad450e",
              "accent_hover": "#085e43", "on_accent": "#f8fcfa", "border": "#82bfa8",
              "border_subtle": "rgba(14, 38, 29, 0.08)", "success": "#0b7a4b", "warning": "#9a5b00",
              "error": "#b8143b", "danger": "#b8143b"}),
}

for _name, ((_len, _lzh), _dvals, _lvals) in ANIME_PRESETS.items():
    PRESETS[_name] = {"label_en": _len, "label_zh": _lzh, "label": _len, **_dvals}
    LIGHT_PRESETS[_name] = dict(_lvals)

PRESETS = {k: PRESETS[k] for k in (*ANIME_PRESETS, *(key for key in PRESETS if key not in ANIME_PRESETS))}
LIGHT_PRESETS = {k: LIGHT_PRESETS[k] for k in PRESETS}

EYE_CARE_MODES = {
    "off": ("Standard", "标准"),
    "comfort": ("Eye-care comfort", "柔和护眼"),
    "night_warm": ("Warm night tint", "夜间暖色"),
}
MASCOT_SKINS = {
    "miku_blueprint": ("Miku Teal (Dark)", "初音青（深色）"),
    "miku_cyber": ("Miku Neon (Dark)", "初音霓虹（深色）"),
    "miku_snow": ("Snow Miku (Light)", "雪初音（浅色）"),
    "miku_sakura": ("Sakura Miku (Dark)", "樱初音（深色）"),
}
_LEGACY_MASCOT_MAP = {
    "gemini": "miku_blueprint",
    "antigravity": "miku_blueprint",
    "engineer": "miku_cyber",
    "obsidian": "miku_cyber",
}

DEFAULTS = {
    "preset": "miku_blueprint", "color_mode": "dark", "eye_care": "comfort", "mascot": "miku_blueprint",
    "reduced_motion": False, "font": "Adwaita Sans", "font_size": 14,
    "mono_font": "JetBrainsMono Nerd Font", "mono_size": 11.5, "opacity": 0.95,
    "wallpaper_colors": False, "wallpaper_seed": None,
}
TEXT_CONTRAST = 7.0
# Sharp corner radius scale across windows, cards, buttons, and badges
MD3_SHAPE = {"window": 10, "card": 6, "tile": 6, "pill": 4, "button": 4, "badge": 3}
MD3_TYPE = {"display": 2.15, "headline": 1.45, "title_large": 1.22,
            "title_medium": 1.0, "body": 0.94, "caption": 0.84, "overline": 0.78}


def preset_label(name: str) -> str:
    preset = PRESETS[name]
    if "label_en" in preset and "label_zh" in preset:
        return tr(preset["label_en"], preset["label_zh"])
    return tr_legacy(preset["label"])


def _number(value, name, low, high):
    if isinstance(value, bool) or not isinstance(value, (int, float)) or not math.isfinite(value) or not low <= value <= high:
        raise ValueError(f"{name}: expected {low}–{high} / 数值须为 {low}–{high}")
    return round(float(value), 2)


def _font(value, name):
    if not isinstance(value, str) or not 1 <= len(value.strip()) <= 80:
        raise ValueError(f"{name}: invalid font family / 字体名称无效")
    value = value.strip()
    if any(not (unicodedata.category(char)[0] in "LMN" or char in " ._+-") for char in value):
        raise ValueError(f"{name}: use a font family name without quotes or control characters / 字体名称不能包含引号或控制字符")
    return value


def validate_settings(settings: dict) -> dict:
    if not isinstance(settings, dict) or set(settings) - set(DEFAULTS):
        raise ValueError("Unknown appearance settings / 外观选项无效")
    values = {**DEFAULTS, **settings}
    if not isinstance(values["preset"], str) or values["preset"] not in PRESETS:
        raise ValueError("Unknown theme preset / 主题不存在")
    if values["color_mode"] not in ("dark", "light"):
        raise ValueError("Color mode must be dark or light / 请选择深色或浅色模式")
    if values["eye_care"] not in EYE_CARE_MODES:
        raise ValueError(tr("Invalid eye-care mode", "护眼模式选项无效"))
    if values["mascot"] in _LEGACY_MASCOT_MAP:
        values["mascot"] = _LEGACY_MASCOT_MAP[values["mascot"]]
    if values["mascot"] not in MASCOT_SKINS:
        raise ValueError(tr("Invalid sidebar artwork style", "侧栏立绘风格选项无效"))
    if not isinstance(values["reduced_motion"], bool):
        raise ValueError("Reduced motion must be true or false / 减少动态效果选项须为布尔值")
    if not isinstance(values["wallpaper_colors"], bool):
        raise ValueError(tr("Invalid wallpaper color option", "壁纸配色选项无效"))
    seed = values["wallpaper_seed"]
    if seed is not None and (not isinstance(seed, str) or not _SEED_HEX_RE.fullmatch(seed)):
        raise ValueError(tr("Invalid wallpaper color", "壁纸颜色无效"))
    for name in ("font", "mono_font"):
        values[name] = _font(values[name], name)
    values["font_size"] = _number(values["font_size"], "font_size", 9, 20)
    values["mono_size"] = _number(values["mono_size"], "mono_size", 8, 24)
    values["opacity"] = _number(values["opacity"], "opacity", 0.20, 1)
    return values


def _rgba(color: str, opacity: float) -> str:
    return "rgba({}, {}, {}, {:.3f})".format(*(int(color[index:index + 2], 16) for index in (1, 3, 5)), opacity)


def _alpha(color: str, opacity: float) -> str:
    return color.removeprefix("#") + f"{round(opacity * 255):02x}"


def _mix(first: str, second: str, weight: float) -> str:
    r1, g1, b1 = int(first[1:3], 16), int(first[3:5], 16), int(first[5:7], 16)
    r2, g2, b2 = int(second[1:3], 16), int(second[3:5], 16), int(second[5:7], 16)
    return f"#{round(r1 + (r2 - r1) * weight):02x}{round(g1 + (g2 - g1) * weight):02x}{round(b1 + (b2 - b1) * weight):02x}"


@lru_cache(maxsize=1024)
def _channels(color: str) -> tuple[float, float, float]:
    return (int(color[1:3], 16) / 255, int(color[3:5], 16) / 255, int(color[5:7], 16) / 255)


def _channel_luminance(channels) -> float:
    r, g, b = channels
    lr = r / 12.92 if r <= .04045 else ((r + .055) / 1.055) ** 2.4
    lg = g / 12.92 if g <= .04045 else ((g + .055) / 1.055) ** 2.4
    lb = b / 12.92 if b <= .04045 else ((b + .055) / 1.055) ** 2.4
    return .2126 * lr + .7152 * lg + .0722 * lb


@lru_cache(maxsize=2048)
def _luminance(color: str) -> float:
    return (
        .2126 * _LINEAR_LUT[int(color[1:3], 16)]
        + .7152 * _LINEAR_LUT[int(color[3:5], 16)]
        + .0722 * _LINEAR_LUT[int(color[5:7], 16)]
    )


def _contrast_luminance(first: float, second: float) -> float:
    if first >= second:
        return (first + .05) / (second + .05)
    return (second + .05) / (first + .05)


def _contrast(first: str, second: str) -> float:
    return _contrast_luminance(_luminance(first), _luminance(second))


def _contrast_mix(color: str, toward: str, reference: str, minimum: float = 4.5) -> str:
    ref_lum = _luminance(reference)
    if _contrast_luminance(_luminance(color), ref_lum) >= minimum:
        return color
    r1, g1, b1 = int(color[1:3], 16), int(color[3:5], 16), int(color[5:7], 16)
    dr = int(toward[1:3], 16) - r1
    dg = int(toward[3:5], 16) - g1
    db = int(toward[5:7], 16) - b1
    lut = _LINEAR_LUT
    low, high = 0.0, 1.0
    for _ in range(24):
        mid = (low + high) / 2
        cand_lum = .2126 * lut[round(r1 + dr * mid)] + .7152 * lut[round(g1 + dg * mid)] + .0722 * lut[round(b1 + db * mid)]
        ratio = (cand_lum + .05) / (ref_lum + .05) if cand_lum >= ref_lum else (ref_lum + .05) / (cand_lum + .05)
        if ratio >= minimum:
            high = mid
        else:
            low = mid
    return f"#{round(r1 + dr * high):02x}{round(g1 + dg * high):02x}{round(b1 + db * high):02x}"


def _composite_channels(color: str, opacity: float, under):
    return tuple(f * opacity + u * (1 - opacity) for f, u in zip(_channels(color), under))


def _hex(channels) -> str:
    return "#" + "".join(f"{round(channel * 255):02x}" for channel in channels)


def _composite(color: str, opacity: float, backdrop: str) -> str:
    return _hex(_composite_channels(color, opacity, _channels(backdrop)))


def palette(settings: dict) -> dict:
    values = validate_settings(settings)
    result = {**PRESETS[values["preset"]],
              **(LIGHT_PRESETS[values["preset"]] if values["color_mode"] == "light" else {})}
    if values["wallpaper_colors"] and values["wallpaper_seed"]:
        seed = values["wallpaper_seed"]
        hue, _, saturation = colorsys.rgb_to_hls(*(int(seed[i:i + 2], 16) / 255 for i in (1, 3, 5)))
        saturation = min(.65, max(.12, saturation))

        def tint(lightness, strength=1, offset=0):
            return "#" + "".join(f"{round(c * 255):02x}" for c in
                                 colorsys.hls_to_rgb((hue + offset) % 1, lightness, saturation * strength))

        dark = values["color_mode"] == "dark"
        result.update(background=tint(.075 if dark else .96, .45),
                      surface=tint(.13 if dark else .995, .35),
                      surface_raised=tint(.17 if dark else .93, .35),
                      surface_sunken=tint(.09 if dark else .95, .35),
                      ink=tint(.96 if dark else .10, .3),
                      muted=tint(.72 if dark else .32, .3),
                      faint=tint(.35 if dark else .75, .3),
                      accent=tint(.78 if dark else .26),
                      secondary=tint(.80 if dark else .27, .85, 0),
                      accent_hover=tint(.82 if dark else .24),
                      border=tint(.88 if dark else .25, .4))
    if values["eye_care"] == "night_warm":
        dark = values["color_mode"] == "dark"
        warm_bg = "#241d17" if dark else "#f3ebe0"
        warm_ink = "#f2e7d8" if dark else "#292017"
        for key, weight in (("background", .24), ("surface", .22), ("surface_raised", .20), ("surface_sunken", .24)):
            if key in result:
                result[key] = _mix(result[key], warm_bg, weight)
        result["ink"] = _mix(result["ink"], warm_ink, .20)
        result["muted"] = _mix(result["muted"], warm_ink, .16)
    elif values["eye_care"] == "off":
        dark = values["color_mode"] == "dark"
        result["background"] = _mix(result["background"], "#06090b" if dark else "#ffffff", .22)
        result["ink"] = _mix(result["ink"], "#ffffff" if dark else "#0a0e12", .25)
    return result


def _secondary_backdrops(roles: dict, opacity: float) -> list[tuple[str, float]]:
    def sample(color, alpha, under):
        channels = _composite_channels(color, alpha, under)
        return _hex(channels), _channel_luminance(channels), channels

    backdrops = []
    for backdrop in ("#000000", "#ffffff"):
        under = _channels(backdrop)
        glass_hex, glass_lum, glass = sample(roles["surface"], opacity, under)
        drawer_hex, drawer_lum, drawer = sample(roles["surface_container_low"], opacity, under)
        backdrops.extend((
            (glass_hex, glass_lum),
            (drawer_hex, drawer_lum),
            sample(roles["surface_container_high"], opacity, under)[:2],
            sample(roles["surface_container_high"], .90, under)[:2],
            sample(roles["surface_container_highest"], .94, under)[:2],
            sample(roles["surface_container_high"], .90, drawer)[:2],
            sample(roles["surface_container_highest"], .94, drawer)[:2],
            sample(roles["surface_container"], .72, glass)[:2],
            sample(roles["surface_container"], .55, glass)[:2],
            sample(roles["surface_container_low"], .65, glass)[:2],
        ))
    for name in ("surface", "surface_container_low", "surface_container",
                 "surface_container_high", "surface_container_highest"):
        backdrops.append((roles[name], _luminance(roles[name])))
    return backdrops


def _readable_secondary(roles: dict, opacity: float) -> str:
    color, ink = roles["on_surface_variant"], roles["on_surface"]
    backdrop_lums = tuple(
        (_luminance(rounded), continuous)
        for rounded, continuous in _secondary_backdrops(roles, opacity)
    )

    def passes_lum(cand_lum: float, minimum: float) -> bool:
        c_plus = cand_lum + .05
        for r_lum, cont_lum in backdrop_lums:
            r_ratio = c_plus / (r_lum + .05) if cand_lum >= r_lum else (r_lum + .05) / c_plus
            if r_ratio < minimum:
                return False
            c_ratio = c_plus / (cont_lum + .05) if cand_lum >= cont_lum else (cont_lum + .05) / c_plus
            if c_ratio < minimum:
                return False
        return True

    if passes_lum(_luminance(color), TEXT_CONTRAST):
        return color
    r1, g1, b1 = int(color[1:3], 16), int(color[3:5], 16), int(color[5:7], 16)
    dr = int(ink[1:3], 16) - r1
    dg = int(ink[3:5], 16) - g1
    db = int(ink[5:7], 16) - b1
    lut = _LINEAR_LUT
    target = TEXT_CONTRAST + .05
    low, high = 0.0, 1.0
    for _ in range(24):
        mid = (low + high) / 2
        cand_lum = .2126 * lut[round(r1 + dr * mid)] + .7152 * lut[round(g1 + dg * mid)] + .0722 * lut[round(b1 + db * mid)]
        if passes_lum(cand_lum, target):
            high = mid
        else:
            low = mid
    return f"#{round(r1 + dr * high):02x}{round(g1 + dg * high):02x}{round(b1 + db * high):02x}"


def semantic_roles(palette_values: dict, mode: str) -> dict:
    dark = mode == "dark"
    background = palette_values["background"]
    surface = palette_values["surface"]
    raised = palette_values.get("surface_raised", surface)
    sunken = palette_values.get("surface_sunken", background)
    ink = palette_values["ink"]
    muted = palette_values["muted"]
    error = palette_values.get("error", palette_values.get("danger", "#ff6b8b"))
    on_primary = palette_values.get("on_accent", background)
    primary = _contrast_mix(palette_values["accent"], ink, on_primary, TEXT_CONTRAST)
    container_low = _mix(background, raised, .28)
    container = _mix(background, raised, .52)
    container_high = raised
    container_highest = _mix(raised, ink, .05)
    secondary = _contrast_mix(palette_values["secondary"], ink, container_highest, 4.5)
    primary_container = _mix(raised, primary, .34 if dark else .20)
    on_surface_variant = _contrast_mix(muted, ink, container_highest, TEXT_CONTRAST)
    primary_container = _contrast_mix(primary_container, raised, ink, TEXT_CONTRAST)
    secondary_container = _mix(raised, secondary, .26 if dark else .15)
    secondary_container = _contrast_mix(secondary_container, raised, ink, TEXT_CONTRAST)
    error_container = _mix(raised, error, .28 if dark else .15)
    error_container = _contrast_mix(error_container, raised, ink, TEXT_CONTRAST)
    return {
        "primary": primary,
        "on_primary": on_primary,
        "primary_container": primary_container,
        "on_primary_container": ink,
        "secondary": secondary,
        "on_secondary": on_primary,
        "secondary_container": secondary_container,
        "on_secondary_container": ink,
        "surface": background,
        "surface_container_low": container_low,
        "surface_container": container,
        "surface_container_high": container_high,
        "surface_container_highest": container_highest,
        "surface_sunken": sunken,
        "on_surface": ink,
        "on_surface_variant": on_surface_variant,
        "outline": _rgba(ink, .16),
        "outline_variant": _rgba(ink, .07),
        "error": error,
        "on_error": background if dark else "#ffffff",
        "error_container": error_container,
        "on_error_container": ink,
        "surface_tint": primary,
        "inverse_surface": ink,
        "inverse_on_surface": background,
        "scrim": _rgba("#000000", .36),
        "shadow": _rgba("#000000", .34 if dark else .16),
    }


def _role_definitions(roles: dict) -> str:
    dark = _luminance(roles["surface"]) < 0.5
    draft_alpha = ".10" if dark else ".12"
    base = "".join(f"@define-color md3_{name} {value};\n" for name, value in roles.items())
    return base + (
        f"@define-color draft_line alpha(@md3_on_surface, {draft_alpha});\n"
        "@define-color draft_line_strong alpha(@md3_on_surface, .26);\n"
        "@define-color ruler_tick alpha(@md3_on_surface, .34);\n"
        "@define-color plate_scrim @md3_surface;\n"
        "@define-color miku_teal @md3_primary;\n"
        "@define-color miku_crimson @md3_secondary;\n"
    )


def _font_sizes(size: float) -> dict:
    floors = {"body": 12.0, "caption": 11.5, "overline": 11.0} if size >= 12 else {}
    return {name: max(floors.get(name, 8.0), round(size * factor, 2)) for name, factor in MD3_TYPE.items()}
