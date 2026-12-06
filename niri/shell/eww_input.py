"""Build the scoped Rust GTK3 input-region helper; never preload into GTK4."""
from __future__ import annotations

from collections.abc import Mapping
import hashlib
import os
from pathlib import Path
import re
import stat
import subprocess
import tempfile

import io_utils

BASE = Path(__file__).resolve().parent.parent
_PRELOAD_SPLIT_RE = re.compile(r"[:\s]+")


def clean_environment(environment: Mapping[str, str] | None = None) -> dict[str, str]:
    values = dict(os.environ if environment is None else environment)
    helper = values.pop("SELANDIA_EWW_INPUT_LIB", None)
    if helper:
        preload = [item for item in _PRELOAD_SPLIT_RE.split(values.get("LD_PRELOAD", "")) if item and item != helper]
        if preload:
            values["LD_PRELOAD"] = ":".join(preload)
        else:
            values.pop("LD_PRELOAD", None)
    values.pop("SELANDIA_EWW_GEOMETRY", None)
    values.pop("SELANDIA_EWW_EXCLUSIVE_ZONE", None)
    return values


def _prune_stale_libraries(cache: Path, keep: Path) -> None:
    """Remove older compiled helper .so files so rustc upgrades do not bloat cache."""
    try:
        entries = list(cache.iterdir())
    except OSError:
        return
    for entry in entries:
        if entry == keep or entry.suffix != ".so":
            continue
        try:
            if entry.is_symlink() or entry.is_file():
                entry.unlink(missing_ok=True)
        except OSError:
            pass


def _verify_cached_library(target: Path) -> bool:
    if not (target.exists() or target.is_symlink()):
        return False
    info = target.lstat()
    if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or (info.st_mode & 0o022):
        raise OSError("untrusted Eww input library")
    return True


def library() -> Path:
    source = BASE / "eww/input_region.rs"
    build_env = clean_environment()
    version = subprocess.check_output(["rustc", "--version"], text=True, timeout=8, env=build_env)
    identity = hashlib.sha256(
        source.read_bytes() + version.encode() + os.uname().machine.encode()
    ).hexdigest()[:24]
    cache = io_utils.xdg_cache_home() / "selandia-niri/eww-input"
    cache.mkdir(mode=0o700, parents=True, exist_ok=True)
    info = cache.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or (info.st_mode & 0o022):
        raise OSError("untrusted Eww input cache")
    target = cache / f"{identity}.so"
    if any(character.isspace() or character == ":" for character in str(target)):
        raise OSError("Eww input cache path cannot contain whitespace or colon")
    if _verify_cached_library(target):
        return target
    with io_utils.file_lock(cache / ".build.lock", mode=0o600, timeout=120.0):
        if _verify_cached_library(target):
            return target
        with tempfile.TemporaryDirectory(prefix="build-", dir=cache) as temporary:
            built = Path(temporary) / "input.so"
            result = subprocess.run(
                [
                    "rustc", "--edition=2024", "--crate-type", "cdylib", "-O", "-C", "panic=abort",
                    str(source), "-o", str(built),
                    "-l", "dl", "-l", "gtk-3", "-l", "gdk-3", "-l", "gtk-layer-shell",
                    "-l", "cairo", "-l", "gobject-2.0", "-l", "glib-2.0",
                ],
                capture_output=True, text=True, timeout=90, env=build_env,
            )
            if result.returncode:
                raise RuntimeError(result.stderr[-3000:])
            os.chmod(built, 0o600)
            os.replace(built, target)
        _prune_stale_libraries(cache, target)
    return target
