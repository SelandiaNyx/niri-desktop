"""Native storage (lsblk/udisksctl), USB/PCI hardware inventory, and CUPS probe."""
from __future__ import annotations

import json
import os
from pathlib import Path
import re
import shutil
import subprocess

import _sys_common
from i18n import tr
import io_utils

_DEV_PATH_RE = re.compile(r"^/dev/(?:[A-Za-z0-9][A-Za-z0-9._-]{0,63})(?:/[A-Za-z0-9][A-Za-z0-9._-]{0,63}){0,2}$")
_ENABLED_STATES = frozenset({"enabled", "enabled-runtime", "static"})
PROTECTED_FSTAB_MOUNTPOINTS: frozenset[str] = frozenset({
    "/",
    "/boot",
    "/boot/efi",
    "/efi",
    "/home",
    "/var",
    "/usr",
    "/.snapshots",
    "/var/log",
    "/var/cache",
    "/var/cache/pacman/pkg",
})
_TIMESPAN_UNIT_SEC: dict[str, float] = {
    "": 1.0,
    "us": 1e-6, "usec": 1e-6, "µs": 1e-6,
    "ms": 1e-3, "msec": 1e-3,
    "s": 1.0, "sec": 1.0, "second": 1.0, "seconds": 1.0,
    "m": 60.0, "min": 60.0, "minute": 60.0, "minutes": 60.0,
    "h": 3600.0, "hr": 3600.0, "hour": 3600.0, "hours": 3600.0,
    "d": 86400.0, "day": 86400.0, "days": 86400.0,
    "w": 604800.0, "week": 604800.0, "weeks": 604800.0,
}
_TIMESPAN_TOKEN_RE = re.compile(r"([0-9]+(?:\.[0-9]+)?)\s*([A-Za-zµ]*)")
_FSTAB_LINE_RE = re.compile(
    r"^(?P<lead>\s*)(?P<spec>\S+)(?P<s1>\s+)(?P<mp>\S+)(?P<s2>\s+)"
    r"(?P<fstype>\S+)(?P<s3>\s+)(?P<opts>\S+)(?P<tail>.*)$"
)
_UNIT_SAFE_BYTES = frozenset(
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789:_"
)
DEFAULT_AUTOMOUNT_IDLE_SEC = 300
DEFAULT_HDD_DEVICE_TIMEOUT_SEC = 15


def _env() -> dict[str, str]:
    return io_utils.c_utf8_env()


def _decode_mount_field(raw: str) -> str:
    return _sys_common.decode_octal_escapes(raw)


def _validate_dev_path(dev_path: str) -> str:
    if (
        not isinstance(dev_path, str)
        or len(dev_path) > 256
        or ".." in dev_path
        or not _DEV_PATH_RE.fullmatch(dev_path)
    ):
        raise ValueError(tr("Invalid block device path", "无效的块设备路径"))
    return dev_path


def _capture(argv: list[str], *, timeout: int = 8) -> str | None:
    if not shutil.which(argv[0]):
        return None
    try:
        res = subprocess.run(argv, capture_output=True, text=True, env=_env(), timeout=timeout)
        return res.stdout if res.returncode == 0 else None
    except (OSError, subprocess.SubprocessError):
        return None


def _systemctl_state(action: str, unit: str) -> str:
    if not shutil.which("systemctl"):
        return ""
    try:
        res = subprocess.run(
            ["systemctl", action, unit],
            capture_output=True, text=True, env=_env(), timeout=4,
        )
        return (res.stdout or "").strip().lower()
    except (OSError, subprocess.SubprocessError):
        return ""


_DEFAULT_SYSTEMCTL_STATE = _systemctl_state


def _batch_unit_states(units: tuple[str, ...]) -> dict[str, dict[str, str]]:
    if not units or not shutil.which("systemctl"):
        return {}
    try:
        res = subprocess.run(
            ["systemctl", "show", "-p", "Id,ActiveState,UnitFileState", "--", *units],
            capture_output=True, text=True, env=_env(), timeout=4,
        )
        if res.returncode != 0:
            return {}
    except (OSError, subprocess.SubprocessError):
        return {}
    return _sys_common.parse_systemctl_show(res.stdout)


def _extract_mountpoints(node: dict) -> list[str]:
    raw = node.get("mountpoints")
    if isinstance(raw, list):
        return [str(m) for m in raw if isinstance(m, str) and m.strip()]
    single = node.get("mountpoint")
    if isinstance(single, str) and single.strip():
        return [single]
    return []


def _norm_mountpoint(mp: str) -> str:
    if not isinstance(mp, str) or not mp.startswith("/"):
        return ""
    return mp.rstrip("/") or "/"


def _is_safe_mountpoint(mp: str) -> bool:
    return (
        isinstance(mp, str)
        and bool(mp)
        and len(mp) <= 512
        and mp.startswith("/")
        and "\x00" not in mp
        and "\n" not in mp
        and "\r" not in mp
        and ".." not in mp.split("/")
    )


def _parse_systemd_timespan_sec(raw: str | None) -> int | None:
    """Parse systemd.time(7) span strings (e.g. ``300``, ``5min``, ``15s``) into whole seconds."""
    if not isinstance(raw, str):
        return None
    text = raw.strip().lower()
    if not text or text == "infinity":
        return None
    pos = 0
    total = 0.0
    matched = False
    while pos < len(text):
        while pos < len(text) and text[pos].isspace():
            pos += 1
        if pos >= len(text):
            break
        m = _TIMESPAN_TOKEN_RE.match(text, pos)
        if not m:
            return None
        num_str, unit = m.group(1), m.group(2)
        factor = _TIMESPAN_UNIT_SEC.get(unit)
        if factor is None:
            return None
        total += float(num_str) * factor
        pos = m.end()
        matched = True
    if not matched:
        return None
    return max(0, int(round(total)))


def _systemd_unit_for_mountpoint(mountpoint: str, suffix: str = "automount") -> str:
    """Convert an absolute mountpoint to its systemd escaped ``.automount`` / ``.mount`` unit name."""
    if suffix not in ("automount", "mount") or not _is_safe_mountpoint(mountpoint):
        return ""
    trimmed = mountpoint.strip("/")
    if not trimmed:
        return f"-.{suffix}"
    out: list[str] = []
    raw_bytes = trimmed.encode("utf-8", errors="surrogateescape")
    for idx, b in enumerate(raw_bytes):
        if b == ord("/"):
            out.append("-")
        elif b == ord(".") and idx > 0:
            out.append(".")
        elif b in _UNIT_SAFE_BYTES:
            out.append(chr(b))
        else:
            out.append(f"\\x{b:02x}")
    return f"{''.join(out)}.{suffix}"


def _parse_fstab_spec(raw_spec: str) -> tuple[str, str]:
    decoded = _decode_mount_field(raw_spec)
    upper = decoded.upper()
    for prefix, kind in (
        ("UUID=", "uuid"),
        ("PARTUUID=", "partuuid"),
        ("LABEL=", "label"),
        ("PARTLABEL=", "partlabel"),
    ):
        if upper.startswith(prefix):
            val = decoded[len(prefix):]
            if len(val) >= 2 and val[0] == val[-1] and val[0] in ('"', "'"):
                val = val[1:-1]
            return kind, val
    if decoded.startswith("/"):
        return "path", os.path.normpath(decoded)
    return "other", decoded


def _extract_option_value(options: list[str], key: str) -> str | None:
    prefix = f"{key}="
    found: str | None = None
    for opt in options:
        if opt.startswith(prefix):
            found = opt[len(prefix):]
    return found


def parse_fstab(fstab_path: Path | str | None = None) -> list[dict]:
    """Safely parse ``/etc/fstab`` into structured mount metadata (read-only)."""
    target = Path(fstab_path) if fstab_path is not None else Path("/etc/fstab")
    try:
        text = target.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return []
    entries: list[dict] = []
    for lineno, raw_line in enumerate(text.splitlines(), start=1):
        stripped = raw_line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        parts = stripped.split()
        if len(parts) < 4:
            continue
        raw_spec, raw_mp, fstype, raw_opts = parts[:4]
        mp = _decode_mount_field(raw_mp)
        spec_type, spec_value = _parse_fstab_spec(raw_spec)
        options = [tok.strip() for tok in raw_opts.split(",") if tok.strip()]
        opt_set = set(options)
        has_automount = "x-systemd.automount" in opt_set
        has_noauto = "noauto" in opt_set
        if has_automount:
            mount_mode = "automount"
        elif has_noauto:
            mount_mode = "manual"
        else:
            mount_mode = "boot"
        idle_raw = _extract_option_value(options, "x-systemd.idle-timeout")
        dev_to_raw = _extract_option_value(options, "x-systemd.device-timeout")
        norm_mp = _norm_mountpoint(mp)
        entries.append({
            "line_no": lineno,
            "spec": raw_spec,
            "spec_type": spec_type,
            "spec_value": spec_value,
            "mountpoint": norm_mp if norm_mp else mp,
            "fstype": fstype,
            "options_raw": raw_opts,
            "options": options,
            "freq": parts[4] if len(parts) >= 5 else "0",
            "passno": parts[5] if len(parts) >= 6 else "0",
            "mount_mode": mount_mode,
            "noauto": has_noauto,
            "idle_timeout_sec": _parse_systemd_timespan_sec(idle_raw),
            "device_timeout_sec": _parse_systemd_timespan_sec(dev_to_raw),
            "automount_unit": _systemd_unit_for_mountpoint(norm_mp, "automount") if (has_automount and norm_mp) else "",
        })
    return entries


def _batch_automount_states(units: tuple[str, ...]) -> dict[str, dict[str, str]]:
    """Query read-only systemd ``.automount`` unit states in one batched call."""
    if not units or not shutil.which("systemctl"):
        return {}
    try:
        res = subprocess.run(
            [
                "systemctl", "show", "-p",
                "Id,ActiveState,SubState,UnitFileState,Where,TimeoutIdleUSec",
                "--", *units,
            ],
            capture_output=True, text=True, env=_env(), timeout=4,
        )
        if res.returncode != 0:
            return {}
    except (OSError, subprocess.SubprocessError):
        return {}
    return _sys_common.parse_systemctl_show(res.stdout)


def _match_fstab_entry(part: dict, entries: list[dict], *, resolve_dev: bool = True) -> dict | None:
    """Match a partition dict against parsed ``/etc/fstab`` entries by UUID/PARTUUID/LABEL/path/mountpoint."""
    if not entries:
        return None
    p_uuid = str(part.get("uuid") or "").strip().lower()
    p_partuuid = str(part.get("partuuid") or "").strip().lower()
    p_label = str(part.get("label") or "")
    p_path = os.path.normpath(str(part.get("path") or "")) if part.get("path") else ""
    p_real = ""
    if resolve_dev and p_path.startswith("/dev/"):
        try:
            if os.path.exists(p_path):
                p_real = os.path.realpath(p_path)
        except OSError:
            p_real = ""
    p_mps = [_norm_mountpoint(str(m)) for m in (part.get("mountpoints") or []) if str(m).startswith("/")]
    p_primary_mp = _norm_mountpoint(str(part.get("mountpoint") or ""))
    p_mp_set = set(p_mps)

    scored: list[tuple[int, int, int, dict]] = []
    for idx, entry in enumerate(entries):
        emp = str(entry.get("mountpoint") or "")
        if not emp.startswith("/") or entry.get("fstype") == "swap":
            continue
        norm_emp = _norm_mountpoint(emp)
        stype = entry.get("spec_type")
        sval = str(entry.get("spec_value") or "")
        id_rank: int | None = None
        if stype == "uuid" and p_uuid and sval.lower() == p_uuid:
            id_rank = 1
        elif stype == "partuuid" and p_partuuid and sval.lower() == p_partuuid:
            id_rank = 2
        elif stype == "label" and p_label and sval == p_label:
            id_rank = 3
        elif stype == "path" and p_path:
            if sval == p_path or (p_real and sval == p_real):
                id_rank = 4
            elif resolve_dev and sval.startswith("/dev/"):
                try:
                    if os.path.exists(sval) and os.path.realpath(sval) == (p_real or p_path):
                        id_rank = 4
                except OSError:
                    pass
        mp_match = 0 if (p_primary_mp and norm_emp == p_primary_mp) else (1 if norm_emp in p_mp_set else 2)
        if id_rank is not None:
            scored.append((mp_match, id_rank, idx, entry))
        elif mp_match < 2:
            scored.append((mp_match, 5, idx, entry))
    if not scored:
        return None
    scored.sort(key=lambda item: (item[0], item[1], item[2]))
    return scored[0][3]


def _parse_bool_rota(value, *, default: bool = False) -> bool:
    if isinstance(value, bool):
        return value
    if isinstance(value, (int, float)):
        return bool(value)
    if isinstance(value, str):
        low = value.strip().lower()
        if low in ("1", "true", "yes"):
            return True
        if low in ("0", "false", "no"):
            return False
    return default


def _collect_partitions(nodes: list[dict], *, removable: bool, rotational: bool = False) -> list[dict]:
    """Recursively flatten partitions, LUKS ``crypt`` mappers, and LVM logical volumes."""
    out: list[dict] = []
    for node in nodes or []:
        node_rota = _parse_bool_rota(node.get("rota"), default=rotational)
        mps = _extract_mountpoints(node)
        children = node.get("children") or []
        if children and not mps:
            out.extend(_collect_partitions(children, removable=removable, rotational=node_rota))
            continue
        real_mps = [m for m in mps if m.startswith("/")]
        mp = "/" if "/" in real_mps else next(
            (m for m in real_mps if os.path.isdir(m)),
            real_mps[0] if real_mps else (mps[0] if mps else ""),
        )
        used = total = percent = None
        if mp and mp.startswith("/") and os.path.isdir(mp):
            try:
                usage = shutil.disk_usage(mp)
                used, total = usage.used, usage.total
                percent = round((used / total) * 100, 1) if total > 0 else 0.0
            except OSError:
                pass
        out.append({
            "name": node.get("name", ""),
            "path": node.get("path") or f"/dev/{node.get('name', '')}",
            "size": _sys_common.safe_int(node.get("size"), 0),
            "type": node.get("type") or "",
            "fstype": node.get("fstype") or "",
            "mountpoint": mp,
            "mountpoints": mps,
            "label": node.get("label") or "",
            "uuid": node.get("uuid") or "",
            "partuuid": node.get("partuuid") or "",
            "rotational": node_rota,
            "used": used, "total": total, "percent": percent,
            "removable": removable,
            "fstab_mountpoint": "",
            "fstab_spec": "",
            "fstab_options": [],
            "mount_mode": "manual",
            "automount_unit": "",
            "automount_active": False,
            "automount_substate": "",
            "idle_timeout_sec": None,
            "device_timeout_sec": None,
        })
        if children:
            out.extend(_collect_partitions(children, removable=removable, rotational=node_rota))
    return out


def _enrich_partitions_with_fstab(
    disks: list[dict],
    entries: list[dict],
    *,
    _automount_states: dict[str, dict[str, str]] | None = None,
) -> None:
    """Attach fstab & systemd ``.automount`` metadata passively (never triggers autofs mounts)."""
    matched_pairs: list[tuple[dict, dict]] = []
    units_needed: list[str] = []
    seen_units: set[str] = set()
    for disk in disks:
        for part in disk.get("partitions") or []:
            entry = _match_fstab_entry(part, entries)
            if entry is None:
                continue
            matched_pairs.append((part, entry))
            unit = str(entry.get("automount_unit") or "")
            if unit and unit not in seen_units:
                seen_units.add(unit)
                units_needed.append(unit)
    unit_states: dict[str, dict[str, str]] = {}
    if units_needed:
        if _automount_states is not None:
            unit_states = _automount_states
        else:
            unit_states = _batch_automount_states(tuple(units_needed))
    for part, entry in matched_pairs:
        mode = str(entry.get("mount_mode") or "manual")
        unit = str(entry.get("automount_unit") or "")
        uinfo = unit_states.get(unit) or {} if unit else {}
        active = uinfo.get("ActiveState", "").lower() == "active"
        substate = uinfo.get("SubState", "").lower()
        idle_sec = entry.get("idle_timeout_sec")
        if idle_sec is None and mode == "automount" and uinfo.get("TimeoutIdleUSec"):
            idle_sec = _parse_systemd_timespan_sec(uinfo.get("TimeoutIdleUSec"))
        part["fstab_mountpoint"] = str(entry.get("mountpoint") or "")
        part["fstab_spec"] = str(entry.get("spec") or "")
        part["fstab_options"] = list(entry.get("options") or [])
        part["mount_mode"] = mode
        part["automount_unit"] = unit
        part["automount_active"] = active
        part["automount_substate"] = substate
        part["idle_timeout_sec"] = idle_sec
        part["device_timeout_sec"] = entry.get("device_timeout_sec")


def read_disks(
    *,
    fstab_path: Path | str | None = None,
    _automount_states: dict[str, dict[str, str]] | None = None,
) -> list[dict]:
    """List physical disks and their nested partitions/crypt/LVM volumes with fstab metadata."""
    raw = _capture([
        "lsblk", "-J", "-b", "-o",
        "NAME,PATH,SIZE,TYPE,FSTYPE,MOUNTPOINTS,LABEL,UUID,PARTUUID,ROTA,MODEL,RM,TRAN,HOTPLUG",
    ])
    if not raw:
        return []
    try:
        data = json.loads(raw)
    except ValueError:
        return []
    disks = []
    for dev in data.get("blockdevices") or []:
        if dev.get("type") != "disk":
            continue
        if str(dev.get("name", "")).startswith(("loop", "zram", "ram")):
            continue
        removable = bool(dev.get("rm") or dev.get("hotplug"))
        rotational = _parse_bool_rota(dev.get("rota"), default=False)
        children = _collect_partitions(dev.get("children") or [], removable=removable, rotational=rotational)
        if not children and (_extract_mountpoints(dev) or dev.get("fstype")):
            children = _collect_partitions([dev], removable=removable, rotational=rotational)
        disks.append({
            "name": dev.get("name", ""),
            "path": dev.get("path") or f"/dev/{dev.get('name', '')}",
            "model": (dev.get("model") or dev.get("name") or "").strip(),
            "size": _sys_common.safe_int(dev.get("size"), 0),
            "tran": (dev.get("tran") or "").upper(),
            "removable": removable,
            "rotational": rotational,
            "partitions": children,
        })
    fstab_entries = parse_fstab(fstab_path)
    if fstab_entries and disks:
        _enrich_partitions_with_fstab(disks, fstab_entries, _automount_states=_automount_states)
    return disks


def mount_partition(dev_path: str) -> str:
    clean_dev = _validate_dev_path(dev_path)
    if not shutil.which("udisksctl"):
        raise RuntimeError(tr("udisksctl is not installed", "未安装 udisksctl"))
    try:
        res = subprocess.run(["udisksctl", "mount", "-b", clean_dev], capture_output=True, text=True, env=_env(), timeout=15)
    except (OSError, subprocess.SubprocessError) as err:
        raise RuntimeError(str(err)) from err
    if res.returncode != 0:
        raise RuntimeError((res.stderr or res.stdout).strip() or tr("Mount failed", "挂载失败"))
    return res.stdout.strip()


def _is_real_mountpoint(mountpoint: str, *, mounts_path: Path | None = None) -> bool:
    """Return True when *mountpoint* has a non-autofs filesystem mounted in ``/proc/mounts``."""
    norm = _norm_mountpoint(mountpoint)
    if not norm:
        return False
    target = Path(mounts_path) if mounts_path is not None else Path("/proc/mounts")
    try:
        for line in target.read_text(encoding="utf-8", errors="replace").splitlines():
            parts = line.split()
            if len(parts) < 3:
                continue
            mp = _norm_mountpoint(_decode_mount_field(parts[1]))
            fstype = parts[2]
            if mp == norm and fstype != "autofs":
                return True
    except OSError:
        return False
    return False


def wake_or_mount_partition(
    dev_path: str,
    *,
    fstab_mountpoint: str = "",
    mount_mode: str = "manual",
    automount_active: bool = False,
    mounts_path: Path | None = None,
) -> str:
    """Wake an active ``x-systemd.automount`` target immediately or mount via udisks2/systemd."""
    clean_dev = _validate_dev_path(dev_path)
    clean_mp = _norm_mountpoint(fstab_mountpoint) if _is_safe_mountpoint(fstab_mountpoint) else ""
    if mount_mode == "automount" and automount_active and clean_mp:
        stat_bin = shutil.which("stat")
        try:
            if stat_bin:
                subprocess.run([stat_bin, "-t", "--", clean_mp], capture_output=True, text=True, env=_env(), timeout=20)
            else:
                os.stat(clean_mp)
        except (OSError, subprocess.SubprocessError) as err:
            _sys_common.debug_log(__name__, "automount wake stat", err)
        if _is_real_mountpoint(clean_mp, mounts_path=mounts_path):
            return tr(f"Mounted {clean_mp}", f"已唤醒挂载 {clean_mp}")

    udisks_err: RuntimeError | None = None
    if shutil.which("udisksctl"):
        try:
            return mount_partition(clean_dev)
        except RuntimeError as err:
            udisks_err = err

    if mount_mode in ("automount", "boot") and clean_mp:
        import polkit_helper
        mount_unit = _systemd_unit_for_mountpoint(clean_mp, "mount")
        if polkit_helper.is_valid_unit_name(mount_unit) and polkit_helper.available():
            polkit_helper.systemctl_system("start", mount_unit)
            return tr(f"Mounted {clean_mp}", f"已挂载 {clean_mp}")

    if udisks_err is not None:
        raise udisks_err
    raise RuntimeError(tr("udisksctl is not installed", "未安装 udisksctl"))


def _transform_fstab_options(
    options: list[str],
    *,
    target_mode: str,
    rotational: bool,
    idle_timeout_sec: int,
    hdd_device_timeout_sec: int,
) -> list[str]:
    cleaned: list[str] = []
    has_nofail = False
    dev_timeout_idx: int | None = None
    dev_timeout_sec: int | None = None

    for opt in options:
        if opt == "x-systemd.automount" or opt.startswith("x-systemd.idle-timeout="):
            continue
        if target_mode == "boot" and opt == "noauto":
            continue
        if opt == "nofail":
            if has_nofail:
                continue
            has_nofail = True
        if opt.startswith("x-systemd.device-timeout="):
            parsed = _parse_systemd_timespan_sec(opt.split("=", 1)[1])
            dev_timeout_idx = len(cleaned)
            dev_timeout_sec = parsed
        cleaned.append(opt)

    if not cleaned:
        cleaned.append("defaults")
    if not has_nofail:
        cleaned.append("nofail")

    if rotational:
        if dev_timeout_idx is not None:
            if dev_timeout_sec is None or dev_timeout_sec < hdd_device_timeout_sec:
                cleaned[dev_timeout_idx] = f"x-systemd.device-timeout={hdd_device_timeout_sec}s"
        else:
            dev_timeout_idx = len(cleaned)
            cleaned.append(f"x-systemd.device-timeout={hdd_device_timeout_sec}s")

    if target_mode == "automount":
        insert_at = dev_timeout_idx if dev_timeout_idx is not None else len(cleaned)
        cleaned.insert(insert_at, "x-systemd.automount")
        if idle_timeout_sec > 0:
            cleaned.append(f"x-systemd.idle-timeout={idle_timeout_sec}")

    return cleaned


def render_fstab_mount_mode(
    fstab_text: str,
    *,
    target_mode: str,
    mountpoint: str = "",
    uuid: str = "",
    partuuid: str = "",
    label: str = "",
    dev_path: str = "",
    rotational: bool = False,
    idle_timeout_sec: int = DEFAULT_AUTOMOUNT_IDLE_SEC,
    hdd_device_timeout_sec: int = DEFAULT_HDD_DEVICE_TIMEOUT_SEC,
) -> tuple[str, dict]:
    """Convert one non-system ``/etc/fstab`` entry between ``automount`` and ``boot`` modes.

    Preserves comments, unrelated lines, column whitespace, and all other mount options.
    Rotational HDDs enforce a safe ``x-systemd.device-timeout`` (>= 15s by default).
    """
    if target_mode not in ("boot", "automount"):
        raise ValueError(tr("Unsupported fstab mount mode", "不支持的 fstab 挂载模式"))
    if isinstance(idle_timeout_sec, bool) or not isinstance(idle_timeout_sec, int) or not (0 <= idle_timeout_sec <= 86400):
        raise ValueError(tr("Idle timeout must be 0–86400 seconds", "空闲卸载超时必须在 0–86400 秒范围内"))
    if (
        isinstance(hdd_device_timeout_sec, bool)
        or not isinstance(hdd_device_timeout_sec, int)
        or not (5 <= hdd_device_timeout_sec <= 120)
    ):
        raise ValueError(tr("Device timeout must be 5–120 seconds", "设备等待超时必须在 5–120 秒范围内"))
    if not isinstance(fstab_text, str) or "\x00" in fstab_text:
        raise ValueError(tr("Invalid fstab text", "fstab 文本无效"))

    want_mp = _norm_mountpoint(mountpoint) if mountpoint else ""
    if want_mp and want_mp in PROTECTED_FSTAB_MOUNTPOINTS:
        raise ValueError(tr("Refusing to modify protected system mountpoint", "拒绝修改受保护的系统挂载点"))
    want_uuid = uuid.strip().lower() if isinstance(uuid, str) else ""
    want_partuuid = partuuid.strip().lower() if isinstance(partuuid, str) else ""
    want_label = label if isinstance(label, str) else ""
    want_dev = os.path.normpath(dev_path) if (isinstance(dev_path, str) and dev_path.startswith("/dev/")) else ""
    if not any((want_mp, want_uuid, want_partuuid, want_label, want_dev)):
        raise ValueError(tr("A mountpoint or device identifier is required", "必须提供挂载点或设备标识"))

    lines = fstab_text.splitlines(keepends=True)
    matches: list[tuple[int, re.Match[str], str, list[str], str]] = []
    for idx, line in enumerate(lines):
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        body = line.rstrip("\n")
        m = _FSTAB_LINE_RE.match(body)
        if not m:
            continue
        raw_spec = m.group("spec")
        raw_mp = m.group("mp")
        fstype = m.group("fstype")
        raw_opts = m.group("opts")
        dec_mp = _decode_mount_field(raw_mp)
        norm_emp = _norm_mountpoint(dec_mp)
        if not norm_emp or fstype == "swap":
            continue
        stype, sval = _parse_fstab_spec(raw_spec)
        id_matched = (
            (stype == "uuid" and want_uuid and sval.lower() == want_uuid)
            or (stype == "partuuid" and want_partuuid and sval.lower() == want_partuuid)
            or (stype == "label" and want_label and sval == want_label)
            or (stype == "path" and want_dev and sval == want_dev)
        )
        if want_mp:
            if norm_emp != want_mp:
                continue
            has_want_id = any((want_uuid, want_partuuid, want_label, want_dev))
            if has_want_id and stype in ("uuid", "partuuid", "label", "path"):
                if (
                    (stype == "uuid" and want_uuid and sval.lower() != want_uuid)
                    or (stype == "partuuid" and want_partuuid and sval.lower() != want_partuuid)
                    or (stype == "label" and want_label and sval != want_label)
                    or (stype == "path" and want_dev and sval != want_dev)
                ):
                    continue
        elif not id_matched:
            continue
        opts = [tok.strip() for tok in raw_opts.split(",") if tok.strip()]
        matches.append((idx, m, norm_emp, opts, raw_spec))

    if not matches:
        raise ValueError(tr("Matching fstab entry not found", "未在 fstab 中找到匹配的挂载项"))
    if len(matches) > 1:
        raise ValueError(tr(
            "Multiple fstab entries match; specify the exact mountpoint",
            "匹配到多条 fstab 挂载项，请指定精确挂载点",
        ))

    idx, m, norm_emp, old_opts, raw_spec = matches[0]
    if norm_emp in PROTECTED_FSTAB_MOUNTPOINTS:
        raise ValueError(tr("Refusing to modify protected system mountpoint", "拒绝修改受保护的系统挂载点"))

    old_mode = "automount" if "x-systemd.automount" in old_opts else ("manual" if "noauto" in old_opts else "boot")
    new_opts = _transform_fstab_options(
        old_opts,
        target_mode=target_mode,
        rotational=bool(rotational),
        idle_timeout_sec=idle_timeout_sec,
        hdd_device_timeout_sec=hdd_device_timeout_sec,
    )
    old_line = lines[idx].rstrip("\n")
    eol = "\n" if lines[idx].endswith("\n") else ""
    new_line = (
        f"{m.group('lead')}{m.group('spec')}{m.group('s1')}{m.group('mp')}"
        f"{m.group('s2')}{m.group('fstype')}{m.group('s3')}{','.join(new_opts)}{m.group('tail')}"
    )
    changed = new_line != old_line
    new_lines = list(lines)
    new_lines[idx] = new_line + eol
    new_text = "".join(new_lines)
    meta = {
        "changed": changed,
        "line_no": idx + 1,
        "mountpoint": norm_emp,
        "spec": raw_spec,
        "old_mode": old_mode,
        "new_mode": target_mode,
        "old_options": old_opts,
        "new_options": new_opts,
        "old_line": old_line,
        "new_line": new_line,
        "rotational": bool(rotational),
        "idle_timeout_sec": _parse_systemd_timespan_sec(_extract_option_value(new_opts, "x-systemd.idle-timeout")),
        "device_timeout_sec": _parse_systemd_timespan_sec(_extract_option_value(new_opts, "x-systemd.device-timeout")),
    }
    return new_text, meta


def set_fstab_mount_mode(
    target_mode: str,
    *,
    mountpoint: str = "",
    uuid: str = "",
    partuuid: str = "",
    label: str = "",
    dev_path: str = "",
    rotational: bool = False,
    idle_timeout_sec: int = DEFAULT_AUTOMOUNT_IDLE_SEC,
    hdd_device_timeout_sec: int = DEFAULT_HDD_DEVICE_TIMEOUT_SEC,
    fstab_path: Path | str | None = None,
    verify_findmnt: bool = True,
    reload_systemd: bool = True,
) -> dict:
    """Safely update an ``/etc/fstab`` entry's mount mode via hardened ``polkit_helper.write_fstab``."""
    import polkit_helper

    src_path = Path(fstab_path) if fstab_path is not None else Path(polkit_helper._FSTAB_PATH)
    try:
        original = src_path.read_text(encoding="utf-8", errors="replace")
    except OSError as err:
        raise RuntimeError(tr("Could not read /etc/fstab: ", "无法读取 /etc/fstab：") + str(err)) from err

    new_text, meta = render_fstab_mount_mode(
        original,
        target_mode=target_mode,
        mountpoint=mountpoint,
        uuid=uuid,
        partuuid=partuuid,
        label=label,
        dev_path=dev_path,
        rotational=rotational,
        idle_timeout_sec=idle_timeout_sec,
        hdd_device_timeout_sec=hdd_device_timeout_sec,
    )
    if not meta["changed"]:
        return {**meta, "backup": "", "user_backup": "", "verified": "true", "reloaded": "false"}
    write_res = polkit_helper.write_fstab(
        new_text,
        verify_findmnt=verify_findmnt,
        reload_systemd=reload_systemd,
    )
    return {**meta, **write_res}


def unmount_partition(dev_path: str, *, power_off: bool = False) -> str:
    clean_dev = _validate_dev_path(dev_path)
    if not shutil.which("udisksctl"):
        raise RuntimeError(tr("udisksctl is not installed", "未安装 udisksctl"))
    try:
        res = subprocess.run(["udisksctl", "unmount", "-b", clean_dev], capture_output=True, text=True, env=_env(), timeout=15)
    except (OSError, subprocess.SubprocessError) as err:
        raise RuntimeError(str(err)) from err
    if res.returncode != 0:
        raise RuntimeError((res.stderr or res.stdout).strip() or tr("Unmount failed", "卸载失败"))
    if power_off:
        try:
            po = subprocess.run(["udisksctl", "power-off", "-b", clean_dev], capture_output=True, text=True, env=_env(), timeout=10)
        except (OSError, subprocess.SubprocessError) as err:
            raise RuntimeError(tr("Unmounted, but power-off failed: ", "已卸载，但安全断电失败：") + str(err)) from err
        if po.returncode != 0:
            detail = (po.stderr or po.stdout).strip()
            raise RuntimeError(tr("Unmounted, but power-off failed: ", "已卸载，但安全断电失败：") + (detail or "exit " + str(po.returncode)))
    return res.stdout.strip()


def read_usb_devices() -> list[dict]:
    """Read connected USB devices straight from sysfs without external commands."""
    root = Path("/sys/bus/usb/devices")
    if not root.is_dir():
        return []
    items = []
    seen = set()
    try:
        entries = sorted(root.iterdir())
    except OSError:
        return []
    for entry in entries:
        # Skip interface sub-entries (e.g. 1-2:1.0) while preserving distinct identical devices (e.g. 1-2 vs 1-3).
        if ":" in entry.name:
            continue
        prod_file = entry / "product"
        if not prod_file.is_file():
            continue
        try:
            product = prod_file.read_text(errors="ignore").strip()
            vendor = (entry / "manufacturer").read_text(errors="ignore").strip() if (entry / "manufacturer").is_file() else ""
            vid = (entry / "idVendor").read_text(errors="ignore").strip() if (entry / "idVendor").is_file() else ""
            pid = (entry / "idProduct").read_text(errors="ignore").strip() if (entry / "idProduct").is_file() else ""
        except OSError:
            continue
        if not product or "root hub" in product.lower():
            continue
        key = entry.name
        if key in seen:
            continue
        seen.add(key)
        items.append({"name": product, "vendor": vendor, "id": f"{vid}:{pid}" if vid and pid else "", "bus_id": entry.name})
    return items[:24]


def read_pci_summary() -> list[dict]:
    import shlex
    raw = _capture(["lspci", "-mm"])
    if not raw:
        return []
    interesting = ("vga", "3d", "display", "audio", "network", "ethernet", "nvme")
    devices = []
    for line in raw.splitlines():
        try:
            parts = shlex.split(line)
        except ValueError:
            continue
        if len(parts) < 4:
            continue
        cls = parts[1]
        if any(tag in cls.lower() for tag in interesting):
            devices.append({"class": cls, "vendor": parts[2], "name": parts[3]})
    return devices[:16]


def read_trim_state(*, mounts_path: Path | None = None, _unit_states: dict[str, dict[str, str]] | None = None) -> dict:
    """Inspect ``/proc/mounts`` for Btrfs ``discard=async`` alongside ``fstrim.timer`` status."""
    target = Path(mounts_path) if mounts_path is not None else Path("/proc/mounts")
    async_mounts: list[str] = []
    async_devices: set[str] = set()
    try:
        for line in target.read_text(encoding="utf-8", errors="replace").splitlines():
            parts = line.split()
            if len(parts) < 4:
                continue
            dev, mp, fstype, opts = _decode_mount_field(parts[0]), _decode_mount_field(parts[1]), parts[2], parts[3]
            if fstype == "btrfs" and "discard=async" in opts.split(","):
                async_mounts.append(mp)
                async_devices.add(dev)
    except OSError:
        pass
    if _systemctl_state is _DEFAULT_SYSTEMCTL_STATE:
        info = (_unit_states if _unit_states is not None else _batch_unit_states(("fstrim.timer",))).get("fstrim.timer") or {}
        fstrim_active = info.get("ActiveState", "").lower() == "active"
        fstrim_enabled = info.get("UnitFileState", "").lower() in _ENABLED_STATES
    else:
        fstrim_active = _systemctl_state("is-active", "fstrim.timer") == "active"
        fstrim_enabled = _systemctl_state("is-enabled", "fstrim.timer") in _ENABLED_STATES
    return {
        "btrfs_discard_async": bool(async_mounts),
        "btrfs_async_mounts": async_mounts,
        "btrfs_async_devices": sorted(async_devices),
        "fstrim_timer_active": fstrim_active,
        "fstrim_timer_enabled": fstrim_enabled,
    }


def read_printers(*, _unit_states: dict[str, dict[str, str]] | None = None) -> dict:
    cups_installed = bool(shutil.which("lpstat") or shutil.which("cupsd"))
    if not cups_installed:
        return {
            "available": False,
            "running": False,
            "socket_active": False,
            "service_active": False,
            "printers": [],
        }
    socket_active = False
    service_active = False
    if shutil.which("systemctl"):
        if _systemctl_state is _DEFAULT_SYSTEMCTL_STATE:
            table = _unit_states if _unit_states is not None else _batch_unit_states(("cups.socket", "cups.service"))
            socket_active = (table.get("cups.socket") or {}).get("ActiveState", "").lower() == "active"
            service_active = (table.get("cups.service") or {}).get("ActiveState", "").lower() == "active"
        else:
            socket_active = _systemctl_state("is-active", "cups.socket") == "active"
            service_active = _systemctl_state("is-active", "cups.service") == "active"
        running = socket_active or service_active
        if not running:
            return {
                "available": True,
                "running": False,
                "socket_active": False,
                "service_active": False,
                "printers": [],
            }
    else:
        running = True
    printers: list[str] = []
    if shutil.which("lpstat"):
        out = _capture(["lpstat", "-p"])
        if out is not None:
            printers = [line.strip() for line in out.splitlines() if line.strip().startswith("printer ")]
        elif not shutil.which("systemctl"):
            running = False
    return {
        "available": True,
        "running": running,
        "socket_active": socket_active,
        "service_active": service_active,
        "printers": printers,
    }


def read_state() -> dict:
    import polkit_helper

    unit_states = (
        _batch_unit_states(("fstrim.timer", "cups.socket", "cups.service"))
        if _systemctl_state is _DEFAULT_SYSTEMCTL_STATE
        else None
    )
    return {
        "disks": read_disks(),
        "usb": read_usb_devices(),
        "pci": read_pci_summary(),
        "printers": read_printers(_unit_states=unit_states),
        "trim": read_trim_state(_unit_states=unit_states),
        "udisks_available": bool(shutil.which("udisksctl")),
        "polkit_available": polkit_helper.available(),
    }
