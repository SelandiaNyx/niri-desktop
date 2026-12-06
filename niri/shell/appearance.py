#!/usr/bin/env python3
"""Desktop appearance preferences and transactional generated theme orchestrator.

Split into focused modules for maintainability:
- ``theme_palettes.py``: curated dark/light presets, semantic color roles & WCAG AAA contrast
- ``theme_renderers.py``: CSS/KDL/TOML/SwayLock theme renderers
- ``appearance.py``: settings persistence, validation, notification config & atomic commits
"""
from __future__ import annotations

from contextlib import contextmanager
import functools
import inspect
import json
import os
from pathlib import Path
import re
import stat
import threading

from theme_palettes import (  # noqa: F401 — re-exported public API
    ANIME_PRESETS,
    BASE,
    DEFAULTS,
    EYE_CARE_MODES,
    LIGHT_PRESETS,
    MASCOT_SKINS,
    MD3_SHAPE,
    MD3_TYPE,
    PRESETS,
    TEXT_CONTRAST,
    _alpha,
    _channel_luminance,
    _channels,
    _composite,
    _composite_channels,
    _contrast,
    _contrast_luminance,
    _contrast_mix,
    _font,
    _font_sizes,
    _hex,
    _luminance,
    _mix,
    _number,
    _readable_secondary,
    _rgba,
    _role_definitions,
    _secondary_backdrops,
    palette,
    preset_label,
    semantic_roles,
    validate_settings,
)
from theme_renderers import (  # noqa: F401 — re-exported public API
    GENERATED_FILES,
    RENDERERS,
    SWAYNC_CONTENT_BORDER,
    SWAYNC_CONTENT_INSET,
    SWAYNC_CONTENT_WIDTH,
    SWAYNC_OUTER_WIDTH,
    SWAYNC_TOP_GAP,
    _dialog_css,
    _render_alacritty,
    _render_anyrun,
    _render_context,
    _render_eww,
    _render_kdl,
    _render_lock,
    _render_panel,
    _render_swaync,
    _replace_ini,
    _scope_panel_css,
)

import io_utils

_SETTINGS_CACHE: dict[str, tuple[tuple[int, int, int, int] | None, dict]] = {}
_SETTINGS_CACHE_LOCK = threading.Lock()
_MASCOT_VARIANT_RE = re.compile(r"^[a-z0-9_-]{1,32}$")


def preferences_path() -> Path:
    return io_utils.xdg_state_home() / "selandia-niri/appearance.json"


def load_settings(*, state_path: Path | None = None) -> dict:
    """Return safe defaults for absent, obsolete, or invalid saved preferences."""
    target = Path(state_path or preferences_path())
    cache_key = str(target)
    try:
        info = target.stat()
        sig = (info.st_dev, info.st_ino, info.st_mtime_ns, info.st_size)
    except OSError:
        sig = None
    with _SETTINGS_CACHE_LOCK:
        cached = _SETTINGS_CACHE.get(cache_key)
    if cached is not None and cached[0] == sig:
        return dict(cached[1])
    if sig is None:
        result = dict(DEFAULTS)
    else:
        try:
            raw = target.read_text(encoding="utf-8")
        except OSError:
            return dict(DEFAULTS)
        try:
            result = validate_settings(json.loads(raw))
        except (ValueError, TypeError):
            result = dict(DEFAULTS)
    with _SETTINGS_CACHE_LOCK:
        if len(_SETTINGS_CACHE) > 32:
            _SETTINGS_CACHE.clear()
        _SETTINGS_CACHE[cache_key] = (sig, result)
    return dict(result)


def mascot_asset(skin: str | None = None, variant: str = "full", *, base: Path | None = None) -> Path:
    """Resolve the artwork file for a chosen sidebar skin and variant."""
    root = Path(base or BASE) / "assets/miku"
    if not isinstance(variant, str) or not _MASCOT_VARIANT_RE.fullmatch(variant):
        return root / "miku-blueprint-avatar.png"
    chosen = skin if skin in MASCOT_SKINS else load_settings().get("mascot", "miku_blueprint")
    prefix = chosen.replace("_", "-")  # e.g. miku-blueprint, miku-cyber, miku-snow, miku-sakura
    if variant == "full":
        candidate = root / f"{prefix}-full.png"
        return candidate if candidate.is_file() else root / "miku-blueprint-full.png"
    if variant == "avatar":
        candidate = root / f"{prefix}-avatar.png"
        return candidate if candidate.is_file() else root / "miku-blueprint-avatar.png"
    if variant == "avatar64":
        if chosen == "miku_blueprint":
            candidate = root / "miku-blueprint-avatar-64.png"
            if candidate.is_file():
                return candidate
        candidate = root / f"{prefix}-avatar.png"
        return candidate if candidate.is_file() else root / "miku-blueprint-avatar-64.png"
    if variant == "peek":
        candidate = root / "miku-blueprint-peek.png"
        if candidate.is_file():
            return candidate
    candidate = root / f"{prefix}-{variant}.png"
    return candidate if not candidate.is_symlink() and candidate.is_file() else root / "miku-blueprint-avatar.png"


def notification_config(settings: dict, *, base: Path | None = None) -> dict:
    """SwayNC config with compositor-reserved top clearance."""
    validate_settings(settings)
    base = Path(base or BASE)
    notification = json.loads((base / "swaync/config.json").read_text())
    notification.update({
        "control-center-exclusive-zone": True,
        "control-center-width": SWAYNC_CONTENT_WIDTH,
        "control-center-margin-top": SWAYNC_TOP_GAP,
        "control-center-margin-right": 16,
        "control-center-margin-bottom": 16,
        "control-center-margin-left": 16,
        "notification-window-width": SWAYNC_OUTER_WIDTH,
    })
    return notification


def render_notification_config(settings: dict, *, base: Path | None = None) -> str:
    return json.dumps(notification_config(settings, base=base), ensure_ascii=False, indent=2) + "\n"


@functools.cache
def _renderer_inputs(renderer) -> tuple[str, ...]:
    return tuple(inspect.signature(renderer).parameters)


def render_files(settings: dict, *, base: Path | None = None, layout: str | None = None, bar: str = "eww") -> dict[str, str]:
    context = _render_context(settings, base)
    return {target: renderer(**{key: context[key] for key in _renderer_inputs(renderer)})
            for target, renderer in RENDERERS.items()}


@contextmanager
def _lock(state_path: Path):
    with io_utils.file_lock(state_path.parent / "appearance.lock"):
        yield


def _staged(path: Path, data: bytes, mode: int) -> Path:
    return io_utils.stage_bytes(path, data, mode)


def _commit(files: dict[Path, bytes], *, private: Path | None = None):
    original = {}
    staged = {}
    committed = []
    synced_dirs: set[Path] = set()
    try:
        for path, data in files.items():
            if path.is_symlink() or path.exists() and not path.is_file():
                raise OSError(f"Refusing to overwrite non-regular theme file / 拒绝覆盖非普通文件: {path}")
            old = path.read_bytes() if path.exists() else None
            mode = stat.S_IMODE(path.stat().st_mode) if old is not None else 0o644
            target_mode = 0o600 if path == private else mode
            if old is not None and old == data and mode == target_mode:
                continue
            original[path] = (old, mode)
            staged[path] = _staged(path, data, target_mode)
        for path, staging in staged.items():
            os.replace(staging, path)
            committed.append(path)
            synced_dirs.add(path.parent)
            with _SETTINGS_CACHE_LOCK:
                _SETTINGS_CACHE.pop(str(path), None)
        for directory in synced_dirs:
            io_utils.fsync_directory(directory)
    except BaseException:
        for path in reversed(committed):
            old, mode = original[path]
            try:
                if old is None:
                    path.unlink(missing_ok=True)
                else:
                    rollback = _staged(path, old, mode)
                    try:
                        os.replace(rollback, path)
                    finally:
                        rollback.unlink(missing_ok=True)
            except OSError:
                pass
            with _SETTINGS_CACHE_LOCK:
                _SETTINGS_CACHE.pop(str(path), None)
        raise
    finally:
        for staging in staged.values():
            staging.unlink(missing_ok=True)


def apply_settings(settings: dict, *, base: Path | None = None, state_path: Path | None = None, bar: str | None = None) -> dict:
    values = validate_settings(settings)
    base = Path(base or BASE).resolve()
    state_path = Path(state_path or preferences_path()).absolute()
    directory = base / "theme"
    if directory.is_symlink():
        raise OSError("Theme directory must not be a symlink / 主题目录不能是符号链接")
    directory.mkdir(parents=True, exist_ok=True)
    from ui_assets import render as render_ui_assets
    with _lock(state_path):
        generated = render_files(values, base=base, bar="eww")
        files = {directory / name: text.encode() for name, text in generated.items()}
        files.update({directory / name: (json.dumps(value, ensure_ascii=False, indent=2) + "\n").encode()
                      for name, value in render_ui_assets(base=base, settings=values).items()})
        files[state_path] = (json.dumps(values, ensure_ascii=False, indent=2) + "\n").encode()
        _commit(files, private=state_path)
    return values


def restore_defaults(*, base: Path | None = None, state_path: Path | None = None) -> dict:
    return apply_settings(DEFAULTS, base=base, state_path=state_path)


if __name__ == "__main__":
    import sys
    if sys.argv[1:] != ["restore-saved"]:
        print("Usage: appearance.py restore-saved", file=sys.stderr)
        raise SystemExit(2)
    saved = preferences_path()
    try:
        if saved.exists():
            apply_settings(json.loads(saved.read_text()))
            print("Saved appearance restored · 已恢复保存的外观设置")
    except (OSError, ValueError, TypeError) as error:
        print(f"Appearance restore failed · 外观恢复失败: {error}", file=sys.stderr)
        raise SystemExit(1)
