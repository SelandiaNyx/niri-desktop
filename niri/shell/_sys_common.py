"""Shared internal helpers for Selandia's system/hardware/security backends.

This module stays strictly free of GTK/GUI imports and avoids circular imports
with top-level backend modules.
"""
from __future__ import annotations

import logging
import os
from pathlib import Path
import re
import stat

import io_utils

UNIT_NAME_RE = re.compile(r"^(?!.*\.\.)[A-Za-z0-9][A-Za-z0-9@._:-]{0,127}$")
_OCTAL_ESCAPE_RE = re.compile(r"\\([0-7]{3})")
_BRACKETED_TOKEN_RE = re.compile(r"\[([^\]]+)\]")
_AMD_APU_MAX_VRAM_BYTES = 2 * 1024 ** 3
_AMD_APU_HINTS = (
    "raphael", "phoenix", "rembrandt", "cezanne",
    "renoir", "strix", "hawk point", "granite ridge",
)
_ENV_VALUE_FLAGS = frozenset({"-u", "--unset", "-C", "--chdir", "-S", "--split-string"})
_MAX_LOG_ERROR_CHARS = 240


def debug_log(logger_name: str, context: str, error: BaseException) -> None:
    """Emit a bounded DEBUG log line instead of silently swallowing an error."""
    logger = logging.getLogger(logger_name)
    if logger.isEnabledFor(logging.DEBUG):
        detail = str(error).replace("\r", " ").replace("\n", " ")[:_MAX_LOG_ERROR_CHARS]
        logger.debug("%s: %s: %s", context, type(error).__name__, detail)


def is_valid_unit_name(unit: object) -> bool:
    """Return True when *unit* is a safe systemd unit identifier."""
    return isinstance(unit, str) and bool(UNIT_NAME_RE.fullmatch(unit))


def parse_systemctl_show(output: str) -> dict[str, dict[str, str]]:
    """Parse ``systemctl show`` multi-unit stanza output keyed by ``Id``."""
    table: dict[str, dict[str, str]] = {}
    if not output:
        return table
    for block in output.split("\n\n"):
        if not block.strip():
            continue
        values: dict[str, str] = {}
        for line in block.splitlines():
            if "=" in line:
                key, val = line.split("=", 1)
                values[key] = val
        unit_id = values.get("Id")
        if unit_id:
            table[unit_id] = values
    return table


def split_nmcli_terse(line: str, expected: int | None = None) -> list[str]:
    """Split ``nmcli --terse`` escaped colon-separated fields with an unescaped fast path."""
    if "\\" not in line:
        fields = line.split(":")
    else:
        fields = []
        buf: list[str] = []
        escaped = False
        for ch in line:
            if escaped:
                buf.append(ch)
                escaped = False
            elif ch == "\\":
                escaped = True
            elif ch == ":":
                fields.append("".join(buf))
                buf = []
            else:
                buf.append(ch)
        fields.append("".join(buf))
    if expected is None:
        return fields
    if len(fields) < expected:
        fields.extend([""] * (expected - len(fields)))
    return fields[:expected]


def decode_octal_escapes(raw: str) -> str:
    """Decode Linux ``/proc/mounts`` / ``mountinfo`` octal escapes (e.g. ``\\040``)."""
    if "\\" not in raw:
        return raw
    return _OCTAL_ESCAPE_RE.sub(lambda m: chr(int(m.group(1), 8)), raw)


def parse_bracketed_token(raw: str) -> str:
    """Extract the active ``[token]`` from sysfs selector files (e.g. schedulers)."""
    if not raw or "[" not in raw:
        return ""
    match = _BRACKETED_TOKEN_RE.search(raw)
    return match.group(1).strip() if match else ""


def read_text_quiet(
    path: str | os.PathLike[str],
    *,
    encoding: str = "utf-8",
    errors: str = "replace",
) -> str:
    """Read and strip a small sysfs/proc/config text file, returning ``''`` on OSError."""
    try:
        with open(path, "r", encoding=encoding, errors=errors) as handle:
            return handle.read().strip()
    except OSError:
        return ""


def read_int_quiet(path: str | os.PathLike[str], *, base: int = 10) -> int | None:
    """Read the first line of *path* as an integer, returning ``None`` if absent/invalid."""
    raw = read_text_quiet(path)
    if not raw:
        return None
    try:
        return int(raw.splitlines()[0].strip(), base)
    except ValueError:
        return None


def safe_int(value: object, default: int = 0) -> int:
    """Convert *value* to ``int`` rejecting booleans and malformed strings."""
    if value is None or isinstance(value, bool):
        return default
    if isinstance(value, int):
        return value
    try:
        return int(str(value).strip())
    except (ValueError, TypeError):
        return default


def count_pacman_packages(local_db: str | os.PathLike[str] = "/var/lib/pacman/local") -> int:
    """Count installed packages in an Arch local pacman DB using ``os.scandir``."""
    count = 0
    try:
        with os.scandir(local_db) as entries:
            for entry in entries:
                try:
                    if entry.is_dir(follow_symlinks=False) and os.path.isfile(os.path.join(entry.path, "desc")):
                        count += 1
                except OSError:
                    continue
    except OSError:
        return 0
    return count


def classify_gpu_role(
    vendor_id: str,
    driver: str | None,
    pci_address: str | None,
    *,
    vram_bytes: float | int | None = None,
    pci_class: str = "",
    name: str = "",
) -> str:
    """Classify a PCI DRM GPU as ``'igpu'`` or ``'dgpu'`` consistently across backends."""
    vendor = (vendor_id or "").strip().lower().removeprefix("0x")
    addr = (pci_address or "").strip().lower()
    cls = (pci_class or "").strip().lower()
    name_low = (name or "").strip().lower()

    if vendor == "10de" or driver in ("nvidia", "nouveau") or cls.startswith("0x0302"):
        return "dgpu"
    if vendor == "8086":
        if addr.startswith("0000:00:02."):
            return "igpu"
        if driver == "xe" or (addr and not addr.startswith("0000:00:")):
            return "dgpu"
        return "igpu"
    if vendor == "1002":
        if name_low and any(hint in name_low for hint in _AMD_APU_HINTS):
            return "igpu"
        if vram_bytes is not None and 0 < vram_bytes <= _AMD_APU_MAX_VRAM_BYTES:
            return "igpu"
        if not name_low and addr.startswith("0000:00:"):
            return "igpu"
        return "dgpu"
    if addr.startswith("0000:00:"):
        return "igpu"
    return "dgpu"


def skip_env_wrapper(tokens: list[str], start: int) -> int:
    """Advance *start* past ``env`` options and ``KEY=VALUE`` assignments."""
    idx = start
    length = len(tokens)
    while idx < length:
        arg = tokens[idx]
        if arg == "--":
            return idx + 1
        if arg in _ENV_VALUE_FLAGS:
            idx += 2
            continue
        if arg.startswith("-"):
            idx += 1
            continue
        if "=" in arg and not arg.startswith("/") and not arg.startswith("="):
            left = arg.split("=", 1)[0]
            if left and all(ch.isalnum() or ch == "_" for ch in left):
                idx += 1
                continue
        break
    return idx


def redact_secret(text: str, secret: str) -> str:
    """Replace any non-empty *secret* occurrences in *text* with ``[REDACTED]``."""
    if not text or not secret:
        return text
    return text.replace(secret, "[REDACTED]")


def trim_log_tail(log_path: Path, max_bytes: int, *, atomic: bool = False) -> None:
    """Trim *log_path* to its last ``max_bytes // 2`` bytes without loading huge files."""
    if max_bytes <= 0:
        return
    flags = os.O_RDONLY | os.O_NOFOLLOW | getattr(os, "O_CLOEXEC", 0)
    try:
        fd = os.open(log_path, flags)
    except OSError:
        return
    keep = max(1, max_bytes // 2)
    try:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode) or info.st_size <= max_bytes:
            return
        os.lseek(fd, max(0, info.st_size - keep), os.SEEK_SET)
        chunks: list[bytes] = []
        remaining = keep
        while remaining > 0:
            part = os.read(fd, min(65536, remaining))
            if not part:
                break
            chunks.append(part)
            remaining -= len(part)
        tail = b"".join(chunks)
    except OSError:
        return
    finally:
        os.close(fd)

    try:
        if atomic:
            io_utils.atomic_write_text(
                log_path,
                tail.decode("utf-8", errors="replace"),
                mode=0o600,
                fsync_dir=True,
                reject_symlink=True,
                mkdir_parents=False,
            )
        else:
            wflags = os.O_WRONLY | os.O_TRUNC | os.O_NOFOLLOW | getattr(os, "O_CLOEXEC", 0)
            wfd = os.open(log_path, wflags, 0o600)
            try:
                with os.fdopen(wfd, "wb") as stream:
                    wfd = -1
                    stream.write(tail)
            finally:
                if wfd >= 0:
                    os.close(wfd)
    except OSError:
        pass


def open_fd_text(
    path: str | os.PathLike[str],
    flags: int,
    mode: int,
    file_mode: str = "a",
    *,
    encoding: str = "utf-8",
):
    """Open *path* via ``os.open`` and wrap in a file object without leaking *fd* on error."""
    fd = os.open(path, flags | getattr(os, "O_CLOEXEC", 0), mode)
    try:
        return os.fdopen(fd, file_mode, encoding=encoding)
    except BaseException:
        os.close(fd)
        raise
