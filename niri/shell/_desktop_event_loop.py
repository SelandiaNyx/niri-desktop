"""Shared internal event-stream backoff, process reaping, callback, and KDL staging helpers.

Used by ``audio_events``, ``media_events``, ``niri_events``, ``notification_events``,
``ai_backend``, ``bar_backend``, ``display_backend``, ``desktop_settings``, and
``config_files_backend``. Keeping these helpers in one small zero-GTK module avoids
duplicating deadline/backoff polling loops, child-reap sequences, and KDL tree copies.
"""
from __future__ import annotations

from collections.abc import Callable
import logging
from pathlib import Path
import random
import shutil
import subprocess
import threading
import time


def backoff_delay(
    current: float,
    *,
    minimum: float,
    maximum: float,
    jitter: float = 0.0,
) -> float:
    """Return the next capped exponential backoff interval (optional symmetric jitter)."""
    lo = max(0.0, float(minimum))
    hi = max(lo, float(maximum))
    base = min(max(lo, float(current) * 2.0), hi)
    if jitter > 0.0 and base > 0.0:
        span = min(0.5, float(jitter))
        base = base * random.uniform(1.0 - span, 1.0 + span)
        base = max(lo, min(hi, base))
    return base


def sleep_backoff(
    delay: float,
    done: Callable[[], bool],
    wake_event: threading.Event | None = None,
    *,
    poll: float = 0.2,
    jitter: float = 0.15,
    minimum: float = 0.0,
    maximum: float | None = None,
) -> bool:
    """Sleep up to jittered *delay* seconds, waking promptly on *done()* or *wake_event*.

    Returns ``True`` if stopped before the deadline expired, ``False`` otherwise.
    """
    if done():
        return True
    wait = max(0.0, float(delay))
    if wait <= 0.0:
        return done()
    if jitter > 0.0:
        span = min(0.5, float(jitter))
        wait = wait * random.uniform(1.0 - span, 1.0 + span)
        lo = max(0.0, float(minimum))
        if wait < lo:
            wait = lo
        if maximum is not None:
            wait = min(wait, max(lo, float(maximum)))
    step = max(0.005, float(poll))
    deadline = time.monotonic() + wait
    while not done():
        remaining = deadline - time.monotonic()
        if remaining <= 0.0:
            return False
        slice_sec = min(step, remaining)
        if wake_event is not None:
            wake_event.wait(slice_sec)
        else:
            time.sleep(slice_sec)
    return True


def reap_process(
    child: subprocess.Popen | None,
    *,
    terminate_timeout: float = 1.0,
    kill_timeout: float = 1.0,
    close_streams: bool = True,
) -> None:
    """Terminate, wait, kill, wait, and close stdio streams without raising."""
    if child is None:
        return
    try:
        if child.poll() is None:
            try:
                child.terminate()
            except OSError:
                pass
            try:
                child.wait(timeout=terminate_timeout)
            except subprocess.TimeoutExpired:
                try:
                    child.kill()
                except OSError:
                    pass
                try:
                    child.wait(timeout=kill_timeout)
                except subprocess.TimeoutExpired:
                    pass
        else:
            try:
                child.wait(timeout=0.1)
            except subprocess.TimeoutExpired:
                pass
    except OSError:
        pass
    if close_streams:
        for stream in (
            getattr(child, "stdin", None),
            getattr(child, "stdout", None),
            getattr(child, "stderr", None),
        ):
            if stream is not None and not getattr(stream, "closed", False):
                try:
                    stream.close()
                except OSError:
                    pass


def safe_callback(callback: Callable[[], object] | None, logger: logging.Logger, label: str) -> None:
    """Invoke a subscriber callback, logging unexpected errors at debug level."""
    if callback is None:
        return
    try:
        callback()
    except Exception as exc:
        logger.debug("%s callback failed: %s", label, exc)


def copy_kdl_tree(source: Path, destination: Path) -> None:
    """Copy only ``*.kdl`` files from *source* into *destination*, rejecting escaping symlinks."""
    src_root = Path(source)
    src_real = src_root.resolve()
    dst_root = Path(destination)
    for path in src_root.rglob("*.kdl"):
        if path.is_symlink():
            try:
                resolved = path.resolve(strict=True)
            except OSError:
                continue
            if not resolved.is_relative_to(src_real) or not resolved.is_file():
                continue
        elif not path.is_file():
            continue
        target = dst_root / path.relative_to(src_root)
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(path, target)
