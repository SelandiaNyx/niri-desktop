#!/usr/bin/env python3
"""Reload styling and let systemd own the bar's complete process lifecycle."""
from __future__ import annotations

import json
import os
from pathlib import Path
import signal
import stat
import subprocess
import sys
import time

from appearance import BASE, _lock, load_settings, preferences_path
import i18n
from i18n import tr
import io_utils


def run(arguments: list[str], *, timeout: float = 5) -> str:
    result = subprocess.run(arguments, capture_output=True, text=True, timeout=timeout)
    if result.returncode:
        raise RuntimeError(result.stderr.strip() or result.stdout.strip()
                           or tr("Command failed: ", "命令失败：") + " ".join(arguments))
    return result.stdout.strip()


COMPONENT_UNITS = {
    "notifications": "swaync.service",
}


def unit_name(component: str) -> str:
    return COMPONENT_UNITS.get(component, f"selandia-niri@{component}.service")


def service(component: str, *arguments: str) -> str:
    return run(["systemctl", "--user", *arguments, unit_name(component)])


def active(component: str) -> bool:
    return service(component, "show", "--property=ActiveState", "--value") == "active"


def masked(component: str) -> bool:
    return service(component, "show", "--property=UnitFileState", "--value") in ("masked", "masked-runtime")


def recover(component: str):
    # A manual recovery must clear start-limit-hit left by earlier releases.
    service(component, "reset-failed")
    service(component, "start")
    if not active(component):
        raise RuntimeError(f"{component}: " + tr("Service did not start", "服务未能启动"))


def validate_css(base: Path):
    """Validate GTK 3 and GTK 4 theme CSS inside short-lived subprocesses.

    Running GTK 3 ``Gtk.CssProvider`` in-process is unsafe when called from a
    Control Center background worker thread (GTK 3 is strictly main-thread only).
    """
    eww_css = base / "theme/eww.css"
    if eww_css.is_file():
        res3 = subprocess.run(
            [sys.executable, "-B", "-c",
             "import gi,os,sys; os.environ['NO_AT_BRIDGE']='1'; gi.require_version('Gtk','3.0'); "
             "from gi.repository import Gtk; errs=[]; p=Gtk.CssProvider(); "
             "p.connect('parsing-error', lambda _p,_s,e: errs.append(f'{sys.argv[1]}: {e.message}')); "
             "p.load_from_path(sys.argv[1]); "
             "sys.exit('\\n'.join(errs)) if errs else None",
             str(eww_css)],
            capture_output=True, text=True, timeout=5,
        )
        if res3.returncode:
            raise RuntimeError(res3.stderr.strip() or res3.stdout.strip()
                               or tr("Invalid status bar stylesheet", "状态栏样式校验失败"))
    swaync_css = base / "theme/swaync.css"
    if not swaync_css.is_file():
        swaync_css = base / "swaync/style.css"
    result = subprocess.run(
        [sys.executable, "-B", "-c",
         "import gi,os,sys; os.environ['NO_AT_BRIDGE']='1'; gi.require_version('Gtk','4.0'); "
         "from gi.repository import Gtk; errs=[]; p=Gtk.CssProvider(); "
         "p.connect('parsing-error', lambda _p,_s,e: errs.append(f'{sys.argv[1]}: {e.message}')); "
         "p.load_from_path(sys.argv[1]); "
         "sys.exit('\\n'.join(errs)) if errs else None",
         str(swaync_css)],
        capture_output=True, text=True, timeout=5,
    )
    if result.returncode:
        raise RuntimeError(result.stderr.strip() or result.stdout.strip()
                           or tr("Invalid notification stylesheet", "通知样式校验失败"))


def _is_bar_supervisor(pid: int, starttime: int | None = None) -> bool:
    """Verify *pid* is our live bar_backend.py supervisor (prevents SIGUSR1 on PID reuse)."""
    return io_utils.verify_pid_cmdline(pid, "bar_backend.py", starttime=starttime)


def _read_eww_runtime(runtime_info: Path) -> dict | None:
    try:
        info = runtime_info.lstat()
        if info.st_uid != os.getuid() or not stat.S_ISREG(info.st_mode):
            return None
        data = json.loads(runtime_info.read_text(encoding="utf-8"))
        return data if isinstance(data, dict) else None
    except (OSError, ValueError, TypeError):
        return None


def _hot_reload_eww(base: Path, *, full: bool = False) -> bool:
    """Hot-reload Eww in-place without restarting selandia-niri@waybar.service.

    - Fast path (CSS-only): when font_size, language, and full=False are unchanged,
      rewrites eww.css so Eww's file watcher reloads styles with zero flicker.
    - Full yuck/font/language path: signals bar_backend.py with SIGUSR1 to update
      exclusive_zone, re-render eww.yuck + eww.css, and run ``eww reload`` live.
    - Falls back to a systemd service restart only if runtime metadata is missing,
      untrusted, stale, or the supervisor does not confirm the reload in time.
    """
    runtime_dir = io_utils.xdg_runtime_dir()
    runtime_info = runtime_dir / "selandia-eww-runtime.json"
    try:
        data = _read_eww_runtime(runtime_info)
        if not data or data.get("ready") is not True:
            return False
        recorded_base = data.get("base")
        if isinstance(recorded_base, str) and recorded_base:
            if Path(recorded_base).resolve() != Path(base).resolve():
                return False
        daemon_pid = data.get("daemon_pid")
        if type(daemon_pid) is not int or daemon_pid <= 0:
            return False
        os.kill(daemon_pid, 0)
        config_dir = Path(str(data.get("config") or ""))
        cfg_stat = config_dir.lstat()
        if cfg_stat.st_uid != os.getuid() or not stat.S_ISDIR(cfg_stat.st_mode):
            return False
        eww_css = config_dir / "eww.css"
        css_stat = eww_css.lstat()
        if css_stat.st_uid != os.getuid() or not stat.S_ISREG(css_stat.st_mode):
            return False

        cur_size = float(load_settings()["font_size"])
        cur_lang = i18n.get_language()
        recorded_size = data.get("font_size")
        recorded_lang = data.get("language")
        same_size = recorded_size is not None and float(recorded_size) == cur_size
        same_lang = recorded_lang is None or recorded_lang == cur_lang

        if not full and same_size and same_lang:
            io_utils.atomic_write_text(
                eww_css,
                "@import " + json.dumps(str(base / "theme/eww.css")) + ";\n",
                mode=stat.S_IMODE(css_stat.st_mode),
                fsync_dir=False,
                reject_symlink=True,
                mkdir_parents=False,
            )
            return True

        supervisor_pid = data.get("supervisor_pid")
        supervisor_start = data.get("supervisor_starttime")
        prev_seq = data.get("reload_seq")
        if (type(supervisor_pid) is not int or supervisor_pid <= 0
                or supervisor_pid == os.getpid() or type(prev_seq) is not int):
            return False
        if not _is_bar_supervisor(
            supervisor_pid,
            starttime=supervisor_start if type(supervisor_start) is int else None,
        ):
            return False
        os.kill(supervisor_pid, signal.SIGUSR1)
        deadline = time.monotonic() + 5.0
        while time.monotonic() < deadline:
            updated = _read_eww_runtime(runtime_info)
            if (updated and updated.get("ready") is True
                    and type(updated.get("reload_seq")) is int
                    and updated["reload_seq"] > prev_seq):
                return True
            time.sleep(0.05)
        return False
    except (OSError, ValueError, TypeError, KeyError):
        return False


def _hot_reload_eww_css(base: Path) -> bool:
    """Backward-compatible alias for CSS-only hot reload."""
    return _hot_reload_eww(base, full=False)


def reload_components(*, full: bool = False, base: Path = BASE):
    failures = []
    # Use the writer's stable lock while validating CSS and reloading notifications/bar.
    # Release appearance.lock BEFORE synchronous wallpaper IPC reload to avoid an AB-BA
    # deadlock when wallpaper.py concurrently applies a wallpaper theme seed.
    with _lock(preferences_path()):
        validate_css(base)
        try:
            if not masked("notifications"):
                if not active("notifications"):
                    recover("notifications")
                # No client call until the managed daemon owns its bus name. This
                # prevents D-Bus from activating a daemon with an unrelated config.
                run(["gdbus", "wait", "--session", "--timeout", "3", "org.erikreider.swaync.cc"])
                if full:
                    run(["swaync-client", "--skip-wait", "--reload-config"])
                run(["swaync-client", "--skip-wait", "--reload-css"])
        except (OSError, RuntimeError, subprocess.SubprocessError) as error:
            failures.append(tr("Notifications: ", "通知：") + str(error))
        try:
            if not masked("waybar"):
                if active("waybar"):
                    if not _hot_reload_eww(base, full=full):
                        # Compatibility unit name: this service now runs only Eww.
                        # systemd owns and reaps its complete process group.
                        service("waybar", "reset-failed")
                        service("waybar", "restart")
                        if not active("waybar"):
                            raise RuntimeError("waybar: " + tr("Service did not start", "服务未能启动"))
                else:
                    recover("waybar")
        except (OSError, RuntimeError, subprocess.SubprocessError) as error:
            failures.append(tr("Status bar: ", "状态栏：") + str(error))
    if full:
        try:
            if not masked("wallpaper"):
                if active("wallpaper"):
                    import wallpaper_remote
                    remote = wallpaper_remote.request("reload")
                    if remote is wallpaper_remote.NO_SERVICE:
                        service("wallpaper", "reset-failed")
                        service("wallpaper", "restart")
                else:
                    recover("wallpaper")
        except (OSError, RuntimeError, subprocess.SubprocessError) as error:
            failures.append(tr("Wallpaper: ", "壁纸：") + str(error))
    if failures:
        raise RuntimeError("\n".join(failures))


def main() -> int:
    if sys.argv[1:] not in (["theme"], ["all"]):
        print(tr("Usage: ", "用法：") + "reload_components.py {theme|all}", file=sys.stderr)
        return 2
    try:
        reload_components(full=sys.argv[1] == "all")
    except Exception as error:
        print(tr("Reload failed: ", "重载失败：") + str(error), file=sys.stderr)
        return 1
    print(tr("Desktop reloaded", "桌面已重载"))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
