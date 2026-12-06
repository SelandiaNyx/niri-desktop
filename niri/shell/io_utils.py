"""Shared low-level safe I/O, locking, XDG path, and process-identity helpers.

Zero dependencies on other ``niri/shell`` modules so any backend or daemon can
import it without introducing circular imports.
"""
from __future__ import annotations

from contextlib import contextmanager
import errno
import fcntl
import os
from pathlib import Path
import stat
import tempfile
import threading
import time

_REENTRANT_LOCKS = threading.local()


def xdg_dir(env_key: str, default_relative: str | Path) -> Path:
    """Resolve an XDG base directory, treating empty/blank env vars as unset per spec."""
    raw = os.environ.get(env_key, "")
    if raw and raw.strip():
        return Path(raw).absolute()
    return (Path.home() / default_relative).absolute()


def xdg_config_home() -> Path:
    return xdg_dir("XDG_CONFIG_HOME", ".config")


def xdg_state_home() -> Path:
    return xdg_dir("XDG_STATE_HOME", ".local/state")


def xdg_cache_home() -> Path:
    return xdg_dir("XDG_CACHE_HOME", ".cache")


def xdg_data_home() -> Path:
    return xdg_dir("XDG_DATA_HOME", ".local/share")


def xdg_runtime_dir() -> Path:
    raw = os.environ.get("XDG_RUNTIME_DIR", "")
    if raw and raw.strip():
        return Path(raw)
    return Path(f"/run/user/{os.getuid()}")


def c_utf8_env(extra: dict[str, str] | None = None) -> dict[str, str]:
    """Return a fresh copy of ``os.environ`` pinned to ``LC_ALL=C.UTF-8``."""
    env = dict(os.environ)
    env["LC_ALL"] = "C.UTF-8"
    if extra:
        env.update(extra)
    return env


def fsync_directory(directory: Path) -> None:
    """Best-effort durability sync of a parent directory after ``os.replace``/``unlink``."""
    flags = os.O_RDONLY | getattr(os, "O_DIRECTORY", 0)
    try:
        fd = os.open(directory, flags)
    except OSError:
        return
    try:
        os.fsync(fd)
    except OSError:
        pass
    finally:
        os.close(fd)


def ensure_regular_or_absent(path: Path, label: str = "file") -> None:
    """Reject symlinks and non-regular existing paths (FIFOs, dirs, sockets, devices)."""
    target = Path(path)
    try:
        info = target.lstat()
    except FileNotFoundError:
        return
    if stat.S_ISLNK(info.st_mode) or not stat.S_ISREG(info.st_mode):
        raise OSError(f"Refusing non-regular {label}: {target}")


def refuse_symlinks_under(path: Path, root: Path, label: str = "path") -> None:
    """Verify *path* lies under *root* and no component strictly below *root* is a symlink."""
    target = Path(path).absolute()
    base = Path(root).absolute()
    try:
        relative = target.relative_to(base)
    except ValueError as error:
        raise OSError(f"{label.capitalize()} escapes root {base}: {target}") from error
    current = base
    for part in relative.parts:
        current = current / part
        if current.is_symlink():
            raise OSError(f"Refusing symlink {label}: {current}")


def safe_parent(path: Path, root: Path, *, mode: int | None = None, label: str = "configuration directory") -> Path:
    """Create ``path.parent`` safely below *root*, refusing any symlink traversal."""
    parent = Path(path).absolute().parent
    base = Path(root).absolute()
    refuse_symlinks_under(parent, base, label=label)
    if mode is not None:
        parent.mkdir(mode=mode, parents=True, exist_ok=True)
    else:
        parent.mkdir(parents=True, exist_ok=True)
    refuse_symlinks_under(parent, base, label=label)
    return parent


def _acquire_flock(fd: int, timeout: float | None) -> None:
    if timeout is None:
        fcntl.flock(fd, fcntl.LOCK_EX)
        return
    deadline = time.monotonic() + max(0.0, float(timeout))
    delay = 0.01
    while True:
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            return
        except OSError as error:
            if error.errno not in (errno.EAGAIN, errno.EWOULDBLOCK, errno.EACCES):
                raise
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError(f"Timed out waiting for file lock after {timeout:.1f}s") from error
            time.sleep(min(delay, remaining))
            delay = min(delay * 1.5, 0.1)


@contextmanager
def file_lock(lock_path: Path, *, mode: int = 0o600, timeout: float | None = None,
              dir_mode: int | None = None, check_parent_symlink: bool = True):
    """Acquire an exclusive ``flock`` on *lock_path* using ``O_NOFOLLOW`` and safe mode."""
    target = Path(lock_path)
    parent = target.parent
    if check_parent_symlink and parent.is_symlink():
        raise OSError(f"Refusing symlink lock directory: {parent}")
    if dir_mode is not None:
        parent.mkdir(mode=dir_mode, parents=True, exist_ok=True)
    else:
        parent.mkdir(parents=True, exist_ok=True)
    if check_parent_symlink and parent.is_symlink():
        raise OSError(f"Refusing symlink lock directory: {parent}")
    flags = (
        os.O_RDWR
        | os.O_CREAT
        | os.O_NOFOLLOW
        | getattr(os, "O_NONBLOCK", 0)
        | getattr(os, "O_CLOEXEC", 0)
    )
    try:
        fd = os.open(target, flags, mode)
    except OSError as error:
        if error.errno == errno.ELOOP:
            raise OSError(f"Lock file must not be a symlink: {target}") from error
        raise
    try:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode):
            raise OSError(f"Lock file is not regular: {target}")
        if stat.S_IMODE(info.st_mode) != mode:
            try:
                os.fchmod(fd, mode)
            except OSError:
                pass
        _acquire_flock(fd, timeout)
        try:
            yield fd
        finally:
            try:
                fcntl.flock(fd, fcntl.LOCK_UN)
            except OSError:
                pass
    finally:
        os.close(fd)


@contextmanager
def reentrant_file_lock(lock_path: Path, *, mode: int = 0o600, timeout: float | None = None,
                        dir_mode: int | None = None, check_parent_symlink: bool = True):
    """Thread-reentrant exclusive ``flock`` keyed by canonical ``lock_path``."""
    held: dict[str, int] | None = getattr(_REENTRANT_LOCKS, "held", None)
    if held is None:
        held = {}
        _REENTRANT_LOCKS.held = held
    key = os.path.abspath(os.fspath(lock_path))
    depth = held.get(key, 0)
    if depth > 0:
        held[key] = depth + 1
        try:
            yield
        finally:
            remaining = held.get(key, 1) - 1
            if remaining <= 0:
                held.pop(key, None)
            else:
                held[key] = remaining
        return
    with file_lock(lock_path, mode=mode, timeout=timeout, dir_mode=dir_mode,
                   check_parent_symlink=check_parent_symlink):
        held[key] = 1
        try:
            yield
        finally:
            held.pop(key, None)


def stage_bytes(path: Path, data: bytes, mode: int) -> Path:
    """Create a sibling temp file containing *data*, ``fsync``'d and ``fchmod``'d."""
    target = Path(path)
    fd, tmp_name = tempfile.mkstemp(prefix=f".{target.name}.", dir=target.parent)
    staging = Path(tmp_name)
    try:
        with os.fdopen(fd, "wb") as stream:
            fd = -1
            stream.write(data)
            stream.flush()
            os.fsync(stream.fileno())
            # Apply target mode after content is fully written (mkstemp starts at 0600).
            os.fchmod(stream.fileno(), mode)
        return staging
    except BaseException:
        if fd >= 0:
            try:
                os.close(fd)
            except OSError:
                pass
        staging.unlink(missing_ok=True)
        raise


def atomic_write_bytes(
    path: Path,
    data: bytes,
    *,
    mode: int | None = None,
    default_mode: int = 0o644,
    fsync_dir: bool = True,
    reject_symlink: bool = True,
    mkdir_parents: bool = True,
    dir_mode: int | None = None,
) -> None:
    """Atomically write *data* to *path* via sibling temp file, ``fsync``, and ``os.replace``."""
    target = Path(path)
    if reject_symlink:
        ensure_regular_or_absent(target)
    if mkdir_parents:
        if dir_mode is not None:
            target.parent.mkdir(mode=dir_mode, parents=True, exist_ok=True)
        else:
            target.parent.mkdir(parents=True, exist_ok=True)
    if mode is None:
        try:
            info = target.lstat()
            target_mode = stat.S_IMODE(info.st_mode) if stat.S_ISREG(info.st_mode) else default_mode
        except FileNotFoundError:
            target_mode = default_mode
    else:
        target_mode = mode
    staging = stage_bytes(target, data, target_mode)
    try:
        os.replace(staging, target)
    except BaseException:
        staging.unlink(missing_ok=True)
        raise
    if fsync_dir:
        fsync_directory(target.parent)


def atomic_write_text(
    path: Path,
    text: str,
    *,
    encoding: str = "utf-8",
    mode: int | None = None,
    default_mode: int = 0o644,
    fsync_dir: bool = True,
    reject_symlink: bool = True,
    mkdir_parents: bool = True,
    dir_mode: int | None = None,
) -> None:
    """Atomically write UTF-8 text to *path*."""
    atomic_write_bytes(
        path,
        text.encode(encoding),
        mode=mode,
        default_mode=default_mode,
        fsync_dir=fsync_dir,
        reject_symlink=reject_symlink,
        mkdir_parents=mkdir_parents,
        dir_mode=dir_mode,
    )


def read_proc_stat_fields(pid: int) -> tuple[str, int] | None:
    """Return ``(state_char, starttime_ticks)`` from ``/proc/<pid>/stat``, or ``None``."""
    if type(pid) is not int or pid <= 0:
        return None
    try:
        with open(f"/proc/{pid}/stat", "rb") as handle:
            raw = handle.read()
    except OSError:
        return None
    rparen = raw.rfind(b")")
    if rparen < 0:
        return None
    rest = raw[rparen + 1:].split()
    if len(rest) < 20:
        return None
    try:
        return rest[0].decode("ascii", errors="replace"), int(rest[19])
    except ValueError:
        return None


def is_pid_alive_non_zombie(pid: int) -> bool:
    """Return True if *pid* exists, is signalable, and is not in zombie/dead state."""
    if type(pid) is not int or pid <= 0:
        return False
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        pass
    except OSError:
        return False
    info = read_proc_stat_fields(pid)
    if info is not None and info[0] in ("Z", "X", "x"):
        return False
    return True


def read_proc_cmdline(pid: int) -> list[str] | None:
    """Return argv list from ``/proc/<pid>/cmdline``, or ``None`` if unreadable."""
    if type(pid) is not int or pid <= 0:
        return None
    try:
        with open(f"/proc/{pid}/cmdline", "rb") as handle:
            raw = handle.read()
    except OSError:
        return None
    if not raw:
        return []
    return [part.decode("utf-8", errors="replace") for part in raw.rstrip(b"\x00").split(b"\x00")]


def verify_pid_cmdline(pid: int, needle: str, *, starttime: int | None = None) -> bool:
    """Check *pid* is alive (non-zombie), matches optional *starttime*, and mentions *needle* in argv."""
    if type(pid) is not int or pid <= 0:
        return False
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        pass
    except OSError:
        return False
    info = read_proc_stat_fields(pid)
    if info is not None and info[0] in ("Z", "X", "x"):
        return False
    if starttime is not None and (info is None or info[1] != starttime):
        return False
    argv = read_proc_cmdline(pid)
    if not argv:
        return False
    return any(needle in arg for arg in argv)
