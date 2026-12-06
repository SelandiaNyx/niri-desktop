"""Unified systemd user & system service inspector and safe controller."""
from __future__ import annotations

import json
import shutil
import subprocess

from i18n import tr
import io_utils
import polkit_helper


def _systemctl(scope: str, args: list[str], *, timeout: int = 10) -> subprocess.CompletedProcess:
    if not shutil.which("systemctl"):
        raise RuntimeError(tr("systemctl is unavailable", "systemctl 不可用"))
    prefix = ["systemctl", "--user"] if scope == "user" else ["systemctl"]
    try:
        return subprocess.run([*prefix, *args], capture_output=True, text=True, env=io_utils.c_utf8_env(), timeout=timeout)
    except subprocess.TimeoutExpired as err:
        raise RuntimeError(tr("systemctl timed out", "systemctl 执行超时")) from err
    except (OSError, subprocess.SubprocessError) as err:
        raise RuntimeError(str(err)) from err


def list_units(scope: str = "user", *, query: str = "", state_filter: str = "all", limit: int = 80) -> list[dict]:
    """List systemd .service units (including unloaded unit files) for ``user`` or ``system`` scope."""
    if scope not in ("user", "system"):
        raise ValueError("scope must be user or system")
    if isinstance(limit, bool) or not isinstance(limit, int) or limit <= 0:
        raise ValueError("limit must be a positive integer")
    res = _systemctl(scope, ["list-units", "--type=service", "--all", "--output=json", "--no-pager"])
    if res.returncode != 0:
        detail = (res.stderr or res.stdout).strip()[:200]
        raise RuntimeError(detail or tr("Failed to query systemd units", "无法查询 systemd 服务列表"))
    units_raw: list[dict] = []
    if res.stdout.strip():
        try:
            parsed = json.loads(res.stdout)
            if isinstance(parsed, list):
                units_raw = [entry for entry in parsed if isinstance(entry, dict)]
        except ValueError:
            units_raw = []

    # Map enabled/disabled unit-file state
    uf_res = _systemctl(scope, ["list-unit-files", "--type=service", "--output=json", "--no-pager"])
    file_states: dict[str, str] = {}
    if uf_res.returncode == 0 and uf_res.stdout.strip():
        try:
            parsed_files = json.loads(uf_res.stdout)
            if isinstance(parsed_files, list):
                for item in parsed_files:
                    if not isinstance(item, dict):
                        continue
                    name = item.get("unit_file") or ""
                    if isinstance(name, str) and name:
                        file_states[name] = str(item.get("state") or "")
        except ValueError:
            pass

    needle = query.strip().casefold() if isinstance(query, str) else ""
    items = []
    seen_units: set[str] = set()
    for entry in units_raw:
        unit = str(entry.get("unit") or "")
        if not unit:
            continue
        seen_units.add(unit)
        active = str(entry.get("active") or "unknown")
        sub = str(entry.get("sub") or "")
        desc = str(entry.get("description") or "")
        enabled = file_states.get(unit, "")
        if state_filter == "active" and active != "active":
            continue
        if state_filter == "failed" and active != "failed":
            continue
        if state_filter == "inactive" and active not in ("inactive", "deactivating"):
            continue
        if needle and needle not in unit.casefold() and needle not in desc.casefold():
            continue
        items.append({
            "unit": unit, "scope": scope, "active": active, "sub": sub,
            "enabled": enabled, "description": desc,
        })

    # Merge unloaded non-template service unit files so stopped/disabled services stay discoverable.
    if state_filter in ("all", "inactive"):
        for unit, enabled in file_states.items():
            if unit in seen_units or "@." in unit:
                continue
            if needle and needle not in unit.casefold():
                continue
            items.append({
                "unit": unit, "scope": scope, "active": "inactive", "sub": "dead",
                "enabled": enabled, "description": "",
            })

    items.sort(key=lambda x: (0 if x["active"] == "failed" else (1 if x["active"] == "active" else 2), x["unit"].casefold()))
    return items[:limit]


def control_unit(scope: str, unit: str, action: str) -> str:
    """Start, stop, restart, enable or disable a user or system unit."""
    if scope not in ("user", "system"):
        raise ValueError(tr("Unsupported systemd scope", "不支持的 systemd 作用域"))
    if action not in ("start", "stop", "restart", "enable", "disable"):
        raise ValueError(tr("Unsupported unit action", "不支持的服务动作"))
    if not polkit_helper.is_valid_unit_name(unit):
        raise ValueError(tr("Invalid systemd unit name", "无效的 systemd 单元名称"))
    if scope == "system":
        return polkit_helper.systemctl_system(action, unit)
    res = _systemctl("user", [action, "--", unit], timeout=15)
    if res.returncode != 0:
        raise RuntimeError((res.stderr or res.stdout).strip() or tr("User service action failed", "用户服务操作失败"))
    return res.stdout.strip()
