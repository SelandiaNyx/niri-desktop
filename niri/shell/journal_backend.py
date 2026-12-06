"""Structured journalctl log reader with severity/unit/keyword filtering."""
from __future__ import annotations

import datetime
import json
import os
import re
import shutil
import subprocess

import _sys_common
from i18n import tr
import io_utils

ENV = dict(os.environ, LC_ALL="C")  # Backward-compatible export; calls use io_utils.c_utf8_env().
_UNIT_RE = _sys_common.UNIT_NAME_RE
PRIORITIES = {
    "err": "3",
    "warning": "4",
    "info": "6",
}


def read_logs(*, scope: str = "user", severity: str = "warning", unit: str = "", query: str = "", limit: int = 120) -> list[dict]:
    """Read recent structured journal entries without blocking or shell usage."""
    if scope not in ("user", "system"):
        raise ValueError(tr("Unsupported journal scope", "不支持的日志作用域"))
    if isinstance(limit, bool) or not isinstance(limit, int) or limit <= 0:
        raise ValueError(tr("Log limit must be a positive integer", "日志条数上限必须为正整数"))
    if not shutil.which("journalctl"):
        return []
    argv = ["journalctl", "--no-pager", "--output=json", "-n", str(max(20, min(400, limit))), "-b"]
    if scope == "user":
        argv.append("--user")
    if severity in PRIORITIES:
        argv.extend(["-p", PRIORITIES[severity]])
    cleaned_unit = unit.strip() if isinstance(unit, str) else ""
    if cleaned_unit:
        if not _UNIT_RE.fullmatch(cleaned_unit):
            return []
        argv.extend(["-u", cleaned_unit])

    try:
        res = subprocess.run(argv, capture_output=True, text=True, env=io_utils.c_utf8_env(), timeout=10)
    except (OSError, subprocess.SubprocessError):
        return []
    if res.returncode != 0 and not res.stdout:
        return []

    needle = query.strip().casefold() if isinstance(query, str) else ""
    entries = []
    for line in res.stdout.splitlines():
        if not line.strip():
            continue
        try:
            obj = json.loads(line)
        except ValueError:
            continue
        if not isinstance(obj, dict):
            continue
        msg = obj.get("MESSAGE", "")
        if isinstance(msg, list):
            try:
                msg = bytes(msg).decode("utf-8", errors="replace")
            except (TypeError, ValueError):
                msg = str(msg)
        msg = str(msg).strip()
        if not msg:
            continue
        src = str(obj.get("_SYSTEMD_USER_UNIT") or obj.get("_SYSTEMD_UNIT") or obj.get("SYSLOG_IDENTIFIER") or "system")
        if needle and needle not in msg.casefold() and needle not in src.casefold():
            continue
        try:
            prio = int(obj.get("PRIORITY", 6))
        except (TypeError, ValueError):
            prio = 6
        ts_us = obj.get("__REALTIME_TIMESTAMP")
        ts_str = ""
        if ts_us and str(ts_us).isdigit():
            try:
                dt = datetime.datetime.fromtimestamp(int(ts_us) / 1_000_000)
                ts_str = dt.strftime("%H:%M:%S")
            except (OSError, ValueError, OverflowError):
                pass
        level = "err" if prio <= 3 else ("warn" if prio == 4 else "info")
        entries.append({"time": ts_str, "unit": src, "level": level, "priority": prio, "message": msg[:500]})

    entries.reverse()
    return entries[:limit]


def format_plain_report(entries: list[dict]) -> str:
    if not entries:
        return tr("No matching journal entries.", "没有匹配的日志记录。")
    return "\n".join(f"[{e['time']}] [{e['level'].upper()}] {e['unit']}: {e['message']}" for e in entries)
