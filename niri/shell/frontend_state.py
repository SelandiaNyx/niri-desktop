"""Persistent Omni-Control OS 3.0 state store, strictly synced 1:1 with capability_registry.

Only keys registered in ``capability_registry.CAPABILITIES`` exist here ("Not on
the menu -> Chef does not cook"). Unwired controls default to honest False/idle
values and are prevented from being toggled by ``capability_registry.apply_value``.
"""
from __future__ import annotations

import atexit
import copy
import json
import os
from pathlib import Path
import tempfile
import threading
import time
from typing import Any

import capability_registry

_LOCK = threading.Lock()
_CACHE: dict[str, Any] | None = None
_CACHE_PATH: Path | None = None
_CACHE_SIG: tuple[int, int, int, int] | None = None
_LAST_MIRROR_SAVE: float = 0.0
_MIRROR_DIRTY: bool = False
_MIRROR_TIMER: threading.Timer | None = None
_MIRROR_INTERVAL_SEC: float = 2.0

DEFAULTS: dict[str, object] = capability_registry.DEFAULTS


def _clone_value(value: Any) -> Any:
    if isinstance(value, (dict, list, set)):
        return copy.deepcopy(value)
    return value


def _same_value(left: Any, right: Any) -> bool:
    """Strict equality preventing Python's ``True == 1`` / ``False == 0`` aliasing."""
    return type(left) is type(right) and left == right


def _cancel_mirror_timer_unlocked() -> None:
    global _MIRROR_TIMER
    if _MIRROR_TIMER is not None:
        _MIRROR_TIMER.cancel()
        _MIRROR_TIMER = None


def state_path() -> Path:
    return Path(os.environ.get("XDG_STATE_HOME", str(Path.home() / ".local/state"))) / "selandia-niri/omni_frontend_state.json"


def _stat_sig(path: Path) -> tuple[int, int, int, int] | None:
    try:
        info = path.stat()
        return (info.st_dev, info.st_ino, info.st_mtime_ns, info.st_size)
    except OSError:
        return None


def _load_unlocked() -> dict[str, Any]:
    global _CACHE, _CACHE_PATH, _CACHE_SIG, _MIRROR_DIRTY, _LAST_MIRROR_SAVE
    path = state_path()
    sig = _stat_sig(path)
    if _CACHE is not None and _CACHE_PATH == path and (_MIRROR_DIRTY or _CACHE_SIG == sig):
        return _CACHE
    if _CACHE_PATH is not None and _CACHE_PATH != path:
        # Discard pending throttled mirror timer bound to the previous XDG_STATE_HOME.
        _cancel_mirror_timer_unlocked()
        _MIRROR_DIRTY = False
        _LAST_MIRROR_SAVE = 0.0
    merged: dict[str, Any] = {k: _clone_value(v) for k, v in DEFAULTS.items()}
    if sig is not None:
        try:
            raw = json.loads(path.read_text(encoding="utf-8"))
            if isinstance(raw, dict):
                # Ignore any legacy/orphan keys not present in the canonical registry.
                for k, v in raw.items():
                    if k in DEFAULTS:
                        merged[k] = v
        except (OSError, ValueError, TypeError):
            pass
    _CACHE = merged
    _CACHE_PATH = path
    _CACHE_SIG = sig
    return _CACHE


def _save_unlocked(data: dict[str, Any], path: Path | None = None) -> None:
    global _CACHE_SIG
    target = path if path is not None else (_CACHE_PATH or state_path())
    target.parent.mkdir(parents=True, exist_ok=True)
    filtered = {k: v for k, v in data.items() if k in DEFAULTS}
    fd, tmp = tempfile.mkstemp(prefix=".omni_state.", dir=target.parent)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as fh:
            json.dump(filtered, fh, ensure_ascii=False, indent=2, sort_keys=True)
            fh.write("\n")
        os.replace(tmp, target)
        if target == _CACHE_PATH:
            _CACHE_SIG = _stat_sig(target)
    except BaseException:
        Path(tmp).unlink(missing_ok=True)
        raise


def get(key: str, default: Any = None) -> Any:
    with _LOCK:
        data = _load_unlocked()
        if key in data:
            return _clone_value(data[key])
        return _clone_value(DEFAULTS.get(key, default))


def set_value(key: str, value: Any) -> None:
    global _MIRROR_DIRTY, _LAST_MIRROR_SAVE
    if key not in DEFAULTS:
        raise KeyError(f"Unregistered capability key: {key}")
    with _LOCK:
        data = _load_unlocked()
        data[key] = _clone_value(value)
        try:
            _save_unlocked(data, _CACHE_PATH)
            _cancel_mirror_timer_unlocked()
            _MIRROR_DIRTY = False
            _LAST_MIRROR_SAVE = time.monotonic()
        except OSError:
            pass


def reset_prefix(prefix: str) -> None:
    global _MIRROR_DIRTY, _LAST_MIRROR_SAVE
    with _LOCK:
        data = _load_unlocked()
        for key, default_val in DEFAULTS.items():
            if key.startswith(prefix):
                data[key] = _clone_value(default_val)
        try:
            _save_unlocked(data, _CACHE_PATH)
            _cancel_mirror_timer_unlocked()
            _MIRROR_DIRTY = False
            _LAST_MIRROR_SAVE = time.monotonic()
        except OSError:
            pass


def export_all() -> dict[str, Any]:
    with _LOCK:
        return {k: _clone_value(v) for k, v in _load_unlocked().items()}


def _flush_mirror_timer(expected_path: Path | None = None) -> None:
    global _MIRROR_TIMER, _MIRROR_DIRTY, _LAST_MIRROR_SAVE
    with _LOCK:
        _MIRROR_TIMER = None
        if not _MIRROR_DIRTY or _CACHE is None or _CACHE_PATH is None:
            return
        if expected_path is not None and _CACHE_PATH != expected_path:
            return
        try:
            _save_unlocked(_CACHE, _CACHE_PATH)
            _LAST_MIRROR_SAVE = time.monotonic()
            _MIRROR_DIRTY = False
        except OSError:
            pass


def mirror(key: str, value: Any) -> None:
    """Mirror a live-probed value into the cache and throttle disk writes (<= 1 per 2 s).

    The JSON file is strictly a cache/mirror, never an authority over live system state.
    """
    global _LAST_MIRROR_SAVE, _MIRROR_DIRTY, _MIRROR_TIMER
    if key not in DEFAULTS:
        return
    with _LOCK:
        data = _load_unlocked()
        if key in data and _same_value(data[key], value):
            return
        data[key] = _clone_value(value)
        target_path = _CACHE_PATH
        now = time.monotonic()
        if _LAST_MIRROR_SAVE == 0.0 or (now - _LAST_MIRROR_SAVE) >= _MIRROR_INTERVAL_SEC:
            try:
                _save_unlocked(data, target_path)
                _cancel_mirror_timer_unlocked()
                _LAST_MIRROR_SAVE = now
                _MIRROR_DIRTY = False
            except OSError:
                _MIRROR_DIRTY = True
        else:
            _MIRROR_DIRTY = True
            if _MIRROR_TIMER is None:
                delay = max(0.05, _MIRROR_INTERVAL_SEC - (now - _LAST_MIRROR_SAVE))
                timer = threading.Timer(delay, _flush_mirror_timer, args=(target_path,))
                timer.daemon = True
                _MIRROR_TIMER = timer
                timer.start()


def flush_mirror() -> None:
    """Force-flush any pending throttled mirror writes to disk."""
    global _MIRROR_DIRTY, _LAST_MIRROR_SAVE
    with _LOCK:
        _cancel_mirror_timer_unlocked()
        if _MIRROR_DIRTY and _CACHE is not None and _CACHE_PATH is not None:
            try:
                _save_unlocked(_CACHE, _CACHE_PATH)
                _LAST_MIRROR_SAVE = time.monotonic()
                _MIRROR_DIRTY = False
            except OSError:
                pass


def _flush_on_exit() -> None:
    """Flush pending mirror updates on clean exit without recreating deleted temp dirs."""
    global _MIRROR_DIRTY, _LAST_MIRROR_SAVE
    with _LOCK:
        _cancel_mirror_timer_unlocked()
        if _MIRROR_DIRTY and _CACHE is not None and _CACHE_PATH is not None:
            if not _CACHE_PATH.parent.is_dir():
                _MIRROR_DIRTY = False
                return
            try:
                _save_unlocked(_CACHE, _CACHE_PATH)
                _LAST_MIRROR_SAVE = time.monotonic()
                _MIRROR_DIRTY = False
            except OSError:
                pass


atexit.register(_flush_on_exit)


def clear_cache() -> None:
    global _CACHE, _CACHE_PATH, _CACHE_SIG, _LAST_MIRROR_SAVE, _MIRROR_DIRTY
    with _LOCK:
        _cancel_mirror_timer_unlocked()
        _CACHE = None
        _CACHE_PATH = None
        _CACHE_SIG = None
        _LAST_MIRROR_SAVE = 0.0
        _MIRROR_DIRTY = False
