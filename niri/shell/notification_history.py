#!/usr/bin/env python3
"""Notification history persistence, pruning limits, and configuration.

Maintains a bounded, time-expiring record of desktop notifications.
Thread-safe and process-safe using atomic staging and file locks.
"""
from __future__ import annotations

from contextlib import contextmanager
import json
import math
import os
from pathlib import Path
import time
import uuid

import io_utils

MAX_HISTORY_BYTES = 16 * 1024 * 1024
HARD_MAX_ENTRIES = 5000

DEFAULT_SETTINGS = {
    "limit": 100,         # Maximum number of stored notifications (0 = unlimited)
    "expire_days": 7,     # Days to keep notifications before expiry (0 = never)
    "enabled": True,      # Whether recording is active
}

LIMIT_CHOICES = (20, 50, 100, 200, 500, 0)
EXPIRE_CHOICES = (1, 3, 7, 14, 30, 0)


def state_dir() -> Path:
    """Return the base state directory for selandia-niri."""
    base = io_utils.xdg_state_home() / "selandia-niri"
    base.mkdir(parents=True, exist_ok=True)
    return base


def history_path() -> Path:
    return state_dir() / "notification_history.json"


def settings_path() -> Path:
    return state_dir() / "notification_settings.json"


@contextmanager
def _lock(lock_name: str = "notification.lock"):
    with io_utils.file_lock(state_dir() / lock_name, timeout=10.0):
        yield


def _atomic_write(target: Path, text: str):
    """Write text atomically via temporary file and replace with 0o600 permissions."""
    io_utils.atomic_write_text(target, text, mode=0o600, fsync_dir=True)


def validate_settings(data: dict) -> dict:
    """Validate and normalize notification history settings."""
    result = dict(DEFAULT_SETTINGS)
    if not isinstance(data, dict):
        return result

    if "limit" in data and not isinstance(data["limit"], bool):
        try:
            limit = int(data["limit"])
            if 0 <= limit <= 5000:
                result["limit"] = limit
        except (ValueError, TypeError):
            pass

    if "expire_days" in data and not isinstance(data["expire_days"], bool):
        try:
            days = float(data["expire_days"])
            if math.isfinite(days) and 0 <= days <= 365:
                result["expire_days"] = int(days) if days.is_integer() else round(days, 2)
        except (ValueError, TypeError):
            pass

    if "enabled" in data:
        result["enabled"] = bool(data["enabled"])

    return result


def load_settings() -> dict:
    path = settings_path()
    try:
        if not path.is_symlink() and path.is_file():
            return validate_settings(json.loads(path.read_text(encoding="utf-8")))
    except (OSError, ValueError, TypeError):
        pass
    return dict(DEFAULT_SETTINGS)


def save_settings(settings: dict) -> dict:
    valid = validate_settings(settings)
    with _lock():
        _atomic_write(settings_path(), json.dumps(valid, indent=2, ensure_ascii=False) + "\n")
        # Re-prune history with the updated settings immediately
        _prune_file(valid)
    return valid


def prune_entries(entries: list[dict], settings: dict | None = None, now: float | None = None) -> list[dict]:
    """Prune a list of notification dictionaries according to expiry and count limit.

    Always sorts newest-first by timestamp.
    """
    if not isinstance(entries, list):
        return []
    cfg = validate_settings(settings) if settings is not None else load_settings()
    current_time = time.time() if now is None else float(now)

    expire_days = cfg.get("expire_days", 0)
    cutoff = (current_time - expire_days * 86400.0) if expire_days > 0 else None

    valid_entries = []
    for item in entries:
        if not isinstance(item, dict):
            continue
        ts = item.get("timestamp")
        if isinstance(ts, bool) or not isinstance(ts, (int, float)) or not math.isfinite(ts):
            ts = current_time
            item = {**item, "timestamp": ts}

        if cutoff is not None and ts < cutoff:
            continue
        valid_entries.append(item)

    # Sort descending by timestamp
    valid_entries.sort(key=lambda x: x.get("timestamp", 0), reverse=True)

    # Apply limit (plus hard safety cap so limit=0 cannot grow without bound on disk).
    limit = cfg.get("limit", 0)
    effective = limit if limit > 0 else HARD_MAX_ENTRIES
    if len(valid_entries) > effective:
        valid_entries = valid_entries[:effective]

    return valid_entries


def _quarantine_corrupt_history(path: Path) -> None:
    try:
        stamp = int(time.time())
        backup = path.with_name(f"{path.name}.corrupt-{stamp}")
        if backup.exists() or backup.is_symlink():
            backup = path.with_name(f"{path.name}.corrupt-{stamp}-{uuid.uuid4().hex[:8]}")
        os.replace(path, backup)
    except OSError:
        pass


def _load_history_unlocked(*, strict_io: bool = False) -> list[dict]:
    path = history_path()
    try:
        info = path.lstat()
    except FileNotFoundError:
        return []
    except OSError:
        if strict_io:
            raise
        return []
    if path.is_symlink() or not path.is_file():
        if strict_io:
            raise OSError(f"Non-regular notification history file: {path}")
        return []
    if info.st_size > MAX_HISTORY_BYTES:
        _quarantine_corrupt_history(path)
        return []
    try:
        raw = path.read_text(encoding="utf-8")
    except OSError:
        if strict_io:
            raise
        return []
    try:
        data = json.loads(raw)
        if isinstance(data, list):
            return data
    except (ValueError, TypeError):
        pass
    # Corrupt JSON or wrong top-level type: preserve a backup instead of silently erasing data.
    _quarantine_corrupt_history(path)
    return []


def _save_history_unlocked(entries: list[dict]):
    path = history_path()
    _atomic_write(path, json.dumps(entries, indent=2, ensure_ascii=False) + "\n")


def _ensure_history_ids(entries: list[dict]) -> bool:
    """Give each stored row a stable identity independent of the daemon ID.

    Notification IDs can be replaced and reused when SwayNC restarts. Persist
    migration while holding the history lock so concurrent readers see the same
    row identities, including legacy rows with duplicate notification IDs.
    """
    seen = set()
    changed = False
    for entry in entries:
        identifier = entry.get("history_id")
        if not isinstance(identifier, str) or not identifier or identifier in seen:
            identifier = uuid.uuid4().hex
            entry["history_id"] = identifier
            changed = True
        seen.add(identifier)
    return changed


def _prune_file(settings: dict | None = None):
    try:
        entries = _load_history_unlocked(strict_io=True)
    except OSError:
        return
    pruned = prune_entries(entries, settings=settings)
    _save_history_unlocked(pruned)


def load_history() -> list[dict]:
    """Return all active notification history records, newest first."""
    with _lock():
        try:
            entries = _load_history_unlocked(strict_io=True)
        except OSError:
            return []
        pruned = prune_entries(entries)
        migrated = _ensure_history_ids(pruned)
        if migrated or len(pruned) != len(entries):
            _save_history_unlocked(pruned)
        return pruned


def _normalize_record(item: dict, now: float) -> dict:
    raw_ts = item.get("timestamp")
    if isinstance(raw_ts, bool) or raw_ts is None:
        timestamp = now
    else:
        try:
            parsed_ts = float(raw_ts)
            timestamp = parsed_ts if math.isfinite(parsed_ts) and parsed_ts > 0 else now
        except (ValueError, TypeError):
            timestamp = now
    raw_urgency = item.get("urgency", 1)
    urgency = raw_urgency if type(raw_urgency) is int and raw_urgency in (0, 1, 2) else 1
    return {
        "history_id": uuid.uuid4().hex,
        "id": item.get("id") or item.get("notification_id") or int(now * 1000),
        "app_name": str(item.get("app_name") or item.get("app") or "").strip()[:80],
        "summary": str(item.get("summary") or item.get("title") or "").strip()[:160],
        "body": str(item.get("body") or item.get("message") or "").strip()[:500],
        "icon": str(item.get("icon") or "").strip()[:120],
        "timestamp": timestamp,
        "urgency": urgency,
        "category": str(item.get("category") or "").strip()[:40],
    }


def _is_recent_duplicate(entries: list[dict], record: dict) -> bool:
    """Detect exact duplicate spam within 1 second among the 5 newest rows."""
    for existing in entries[:5]:
        existing_ts = existing.get("timestamp", 0)
        if (existing.get("app_name") == record["app_name"]
                and existing.get("summary") == record["summary"]
                and existing.get("body") == record["body"]
                and not isinstance(existing_ts, bool)
                and isinstance(existing_ts, (int, float))
                and abs(existing_ts - record["timestamp"]) < 1.0):
            return True
    return False


def record_notifications(items: list[dict]) -> int:
    """Record a batch of notifications in a single locked atomic write.

    Returns the number of non-duplicate notifications stored.
    """
    if not isinstance(items, (list, tuple)) or not items:
        return 0
    now = time.time()
    records = [_normalize_record(item, now) for item in items if isinstance(item, dict)]
    if not records:
        return 0
    with _lock():
        cfg = load_settings()
        if not cfg.get("enabled", True):
            return 0
        try:
            loaded = _load_history_unlocked(strict_io=True)
        except OSError:
            return 0
        entries = [entry for entry in loaded if isinstance(entry, dict)]
        added = 0
        for record in records:
            if _is_recent_duplicate(entries, record):
                continue
            entries.insert(0, record)
            added += 1
        if not added:
            return 0
        pruned = prune_entries(entries, settings=cfg, now=now)
        _ensure_history_ids(pruned)
        _save_history_unlocked(pruned)
    return added


def record_notification(item: dict) -> bool:
    """Record a single incoming notification if history is enabled.

    Returns True if recorded, False if rejected or history is disabled.
    """
    if not isinstance(item, dict):
        return False
    return record_notifications([item]) == 1


_DEFAULT_RECORD_NOTIFICATION = record_notification


def delete_notification(identifier) -> bool:
    """Delete one history row, with a legacy daemon-ID fallback.

    New callers pass history_id. Older clients may still pass a notification
    ID; remove only their first matching row rather than every reused ID.
    """
    if identifier is None or identifier == "":
        return False
    with _lock():
        entries = _load_history_unlocked()
        target = next((index for index, entry in enumerate(entries)
                       if isinstance(entry, dict) and entry.get("history_id") == identifier), None)
        if target is None:
            target = next((index for index, entry in enumerate(entries)
                           if isinstance(entry, dict) and entry.get("id") is not None
                           and str(entry["id"]) == str(identifier)), None)
        if target is not None:
            del entries[target]
            _save_history_unlocked(entries)
            return True
    return False


def clear_history():
    """Clear all stored notification history."""
    with _lock():
        _save_history_unlocked([])
