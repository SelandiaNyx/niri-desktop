"""Live bidirectional system prober for all 75 Control Center capabilities.

Core invariants:
- Never raises: failures return ``LiveValue(..., sync=SYNC_UNKNOWN, detail=err)``.
- Strict timeouts: batched probe budget <= 2.5 s; ``ddcutil`` has its own 6 s
  budget with a 30 s in-memory cache so slow I2C monitors never stall other keys.
- ``frontend_state.json`` is updated ONLY via ``frontend_state.mirror()`` after
  probing real system state (JSON is a mirror, never an authority).
"""
from __future__ import annotations

from dataclasses import dataclass
import datetime
import json
import math
import os
from pathlib import Path
import re
import shutil
import subprocess
import threading
import time
from typing import Iterable

import config_structured
from i18n import tr
import io_utils
import kdl_resolver

SYNC_LIVE, SYNC_DRIFT, SYNC_REBOOT, SYNC_RUNTIME, SYNC_ABSENT, SYNC_PREF, SYNC_RO, SYNC_UNKNOWN = (
    "live", "drift", "reboot", "runtime", "absent", "pref", "ro", "unknown"
)

BASE = Path(__file__).resolve().parent.parent


def _c_env() -> dict[str, str]:
    return io_utils.c_utf8_env()

_SYSCTL_DEFAULT_DIRS = (
    "/etc/sysctl.d",
    "/run/sysctl.d",
    "/usr/local/lib/sysctl.d",
    "/usr/lib/sysctl.d",
)

_SCX_DESCRIPTIONS: dict[str, tuple[str, str]] = {
    "scx_cosmos": ("scx_cosmos (Balanced Desktop / Gaming)", "scx_cosmos（均衡桌面与游戏）"),
    "scx_lavd": ("scx_lavd (Gaming / Low Latency)", "scx_lavd（低延迟与游戏调度）"),
    "scx_bpfland": ("scx_bpfland (Interactive Desktop)", "scx_bpfland（交互响应优先）"),
    "scx_rusty": ("scx_rusty (Multi-Core Throughput)", "scx_rusty（多核编译吞吐）"),
    "scx_flash": ("scx_flash (Earliest-Deadline Interactive)", "scx_flash（低抖动交互调度）"),
    "scx_p2dq": ("scx_p2dq (Multi-Domain Low Latency)", "scx_p2dq（多域低延迟调度）"),
}

_DDC_CACHE_LOCK = threading.Lock()
_DDC_CACHE: tuple[float, LiveValue | None] = (0.0, None)
_DDC_MAX_BY_BUS: dict[int | None, int] = {}
_DDC_CACHE_TTL = 30.0
_NMCLI_UNESCAPE_RE = re.compile(r"\\(.)")
_DNS_SPLIT_RE = re.compile(r"[\s,|;]+")
_PW_CLOCK_RE = re.compile(r"\b(default\.clock\.(?:rate|quantum))\s*=\s*(\d+)\b")
_CF_DNS = frozenset({"1.1.1.1", "1.0.0.1", "2606:4700:4700::1111", "2606:4700:4700::1001"})
_ALI_DNS = frozenset({"223.5.5.5", "223.6.6.6", "2400:3200::1", "2400:3200:baba::1"})
_Q9_DNS = frozenset({"9.9.9.9", "149.112.112.112", "2620:fe::fe", "2620:fe::9"})


@dataclass(frozen=True)
class LiveValue:
    key: str
    value: object
    disk: object | None
    sync: str
    source: str
    config_id: str | None
    path: str | None
    line: int | None
    detail: str = ""
    choices: tuple[tuple[str, str], ...] | None = None


# ---------------------------------------------------------------------------
# Pure Parsers & Resolvers (directly unit-tested)
# ---------------------------------------------------------------------------
def _xdg_config() -> Path:
    return io_utils.xdg_config_home()


def sysctl_effective(
    key: str,
    *,
    dirs: Iterable[str | Path] | None = None,
    etc_sysctl_conf: str | Path | None = None,
) -> tuple[str | None, str | None, int | None]:
    """Emulate ``systemd-sysctl(8)`` lexical precedence.

    Collects ``*.conf`` across ``/etc/sysctl.d``, ``/run/sysctl.d``,
    ``/usr/local/lib/sysctl.d``, ``/usr/lib/sysctl.d`` (earlier directory wins
    for identical basenames), sorts by basename, and applies in order (last
    assignment wins). Deprecated ``/etc/sysctl.conf`` is NOT read by default
    (ignored by systemd-sysctl since systemd 207) unless explicitly passed via
    ``etc_sysctl_conf``. Returns ``(value, path, 1-based line)``.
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
            if not entry.name.endswith(".conf"):
                continue
            if entry.name in chosen_by_name:
                continue
            # A symlink to /dev/null masks lower-priority files of the same basename.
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
            if not s or s.startswith(("#", ";")):
                continue
            if "=" not in s:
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


def _scx_layered_configured(scx_default_path: str | Path = "/etc/default/scx") -> bool:
    """Return True only when a required JSON config or explicit SCX_FLAGS exists for ``scx_layered``."""
    for candidate in (Path("/etc/scx_layered.json"), Path("/etc/scx/layered.json")):
        if candidate.is_file():
            return True
    p = Path(scx_default_path)
    if p.is_file():
        try:
            parsed = config_structured.scx_parse(p.read_text(encoding="utf-8", errors="replace"))
            flags = (parsed.get("flags") or "").strip()
            if parsed.get("scheduler") == "scx_layered" and flags:
                return True
            if ".json" in flags or "f:" in flags:
                return True
        except Exception:
            pass
    return False


def installed_scx_names(
    bin_dir: str | Path = "/usr/bin",
    *,
    scx_default_path: str | Path = "/etc/default/scx",
) -> list[str]:
    """Return sorted executable ``scx_*`` scheduler binary names usable without extra config.

    Excludes ``scx_loader`` (daemon) and ``scx_layered`` (requires a JSON layer config
    to start) unless layered configuration is explicitly present.
    """
    root = Path(bin_dir)
    if not root.is_dir():
        return []
    excluded = {"scx_loader"}
    if not _scx_layered_configured(scx_default_path):
        excluded.add("scx_layered")
    names: list[str] = []
    try:
        for p in sorted(root.glob("scx_*")):
            if p.name in excluded or not p.is_file():
                continue
            if os.access(p, os.X_OK):
                names.append(p.name)
    except OSError:
        pass
    return names


def installed_scx_schedulers(bin_dir: str | Path = "/usr/bin") -> tuple[tuple[str, str], ...]:
    """Build dynamic ``(id, localized_label)`` choice list for ``perf.scx_scheduler``."""
    choices: list[tuple[str, str]] = [
        ("disabled", tr("Default Linux EEVDF", "内核默认 EEVDF 调度器")),
    ]
    for name in installed_scx_names(bin_dir):
        if name in _SCX_DESCRIPTIONS:
            en, zh = _SCX_DESCRIPTIONS[name]
            choices.append((name, tr(en, zh)))
        else:
            choices.append((name, name))
    return tuple(choices)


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
        m = re.match(r"^(scx_[a-z0-9]+)", low)
        return m.group(1) if m else low
    m = re.match(r"^([a-z0-9]+)", low)
    if m:
        return f"scx_{m.group(1)}"
    return "disabled"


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
    out: dict[str, str] = {}
    for m in re.finditer(r"key:'([^']+)'\s+value:'([^']*)'", text or ""):
        out[m.group(1)] = m.group(2)
    return out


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
    """Parse 4- or 6-line ``nmcli -g connection.metered,ipv4.dns,ipv4.ignore-auto-dns,ipv6.method[,ipv6.dns,ipv6.ignore-auto-dns]``."""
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
            if not s or s.startswith(("#", ";")):
                continue
            if "=" in s:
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
    """Parse wall-clock start timestamp from ``systemctl show`` without monotonic/suspend drift.

    Supports ``ExecMainStartTimestampUSec`` (microseconds since epoch),
    ``ExecMainStartTimestamp`` with ``--timestamp=unix`` (``@<epoch>``), and
    human-readable systemd timestamps (e.g. ``Thu 2026-12-03 04:33:48 UTC``).
    """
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

    # Fallback: parse systemd human format like "Thu 2026-12-03 04:33:48 UTC" or "... CST"
    m = re.search(r"(\d{4}-\d{2}-\d{2}\s+\d{2}:\d{2}:\d{2})(?:\s+([A-Za-z0-9_+:-]+))?$", raw)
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


SUNSHINE_UNITS: tuple[str, ...] = ("app-dev.lizardbyte.app.Sunshine.service", "sunshine.service")
LIBVIRT_SOCKETS: tuple[str, ...] = ("virtqemud.socket", "libvirtd.socket")


def _unit_is_present(info: dict[str, str] | None) -> bool:
    if not info:
        return False
    load = info.get("LoadState", "")
    if load:
        return load != "not-found"
    return bool(info.get("UnitFileState") or info.get("ActiveState") == "active")


def _unit_is_active_or_enabled(info: dict[str, str] | None) -> bool:
    if not info:
        return False
    if info.get("ActiveState") == "active":
        return True
    return info.get("UnitFileState", "") in ("enabled", "enabled-runtime", "indirect", "alias")


def resolve_sunshine_unit(user_units: dict[str, dict[str, str]] | None = None) -> str:
    """Resolve canonical Sunshine user service (``app-dev.lizardbyte.app.Sunshine.service`` first)."""
    units = user_units
    if units is None:
        units = {}
        if shutil.which("systemctl"):
            try:
                res = subprocess.run(
                    ["systemctl", "--user", "show", "-p", "Id,LoadState,ActiveState,UnitFileState", "--", *SUNSHINE_UNITS],
                    capture_output=True, text=True, env=_c_env(), timeout=3,
                )
                if res.returncode == 0:
                    units = parse_systemctl_show(res.stdout)
            except (OSError, subprocess.SubprocessError):
                units = {}
    primary, legacy = SUNSHINE_UNITS
    if _unit_is_present(units.get(primary)):
        return primary
    if _unit_is_present(units.get(legacy)):
        return legacy
    return primary


def resolve_libvirt_socket(sys_units: dict[str, dict[str, str]] | None = None) -> str:
    """Resolve preferred Libvirt socket (modular ``virtqemud.socket`` unless monolithic ``libvirtd.socket`` is active/only)."""
    units = sys_units
    if units is None:
        units = {}
        if shutil.which("systemctl"):
            try:
                res = subprocess.run(
                    ["systemctl", "show", "-p", "Id,LoadState,ActiveState,UnitFileState", "--", *LIBVIRT_SOCKETS],
                    capture_output=True, text=True, env=_c_env(), timeout=3,
                )
                if res.returncode == 0:
                    units = parse_systemctl_show(res.stdout)
            except (OSError, subprocess.SubprocessError):
                units = {}
    modular, monolithic = LIBVIRT_SOCKETS
    if _unit_is_active_or_enabled(units.get(modular)):
        return modular
    if _unit_is_active_or_enabled(units.get(monolithic)):
        return monolithic
    if _unit_is_present(units.get(modular)):
        return modular
    if _unit_is_present(units.get(monolithic)):
        return monolithic
    return modular


# ---------------------------------------------------------------------------
# Unit & Key Categorization
# ---------------------------------------------------------------------------
_SYSTEM_UNIT_KEYS: dict[str, str] = {
    "perf.earlyoom_enabled": "earlyoom.service",
    "perf.scx_scheduler": "scx.service",
    "remote.sshd_enabled": "sshd.service",
    "storage.fstrim_timer": "fstrim.timer",
    "backup.snapper_timeline": "snapper-timeline.timer",
    "backup.grub_btrfs_sync": "grub-btrfsd.service",
    "vm.libvirt_autostart": "virtqemud.socket",
    "vm.ollama_autostart": "ollama.service",
}

_USER_UNIT_KEYS: dict[str, str] = {
    "remote.sunshine_enabled": "app-dev.lizardbyte.app.Sunshine.service",
    "remote.syncthing_enabled": "syncthing.service",
    "capture.clip_store_images": "selandia-niri@clipboard-image.service",
}

_PREF_KEYS: frozenset[str] = frozenset({
    "remote.scrcpy_bitrate",
    "remote.scrcpy_audio",
    "remote.scrcpy_turn_screen_off",
    "desktop.bar_show_perf",
    "desktop.bar_show_telemetry",
    "desktop.bar_show_network",
    "desktop.bar_show_bt",
    "desktop.bar_show_tray",
    "desktop.island_clock_24h",
    "desktop.island_show_date",
    "desktop.island_timeout_sec",
    "capture.ocr_lang",
    "capture.picker_format",
    "capture.clip_wipe_on_lock",
    "notif.island_preview",
    "prefs.clock_24h",
    "prefs.show_lunar",
})

_GAMING_FILE_KEYS: frozenset[str] = frozenset({
    "gaming.mangohud_preset",
    "gaming.mangohud_position",
})


class _ProbeContext:
    """Lazy, per-batch shared cache ensuring each probe family executes at most once."""

    def __init__(self, keys: Iterable[str], *, base: Path | None = None, budget_sec: float = 2.4):
        self.keys = tuple(dict.fromkeys(keys))
        self.key_set = set(self.keys)
        self.base = Path(base or BASE)
        self.deadline = time.monotonic() + budget_sec
        self._sys_units: dict[str, dict[str, str]] | None = None
        self._user_units: dict[str, dict[str, str]] | None = None
        self._pw_meta: dict[str, str] | None = None
        self._pw_meta_ok: bool = False
        self._nm_state: dict[str, object] | None = None
        self._nm_ok: bool = False
        self._kdl: kdl_resolver.KdlIndex | None = None
        self._gaming: dict | None = None
        self._perf_state: dict | None = None
        self._user_env: dict[str, str] | None = None
        self._gsettings_cache: dict[str, str | None] = {}
        self._proxy_conf_cache: tuple[Path, dict[str, str], dict[str, int]] | None = None
        self._pipewire_conf_cache: tuple[Path, dict[str, tuple[str, int]]] | None = None
        self._swaylock_conf_cache: tuple[Path, bool | None, bool | None, dict[str, int]] | None = None

    def _timeout(self, cap: float = 1.5) -> float | None:
        rem = self.deadline - time.monotonic()
        if rem <= 0:
            return None
        return max(0.2, min(cap, rem))

    def _run(self, argv: list[str], *, cap: float = 1.5) -> subprocess.CompletedProcess | None:
        if not argv or not shutil.which(argv[0]):
            return None
        timeout = self._timeout(cap)
        if timeout is None:
            return None
        try:
            return subprocess.run(
                argv, capture_output=True, text=True, env=_c_env(), timeout=timeout,
            )
        except (OSError, subprocess.SubprocessError):
            return None

    def proxy_conf(self) -> tuple[Path, dict[str, str], dict[str, int]]:
        if self._proxy_conf_cache is None:
            conf_path = _xdg_config() / "environment.d/95-selandia-proxy.conf"
            vals, lines_map = _parse_env_file(conf_path)
            self._proxy_conf_cache = (conf_path, vals, lines_map)
        return self._proxy_conf_cache

    def pipewire_conf(self) -> tuple[Path, dict[str, tuple[str, int]]]:
        if self._pipewire_conf_cache is None:
            conf_path = _xdg_config() / "pipewire/pipewire.conf.d/90-selandia-audio.conf"
            vals: dict[str, tuple[str, int]] = {}
            if conf_path.is_file():
                try:
                    vals = parse_pipewire_conf(conf_path.read_text(encoding="utf-8", errors="replace"))
                except OSError:
                    vals = {}
            self._pipewire_conf_cache = (conf_path, vals)
        return self._pipewire_conf_cache

    def swaylock_conf(self) -> tuple[Path, bool | None, bool | None, dict[str, int]]:
        if self._swaylock_conf_cache is None:
            gen_path = self.base / "theme/swaylock.conf"
            src_path = gen_path if gen_path.is_file() else (self.base / "swaylock/config")
            blur_v, failed_v, lmap = _parse_swaylock_conf(src_path)
            self._swaylock_conf_cache = (src_path, blur_v, failed_v, lmap)
        return self._swaylock_conf_cache

    def system_units(self) -> dict[str, dict[str, str]]:
        if self._sys_units is None:
            needed_set = {
                _SYSTEM_UNIT_KEYS[k] for k in self.key_set if k in _SYSTEM_UNIT_KEYS
            }
            if "vm.libvirt_autostart" in self.key_set:
                needed_set.update(LIBVIRT_SOCKETS)
            if "net.tailscale_active" in self.key_set:
                needed_set.add("tailscaled.service")
            needed = sorted(needed_set)
            if not needed or not shutil.which("systemctl"):
                self._sys_units = {}
            else:
                res = self._run([
                    "systemctl", "show", "--timestamp=unix",
                    "-p", "Id,LoadState,ActiveState,UnitFileState,ExecMainStartTimestamp,ExecMainStartTimestampUSec",
                    "--", *needed,
                ], cap=1.5)
                self._sys_units = parse_systemctl_show(res.stdout) if (res and res.returncode == 0) else {}
        return self._sys_units

    def user_units(self) -> dict[str, dict[str, str]]:
        if self._user_units is None:
            needed_set = {
                _USER_UNIT_KEYS[k] for k in self.key_set if k in _USER_UNIT_KEYS
            }
            if "remote.sunshine_enabled" in self.key_set:
                needed_set.update(SUNSHINE_UNITS)
            if "sound.easyeffects_enabled" in self.key_set:
                needed_set.add("easyeffects.service")
            needed = sorted(needed_set)
            if not needed or not shutil.which("systemctl"):
                self._user_units = {}
            else:
                res = self._run([
                    "systemctl", "--user", "show",
                    "-p", "Id,LoadState,ActiveState,UnitFileState",
                    "--", *needed,
                ], cap=1.5)
                self._user_units = parse_systemctl_show(res.stdout) if (res and res.returncode == 0) else {}
        return self._user_units

    def pw_metadata(self) -> tuple[bool, dict[str, str]]:
        if self._pw_meta is None:
            res = self._run(["pw-metadata", "-n", "settings", "0"], cap=1.2)
            if res and res.returncode == 0:
                self._pw_meta = parse_pw_metadata(res.stdout)
                self._pw_meta_ok = True
            else:
                self._pw_meta = {}
                self._pw_meta_ok = False
        return self._pw_meta_ok, self._pw_meta

    def nm_state(self) -> tuple[bool, dict[str, object]]:
        if self._nm_state is None:
            self._nm_ok = False
            self._nm_state = {}
            res = self._run(["nmcli", "-t", "-f", "UUID,TYPE", "connection", "show", "--active"], cap=1.0)
            uuid = None
            if res and res.returncode == 0:
                for line in res.stdout.splitlines():
                    parts = line.split(":")
                    if len(parts) >= 2 and parts[1] in ("802-3-ethernet", "802-11-wireless", "ethernet", "wifi"):
                        uuid = parts[0]
                        break
            if uuid:
                res2 = self._run([
                    "nmcli", "-g", "connection.metered,ipv4.dns,ipv4.ignore-auto-dns,ipv6.method,ipv6.dns,ipv6.ignore-auto-dns",
                    "connection", "show", uuid,
                ], cap=1.0)
                if res2 and res2.returncode == 0:
                    self._nm_state = parse_nmcli_connection(res2.stdout)
                    self._nm_state["uuid"] = uuid
                    self._nm_ok = True
        return self._nm_ok, self._nm_state

    def kdl(self) -> kdl_resolver.KdlIndex:
        if self._kdl is None:
            self._kdl = kdl_resolver.KdlIndex(base=self.base)
        return self._kdl

    def gaming_state(self) -> dict:
        if self._gaming is None:
            try:
                import gaming_backend
                self._gaming = gaming_backend.read_applied_state()
            except Exception:
                self._gaming = {}
        return self._gaming

    def perf_state(self) -> dict:
        if self._perf_state is None:
            try:
                import performance_backend
                self._perf_state = performance_backend.read_state()
            except Exception:
                self._perf_state = {}
        return self._perf_state

    def user_env(self) -> dict[str, str]:
        if self._user_env is None:
            out: dict[str, str] = {}
            res = self._run(["systemctl", "--user", "show-environment"], cap=1.0)
            if res and res.returncode == 0:
                for line in res.stdout.splitlines():
                    if "=" in line:
                        k, v = line.split("=", 1)
                        out[k] = v
            self._user_env = out
        return self._user_env

    def gsettings(self, key: str) -> str | None:
        if key not in self._gsettings_cache:
            res = self._run(["gsettings", "get", "org.gnome.desktop.interface", key], cap=1.0)
            if res and res.returncode == 0:
                val = res.stdout.strip().strip("'").strip('"')
                self._gsettings_cache[key] = val
            else:
                self._gsettings_cache[key] = None
        return self._gsettings_cache[key]


# ---------------------------------------------------------------------------
# Per-Key Probe Dispatch
# ---------------------------------------------------------------------------
def _cached_fallback(key: str, *, config_id: str | None = None, detail: str = "", source: str = "cache") -> LiveValue:
    try:
        import frontend_state
        val = frontend_state.get(key)
    except Exception:
        val = None
    return LiveValue(
        key=key,
        value=val,
        disk=None,
        sync=SYNC_UNKNOWN,
        source=source,
        config_id=config_id,
        path=None,
        line=None,
        detail=detail,
    )


def _probe_unit(key: str, unit: str, info: dict[str, str] | None, *, scope: str,
                config_id: str | None = None, cfg_path: Path | None = None) -> LiveValue:
    if not info:
        return _cached_fallback(key, config_id=config_id, source=f"systemctl {unit}", detail="unit info unavailable")
    active = info.get("ActiveState") == "active"
    uf = info.get("UnitFileState", "")
    enabled = uf in ("enabled", "enabled-runtime", "static", "indirect", "alias")
    sync = SYNC_LIVE if active == enabled else SYNC_DRIFT
    detail = f"ActiveState={info.get('ActiveState', '?')}, UnitFileState={uf or '?'}"
    path_str = str(cfg_path) if cfg_path and cfg_path.is_file() else None
    if key == "perf.earlyoom_enabled" and active and cfg_path and cfg_path.is_file():
        started_epoch = _parse_systemd_wall_timestamp(info)
        try:
            if started_epoch is not None and started_epoch > 0:
                if cfg_path.stat().st_mtime > started_epoch + 1.0:
                    sync = SYNC_DRIFT
                    detail = "restart pending (/etc/default/earlyoom modified after service start)"
        except OSError:
            pass
    cmd_label = f"systemctl {'--user ' if scope == 'user' else ''}is-active {unit}"
    return LiveValue(
        key=key,
        value=active,
        disk=enabled,
        sync=sync,
        source=cmd_label,
        config_id=config_id,
        path=path_str,
        line=1 if path_str else None,
        detail=detail,
    )


def ddc_contrast_maximum(bus: int | None = None) -> int:
    """Return last-probed VCP 0x12 maximum for ``bus`` (defaults to 100 when unknown)."""
    with _DDC_CACHE_LOCK:
        return _DDC_MAX_BY_BUS.get(bus, 100)


def invalidate_ddc_cache() -> None:
    """Clear the cached DDC/CI contrast probe after a hardware write."""
    global _DDC_CACHE
    with _DDC_CACHE_LOCK:
        _DDC_CACHE = (0.0, None)


def _probe_ddc_contrast(key: str) -> LiveValue:
    global _DDC_CACHE
    now = time.monotonic()
    with _DDC_CACHE_LOCK:
        ts, cached = _DDC_CACHE
        if cached is not None and (now - ts) < _DDC_CACHE_TTL:
            return cached
    if not shutil.which("ddcutil"):
        return LiveValue(key=key, value=50, disk=None, sync=SYNC_ABSENT, source="ddcutil",
                         config_id=None, path=None, line=None, detail="ddcutil not installed")
    bus: int | None = None
    lock_cm = None
    try:
        import brightness
        buses = brightness.discover_ddc_buses()
        if buses:
            bus = buses[0]
        lock_cm = brightness.ddc_lock()
    except Exception:
        bus = None
        lock_cm = None
    cmd = ["ddcutil", "--noconfig", "--terse"]
    if bus is not None:
        cmd.extend(["--bus", str(bus)])
    cmd.extend(["getvcp", "12"])
    try:
        if lock_cm is not None:
            with lock_cm:
                res = subprocess.run(cmd, capture_output=True, text=True, env=_c_env(), timeout=6.0)
        else:
            res = subprocess.run(cmd, capture_output=True, text=True, env=_c_env(), timeout=6.0)
        if res.returncode == 0:
            m = re.search(r"VCP\s+12\s+C\s+(\d+)(?:\s+(\d+))?", res.stdout)
            if m:
                raw_cur = int(m.group(1))
                raw_max = int(m.group(2)) if m.group(2) else 100
                pct = max(0, min(100, round(raw_cur * 100 / raw_max))) if raw_max > 0 else raw_cur
                lv = LiveValue(
                    key=key, value=pct, disk=None, sync=SYNC_LIVE,
                    source="ddcutil --terse getvcp 12", config_id=None,
                    path=None, line=None, detail=res.stdout.strip(),
                )
                with _DDC_CACHE_LOCK:
                    if raw_max > 0:
                        _DDC_MAX_BY_BUS[bus] = raw_max
                    _DDC_CACHE = (time.monotonic(), lv)
                return lv
        err = (res.stderr or res.stdout).strip()[:160]
    except (OSError, RuntimeError, subprocess.SubprocessError) as exc:
        err = str(exc)
    lv = _cached_fallback(key, source="ddcutil --terse getvcp 12", detail=err)
    with _DDC_CACHE_LOCK:
        _DDC_CACHE = (time.monotonic(), lv)
    return lv


def _probe_perf_key(ctx: _ProbeContext, key: str) -> LiveValue:
    if key == "perf.swappiness":
        live_val: int | None = None
        try:
            raw = Path("/proc/sys/vm/swappiness").read_text(encoding="utf-8").strip()
            if raw.isdigit():
                live_val = int(raw)
        except OSError:
            pass
        disk_raw, disk_path, disk_line = sysctl_effective("vm.swappiness")
        disk_val = int(disk_raw) if (disk_raw is not None and disk_raw.isdigit()) else None
        cid = sysctl_config_id_for_path(disk_path)
        if live_val is None:
            return _cached_fallback(key, config_id=cid, source="/proc/sys/vm/swappiness", detail="unreadable")
        sync = SYNC_RUNTIME if disk_val is None else (SYNC_LIVE if live_val == disk_val else SYNC_DRIFT)
        return LiveValue(
            key=key, value=live_val, disk=disk_val, sync=sync,
            source="/proc/sys/vm/swappiness", config_id=cid,
            path=disk_path, line=disk_line,
        )

    if key == "perf.scx_scheduler":
        choices = installed_scx_schedulers()
        known = [c[0] for c in choices if c[0] != "disabled"]
        scx_state = ""
        scx_ops = ""
        try:
            scx_state = Path("/sys/kernel/sched_ext/state").read_text(encoding="utf-8").strip()
        except OSError:
            pass
        try:
            scx_ops = Path("/sys/kernel/sched_ext/root/ops").read_text(encoding="utf-8").strip()
        except OSError:
            pass
        live_sched = parse_scx_ops(scx_ops, known) if scx_state == "enabled" else "disabled"

        scx_path = Path("/etc/default/scx")
        disk_sched: str | None = None
        disk_line: int | None = None
        if scx_path.is_file():
            try:
                parsed = config_structured.scx_parse(scx_path.read_text(encoding="utf-8", errors="replace"))
                disk_sched = parsed["scheduler"] or None
                disk_line = parsed["scheduler_line"]
            except OSError:
                pass

        unit_info = ctx.system_units().get("scx.service") or {}
        uf = unit_info.get("UnitFileState", "")
        unit_enabled = uf in ("enabled", "enabled-runtime")
        effective_disk = disk_sched if unit_enabled else "disabled"
        if not scx_path.is_file() and not known:
            sync = SYNC_ABSENT
        elif live_sched == effective_disk:
            sync = SYNC_LIVE
        else:
            sync = SYNC_DRIFT
        detail = f"state={scx_state or 'disabled'}, ops={scx_ops or 'none'}, unit={uf or '?'}"
        return LiveValue(
            key=key, value=live_sched, disk=effective_disk, sync=sync,
            source="/sys/kernel/sched_ext/root/ops", config_id="sys.scx",
            path=str(scx_path) if scx_path.is_file() else None,
            line=disk_line, detail=detail, choices=choices,
        )

    if key == "perf.earlyoom_enabled":
        return _probe_unit(
            key, "earlyoom.service", ctx.system_units().get("earlyoom.service"),
            scope="system", config_id="sys.earlyoom", cfg_path=Path("/etc/default/earlyoom"),
        )

    if key == "perf.gaming_vrr":
        res = ctx.kdl().effective_game_rule("variable-refresh-rate", rule_index=0)
        if res.effective is None:
            return _cached_fallback(key, config_id="niri.games", source="conf/window-rules-games.kdl")
        val = bool(res.value)
        return LiveValue(
            key=key, value=val, disk=val, sync=SYNC_LIVE,
            source="conf/window-rules-games.kdl", config_id="niri.games",
            path=res.path, line=res.line, detail=res.summary_text(),
        )

    st = ctx.perf_state()
    import performance_backend
    p_path = str(performance_backend.state_path())
    if key == "perf.gaming_low_latency_audio":
        val = bool(st.get("gaming_low_latency_audio", True))
        ok, meta = ctx.pw_metadata()
        fq = meta.get("clock.force-quantum", "0").strip() if ok else "unavailable"
        return LiveValue(
            key=key, value=val, disk=val,
            sync=SYNC_LIVE if ok else SYNC_PREF,
            source="performance_backend.read_state()", config_id=None,
            path=p_path, line=None,
            detail=f"mode={st.get('mode', '?')}, clock.force-quantum={fq}",
        )

    field = key.split(".", 1)[1]
    val = st.get(field)
    return LiveValue(
        key=key, value=val, disk=val, sync=SYNC_LIVE if st.get("ppd_installed") else SYNC_PREF,
        source="performance_backend.read_state()", config_id=None,
        path=p_path, line=None,
        detail=f"mode={st.get('mode', '?')}, ppd={st.get('ppd_active', '?')}",
    )


def _probe_gaming_key(ctx: _ProbeContext, key: str) -> LiveValue:
    if key in _GAMING_FILE_KEYS:
        entry = ctx.gaming_state().get(key)
        if not entry:
            return _cached_fallback(key, source="gaming_backend.read_applied_state()")
        val = entry.get("value")
        return LiveValue(
            key=key, value=val, disk=entry.get("disk", val), sync=entry.get("sync", SYNC_LIVE),
            source=entry.get("source", "gaming_backend"),
            config_id=entry.get("config_id"),
            path=entry.get("path"), line=entry.get("line"), detail=entry.get("detail", ""),
        )

    if key == "gaming.waydroid_clipboard":
        import importlib.util
        if not shutil.which("waydroid"):
            return LiveValue(key=key, value=False, disk=None, sync=SYNC_ABSENT,
                             source="waydroid", config_id=None, path=None, line=None, detail="not installed")
        has_pyclip = importlib.util.find_spec("pyclip") is not None
        has_wl = bool(shutil.which("wl-copy") and shutil.which("wl-paste"))
        missing_pkgs = [
            pkg for pkg, ok_dep in (("python-pyclip", has_pyclip), ("wl-clipboard", has_wl))
            if not ok_dep
        ]
        ready = not missing_pkgs
        detail = "" if ready else f"missing {', '.join(missing_pkgs)} (sudo pacman -S --needed {' '.join(missing_pkgs)})"
        return LiveValue(key=key, value=ready, disk=ready, sync=SYNC_LIVE if ready else SYNC_ABSENT,
                         source="pyclip + wl-clipboard", config_id=None, path=None, line=None, detail=detail)

    if not shutil.which("waydroid"):
        return LiveValue(key=key, value=False, disk=None, sync=SYNC_ABSENT,
                         source="waydroid", config_id=None, path=None, line=None, detail="not installed")
    prop = "persist.waydroid.multi_windows"
    st = ctx._run(["waydroid", "status"], cap=1.0)
    session_running = bool(
        st and st.returncode == 0
        and re.search(r"^\s*Session:\s*RUNNING\b", st.stdout, re.M)
    )
    if not session_running:
        return _cached_fallback(key, source=f"waydroid prop get {prop}", detail="waydroid session not running")
    res = ctx._run(["waydroid", "prop", "get", prop], cap=1.2)
    if res and res.returncode == 0:
        val = res.stdout.strip().lower() == "true"
        return LiveValue(key=key, value=val, disk=val, sync=SYNC_LIVE,
                         source=f"waydroid prop get {prop}", config_id=None, path=None, line=None)
    return _cached_fallback(key, source=f"waydroid prop get {prop}", detail="prop query failed")


def _strip_url_scheme(u: str) -> str:
    return re.sub(r"^[a-zA-Z0-9+.-]+://", "", u)


def _probe_proxy_key(ctx: _ProbeContext, key: str) -> LiveValue:
    conf_path, file_env, file_lines = ctx.proxy_conf()
    live_env = ctx.user_env()
    file_http = file_env.get("http_proxy") or file_env.get("HTTP_PROXY") or ""
    live_http = live_env.get("http_proxy") or live_env.get("HTTP_PROXY") or ""
    file_https = file_env.get("https_proxy") or file_env.get("HTTPS_PROXY") or ""
    live_https = live_env.get("https_proxy") or live_env.get("HTTPS_PROXY") or ""
    file_socks = file_env.get("all_proxy") or file_env.get("ALL_PROXY") or ""
    live_socks = live_env.get("all_proxy") or live_env.get("ALL_PROXY") or ""
    file_bypass = file_env.get("no_proxy") or file_env.get("NO_PROXY") or ""
    live_bypass = live_env.get("no_proxy") or live_env.get("NO_PROXY") or ""
    path_str = str(conf_path) if conf_path.is_file() else None

    if key == "net.proxy_mode":
        live_mode = "manual" if (live_http or live_https or live_socks) else "direct"
        disk_mode = "manual" if (file_http or file_https or file_socks) else "direct"
        return LiveValue(
            key=key, value=live_mode, disk=disk_mode,
            sync=SYNC_LIVE if live_mode == disk_mode else SYNC_DRIFT,
            source="systemctl --user show-environment", config_id="desk.proxy",
            path=path_str, line=file_lines.get("http_proxy") or file_lines.get("all_proxy"),
        )
    if key in ("net.proxy_http", "net.proxy_socks"):
        live_raw, file_raw, env_key = (
            (live_http, file_http, "http_proxy")
            if key == "net.proxy_http"
            else (live_socks, file_socks, "all_proxy")
        )
        live_v = _strip_url_scheme(live_raw) if live_raw else _strip_url_scheme(file_raw)
        disk_v = _strip_url_scheme(file_raw) if file_raw else None
        if not live_v:
            import frontend_state
            live_v = str(frontend_state.get(key, "127.0.0.1:7897"))
        return LiveValue(
            key=key, value=live_v, disk=disk_v,
            sync=SYNC_LIVE if live_raw == file_raw else SYNC_DRIFT,
            source="95-selandia-proxy.conf", config_id="desk.proxy",
            path=path_str, line=file_lines.get(env_key),
        )
    live_v = live_bypass or file_bypass
    disk_v = file_bypass or None
    if not live_v:
        import frontend_state
        live_v = str(frontend_state.get(key, ""))
    return LiveValue(
        key=key, value=live_v, disk=disk_v,
        sync=SYNC_LIVE if live_bypass == file_bypass else SYNC_DRIFT,
        source="95-selandia-proxy.conf", config_id="desk.proxy",
        path=path_str, line=file_lines.get("no_proxy"),
    )


def _probe_network_key(ctx: _ProbeContext, key: str) -> LiveValue:
    if key.startswith("net.proxy_"):
        return _probe_proxy_key(ctx, key)
    if key in ("net.metered", "net.dns_preset", "net.ipv6_mode"):
        ok, nm = ctx.nm_state()
        if not ok:
            return _cached_fallback(key, source="nmcli", detail="no active ethernet/wifi connection")
        field = key.split(".", 1)[1]
        detail = f"DNS: {nm['dns_raw']}" if (key == "net.dns_preset" and nm.get("dns_raw")) else ""
        return LiveValue(
            key=key, value=nm.get(field), disk=nm.get(field), sync=SYNC_LIVE,
            source="nmcli", config_id=None, path=None, line=None, detail=detail,
        )
    if not shutil.which("tailscale"):
        return LiveValue(key=key, value=False, disk=None, sync=SYNC_ABSENT,
                         source="tailscale", config_id=None, path=None, line=None, detail="not installed")
    ts_info = ctx.system_units().get("tailscaled.service") or {}
    active_state = ts_info.get("ActiveState", "")
    if active_state in ("inactive", "dead", "failed", "unknown"):
        return LiveValue(key=key, value=False, disk=None, sync=SYNC_LIVE,
                         source="tailscaled.service", config_id=None,
                         path=None, line=None, detail=f"tailscaled {active_state}")
    res = ctx._run(["tailscale", "status", "--json"], cap=1.5)
    if res and res.returncode == 0:
        try:
            data = json.loads(res.stdout)
            running = isinstance(data, dict) and data.get("BackendState") == "Running"
            return LiveValue(key=key, value=running, disk=None, sync=SYNC_LIVE,
                             source="tailscale status --json", config_id=None,
                             path=None, line=None, detail=f"BackendState={data.get('BackendState') if isinstance(data, dict) else '?'}")
        except ValueError as err:
            return _cached_fallback(key, source="tailscale status --json", detail=str(err))
    err_out = ((res.stderr or "") + " " + (res.stdout or "")).lower() if res else ""
    if "doesn't appear to be running" in err_out or "failed to connect to local tailscaled" in err_out:
        return LiveValue(key=key, value=False, disk=None, sync=SYNC_LIVE,
                         source="tailscale status --json", config_id=None,
                         path=None, line=None, detail="tailscaled inactive")
    return _cached_fallback(key, source="tailscale status --json", detail="tailscale daemon unreachable")


def _probe_bluetooth_key(key: str) -> LiveValue:
    bt_conf = Path("/etc/bluetooth/main.conf")
    disk_val: int | None = None
    disk_line: int | None = None
    if bt_conf.is_file():
        in_general = False
        try:
            for lineno, raw in enumerate(bt_conf.read_text(encoding="utf-8", errors="replace").splitlines(), start=1):
                s = raw.split("#", 1)[0].strip()
                if not s:
                    continue
                if s.startswith("[") and s.endswith("]"):
                    in_general = s[1:-1].strip().lower() == "general"
                    continue
                if in_general and "=" in s:
                    lhs, rhs = s.split("=", 1)
                    if lhs.strip() == "DiscoverableTimeout":
                        rhs_clean = rhs.strip()
                        if rhs_clean.isdigit():
                            disk_val = int(rhs_clean)
                            disk_line = lineno
                            break
        except OSError:
            pass
    try:
        import bluetooth_backend
        st = bluetooth_backend.read_state()
        adapter = st.get("adapter")
        if adapter and adapter.get("path"):
            raw_timeout = adapter.get("discoverable_timeout")
            if isinstance(raw_timeout, int) and not isinstance(raw_timeout, bool):
                live_val = raw_timeout
            else:
                from gi.repository import Gio, GLib
                bus = Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
                reply = bus.call_sync(
                    "org.bluez", adapter["path"], "org.freedesktop.DBus.Properties", "Get",
                    GLib.Variant("(ss)", ("org.bluez.Adapter1", "DiscoverableTimeout")),
                    None, Gio.DBusCallFlags.NO_AUTO_START, 1200, None,
                )
                live_val = int(reply.unpack()[0])
            if disk_val is None:
                sync = SYNC_RUNTIME
                detail = "runtime only (BlueZ D-Bus; not set in /etc/bluetooth/main.conf)"
            elif disk_val == live_val:
                sync = SYNC_LIVE
                detail = ""
            else:
                sync = SYNC_DRIFT
                detail = f"runtime={live_val}s vs main.conf={disk_val}s (resets on reboot)"
            return LiveValue(
                key=key, value=live_val, disk=disk_val, sync=sync,
                source="BlueZ Adapter1.DiscoverableTimeout", config_id="sys.bluetooth",
                path=str(bt_conf) if bt_conf.is_file() else None, line=disk_line, detail=detail,
            )
    except Exception as err:
        return _cached_fallback(key, config_id="sys.bluetooth", source="BlueZ D-Bus", detail=str(err))
    return _cached_fallback(key, config_id="sys.bluetooth", source="BlueZ D-Bus", detail="no adapter")


def _probe_sound_key(ctx: _ProbeContext, key: str) -> LiveValue:
    if key in ("sound.pw_samplerate", "sound.pw_quantum"):
        ok, meta = ctx.pw_metadata()
        conf_path, conf_vals = ctx.pipewire_conf()
        if key == "sound.pw_samplerate":
            live_v = meta.get("clock.force-rate", "0").strip()
            if not live_v or live_v == "0":
                live_v = meta.get("clock.rate", "").strip()
            disk_entry = conf_vals.get("default.clock.rate")
        else:
            live_v = meta.get("clock.force-quantum", "0").strip()
            if not live_v or live_v == "0":
                live_v = meta.get("clock.quantum", "").strip()
            disk_entry = conf_vals.get("default.clock.quantum")
        disk_v = disk_entry[0] if disk_entry else None
        disk_line = disk_entry[1] if disk_entry else None
        if not ok or not live_v:
            if disk_v is not None:
                return LiveValue(key=key, value=disk_v, disk=disk_v, sync=SYNC_UNKNOWN,
                                 source="90-selandia-audio.conf", config_id="desk.pipewire",
                                 path=str(conf_path), line=disk_line, detail="pw-metadata unavailable")
            return _cached_fallback(key, config_id="desk.pipewire", source="pw-metadata")
        if disk_v is None:
            sync = SYNC_RUNTIME
            detail = "runtime only (drop-in absent)"
        elif str(disk_v) == str(live_v):
            sync = SYNC_LIVE
            detail = ""
        else:
            override = None
            if key == "sound.pw_quantum":
                try:
                    import performance_backend
                    override = performance_backend.active_pipewire_quantum_override()
                except Exception:
                    override = None
            if override and str(override.get("quantum")) == str(live_v):
                sync = SYNC_LIVE
                detail = f"temporary {override.get('mode', 'perf')} override ({live_v}; baseline={disk_v})"
            else:
                sync = SYNC_DRIFT
                detail = f"live={live_v} vs disk={disk_v}"
        return LiveValue(
            key=key, value=str(live_v), disk=disk_v, sync=sync,
            source="pw-metadata -n settings 0", config_id="desk.pipewire",
            path=str(conf_path), line=disk_line, detail=detail,
        )

    unit_info = ctx.user_units().get("easyeffects.service") or {}
    unit_active = unit_info.get("ActiveState") == "active"
    uf = unit_info.get("UnitFileState", "")
    unit_enabled = uf in ("enabled", "enabled-runtime", "static", "indirect", "alias")
    res = ctx._run(["pgrep", "-u", str(os.getuid()), "-x", "easyeffects"], cap=0.8)
    proc_running = bool(res and res.returncode == 0)
    running = unit_active or proc_running
    unit_path = _xdg_config() / "systemd/user/easyeffects.service"
    path_str = str(unit_path) if unit_path.is_file() else None
    if unit_active and unit_enabled:
        sync, detail = SYNC_LIVE, "easyeffects.service active & enabled"
    elif not running and not unit_enabled:
        sync, detail = SYNC_LIVE, "stopped"
    elif proc_running and not unit_active and not unit_enabled:
        sync, detail = SYNC_RUNTIME, "running without persistent easyeffects.service"
    else:
        sync, detail = SYNC_DRIFT, f"running={running}, unit={unit_info.get('ActiveState', '?')}/{uf or '?'}"
    return LiveValue(
        key=key, value=running, disk=unit_enabled, sync=sync,
        source="easyeffects.service + pgrep -u", config_id=None,
        path=path_str, line=1 if path_str else None, detail=detail,
    )


def _probe_desktop_key(ctx: _ProbeContext, key: str) -> LiveValue:
    if key == "desktop.anim_speed":
        res = ctx.kdl().effective(("animations", "slowdown"))
        if res.effective is None:
            anim_path = ctx.base / "conf/animations.kdl"
            return LiveValue(
                key=key, value=1.0, disk=1.0, sync=SYNC_LIVE,
                source="conf/animations.kdl (default slowdown 1.0)", config_id="niri.animations",
                path=str(anim_path) if anim_path.is_file() else None, line=None,
            )
        try:
            slowdown = float(res.value)
            speed = round(1.0 / slowdown, 1) if (math.isfinite(slowdown) and slowdown > 0) else 1.0
        except (TypeError, ValueError):
            speed = 1.0
        return LiveValue(
            key=key, value=speed, disk=speed, sync=SYNC_LIVE,
            source=res.rel_path or "conf/animations.kdl", config_id=res.config_id or "niri.animations",
            path=res.path, line=res.line, detail=res.summary_text(),
        )
    res = ctx.kdl().effective(("overview", "zoom"))
    if res.effective is None:
        return _cached_fallback(key, config_id="niri.animations", source="conf/animations.kdl")
    try:
        zoom_raw = float(res.value)
        zoom_pct = int(round(zoom_raw * 100)) if math.isfinite(zoom_raw) else 50
    except (TypeError, ValueError):
        zoom_pct = 50
    return LiveValue(
        key=key, value=zoom_pct, disk=zoom_pct, sync=SYNC_LIVE,
        source=res.rel_path or "conf/animations.kdl", config_id=res.config_id or "niri.animations",
        path=res.path, line=res.line, detail=res.summary_text(),
    )


def _probe_appearance_key(ctx: _ProbeContext, key: str) -> LiveValue:
    if key == "appearance.icon_theme":
        live_v = ctx.gsettings("icon-theme")
        gtk_ini = _xdg_config() / "gtk-3.0/settings.ini"
        disk_v, disk_line = _parse_gtk_ini_key(gtk_ini, "gtk-icon-theme-name")
        if live_v is None and disk_v is None:
            return _cached_fallback(key, source="gsettings icon-theme")
        val = live_v if live_v is not None else disk_v
        drifted = live_v is not None and disk_v is not None and live_v != disk_v
        return LiveValue(
            key=key, value=val, disk=disk_v, sync=SYNC_DRIFT if drifted else SYNC_LIVE,
            source="gsettings icon-theme", config_id=None,
            path=str(gtk_ini) if gtk_ini.is_file() else None, line=disk_line,
            detail=f"gsettings={live_v} vs gtk-3.0={disk_v}" if drifted else "",
        )
    if key == "appearance.cursor_theme":
        res = ctx.kdl().effective(("cursor", "xcursor-theme"))
        gs_v = ctx.gsettings("cursor-theme")
        niri_v = str(res.value) if isinstance(res.value, str) else None
        if niri_v is None and gs_v is None:
            return _cached_fallback(key, config_id="niri.input", source="conf/input.kdl")
        val = niri_v if niri_v is not None else gs_v
        drifted = niri_v is not None and gs_v is not None and niri_v != gs_v
        return LiveValue(
            key=key, value=val, disk=niri_v, sync=SYNC_DRIFT if drifted else SYNC_LIVE,
            source="conf/input.kdl", config_id=res.config_id or "niri.input",
            path=res.path, line=res.line,
            detail=f"niri={niri_v} vs gsettings={gs_v}" if drifted else res.summary_text(),
        )
    res = ctx.kdl().effective(("window-rule:global", "geometry-corner-radius"))
    if res.effective is None:
        return _cached_fallback(key, config_id="niri.windows", source="conf/windows.kdl")
    try:
        rad_raw = float(res.value)
        rad = int(round(rad_raw)) if math.isfinite(rad_raw) else 18
    except (TypeError, ValueError):
        rad = 18
    return LiveValue(
        key=key, value=rad, disk=rad, sync=SYNC_LIVE,
        source=res.rel_path or "conf/windows.kdl", config_id=res.config_id or "niri.windows",
        path=res.path, line=res.line, detail=res.summary_text(),
    )


def _probe_power_key(ctx: _ProbeContext, key: str) -> LiveValue:
    src_path, blur_v, failed_v, lmap = ctx.swaylock_conf()
    target_val, line_key = (blur_v, "scaling") if key == "power.lock_blur" else (failed_v, "show-failed-attempts")
    if target_val is None:
        return _cached_fallback(key, config_id="desk.swaylock", source=str(src_path))
    return LiveValue(
        key=key, value=target_val, disk=target_val, sync=SYNC_LIVE,
        source=src_path.name, config_id="desk.swaylock",
        path=str(src_path), line=lmap.get(line_key),
    )


def _probe_notif_key(ctx: _ProbeContext, key: str) -> LiveValue:
    if key == "notif.focus_mode":
        res = ctx._run(["swaync-client", "-D"], cap=1.0)
        import frontend_state
        stored = str(frontend_state.get(key, "off"))
        if res and res.returncode == 0:
            dnd_on = res.stdout.strip().lower() == "true"
            pst = ctx.perf_state()
            gaming_auto_dnd = bool(
                pst.get("auto_dnd_restorable")
                or (pst.get("mode") == "gaming" and pst.get("gaming_auto_dnd", True))
            )
            if dnd_on and stored not in ("work", "gaming", "sleep") and gaming_auto_dnd:
                return LiveValue(
                    key=key, value="gaming", disk=stored, sync=SYNC_LIVE,
                    source="swaync-client -D (gaming auto-DND)", config_id=None, path=None, line=None,
                    detail="gaming auto-DND active (swaync DND=true)",
                )
            if stored not in ("off", "work", "gaming", "sleep"):
                stored = "off"
            if stored != "off" and not dnd_on:
                return LiveValue(
                    key=key, value="off", disk=stored, sync=SYNC_DRIFT,
                    source="swaync-client -D", config_id=None, path=None, line=None,
                    detail=f"{key}: stored={stored}, live DND=false",
                )
            if stored == "off" and dnd_on:
                return LiveValue(
                    key=key, value="work", disk="off", sync=SYNC_DRIFT,
                    source="swaync-client -D", config_id=None, path=None, line=None,
                    detail=f"{key}: stored=off, live DND=true",
                )
            return LiveValue(
                key=key, value=stored, disk=stored, sync=SYNC_LIVE,
                source="swaync-client -D", config_id=None, path=None, line=None,
                detail=f"DND={'true' if dnd_on else 'false'}",
            )
        return _cached_fallback(key, source="swaync-client -D")

    cfg_path = ctx.base / "swaync/config.json"
    live_path = ctx.base / "theme/swaync.json"
    if not cfg_path.is_file():
        return _cached_fallback(key, config_id="desk.swaync", source="swaync/config.json")
    try:
        text = cfg_path.read_text(encoding="utf-8")
        data = json.loads(text)
        if not isinstance(data, dict):
            raise ValueError("swaync/config.json root is not an object")
        disk_val = int(data.get("timeout", 6))
        live_val = disk_val
        if live_path.is_file():
            try:
                live_data = json.loads(live_path.read_text(encoding="utf-8"))
                if isinstance(live_data, dict):
                    live_val = int(live_data.get("timeout", disk_val))
            except (OSError, ValueError, TypeError):
                live_val = disk_val
        line_no = next((i for i, ln in enumerate(text.splitlines(), start=1) if '"timeout"' in ln), None)
        sync = SYNC_LIVE if live_val == disk_val else SYNC_DRIFT
        detail = "" if sync == SYNC_LIVE else f"theme/swaync.json timeout={live_val}, swaync/config.json={disk_val}"
        return LiveValue(
            key=key, value=live_val, disk=disk_val, sync=sync,
            source="theme/swaync.json" if live_path.is_file() else "swaync/config.json",
            config_id="desk.swaync",
            path=str(cfg_path), line=line_no, detail=detail,
        )
    except (OSError, ValueError, TypeError) as err:
        return _cached_fallback(key, config_id="desk.swaync", source="swaync/config.json", detail=str(err))


def _probe_capture_save_dir(ctx: _ProbeContext, key: str) -> LiveValue:
    res = ctx.kdl().effective(("screenshot-path",))
    if res.effective is None or not isinstance(res.value, str):
        return _cached_fallback(key, config_id="niri.startup", source="conf/01-startup.kdl")
    raw_p = res.value.strip()
    save_dir = str(Path(raw_p).parent) if "/" in raw_p else raw_p
    return LiveValue(
        key=key, value=save_dir, disk=save_dir, sync=SYNC_LIVE,
        source=res.rel_path or "conf/01-startup.kdl", config_id=res.config_id or "niri.startup",
        path=res.path, line=res.line, detail=res.summary_text(),
    )


def _probe_kill_mic(ctx: _ProbeContext, key: str) -> LiveValue:
    res = ctx._run(["wpctl", "get-volume", "@DEFAULT_AUDIO_SOURCE@"], cap=1.0)
    if res and res.returncode == 0:
        return LiveValue(
            key=key, value="[MUTED]" in res.stdout, disk=None, sync=SYNC_LIVE,
            source="wpctl get-volume @DEFAULT_AUDIO_SOURCE@", config_id=None,
            path=None, line=None, detail=res.stdout.strip(),
        )
    return _cached_fallback(key, source="wpctl get-volume @DEFAULT_AUDIO_SOURCE@")


_EXACT_HANDLERS = {
    "perf.swappiness": _probe_perf_key,
    "perf.scx_scheduler": _probe_perf_key,
    "perf.earlyoom_enabled": _probe_perf_key,
    "perf.auto_dynamic": _probe_perf_key,
    "perf.work_mode": _probe_perf_key,
    "perf.gaming_auto_dnd": _probe_perf_key,
    "perf.gaming_pause_wallpaper": _probe_perf_key,
    "perf.gaming_vrr": _probe_perf_key,
    "perf.gaming_low_latency_audio": _probe_perf_key,
    "gaming.mangohud_preset": _probe_gaming_key,
    "gaming.mangohud_position": _probe_gaming_key,
    "gaming.waydroid_clipboard": _probe_gaming_key,
    "gaming.waydroid_multiwindow": _probe_gaming_key,
    "net.metered": _probe_network_key,
    "net.dns_preset": _probe_network_key,
    "net.ipv6_mode": _probe_network_key,
    "net.tailscale_active": _probe_network_key,
    "sound.pw_samplerate": _probe_sound_key,
    "sound.pw_quantum": _probe_sound_key,
    "sound.easyeffects_enabled": _probe_sound_key,
    "desktop.anim_speed": _probe_desktop_key,
    "desktop.overview_zoom": _probe_desktop_key,
    "appearance.icon_theme": _probe_appearance_key,
    "appearance.cursor_theme": _probe_appearance_key,
    "appearance.corner_radius": _probe_appearance_key,
    "capture.save_dir": _probe_capture_save_dir,
    "security.kill_mic": _probe_kill_mic,
    "power.lock_blur": _probe_power_key,
    "power.lock_show_failed": _probe_power_key,
    "notif.focus_mode": _probe_notif_key,
    "notif.toast_timeout": _probe_notif_key,
}


def _probe_one(ctx: _ProbeContext, key: str) -> LiveValue:
    if key in _PREF_KEYS:
        import frontend_state
        val = frontend_state.get(key)
        return LiveValue(
            key=key, value=val, disk=val, sync=SYNC_PREF,
            source="omni_frontend_state.json", config_id=None,
            path=str(frontend_state.state_path()), line=None,
        )
    handler = _EXACT_HANDLERS.get(key)
    if handler is not None:
        return handler(ctx, key)
    if key.startswith("net.proxy_"):
        return _probe_proxy_key(ctx, key)
    if key == "bt.discoverable_timeout":
        return _probe_bluetooth_key(key)
    if key == "displays.ddc_contrast":
        return _probe_ddc_contrast(key)
    if key == "vm.libvirt_autostart":
        units = ctx.system_units()
        unit = resolve_libvirt_socket(units)
        return _probe_unit(key, unit, units.get(unit), scope="system")
    if key == "remote.sunshine_enabled":
        units = ctx.user_units()
        unit = resolve_sunshine_unit(units)
        return _probe_unit(key, unit, units.get(unit), scope="user")
    if key in _SYSTEM_UNIT_KEYS:
        unit = _SYSTEM_UNIT_KEYS[key]
        return _probe_unit(key, unit, ctx.system_units().get(unit), scope="system")
    if key in _USER_UNIT_KEYS:
        unit = _USER_UNIT_KEYS[key]
        return _probe_unit(key, unit, ctx.user_units().get(unit), scope="user")
    return _cached_fallback(key, source="unmapped", detail=f"no probe for {key}")


# ---------------------------------------------------------------------------
# Public API (never raises, mirrors into frontend_state)
# ---------------------------------------------------------------------------
def probe_live_values(keys: Iterable[str], *, base: Path | None = None,
                      mirror: bool = True) -> dict[str, LiveValue]:
    """Batch-probe a set of capability keys cleanly within the <= 2.5 s budget."""
    key_list = list(dict.fromkeys(keys))
    if not key_list:
        return {}
    ctx = _ProbeContext(key_list, base=base)
    results: dict[str, LiveValue] = {}
    for key in key_list:
        try:
            lv = _probe_one(ctx, key)
        except Exception as err:
            lv = _cached_fallback(key, detail=str(err))
        results[key] = lv

    if mirror:
        try:
            import frontend_state
            for key, lv in results.items():
                if key == "notif.focus_mode" and "gaming auto-DND" in lv.source:
                    # Never overwrite the user's persisted focus mode with temporary gaming auto-DND.
                    continue
                if lv.sync not in (SYNC_UNKNOWN, SYNC_ABSENT) and lv.value is not None:
                    frontend_state.mirror(key, lv.value)
        except Exception:
            pass
    return results


def probe_live_value(key: str, *, base: Path | None = None, mirror: bool = True) -> LiveValue:
    """Probe a single capability key cleanly; never raises."""
    return probe_live_values((key,), base=base, mirror=mirror)[key]
