"""Arch package maintenance (pacman/paru read-only + cache clean) & Docker control."""
from __future__ import annotations

from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import re
import shutil
import subprocess

from i18n import tr
import io_utils
import polkit_helper

_CONTAINER_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9_.-]{0,127}$")


def _capture(argv: list[str], *, timeout: int = 15) -> tuple[int, str, str]:
    if not shutil.which(argv[0]):
        return 127, "", ""
    try:
        res = subprocess.run(argv, capture_output=True, text=True, env=io_utils.c_utf8_env(), timeout=timeout)
        return res.returncode, res.stdout, res.stderr
    except (OSError, subprocess.SubprocessError) as err:
        return 1, "", str(err)


def read_package_state(*, check_updates: bool = False) -> dict:
    """Read local Arch package stats, orphan list, cache size, and optional pending updates."""
    local_db = Path("/var/lib/pacman/local")
    installed_count = 0
    if local_db.is_dir():
        try:
            with os.scandir(local_db) as entries:
                for entry in entries:
                    try:
                        if entry.is_dir(follow_symlinks=False) and os.path.isfile(os.path.join(entry.path, "desc")):
                            installed_count += 1
                    except OSError:
                        continue
        except OSError:
            pass

    orphans = []
    if shutil.which("pacman"):
        code, out, _ = _capture(["pacman", "-Qtdq"], timeout=8)
        if code == 0 and out.strip():
            orphans = [line.strip() for line in out.splitlines() if line.strip()]

    cache_dir = Path("/var/cache/pacman/pkg")
    cache_bytes = 0
    cache_files = 0
    if cache_dir.is_dir():
        try:
            with os.scandir(cache_dir) as entries:
                for entry in entries:
                    try:
                        if entry.is_file(follow_symlinks=False):
                            cache_bytes += entry.stat(follow_symlinks=False).st_size
                            cache_files += 1
                    except OSError:
                        continue
        except OSError:
            pass

    updates: list[str] = []
    aur_updates: list[str] = []
    update_errors: list[str] = []
    if check_updates:
        helper = shutil.which("paru") or shutil.which("yay")
        repo_cmd = (
            (["checkupdates"], 25, "checkupdates")
            if shutil.which("checkupdates")
            else ((["pacman", "-Qu"], 12, "pacman") if shutil.which("pacman") else None)
        )
        with ThreadPoolExecutor(max_workers=2) as pool:
            repo_fut = pool.submit(_capture, repo_cmd[0], timeout=repo_cmd[1]) if repo_cmd else None
            aur_fut = pool.submit(_capture, [helper, "-Qua"], timeout=25) if helper else None
            if repo_fut is not None and repo_cmd is not None:
                code, out, err = repo_fut.result()
                if code == 0:
                    updates = [line.strip() for line in out.splitlines() if line.strip()]
                elif repo_cmd[2] == "checkupdates" and code == 2:
                    pass  # checkupdates exits 2 when up to date.
                elif repo_cmd[2] == "pacman" and code == 1 and not err.strip():
                    pass  # pacman -Qu exits 1 with empty stderr when up to date.
                else:
                    msg = (err or out).strip()[:160] or f"{repo_cmd[2]} exited with code {code}"
                    update_errors.append(msg)
            if aur_fut is not None:
                code, out, err = aur_fut.result()
                if code == 0:
                    aur_updates = [line.strip() for line in out.splitlines() if line.strip()]
                elif code == 1 and not err.strip():
                    pass  # paru/yay -Qua exits 1 with empty stderr when no AUR updates exist.
                else:
                    msg = (err or out).strip()[:160] or f"AUR helper exited with code {code}"
                    update_errors.append(msg)

    return {
        "pacman_available": bool(shutil.which("pacman")),
        "aur_helper": "paru" if shutil.which("paru") else ("yay" if shutil.which("yay") else ""),
        "installed_count": installed_count,
        "orphans": orphans,
        "cache_bytes": cache_bytes,
        "cache_files": cache_files,
        "updates": updates,
        "aur_updates": aur_updates,
        "update_errors": update_errors,
        "updates_checked": check_updates,
    }


def clean_cache() -> str:
    return polkit_helper.clean_pacman_cache()


def read_docker_state() -> dict:
    if not shutil.which("docker"):
        return {"installed": False, "running": False, "containers": [], "error": ""}
    code, out, err = _capture(["docker", "ps", "-a", "--format", "{{json .}}"], timeout=8)
    if code != 0:
        # Daemon stopped or user not in docker group
        return {"installed": True, "running": False, "containers": [], "error": (err or out).strip()[:200]}
    containers = []
    for line in out.splitlines():
        if not line.strip():
            continue
        try:
            obj = json.loads(line)
        except ValueError:
            continue
        state = str(obj.get("State") or "").lower()
        containers.append({
            "id": str(obj.get("ID") or ""),
            "name": str(obj.get("Names") or ""),
            "image": str(obj.get("Image") or ""),
            "state": state,
            "status": str(obj.get("Status") or ""),
            "ports": str(obj.get("Ports") or ""),
        })
    containers.sort(key=lambda c: (c["state"] != "running", c["name"].casefold()))
    return {"installed": True, "running": True, "containers": containers, "error": ""}


def control_container(name: str, action: str) -> str:
    if action not in ("start", "stop", "restart"):
        raise ValueError(tr("Unsupported container action", "不支持的容器操作"))
    if not isinstance(name, str) or not _CONTAINER_RE.fullmatch(name):
        raise ValueError(tr("Invalid container identifier", "无效的容器名称"))
    code, out, err = _capture(["docker", action, name], timeout=25)
    if code != 0:
        raise RuntimeError((err or out).strip() or tr("Docker action failed", "Docker 操作失败"))
    return out.strip()


def start_docker_daemon() -> str:
    return polkit_helper.systemctl_system("start", "docker.service")
