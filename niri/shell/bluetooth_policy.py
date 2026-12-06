#!/usr/bin/env python3
"""BlueZ boot power policy. The privileged entry only edits one fixed file.

Changing the policy does not restart BlueZ, disconnect devices, or alter audio
profiles. BlueZ reads it at its next start. Current power is controlled over D-Bus.
"""
from __future__ import annotations

import datetime
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tempfile

import io_utils

CONFIG = Path("/etc/bluetooth/main.conf")
SECTION = re.compile(r"^\s*\[([^\]]+)\]\s*(?:[#;].*)?$")
_AUTO_ENABLE_LINE_RE = re.compile(r"\s*AutoEnable\s*=", re.IGNORECASE)
OPTION = re.compile(r"^(\s*)AutoEnable\s*=\s*(true|false)\s*$", re.IGNORECASE)


def policy_lines(source):
    lines = source.splitlines(keepends=True)
    section = None
    section_start = None
    section_end = len(lines)
    options = []
    for index, line in enumerate(lines):
        match = SECTION.match(line.strip())
        if match:
            if section == "Policy":
                section_end = index
            section = match[1]
            if section == "Policy":
                if section_start is not None:
                    raise ValueError("Duplicate BlueZ [Policy] section")
                section_start = index
        if section == "Policy" and _AUTO_ENABLE_LINE_RE.match(line):
            option = OPTION.match(line.rstrip("\r\n"))
            if not option:
                raise ValueError("Invalid BlueZ AutoEnable value")
            options.append((index, option[2].lower() == "true"))
    if len(options) > 1:
        raise ValueError("Duplicate BlueZ AutoEnable setting")
    return lines, section_start, section_end, options


def render_policy(source, enabled):
    if type(enabled) is not bool:
        raise ValueError("AutoEnable must be a boolean")
    lines, start, end, options = policy_lines(source)
    value = "AutoEnable=" + str(enabled).lower() + "\n"
    if options:
        lines[options[0][0]] = value
    elif start is None:
        if lines and not lines[-1].endswith("\n"):
            lines[-1] += "\n"
        lines.extend(["\n[Policy]\n", value])
    else:
        if end and not lines[end - 1].endswith("\n"):
            lines[end - 1] += "\n"
        lines.insert(end, value)
    return "".join(lines)


def read_state(*, path=CONFIG):
    path = Path(path)
    source = path.read_text(encoding="utf-8", errors="replace") if path.exists() else ""
    _lines, _start, _end, options = policy_lines(source)
    return {"auto_enable": options[0][1] if options else True,
            "configured": bool(options), "path": str(path)}


def write_policy(enabled, *, path=CONFIG):
    """Atomic update with a timestamped backup; test paths are not exposed by CLI."""
    path = Path(path)
    if path.is_symlink() or (path.exists() and not path.is_file()):
        raise ValueError("Refusing non-regular BlueZ configuration")
    exists = path.exists()
    raw_previous = path.read_bytes() if exists else b""
    previous = raw_previous.decode("utf-8") if exists else ""
    rendered = render_policy(previous, enabled)
    if rendered == previous:
        return None
    metadata = path.stat() if exists else None
    if not path.parent.is_dir():
        raise FileNotFoundError(str(path.parent))
    backup = None
    if metadata:
        timestamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%S%fZ")
        backup = path.with_name(path.name + ".selandia-" + timestamp)
        # Exclusive creation prevents an existing path from being overwritten.
        with backup.open("xb") as destination:
            destination.write(raw_previous)
            destination.flush()
            os.fsync(destination.fileno())
        shutil.copystat(path, backup)
    descriptor, name = tempfile.mkstemp(prefix=".selandia-bluez-", dir=path.parent)
    tmp_path = Path(name)
    try:
        with os.fdopen(descriptor, "w", encoding="utf-8") as stream:
            descriptor = -1
            stream.write(rendered)
            stream.flush()
            os.fsync(stream.fileno())
            os.fchmod(stream.fileno(), stat.S_IMODE(metadata.st_mode) if metadata else 0o644)
            if metadata and os.geteuid() == 0:
                os.fchown(stream.fileno(), metadata.st_uid, metadata.st_gid)
        os.replace(tmp_path, path)
        io_utils.fsync_directory(path.parent)
    finally:
        if descriptor >= 0:
            try:
                os.close(descriptor)
            except OSError:
                pass
        tmp_path.unlink(missing_ok=True)
    return str(backup) if backup else None


def apply_auto_enable(enabled, *, path=CONFIG):
    if type(enabled) is not bool:
        raise ValueError("AutoEnable must be a boolean")
    target = Path(path)
    if target.is_symlink() or (target.exists() and not target.is_file()):
        raise ValueError("Refusing non-regular BlueZ configuration")
    previous = target.read_text(encoding="utf-8") if target.exists() else ""
    rendered = render_policy(previous, enabled)
    if rendered == previous:
        return read_state(path=target)
    shell_dir = str(Path(__file__).resolve().parent)
    if shell_dir not in sys.path:
        sys.path.insert(0, shell_dir)
    import polkit_helper
    polkit_helper.write_system_config(str(target), rendered)
    return read_state(path=target)


def main():
    args = sys.argv[1:]
    if args == ["status"]:
        import json
        print(json.dumps(read_state()))
    elif len(args) == 2 and args[0] == "apply" and args[1] in ("on", "off"):
        print(apply_auto_enable(args[1] == "on"))
    else:
        raise ValueError("Usage: bluetooth_policy.py status | apply on|off")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        print(str(error), file=sys.stderr)
        raise SystemExit(1)
