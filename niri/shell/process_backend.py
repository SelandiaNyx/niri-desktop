"""Pure-/proc interactive process inspector with safe PID-reuse-resistant signaling."""
from __future__ import annotations

import os
from pathlib import Path
import pwd
import signal
import time

from i18n import tr
import io_utils

_CLK_TCK = os.sysconf(os.sysconf_names.get("SC_CLK_TCK", "SC_CLK_TCK")) if hasattr(os, "sysconf") else 100
_PAGE_SIZE = os.sysconf("SC_PAGE_SIZE") if hasattr(os, "sysconf") else 4096
_PROTECTED_NAMES = frozenset({"systemd", "init", "niri", "niri-session"})


def _read_cmdline(proc_path: str) -> str:
    try:
        raw_cmd = Path(proc_path, "cmdline").read_bytes()
        return raw_cmd.replace(b"\x00", b" ").decode("utf-8", errors="ignore").strip()
    except OSError:
        return ""


class ProcessSampler:
    def __init__(self):
        self._prev: dict[tuple[int, int], tuple[int, float]] = {}
        self._cpus = max(1, os.cpu_count() or 1)

    def sample(self, *, query: str = "", sort_by: str = "cpu", limit: int = 35) -> list[dict]:
        now = time.monotonic()
        needle = query.strip().casefold()
        uid_cache: dict[int, str] = {}
        rows: list[dict] = []
        next_prev: dict[tuple[int, int], tuple[int, float]] = {}
        my_pid = os.getpid()
        my_uid = os.getuid()

        try:
            with os.scandir("/proc") as entries:
                for entry in entries:
                    if not entry.name.isdigit():
                        continue
                    pid = int(entry.name)
                    try:
                        stat_text = Path(entry.path, "stat").read_text(errors="ignore")
                        rparen = stat_text.rfind(")")
                        lparen = stat_text.find("(")
                        if lparen < 0 or rparen < 0:
                            continue
                        comm = stat_text[lparen + 1:rparen]
                        parts = stat_text[rparen + 2:].split()
                        if len(parts) < 22:
                            continue
                        state = parts[0]
                        cpu_ticks = int(parts[11]) + int(parts[12])
                        starttime = int(parts[19])
                        rss_bytes = max(0, int(parts[21])) * _PAGE_SIZE
                        uid = entry.stat().st_uid
                    except (OSError, ValueError, IndexError):
                        continue

                    proc_key = (pid, starttime)
                    prev = self._prev.get(proc_key)
                    cpu_pct = 0.0
                    if prev is not None:
                        dt = now - prev[1]
                        if dt > 0.05 and cpu_ticks >= prev[0]:
                            cpu_pct = max(0.0, ((cpu_ticks - prev[0]) / _CLK_TCK) / dt * 100.0)
                    next_prev[proc_key] = (cpu_ticks, now)

                    if uid not in uid_cache:
                        try:
                            uid_cache[uid] = pwd.getpwuid(uid).pw_name
                        except KeyError:
                            uid_cache[uid] = str(uid)
                    user = uid_cache[uid]

                    cmdline: str | None = None
                    if needle:
                        if needle not in comm.casefold() and needle != str(pid):
                            cmdline = _read_cmdline(entry.path)
                            if needle not in cmdline.casefold():
                                continue

                    protected = pid <= 1 or pid == my_pid or comm in _PROTECTED_NAMES or uid != my_uid
                    rows.append({
                        "pid": pid,
                        "starttime": starttime,
                        "name": comm,
                        "user": user,
                        "state": state,
                        "cpu": round(cpu_pct, 1),
                        "rss": rss_bytes,
                        "cmdline": cmdline,
                        "_path": entry.path,
                        "protected": protected,
                    })
        except OSError:
            return []

        self._prev = next_prev
        if sort_by == "memory":
            rows.sort(key=lambda r: (-r["rss"], -r["cpu"], r["pid"]))
        elif sort_by == "name":
            rows.sort(key=lambda r: (r["name"].casefold(), r["pid"]))
        else:
            rows.sort(key=lambda r: (-r["cpu"], -r["rss"], r["pid"]))

        top = rows[:limit]
        for row in top:
            proc_path = row.pop("_path")
            if row["cmdline"] is None:
                row["cmdline"] = _read_cmdline(proc_path)
            row["cmdline"] = (row["cmdline"] or "")[:200] or row["name"]
        return top


def signal_process(pid: int, *, force: bool = False, starttime: int | None = None) -> None:
    if pid <= 1 or pid == os.getpid():
        raise PermissionError(tr("Cannot terminate protected system or panel process", "不能终止受保护的系统或当前面板进程"))
    sig = signal.SIGKILL if force else signal.SIGTERM
    pidfd: int | None = None
    if hasattr(os, "pidfd_open") and hasattr(signal, "pidfd_send_signal"):
        try:
            pidfd = os.pidfd_open(pid, 0)
        except ProcessLookupError:
            raise RuntimeError(tr("Process no longer exists", "该进程已退出"))
        except OSError:
            pidfd = None
    try:
        parsed = io_utils.read_proc_stat_fields(pid)
        if parsed is None:
            raise RuntimeError(tr("Process no longer exists", "该进程已退出"))
        _state, live_start = parsed
        if starttime is not None and live_start != starttime:
            raise RuntimeError(tr("Process exited and PID was reused", "原进程已退出且 PID 已被复用"))
        try:
            comm = Path(f"/proc/{pid}/comm").read_text(encoding="utf-8", errors="ignore").strip()
        except OSError:
            raise RuntimeError(tr("Process no longer exists", "该进程已退出")) from None
        if comm in _PROTECTED_NAMES:
            raise PermissionError(tr(f"Protected compositor/system process: {comm}", f"受保护的核心进程：{comm}"))
        try:
            if pidfd is not None:
                signal.pidfd_send_signal(pidfd, sig)
            else:
                os.kill(pid, sig)
        except PermissionError as err:
            raise PermissionError(tr("Insufficient permission to signal this process", "没有权限终止该进程")) from err
        except ProcessLookupError:
            return
    finally:
        if pidfd is not None:
            try:
                os.close(pidfd)
            except OSError:
                pass
