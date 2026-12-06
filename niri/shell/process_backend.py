"""Pure-/proc interactive process inspector with safe PID-reuse-resistant signaling."""
from __future__ import annotations

import heapq
import os
import pwd
import signal
import threading
import time

from i18n import tr
import io_utils

_CLK_TCK = os.sysconf(os.sysconf_names.get("SC_CLK_TCK", "SC_CLK_TCK")) if hasattr(os, "sysconf") else 100
_PAGE_SIZE = os.sysconf("SC_PAGE_SIZE") if hasattr(os, "sysconf") else 4096
_PROTECTED_NAMES = frozenset({"systemd", "init", "niri", "niri-session"})
_UID_CACHE_TTL = 60.0


def _read_cmdline(proc_path: str) -> str:
    try:
        with open(f"{proc_path}/cmdline", "rb") as handle:
            raw_cmd = handle.read(4096)
        return raw_cmd.replace(b"\x00", b" ").decode("utf-8", errors="ignore").strip()
    except OSError:
        return ""


class ProcessSampler:
    def __init__(self) -> None:
        self._prev: dict[tuple[int, int], tuple[int, float]] = {}
        self._cpus = max(1, os.cpu_count() or 1)
        self._uid_cache: dict[int, str] = {}
        self._uid_cache_ts: float = 0.0
        self._lock = threading.Lock()

    def _resolve_user(self, uid: int, now: float) -> str:
        if now - self._uid_cache_ts > _UID_CACHE_TTL or len(self._uid_cache) > 512:
            self._uid_cache.clear()
            self._uid_cache_ts = now
        user = self._uid_cache.get(uid)
        if user is None:
            try:
                user = pwd.getpwuid(uid).pw_name
            except KeyError:
                user = str(uid)
            self._uid_cache[uid] = user
        return user

    def sample(self, *, query: str = "", sort_by: str = "cpu", limit: int = 35) -> list[dict]:
        if isinstance(limit, bool) or not isinstance(limit, int):
            raise ValueError("limit must be an integer")
        if limit <= 0:
            return []
        with self._lock:
            now = time.monotonic()
            needle = query.strip().casefold() if isinstance(query, str) else ""
            rows: list[dict] = []
            next_prev: dict[tuple[int, int], tuple[int, float]] = {}
            my_pid = os.getpid()
            my_uid = os.getuid()
            prev_map = self._prev
            inv_clk = 100.0 / _CLK_TCK

            try:
                with os.scandir("/proc") as entries:
                    for entry in entries:
                        name_str = entry.name
                        if not (name_str.isascii() and name_str.isdigit()):
                            continue
                        pid = int(name_str)
                        try:
                            with open(f"{entry.path}/stat", "rb") as handle:
                                stat_raw = handle.read(4096)
                            rparen = stat_raw.rfind(b")")
                            lparen = stat_raw.find(b"(")
                            if lparen < 0 or rparen < 0:
                                continue
                            comm = stat_raw[lparen + 1:rparen].decode("utf-8", errors="ignore")
                            parts = stat_raw[rparen + 2:].split()
                            if len(parts) < 22:
                                continue
                            state = parts[0].decode("ascii", errors="ignore")
                            cpu_ticks = int(parts[11]) + int(parts[12])
                            starttime = int(parts[19])
                            rss_bytes = max(0, int(parts[21])) * _PAGE_SIZE
                            uid = entry.stat().st_uid
                        except (OSError, ValueError, IndexError):
                            continue

                        proc_key = (pid, starttime)
                        prev = prev_map.get(proc_key)
                        cpu_pct = 0.0
                        if prev is not None:
                            dt = now - prev[1]
                            if dt > 0.05 and cpu_ticks >= prev[0]:
                                cpu_pct = max(0.0, (cpu_ticks - prev[0]) * inv_clk / dt)
                        next_prev[proc_key] = (cpu_ticks, now)

                        cmdline: str | None = None
                        if needle:
                            if needle not in comm.casefold() and needle != name_str:
                                cmdline = _read_cmdline(entry.path)
                                if needle not in cmdline.casefold():
                                    continue

                        rows.append({
                            "pid": pid,
                            "starttime": starttime,
                            "name": comm,
                            "user": self._resolve_user(uid, now),
                            "state": state,
                            "cpu": round(cpu_pct, 1),
                            "rss": rss_bytes,
                            "cmdline": cmdline,
                            "_path": entry.path,
                            "protected": pid <= 1 or pid == my_pid or comm in _PROTECTED_NAMES or uid != my_uid,
                        })
            except OSError:
                return []

            self._prev = next_prev

        if sort_by == "memory":
            key_fn = lambda r: (-r["rss"], -r["cpu"], r["pid"])
        elif sort_by == "name":
            key_fn = lambda r: (r["name"].casefold(), r["pid"])
        else:
            key_fn = lambda r: (-r["cpu"], -r["rss"], r["pid"])

        top = heapq.nsmallest(limit, rows, key=key_fn) if limit < len(rows) // 2 else sorted(rows, key=key_fn)[:limit]
        for row in top:
            proc_path = row.pop("_path")
            if row["cmdline"] is None:
                row["cmdline"] = _read_cmdline(proc_path)
            row["cmdline"] = (row["cmdline"] or "")[:200] or row["name"]
        return top


def signal_process(pid: int, *, force: bool = False, starttime: int | None = None) -> None:
    if type(pid) is not int or pid <= 1 or pid == os.getpid():
        raise PermissionError(tr("Cannot terminate protected system or panel process", "不能终止受保护的系统或当前面板进程"))
    if starttime is not None and type(starttime) is not int:
        raise ValueError(tr("Invalid process start time", "无效的进程启动时间"))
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
            with open(f"/proc/{pid}/comm", "r", encoding="utf-8", errors="ignore") as handle:
                comm = handle.read(64).strip()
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
