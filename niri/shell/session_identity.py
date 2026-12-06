"""Only the compositor owned by niri.service may export session environment."""
from __future__ import annotations

from collections.abc import Mapping
import os
from pathlib import Path
import socket
import struct
import subprocess
import sys
from typing import Callable


def peer(path: str | os.PathLike[str]) -> tuple[int, int, int]:
    """Return ``(pid, uid, gid)`` from Linux ``SO_PEERCRED`` (``struct ucred``)."""
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        connection.settimeout(2)
        connection.connect(str(path))
        return struct.unpack("iII", connection.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))


def owns_session(
    *,
    environment: Mapping[str, str] | None = None,
    run: Callable[..., subprocess.CompletedProcess[str]] = subprocess.run,
    credentials: Callable[[str | os.PathLike[str]], tuple[int, int, int]] = peer,
) -> bool:
    environment = os.environ if environment is None else environment
    ipc, display, runtime = (environment.get(key) for key in ("NIRI_SOCKET", "WAYLAND_DISPLAY", "XDG_RUNTIME_DIR"))
    if (
        not ipc or not display or not runtime
        or any("\x00" in val for val in (ipc, display, runtime))
        or not Path(ipc).is_absolute() or not Path(runtime).is_absolute()
    ):
        return False
    try:
        result = run(["systemctl", "--user", "show", "niri.service", "--property=ActiveState,MainPID"],
                     capture_output=True, text=True, timeout=3)
        if result.returncode:
            return False
        unit = dict(line.split("=", 1) for line in result.stdout.splitlines() if "=" in line)
        pid = int(unit.get("MainPID", "0"))
        if unit.get("ActiveState") not in ("active", "activating") or pid <= 0:
            return False
        wayland = Path(display) if Path(display).is_absolute() else Path(runtime) / display
        return all(owner == pid and uid == os.getuid() for owner, uid, _gid in
                   (credentials(ipc), credentials(wayland)))
    except (OSError, ValueError, subprocess.SubprocessError):
        return False


if __name__ == "__main__":
    sys.exit(0 if owns_session() else 1)
