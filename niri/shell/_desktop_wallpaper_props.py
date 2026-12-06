"""Internal Wallpaper Engine project property & Windows preset extraction helpers.

Split out of ``wallpaper.py`` to keep that module lean while preserving all public
and private exports and unittest monkeypatch targets inside ``wallpaper.py``.
"""
from __future__ import annotations

from collections.abc import Callable
import html
import math
from pathlib import Path
import re

from i18n import tr

_IMG_TAG_RE = re.compile(r"<img\b", re.IGNORECASE)
_HTML_TAG_RE = re.compile(r"<[^>]+>")
_LWE_PROP_HEAD_RE = re.compile(
    r"^([A-Za-z0-9_.-]+)\s+-\s+(boolean|slider|color|combo|textinput|text|scene\s*texture|scenetexture|file)\s*$",
    re.IGNORECASE,
)
_WS_RE = re.compile(r"\s+")
_WIN_WORKSHOP_ID_RE = re.compile(r"workshop/content/431960/(\d+)")

_KIND_MAP = {
    "bool": "boolean",
    "boolean": "boolean",
    "slider": "slider",
    "color": "color",
    "combo": "combo",
    "text": "text",
    "textinput": "textinput",
    "group": "group",
    "scenetexture": "scenetexture",
    "file": "file",
}
_LOCALIZATION_KEYS = ("en-us", "en_us", "zh-chs", "zh-cn", "zh_cn")
_WIN_ALIGN_MAP = {0: "cover", 1: "fill", 2: "fit", 3: "stretch", 4: "center"}
_WIN_SKIP_SCENE_KEYS = frozenset({"alignment", "alignmentposition", "alignmentfree", "volume", "rate"})


def _is_finite_number(value: object) -> bool:
    return isinstance(value, (int, float)) and not isinstance(value, bool) and math.isfinite(float(value))


def _safe_order(value: object, default: int = 9999) -> int:
    return int(value) if _is_finite_number(value) else default


def clean_prop_label(raw_text: object, key: str, loc_map: dict[str, str] | None = None) -> tuple[str, bool]:
    """Resolve localization keys, strip HTML markup, and detect empty image-only spam nodes."""
    text = str(raw_text or "").strip()
    if loc_map and text in loc_map:
        text = str(loc_map[text]).strip()
    if text == "ui_browse_properties_scheme_color" or key == "schemecolor":
        return tr("Scheme Color", "配色方案"), False
    if text.startswith("ui_browse_properties_"):
        text = key
    had_img_only = bool(_IMG_TAG_RE.search(text))
    cleaned = html.unescape(_HTML_TAG_RE.sub("", text)).strip()
    cleaned = " ".join(cleaned.split())
    if not cleaned:
        return ("" if had_img_only else key), had_img_only
    return cleaned[:96], False


def read_project_properties(project_dir: Path, read_json_fn: Callable[[Path], dict]) -> list[dict]:
    """Read structured properties (order, groups, textinput, conditions, localization) from ``project.json``."""
    pj = project_dir / "project.json"
    if not pj.is_file():
        return []
    try:
        meta = read_json_fn(pj)
    except (OSError, ValueError):
        return []
    general = meta.get("general")
    if not isinstance(general, dict):
        return []
    raw_props = general.get("properties")
    if not isinstance(raw_props, dict) or not raw_props:
        return []
    loc_root = general.get("localization")
    loc_map: dict[str, str] = {}
    if isinstance(loc_root, dict):
        for lang_key in _LOCALIZATION_KEYS:
            block = loc_root.get(lang_key)
            if isinstance(block, dict):
                for lk, lv in block.items():
                    if isinstance(lk, str) and isinstance(lv, str):
                        loc_map[lk] = lv
    ordered = sorted(
        ((k, v) for k, v in raw_props.items() if isinstance(k, str) and isinstance(v, dict)),
        key=lambda kv: (
            0 if kv[0] == "schemecolor" else 1,
            _safe_order(kv[1].get("order")),
            _safe_order(kv[1].get("index")),
            kv[0],
        ),
    )
    out: list[dict] = []
    for key, spec in ordered:
        raw_type = str(spec.get("type") or "").strip().lower()
        kind = _KIND_MAP.get(raw_type)
        if not kind:
            continue
        label, is_img_spam = clean_prop_label(spec.get("text", ""), key, loc_map)
        raw_val = spec.get("value", "")
        if kind == "boolean":
            val_str = "1" if (raw_val is True or str(raw_val).strip().lower() in ("1", "true", "yes")) else "0"
        elif raw_val is None:
            val_str = ""
        else:
            val_str = str(raw_val)
        if is_img_spam and kind == "scenetexture" and not val_str:
            continue
        raw_min, raw_max, raw_step = spec.get("min"), spec.get("max"), spec.get("step")
        lo = float(raw_min) if _is_finite_number(raw_min) else None
        hi = float(raw_max) if _is_finite_number(raw_max) else None
        step = float(raw_step) if _is_finite_number(raw_step) and float(raw_step) > 0 else None
        if step is None and kind == "slider":
            if spec.get("fraction") is True or (lo is not None and hi is not None and (hi - lo) <= 10.0):
                raw_prec = spec.get("precision")
                prec = int(raw_prec) if _is_finite_number(raw_prec) else 2
                step = round(10.0 ** (-max(1, min(3, prec))), 3)
            else:
                step = 1.0
        options_list: list[tuple[str, str]] = []
        if isinstance(spec.get("options"), list):
            for opt in spec["options"]:
                if isinstance(opt, dict) and "value" in opt:
                    opt_val = str(opt["value"])
                    opt_lbl, _ = clean_prop_label(opt.get("label", opt_val), opt_val, loc_map)
                    options_list.append((opt_val, opt_lbl or opt_val))
        out.append({
            "key": key,
            "kind": kind,
            "label": label or key,
            "value": val_str,
            "min": lo,
            "max": hi,
            "step": step,
            "options": options_list,
            "condition": str(spec.get("condition") or "").strip(),
            "order": _safe_order(spec.get("order")),
        })
    return out


def parse_scene_properties(stdout: str) -> list[dict]:
    """Parse ``linux-wallpaperengine --list-properties`` output into structured descriptors."""
    props: list[dict] = []
    current: dict | None = None
    in_values = False
    for raw_line in (stdout or "").splitlines():
        line = raw_line.rstrip("\r")
        if not line.strip():
            in_values = False
            continue
        if not line.startswith(("\t", " ")):
            m = _LWE_PROP_HEAD_RE.match(line.strip())
            if m:
                if current is not None:
                    props.append(current)
                raw_kind = _WS_RE.sub("", m.group(2).lower())
                current = {
                    "key": m.group(1),
                    "kind": raw_kind,
                    "label": m.group(1),
                    "value": "",
                    "min": None,
                    "max": None,
                    "step": None,
                    "options": [],
                    "condition": "",
                    "order": 9999,
                }
                in_values = False
            continue
        if current is None:
            continue
        stripped = line.strip()
        if stripped.startswith("Text:"):
            cleaned_lbl, is_spam = clean_prop_label(stripped[5:].strip(), current["key"])
            current["label"] = cleaned_lbl or current["key"]
            if is_spam and current["kind"] == "scenetexture":
                current["_spam"] = True
        elif stripped.startswith("Value:"):
            current["value"] = stripped[6:].strip()
            in_values = False
        elif stripped.startswith("Values:"):
            in_values = True
        elif stripped.startswith("Min:"):
            try:
                val = float(stripped[4:].strip())
                if math.isfinite(val):
                    current["min"] = val
            except ValueError:
                pass
        elif stripped.startswith("Max:"):
            try:
                val = float(stripped[4:].strip())
                if math.isfinite(val):
                    current["max"] = val
            except ValueError:
                pass
        elif stripped.startswith("Step:"):
            try:
                st_val = float(stripped[5:].strip())
                current["step"] = st_val if math.isfinite(st_val) and st_val > 0 else None
            except ValueError:
                pass
        elif in_values and "=" in stripped:
            opt_k, opt_v = stripped.split("=", 1)
            current["options"].append((opt_k.strip(), opt_v.strip()))
    if current is not None:
        props.append(current)
    return [p for p in props if not (p.pop("_spam", False) and not p.get("value"))]


def merge_scene_properties(pj_props: list[dict], lwe_props: list[dict]) -> list[dict]:
    """Merge ``project.json`` ordered descriptors with runtime ``--list-properties`` ranges."""
    if not pj_props:
        return lwe_props
    lwe_by_key = {p["key"]: p for p in lwe_props}
    merged: list[dict] = []
    seen: set[str] = set()
    for prop in pj_props:
        seen.add(prop["key"])
        extra = lwe_by_key.get(prop["key"])
        if extra:
            if prop["min"] is None and extra.get("min") is not None:
                prop["min"] = extra["min"]
            if prop["max"] is None and extra.get("max") is not None:
                prop["max"] = extra["max"]
            if prop["step"] is None and extra.get("step"):
                prop["step"] = extra["step"]
            if not prop["options"] and extra.get("options"):
                prop["options"] = extra["options"]
        merged.append(prop)
    for extra in lwe_props:
        if extra["key"] not in seen:
            merged.append(extra)
    return merged


def extract_windows_preset_entries(
    raw_cfg: dict,
    wid_to_path: dict[str, str],
    default_props: dict,
) -> list[tuple[str, dict]]:
    """Extract normalized ``(local_path, preset_dict)`` pairs from Windows WE ``config.json``."""
    extracted: list[tuple[str, dict]] = []
    for _user, udata in raw_cfg.items():
        if not isinstance(udata, dict):
            continue
        wprops = udata.get("wproperties")
        if not isinstance(wprops, dict):
            continue
        for win_path, mon_dict in wprops.items():
            if not isinstance(mon_dict, dict):
                continue
            m = _WIN_WORKSHOP_ID_RE.search(str(win_path).replace("\\", "/"))
            if not m or m.group(1) not in wid_to_path:
                continue
            local_path = wid_to_path[m.group(1)]
            mon_vals = next((v for v in mon_dict.values() if isinstance(v, dict)), None)
            if not mon_vals:
                continue
            wp_entry = dict(default_props)
            sc_entry: dict[str, str] = {}
            for k, v in mon_vals.items():
                if k == "alignment" and type(v) is int and v in _WIN_ALIGN_MAP:
                    wp_entry["alignment"] = _WIN_ALIGN_MAP[v]
                elif k == "rate" and _is_finite_number(v) and 0.25 <= float(v) <= 2.0:
                    wp_entry["speed"] = round(float(v), 2)
                elif k in ("brightness", "contrast", "saturation", "hue") and _is_finite_number(v):
                    # Windows WE stores 0..100 centered at 50; mpvpaper uses -100..100 centered at 0.
                    wp_entry[k] = max(-100, min(100, int(round((float(v) - 50.0) * 2.0))))
                elif k not in _WIN_SKIP_SCENE_KEYS and isinstance(v, (str, int, float, bool)):
                    if isinstance(v, float) and not math.isfinite(v):
                        continue
                    sc_entry[str(k)] = ("1" if v else "0") if isinstance(v, bool) else str(v)
            if sc_entry or wp_entry != default_props:
                extracted.append((local_path, {
                    "scene_properties": sc_entry,
                    "wallpaper_properties": wp_entry,
                }))
    return extracted
