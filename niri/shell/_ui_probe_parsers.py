"""Pure config/CLI output parsers shared by ``live_probe``."""
from __future__ import annotations

import datetime
import os
from pathlib import Path
import re
from typing import Iterable

_SYSCTL_DEFAULT_DIRS = (
    "/etc/sysctl.d",
    "/run/sysctl.d",
    "/usr/local/lib/sysctl.d",
    "/usr/lib/sysctl.d",
)
_NMCLI_UNESCAPE_RE = re.compile(r"\\(.)")
_DNS_SPLIT_RE = re.compile(r"[\s,|;]+")
_PW_CLOCK_RE = re.compile(r"\b(default\.clock\.(?:rate|quantum))\s*=\s*(\d+)\b")
_PW_META_RE = re.compile(r"key:'([^']+)'\s+value:'([^']*)'")
_SCX_PREFIX_RE = re.compile(r"^(scx_[a-z0-9]+)")
_SCX_STEM_RE = re.compile(r"^([a-z0-9]+)")
_SYSTEMD_TS_RE = re.compile(r"(\d{4}-\d{2}-\d{2}\s+\d{2}:\d{2}:\d{2})(?:\s+([A-Za-z0-9_+:-]+))?$")
_URL_SCHEME_RE = re.compile(r"^[a-zA-Z0-9+.-]+://")

_CF_DNS = frozenset({"1.1.1.1", "1.0.0.1", "2606:4700:4700::1111", "2606:4700:4700::1001"})
_ALI_DNS = frozenset({"223.5.5.5", "223.6.6.6", "2400:3200::1", "2400:3200:baba::1"})
_Q9_DNS = frozenset({"9.9.9.9", "149.112.112.112", "2620:fe::fe", "2620:fe::9"})


def sysctl_effective(
    key: str,
    *,
    dirs: Iterable[str | Path] | None = None,
    etc_sysctl_conf: str | Path | None = None,
) -> tuple[str | None, str | None, int | None]:
    """Emulate ``systemd-sysctl(8)`` lexical precedence.

    Returns ``(value, path, 1-based line)``.
    """
    norm_target = key.strip().replace("/", ".")
    search_dirs = [Path(d) for d in (_SYSCTL_DEFAULT_DIRS if dirs is None else dirs)]
    chosen_by_name: dict[str, Path] = {}
    for directory in search_dirs:
        if not directory.is_dir():
            continue
        try:
            entries = sorted(directory.iterdir(), key=lambda p: p.name)
        except OSError:
            continue
        for entry in entries:
            if not entry.name.endswith(".conf") or entry.name in chosen_by_name:
                continue
            try:
                if entry.is_symlink() and os.path.realpath(entry) == "/dev/null":
                    chosen_by_name[entry.name] = Path("/dev/null")
                    continue
            except OSError:
                pass
            if entry.is_file():
                chosen_by_name[entry.name] = entry

    ordered: list[Path] = [
        chosen_by_name[name]
        for name in sorted(chosen_by_name)
        if str(chosen_by_name[name]) != "/dev/null"
    ]
    if etc_sysctl_conf is not None:
        legacy = Path(etc_sysctl_conf)
        if legacy.is_file():
            ordered.append(legacy)

    winner_val: str | None = None
    winner_path: str | None = None
    winner_line: int | None = None
    for path in ordered:
        try:
            lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
        except OSError:
            continue
        for lineno, raw in enumerate(lines, start=1):
            s = raw.strip()
            if not s or s.startswith(("#", ";")) or "=" not in s:
                continue
            lhs, rhs = s.split("=", 1)
            lhs_clean = lhs.strip().lstrip("-").strip().replace("/", ".")
            if lhs_clean == norm_target:
                winner_val = rhs.strip()
                winner_path = str(path)
                winner_line = lineno
    return winner_val, winner_path, winner_line


def sysctl_config_id_for_path(path: str | None) -> str | None:
    if not path:
        return "sys.sysctl_zram"
    norm = os.path.normpath(path)
    if norm == "/etc/sysctl.d/99-selandia-zram.conf":
        return "sys.sysctl_zram"
    if norm == "/etc/sysctl.d/99-selandia-tuning.conf":
        return "sys.sysctl"
    return None


def parse_scx_ops(ops_text: str, known_scheds: Iterable[str] | None = None) -> str:
    """Normalize ``/sys/kernel/sched_ext/root/ops`` (e.g. ``cosmos_1.1.8_x86_64...``) -> ``scx_cosmos``."""
    raw = (ops_text or "").strip()
    if not raw:
        return "disabled"
    low = raw.lower()
    known = sorted(
        {str(s).strip().lower() for s in (known_scheds or ()) if str(s).startswith("scx_")},
        key=len,
        reverse=True,
    )
    for sched in known:
        stem = sched.removeprefix("scx_")
        if low == sched or low.startswith(sched + "_") or low == stem or low.startswith(stem + "_"):
            return sched
    if low.startswith("scx_"):
        m = _SCX_PREFIX_RE.match(low)
        return m.group(1) if m else low
    m = _SCX_STEM_RE.match(low)
    return f"scx_{m.group(1)}" if m else "disabled"


def parse_systemctl_show(text: str) -> dict[str, dict[str, str]]:
    """Parse batched ``systemctl show -p Id,ActiveState,UnitFileState,...`` output."""
    result: dict[str, dict[str, str]] = {}
    current: dict[str, str] = {}
    for line in (text or "").splitlines():
        if not line.strip():
            if current.get("Id"):
                result[current["Id"]] = current
            current = {}
            continue
        if "=" in line:
            k, v = line.split("=", 1)
            current[k.strip()] = v.strip()
    if current.get("Id"):
        result[current["Id"]] = current
    return result


def parse_pw_metadata(text: str) -> dict[str, str]:
    """Parse ``pw-metadata -n settings 0`` output into ``{key: value}``."""
    return {m.group(1): m.group(2) for m in _PW_META_RE.finditer(text or "")}


def parse_pipewire_conf(text: str) -> dict[str, tuple[str, int]]:
    """Parse ``default.clock.rate`` and ``default.clock.quantum`` from PipeWire drop-in."""
    out: dict[str, tuple[str, int]] = {}
    for lineno, line in enumerate((text or "").splitlines(), start=1):
        s = line.split("#", 1)[0].strip()
        if not s:
            continue
        for m in _PW_CLOCK_RE.finditer(s):
            out[m.group(1)] = (m.group(2), lineno)
    return out


def _unescape_nmcli_field(raw: str) -> str:
    """Unescape ``nmcli -g`` terse backslash escapes (e.g. IPv6 ``\\:`` -> ``:``)."""
    return _NMCLI_UNESCAPE_RE.sub(r"\1", raw or "").strip()


def _dns_tokens(*raw_parts: str) -> set[str]:
    tokens: set[str] = set()
    for part in raw_parts:
        for tok in _DNS_SPLIT_RE.split(part.strip()):
            clean = tok.strip().lower()
            if clean:
                tokens.add(clean)
    return tokens


def parse_nmcli_connection(text: str) -> dict[str, object]:
    """Parse 4- or 6-line ``nmcli -g connection.metered,ipv4.dns,...`` output."""
    lines = (text or "").splitlines()
    while len(lines) < 6:
        lines.append("")
    metered_raw = _unescape_nmcli_field(lines[0]).lower()
    dns_raw = _unescape_nmcli_field(lines[1])
    ignore_auto = _unescape_nmcli_field(lines[2]).lower()
    ipv6_raw = _unescape_nmcli_field(lines[3]).lower()
    dns6_raw = _unescape_nmcli_field(lines[4])
    ignore6_auto = _unescape_nmcli_field(lines[5]).lower()

    metered = metered_raw in ("yes", "guess-yes")
    combined_dns = " ".join(part for part in (dns_raw, dns6_raw) if part)
    tokens = _dns_tokens(dns_raw, dns6_raw)
    if not tokens:
        dns_preset = "custom" if (ignore_auto == "yes" or ignore6_auto == "yes") else "auto"
    elif tokens <= _CF_DNS:
        dns_preset = "cloudflare"
    elif tokens <= _ALI_DNS:
        dns_preset = "alidns"
    elif tokens <= _Q9_DNS:
        dns_preset = "quad9"
    else:
        dns_preset = "custom"
    ipv6_mode = "disabled" if ipv6_raw in ("disabled", "ignore") else "auto"
    return {
        "metered": metered,
        "dns_preset": dns_preset,
        "dns_raw": combined_dns,
        "dns4_raw": dns_raw,
        "dns6_raw": dns6_raw,
        "ipv6_mode": ipv6_mode,
        "ipv6_raw": ipv6_raw,
    }


def _parse_gtk_ini_key(path: Path, key: str) -> tuple[str | None, int | None]:
    if not path.is_file():
        return None, None
    try:
        for lineno, line in enumerate(path.read_text(encoding="utf-8", errors="replace").splitlines(), start=1):
            s = line.strip()
            if not s or s.startswith(("#", ";")) or "=" not in s:
                continue
            k, v = s.split("=", 1)
            if k.strip() == key:
                return v.strip(), lineno
    except OSError:
        pass
    return None, None


def _parse_env_file(path: Path) -> tuple[dict[str, str], dict[str, int]]:
    vals: dict[str, str] = {}
    lines_map: dict[str, int] = {}
    if not path.is_file():
        return vals, lines_map
    try:
        for lineno, raw in enumerate(path.read_text(encoding="utf-8", errors="replace").splitlines(), start=1):
            s = raw.strip()
            if not s or s.startswith("#") or "=" not in s:
                continue
            k, v = s.split("=", 1)
            k = k.strip()
            vals[k] = v.strip().strip('"').strip("'")
            lines_map[k] = lineno
    except OSError:
        pass
    return vals, lines_map


def _parse_swaylock_conf(path: Path) -> tuple[bool | None, bool | None, dict[str, int]]:
    if not path.is_file():
        return None, None, {}
    scaling = None
    show_failed = False
    line_map: dict[str, int] = {}
    try:
        for lineno, raw in enumerate(path.read_text(encoding="utf-8", errors="replace").splitlines(), start=1):
            s = raw.strip()
            if not s or s.startswith("#"):
                continue
            if s.startswith("scaling="):
                scaling = s.split("=", 1)[1].strip()
                line_map["scaling"] = lineno
            elif s == "show-failed-attempts":
                show_failed = True
                line_map["show-failed-attempts"] = lineno
    except OSError:
        return None, None, {}
    lock_blur = None if scaling is None else (scaling != "solid_color")
    return lock_blur, show_failed, line_map


def _parse_systemd_wall_timestamp(info: dict[str, str]) -> float | None:
    """Parse wall-clock start timestamp from ``systemctl show`` without monotonic/suspend drift."""
    usec = (info.get("ExecMainStartTimestampUSec") or "").strip()
    if usec.isdigit() and int(usec) > 0:
        return int(usec) / 1_000_000.0

    raw = (info.get("ExecMainStartTimestamp") or "").strip()
    if not raw or raw in ("0", "n/a"):
        return None
    if raw.startswith("@"):
        try:
            val = float(raw[1:])
            return val if val > 0 else None
        except ValueError:
            return None
    if raw.isdigit():
        val = int(raw)
        if val <= 0:
            return None
        return (val / 1_000_000.0) if val > 10_000_000_000 else float(val)

    m = _SYSTEMD_TS_RE.search(raw)
    if m:
        dt_part, tz_part = m.group(1), (m.group(2) or "").upper()
        try:
            dt = datetime.datetime.strptime(dt_part, "%Y-%m-%d %H:%M:%S")
            if tz_part in ("UTC", "GMT", "Z"):
                return dt.replace(tzinfo=datetime.timezone.utc).timestamp()
            return dt.timestamp()
        except ValueError:
            return None
    return None


def _strip_url_scheme(u: str) -> str:
    return _URL_SCHEME_RE.sub("", u)
