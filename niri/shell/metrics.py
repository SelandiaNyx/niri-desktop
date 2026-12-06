#!/usr/bin/env python3
"""Read-only Linux metrics shared by Waybar and the desktop's system page.

``MetricsSampler.sample()`` returns CPU percent; memory/swap/disk dictionaries
(byte counts and percent); a network dictionary (primary interface and byte/s,
plus per-interface readings); GPU and temperature lists; uptime and load average.
All missing readings and rate warmups use None, not a made-up zero. CPU and
network rates require two samples. Network summary follows one default-route
interface, so bridge/VPN traffic is never counted twice in an aggregate.

Call sample from a worker thread: proc/sys reads are fast, but optional NVIDIA
queries can take up to 0.8 seconds. No external monitoring package is required.
"""
from __future__ import annotations

import argparse
import csv
import heapq
import html
import json
import math
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import threading
import time

import _sys_common
from i18n import tr


UNAVAILABLE = "—"
_CPU_DIR_RE = re.compile(r"cpu\d+")
_OCTAL_RE = re.compile(r"\\([0-7]{3})")
_CARD_RE = re.compile(r"card\d+")
_PCI_ADDR_RE = re.compile(r"[0-9a-fA-F]{4,8}:[0-9a-fA-F]{2}:[0-9a-fA-F]{2}\.[0-7]")
_PCI_SPLIT_RE = re.compile(r"[:.]")
_HEX4 = frozenset("0123456789abcdefABCDEF")
# Slow management-bus hwmon chips (NVMe SMART wakes drives from APST; DDR5 SPD5118 uses SMBus/I2C).
_SLOW_HWMON_CHIPS = frozenset({"nvme", "spd5118"})
_SLOW_TEMP_TTL = 30.0
_HWMON_TOPOLOGY_TTL = 30.0
_SKIP_MOUNT_FS = frozenset({
    "nfs", "nfs4", "cifs", "smbfs", "fuse.sshfs", "autofs",
    "fuse.gvfsd-fuse", "fuse.rclone", "9p", "ceph", "davfs",
})
_AMD_APU_MAX_VRAM_BYTES = 2 * 1024 ** 3


def read_text(path: Path) -> str:
    try:
        with open(path, "r", encoding="utf-8", errors="replace") as handle:
            return handle.read().strip()
    except OSError:
        return ""


_DEFAULT_READ_TEXT = read_text


def number(value, minimum=None, maximum=None):
    try:
        result = float(value)
    except (TypeError, ValueError):
        return None
    if not math.isfinite(result):
        return None
    if minimum is not None and result < minimum:
        return None
    if maximum is not None and result > maximum:
        return None
    return result


def parse_cpu(text: str) -> tuple[int, int] | None:
    """Return total and idle ticks, without double-counting guest/guest_nice."""
    for line in text.splitlines():
        fields = line.split()
        if fields and fields[0] == "cpu":
            try:
                values = [int(value) for value in fields[1:9]]
            except ValueError:
                return None
            if len(values) < 4 or any(value < 0 for value in values):
                return None
            return sum(values), values[3] + (values[4] if len(values) > 4 else 0)
    return None


def parse_memory(text: str) -> tuple[dict | None, dict | None]:
    values = {}
    for line in text.splitlines():
        fields = line.replace(":", "", 1).split()
        if len(fields) >= 2:
            try:
                value = int(fields[1])
                if value >= 0:
                    values[fields[0]] = value * 1024
            except ValueError:
                continue
    total = values.get("MemTotal", 0)
    memory = None
    if total:
        available = values.get("MemAvailable")
        if available is None and "MemFree" in values:
            available = sum(values.get(key, 0) for key in
                            ("MemFree", "Buffers", "Cached", "SReclaimable")) - values.get("Shmem", 0)
        if available is not None:
            available = min(total, max(0, available))
            memory = {"total": total, "available": available,
                      "used": total - available, "percent": 100 * (total - available) / total,
                      **{key: values.get(source) for key, source in
                         (("free", "MemFree"), ("cached", "Cached"), ("buffers", "Buffers"), ("reclaimable", "SReclaimable"))}}
    swap = None
    if "SwapTotal" in values and "SwapFree" in values:
        total = values["SwapTotal"]
        used = max(0, total - min(total, values["SwapFree"]))
        swap = {"total": total, "used": used, "percent": 100 * used / total if total else 0.0}
    return memory, swap


def parse_network(text: str) -> dict[str, tuple[int, int]]:
    result = {}
    for line in text.splitlines():
        if ":" not in line:
            continue
        interface, payload = line.rsplit(":", 1)
        fields = payload.split()
        if len(fields) < 16 or interface.strip() == "lo":
            continue
        try:
            counters = int(fields[0]), int(fields[8])
        except ValueError:
            continue
        if all(value >= 0 for value in counters):
            result[interface.strip()] = counters
    return result


def format_bytes(value: int | float | None) -> str:
    if value is None or isinstance(value, bool):
        return UNAVAILABLE
    try:
        value = float(value)
    except (TypeError, ValueError):
        return UNAVAILABLE
    if not math.isfinite(value):
        return UNAVAILABLE
    for suffix in ("B", "KiB", "MiB", "GiB", "TiB", "PiB"):
        if abs(value) < 1024 or suffix == "PiB":
            return f"{value:.0f} {suffix}" if suffix == "B" else f"{value:.1f} {suffix}"
        value /= 1024
    return UNAVAILABLE


def format_rate(value: int | float | None) -> str:
    formatted = format_bytes(value)
    return formatted + "/s" if formatted != UNAVAILABLE else UNAVAILABLE


def format_percent(value: float | None) -> str:
    if value is None or isinstance(value, bool):
        return UNAVAILABLE
    try:
        num = float(value)
    except (TypeError, ValueError):
        return UNAVAILABLE
    if not math.isfinite(num):
        return UNAVAILABLE
    return f"{num:.0f}%"


def gpu_activity_text(gpu):
    status = gpu.get('status')
    if gpu.get('percent') is None:
        return {
            'suspended': tr('Sleeping', '休眠中'),
            'warmup': tr('Collecting baseline…', '正在采集基线…'),
            'no-clients': tr('No readable GPU clients', '无可读取的 GPU 客户端'),
            'unreadable': tr('GPU clients unavailable', '无法读取 GPU 客户端'),
        }.get(status, tr('Unavailable', '不可用'))
    value = format_percent(gpu['percent'])
    if gpu.get('utilization_source') == 'i915-rc6':
        return value + tr(' · whole GPU (RC6)', ' · 整卡活跃（RC6）')
    if gpu.get('coverage') == 'readable-clients':
        return value + tr(' · readable clients, busiest engine', ' · 可读客户端，最忙引擎')
    return value


def format_uptime(seconds: float | None) -> str:
    if seconds is None or isinstance(seconds, bool):
        return UNAVAILABLE
    try:
        num = float(seconds)
    except (TypeError, ValueError):
        return UNAVAILABLE
    if not math.isfinite(num) or num < 0:
        return UNAVAILABLE
    minutes = int(num) // 60
    days, minutes = divmod(minutes, 1440)
    hours, minutes = divmod(minutes, 60)
    return (f"{days}d " if days else "") + f"{hours}h {minutes}m"


class MetricsSampler:
    def __init__(self, proc_root=Path("/proc"), sys_root=Path("/sys"),
                 disk_path=Path("/"), enable_nvidia=True, *, clock=None,
                 run=None, disk_usage=None, detailed=False, etc_root=Path("/etc"),
                 pci_ids=Path("/usr/share/hwdata/pci.ids")):
        self.proc = Path(proc_root)
        self.sys = Path(sys_root)
        self.disk_path = Path(disk_path)
        self.enable_nvidia = enable_nvidia
        self.clock = clock or time.monotonic
        self.run = run or subprocess.run
        self.disk_usage = disk_usage or shutil.disk_usage
        self.previous_cpu = None
        self.previous_network = {}
        self.previous_time = None
        self.nvidia_command = shutil.which("nvidia-smi") if enable_nvidia else None
        self.detailed = detailed
        self.etc = Path(etc_root)
        self.pci_ids = Path(pci_ids)
        self.pci_names = None
        self.previous_processes = {}
        self.previous_process_time = None
        self._inventory_cache = {}
        self.gpu_sampler = None
        self.gpu_read_allowed = lambda: True
        self._previous_i915_rc6 = {}
        self._previous_gpu_energy = {}
        self._hwmon_topology = None  # (ts, dir_mtime_ns, entries)
        self._thermal_topology = None  # (ts, dir_mtime_ns, entries)
        self._slow_temp_cache = {}  # resolved_path -> (ts, celsius_or_none)
        self._lock = threading.RLock()

    def _cached_inventory(self, key, seconds, load):
        now = self.clock()
        cached = self._inventory_cache.get(key)
        if cached is None or now < cached[0] or now - cached[0] >= seconds:
            cached = (now, load())
            self._inventory_cache[key] = cached
        return cached[1]

    def _cpu_rows(self):
        rows = []
        for block in read_text(self.proc / "cpuinfo").split("\n\n"):
            row = dict(line.split(":", 1) for line in block.splitlines() if ":" in line)
            row = {key.strip(): value.strip() for key, value in row.items()}
            if row:
                rows.append(row)
        return rows

    def _cpu_inventory(self):
        rows = self._cpu_rows()
        models = list(dict.fromkeys(row.get("model name") or row.get("Processor") for row in rows
                                   if row.get("model name") or row.get("Processor")))
        processors = {row["processor"] for row in rows if row.get("processor", "").isdigit()}
        topology = {(row["physical id"], row["core id"]) for row in rows
                    if row.get("physical id", "").isdigit() and row.get("core id", "").isdigit()}
        cores = len(topology) if rows and topology and all(row.get("core id", "").isdigit() and
                    row.get("physical id", "").isdigit() for row in rows) else None
        cpus, sys_topology, complete = [], set(), True
        for cpu in (self.sys / "devices/system/cpu").glob("cpu[0-9]*"):
            if not _CPU_DIR_RE.fullmatch(cpu.name) or read_text(cpu / "online") == "0":
                continue
            cpus.append(cpu)
            package, core = (read_text(cpu / "topology" / name) for name in ("physical_package_id", "core_id"))
            if package.isdigit() and core.isdigit():
                sys_topology.add((package, core))
            else:
                complete = False
        if cores is None and sys_topology and complete:
            cores = len(sys_topology)
        return (dict(model=" / ".join(models) or None, physical_cores=cores,
                     logical_threads=len(processors) if processors else len(cpus) or None), cpus)

    def _cpu_info(self):
        # Topology/model do not need a full 24+ CPU inventory every two seconds.
        # A hotplug mask change invalidates immediately; a short TTL also covers
        # unusual kernels without a global online mask.
        online = read_text(self.sys / "devices/system/cpu/online")
        if getattr(self, "_cpu_online", None) != online:
            self._inventory_cache.pop("cpu", None)
            self._cpu_online = online
        static, cpus = self._cached_inventory("cpu", 30, self._cpu_inventory)
        frequencies = []
        for cpu in cpus:
            frequency = number(read_text(cpu / "cpufreq/scaling_cur_freq"), 1, 20000000)
            if frequency is not None:
                frequencies.append(frequency / 1000)
        if not frequencies:
            frequencies = [value for row in self._cpu_rows()
                           if (value := number(row.get("cpu MHz"), 1, 20000)) is not None]
        return {**static, "frequency_mhz": sum(frequencies) / len(frequencies) if frequencies else None,
                "min_mhz": min(frequencies) if frequencies else None,
                "max_mhz": max(frequencies) if frequencies else None}

    def _system(self):
        values = {}
        for line in read_text(self.etc / "os-release").splitlines():
            if "=" not in line or line.startswith("#"):
                continue
            key, value = line.split("=", 1)
            try:
                tokens = shlex.split(value)
                if len(tokens) == 1:
                    values[key] = tokens[0]
            except ValueError:
                pass
        return dict(distribution=values.get("PRETTY_NAME") or values.get("NAME"),
                    kernel=read_text(self.proc / "sys/kernel/osrelease") or None,
                    architecture=os.uname().machine if self.proc == Path("/proc") else None)

    def _mounts(self):
        mounts = {}
        pseudo = {"proc", "sysfs", "devtmpfs", "devpts", "tmpfs", "cgroup", "cgroup2", "securityfs",
                  "pstore", "efivarfs", "debugfs", "tracefs", "configfs", "fusectl", "mqueue", "hugetlbfs",
                  "rpc_pipefs", "binfmt_misc", "nsfs", "ramfs"}
        for line in read_text(self.proc / "self/mountinfo").splitlines():
            left, separator, right = line.partition(" - ")
            fields, tail = left.split(), right.split()
            if not separator or len(fields) < 6 or len(tail) < 2 or tail[0] in pseudo:
                continue
            mount, source = _sys_common.decode_octal_escapes(fields[4]), _sys_common.decode_octal_escapes(tail[1])
            if not mount.startswith("/"):
                continue
            mounts[mount] = dict(mount=mount, device=source, filesystem=tail[0], total=None, used=None, free=None, percent=None)
        ordered = sorted(mounts.values(), key=lambda row: row["mount"])[:64]
        for row in ordered:
            # Do not let an unavailable network/FUSE/autofs mount stall all metrics.
            if row["filesystem"] in _SKIP_MOUNT_FS:
                continue
            try:
                usage = self.disk_usage(Path(row["mount"]))
                row.update(total=usage.total, used=usage.used, free=usage.free,
                           percent=100 * usage.used / usage.total if usage.total else None)
            except OSError:
                pass
        return ordered

    def _processes(self, now):
        try:
            ticks, page = os.sysconf("SC_CLK_TCK"), os.sysconf("SC_PAGE_SIZE")
        except (OSError, ValueError):
            return []
        elapsed = now - self.previous_process_time if self.previous_process_time is not None else 0
        previous, current, rows = self.previous_processes, {}, []
        fast_read = read_text is _DEFAULT_READ_TEXT
        inv_ticks_elapsed = (100.0 / ticks / elapsed) if elapsed > 0 else 0.0
        try:
            with os.scandir(self.proc) as proc_iter:
                for entry in proc_iter:
                    name_str = entry.name
                    if not (name_str.isascii() and name_str.isdigit()):
                        continue
                    try:
                        if fast_read:
                            with open(f"{entry.path}/stat", "rb") as handle:
                                raw_b = handle.read(4096)
                            rparen = raw_b.rfind(b")")
                            if rparen < 0:
                                continue
                            fields_b = raw_b[rparen + 1:].split()
                            if len(fields_b) < 22 or fields_b[0] == b"Z":
                                continue
                            pid, start = int(name_str), int(fields_b[19])
                            cpu = int(fields_b[11]) + int(fields_b[12])
                            resident = int(fields_b[21])
                            if cpu < 0 or resident < 0:
                                continue
                            lparen = raw_b.find(b"(")
                            if lparen < 0:
                                continue
                            name = " ".join(raw_b[lparen + 1:rparen].decode("utf-8", errors="replace").split())[:60]
                        else:
                            raw = read_text(Path(entry.path) / "stat")
                            header, tail = raw.rsplit(")", 1)
                            fields = tail.split()
                            if fields[0] == "Z":
                                continue
                            pid, start = int(name_str), int(fields[19])
                            cpu = int(fields[11]) + int(fields[12])
                            resident = int(fields[21])
                            if cpu < 0 or resident < 0:
                                continue
                            name = " ".join(header.split("(", 1)[1].split())[:60]
                        key = (pid, start)
                        prev_cpu = previous.get(key)
                        percent = (cpu - prev_cpu) * inv_ticks_elapsed if (prev_cpu is not None and elapsed > 0 and cpu >= prev_cpu) else None
                        current[key] = cpu
                        rows.append(dict(pid=pid, name=name, cpu_percent=percent, memory=resident * page))
                    except (OSError, ValueError, IndexError):
                        continue
        except OSError:
            pass
        self.previous_processes, self.previous_process_time = current, now
        return heapq.nlargest(
            8,
            rows,
            key=lambda row: (row["cpu_percent"] if row["cpu_percent"] is not None else -1, row["memory"]),
        )

    def _pci_name(self, vendor, device):
        """Stream pci.ids on demand and retain only looked-up GPU IDs (not all ~22k rows)."""
        v = vendor.removeprefix("0x").lower()
        d = device.removeprefix("0x").lower()
        if len(v) != 4 or len(d) != 4:
            return None
        if self.pci_names is None:
            self.pci_names = {}
        key = (v, d)
        if key in self.pci_names:
            return self.pci_names[key]
        found = None
        in_vendor = False
        try:
            with self.pci_ids.open(encoding="utf-8", errors="replace") as stream:
                for line in stream:
                    if not line or line[0] == "#":
                        continue
                    if in_vendor:
                        if line[0] == "\t":
                            if len(line) > 6 and line[1] != "\t" and line[5:7] == "  " and line[1:5].lower() == d:
                                found = line[7:].strip()
                                break
                        elif line[0] in _HEX4:
                            break
                    elif len(line) > 5 and line[4:6] == "  " and line[:4].lower() == v:
                        in_vendor = True
        except OSError:
            pass
        self.pci_names[key] = found
        return found

    def _cpu(self):
        current = parse_cpu(read_text(self.proc / "stat"))
        previous, self.previous_cpu = self.previous_cpu, current
        if current is None or previous is None:
            return None
        total, idle = current[0] - previous[0], current[1] - previous[1]
        if total <= 0 or idle < 0 or idle > total:
            return None
        return 100 * (total - idle) / total

    def _primary_interface(self, available):
        candidates = []
        for line in read_text(self.proc / "net/route").splitlines()[1:]:
            fields = line.split()
            if len(fields) >= 8 and fields[0] in available and fields[1] == "00000000" and fields[7] == "00000000":
                try:
                    if int(fields[3], 16) & 1:
                        candidates.append((int(fields[6]), fields[0]))
                except ValueError:
                    continue
        if candidates:
            return min(candidates)[1]
        for line in read_text(self.proc / "net/ipv6_route").splitlines():
            fields = line.split()
            if len(fields) >= 10 and fields[0] == "0" * 32 and fields[1] == "00" and fields[-1] in available:
                try:
                    if int(fields[8], 16) & 1:
                        candidates.append((int(fields[5], 16), fields[-1]))
                except ValueError:
                    continue
        if candidates:
            return min(candidates)[1]
        # Local traffic remains useful without a default route; prefer physical
        # interfaces and report exactly which interface supplies the summary.
        physical = [name for name in available if (self.sys / "class/net" / name / "device").exists()]
        return sorted(physical or available)[0] if available else None

    def _network(self, now):
        counters = parse_network(read_text(self.proc / "net/dev"))
        elapsed = now - self.previous_time if self.previous_time is not None else 0
        rows, next_previous = [], {}
        for interface, pair in sorted(counters.items()):
            directory = self.sys / "class/net" / interface
            if read_text(directory / "operstate") in ("down", "notpresent", "lowerlayerdown"):
                continue
            identity = read_text(directory / "ifindex")
            previous = self.previous_network.get(interface)
            down = up = None
            if previous and previous[2] == identity and elapsed > 0:
                received, sent = pair[0] - previous[0], pair[1] - previous[1]
                if received >= 0 and sent >= 0:
                    down, up = received / elapsed, sent / elapsed
            next_previous[interface] = (*pair, identity)
            rows.append({"name": interface, "down_bps": down, "up_bps": up,
                         "received": pair[0], "sent": pair[1]})
        self.previous_network = next_previous
        primary = self._primary_interface(next_previous)
        selected = next((row for row in rows if row["name"] == primary), {})
        return {"interface": primary, "down_bps": selected.get("down_bps"),
                "up_bps": selected.get("up_bps"), "interfaces": rows}

    @staticmethod
    def _dir_mtime_ns(path: Path) -> int | None:
        try:
            return path.stat().st_mtime_ns
        except OSError:
            return None

    def _get_hwmon_topology(self, now: float) -> list[tuple[str, str, Path, list[tuple[Path, Path, str]]]]:
        hwmon_root = self.sys / "class/hwmon"
        mtime_ns = self._dir_mtime_ns(hwmon_root)
        cached = self._hwmon_topology
        if (cached is not None and cached[1] == mtime_ns and mtime_ns is not None
                and now >= cached[0] and now - cached[0] < _HWMON_TOPOLOGY_TTL):
            return cached[2]
        entries: list[tuple[str, str, Path, list[tuple[Path, Path, str]]]] = []
        seen: set[Path] = set()
        if mtime_ns is not None:
            for directory in sorted(hwmon_root.glob("hwmon*")):
                chip = read_text(directory / "name") or directory.name
                chip_low = chip.lower()
                rt_status = directory / "device/power/runtime_status"
                sensors: list[tuple[Path, Path, str]] = []
                for path in sorted(directory.glob("temp*_input")):
                    try:
                        resolved = path.resolve()
                    except OSError:
                        resolved = path
                    if resolved in seen:
                        continue
                    seen.add(resolved)
                    label = read_text(path.with_name(path.name.replace("_input", "_label")))
                    sensors.append((path, resolved, f"{chip} · {label or path.stem}"))
                entries.append((chip, chip_low, rt_status, sensors))
        self._hwmon_topology = (now, mtime_ns, entries)
        if self._slow_temp_cache:
            self._slow_temp_cache = {k: v for k, v in self._slow_temp_cache.items() if k in seen}
        return entries

    def _get_thermal_topology(self, now: float) -> list[tuple[Path, str]]:
        thermal_root = self.sys / "class/thermal"
        mtime_ns = self._dir_mtime_ns(thermal_root)
        cached = self._thermal_topology
        if (cached is not None and cached[1] == mtime_ns and mtime_ns is not None
                and now >= cached[0] and now - cached[0] < _HWMON_TOPOLOGY_TTL):
            return cached[2]
        entries: list[tuple[Path, str]] = []
        if mtime_ns is not None:
            for directory in sorted(thermal_root.glob("thermal_zone*")):
                entries.append((directory / "temp", read_text(directory / "type") or directory.name))
        self._thermal_topology = (now, mtime_ns, entries)
        return entries

    def _temperatures(self, *, now: float | None = None, temp_cache: dict[Path, float | None] | None = None):
        ts = self.clock() if now is None else now
        readings = []
        topology = self._get_hwmon_topology(ts)
        rescan = False
        for chip, chip_low, rt_status, sensors in topology:
            # xe hwmon callbacks acquire runtime-PM references: even a decorative
            # temperature read can wake an otherwise suspended discrete card.
            if read_text(rt_status) in ("suspended", "suspending", "resuming"):
                if self.detailed:
                    readings.append({"name": chip, "celsius": None})
                continue
            is_slow = chip_low in _SLOW_HWMON_CHIPS
            for path, resolved, display_name in sensors:
                if temp_cache is not None and resolved in temp_cache:
                    value = temp_cache[resolved]
                elif is_slow:
                    cached_slow = self._slow_temp_cache.get(resolved)
                    if cached_slow is not None and ts >= cached_slow[0] and ts - cached_slow[0] < _SLOW_TEMP_TTL:
                        value = cached_slow[1]
                    else:
                        try:
                            raw = path.read_text(errors="replace").strip()
                        except FileNotFoundError:
                            rescan = True
                            raw = ""
                        except OSError:
                            raw = ""
                        value = number(raw, -50000, 200000)
                        self._slow_temp_cache[resolved] = (ts, value)
                else:
                    try:
                        raw = path.read_text(errors="replace").strip()
                    except FileNotFoundError:
                        rescan = True
                        raw = ""
                    except OSError:
                        raw = ""
                    value = number(raw, -50000, 200000)
                if value is None and not self.detailed:
                    continue
                readings.append({"name": display_name, "celsius": value / 1000 if value is not None else None})
        if rescan:
            self._hwmon_topology = None
        if not any(item["celsius"] is not None for item in readings):
            for temp_path, zone_name in self._get_thermal_topology(ts):
                value = number(read_text(temp_path), -50000, 200000)
                if value is not None or self.detailed:
                    readings.append({"name": zone_name, "celsius": value / 1000 if value is not None else None})
        return readings

    @staticmethod
    def _classify_gpu_role(
        vendor_id: str,
        driver: str | None,
        address: str | None,
        *,
        vram_bytes: float | int | None = None,
    ) -> str:
        return _sys_common.classify_gpu_role(vendor_id, driver, address, vram_bytes=vram_bytes)

    @staticmethod
    def _read_gpu_clocks(card: Path, device: Path, driver: str | None) -> tuple[int | None, int | None]:
        if driver == "xe":
            freq_dir = device / "tile0/gt0/freq0"
            act = number(read_text(freq_dir / "act_freq"), 0, 10000)
            cur = number(read_text(freq_dir / "cur_freq"), 0, 10000)
            rp0 = number(read_text(freq_dir / "rp0_freq"), 1, 10000)
            freq = act if (act is not None and act > 0) else cur
            return (int(round(freq)) if freq is not None else None,
                    int(round(rp0)) if rp0 is not None else None)
        if driver == "i915":
            gt0 = card / "gt/gt0"
            if gt0.is_dir():
                act = number(read_text(gt0 / "rps_act_freq_mhz"), 0, 10000)
                cur = number(read_text(gt0 / "rps_cur_freq_mhz"), 0, 10000)
                rp0 = number(read_text(gt0 / "rps_RP0_freq_mhz"), 1, 10000)
            else:
                act = number(read_text(card / "gt_act_freq_mhz"), 0, 10000)
                cur = number(read_text(card / "gt_cur_freq_mhz"), 0, 10000)
                rp0 = number(read_text(card / "gt_RP0_freq_mhz"), 1, 10000)
            # i915 reports 0 MHz on act_freq during inter-frame RC6 sleep; prefer cur_freq when nonzero.
            freq = act if (act is not None and act > 0) else (cur if (cur is not None and cur > 0) else act)
            return (int(round(freq)) if freq is not None else None,
                    int(round(rp0)) if rp0 is not None else None)
        return None, None

    @staticmethod
    def _read_gpu_fan_rpm(device: Path) -> int | None:
        rpms = [number(read_text(path), 0, 20000) for path in sorted(device.glob("hwmon/hwmon*/fan*_input"))]
        rpms = [v for v in rpms if v is not None]
        return int(round(max(rpms))) if rpms else None

    def _sample_gpu_power(self, key: str, device: Path, now: float) -> float | None:
        hwmons = sorted(device.glob("hwmon/hwmon*"))
        for hw in hwmons:
            for pattern in ("power*_average", "power*_input"):
                for path in sorted(hw.glob(pattern)):
                    val = number(read_text(path), 0, 2_000_000_000)
                    if val is not None:
                        return round(val / 1e6, 1)
        chosen_energy = None
        chosen_label = ""
        fallback_energy = None
        for hw in hwmons:
            for path in sorted(hw.glob("energy*_input")):
                lbl = read_text(path.with_name(path.name.replace("_input", "_label"))).lower()
                if lbl == "card":
                    chosen_energy = path
                    chosen_label = "card"
                    break
                if lbl == "pkg" and chosen_energy is None:
                    chosen_energy = path
                    chosen_label = "pkg"
                if fallback_energy is None:
                    fallback_energy = path
            if chosen_label == "card":
                break
        energy_path = chosen_energy or fallback_energy
        if energy_path is None:
            return None
        current = number(read_text(energy_path), 0)
        if current is None:
            return None
        prev = self._previous_gpu_energy.get(key)
        self._previous_gpu_energy[key] = (current, now)
        if prev is None:
            return None
        prev_val, prev_time = prev
        elapsed = now - prev_time
        if elapsed <= 0 or elapsed > 30.0 or current < prev_val:
            return None
        watts = (current - prev_val) / (elapsed * 1e6)
        return round(watts, 1) if 0.0 <= watts <= 2000.0 else None

    def _sample_i915_rc6(self, key: str, card: Path, now: float) -> dict | None:
        """Compute whole-device i915 active duty cycle from unprivileged RC6 residency counters."""
        paths = {}
        gt_root = card / "gt"
        if gt_root.is_dir():
            for gt_dir in sorted(gt_root.glob("gt[0-9]*"), key=lambda p: p.name):
                rc6 = gt_dir / "rc6_residency_ms"
                if rc6.is_file():
                    paths[gt_dir.name] = rc6
        if not paths:
            legacy = card / "power/rc6_residency_ms"
            if legacy.is_file():
                paths["gt0"] = legacy
        if not paths:
            return None
        current = {}
        for gt_name, rc6_path in paths.items():
            val = number(read_text(rc6_path), 0)
            if val is not None:
                current[gt_name] = val
        if not current:
            return None
        prev = self._previous_i915_rc6.get(key)
        self._previous_i915_rc6[key] = (now, current)
        if prev is None:
            return {"percent": None, "gt_percent": {}, "status": "warmup"}
        prev_time, prev_vals = prev
        elapsed_ms = (now - prev_time) * 1000.0
        if elapsed_ms <= 0 or elapsed_ms > 30_000.0:
            return {"percent": None, "gt_percent": {}, "status": "warmup"}
        gt_busy = {}
        for gt_name, cur_val in current.items():
            if gt_name not in prev_vals:
                continue
            delta_ms = cur_val - prev_vals[gt_name]
            if delta_ms < 0:
                continue
            active = max(0.0, min(100.0, 100.0 * (1.0 - delta_ms / elapsed_ms)))
            gt_busy[gt_name] = round(active, 1)
        if not gt_busy:
            return {"percent": None, "gt_percent": {}, "status": "warmup"}
        return {"percent": max(gt_busy.values()), "gt_percent": gt_busy, "status": "available"}

    def _prime_gpu_hw(self, now: float) -> None:
        """Capture initial unprivileged i915 RC6 and hwmon energy baselines for active GPUs."""
        for card in sorted((self.sys / "class/drm").glob("card*")):
            if not _CARD_RE.fullmatch(card.name):
                continue
            device = card / "device"
            if not device.exists():
                continue
            if read_text(device / "power/runtime_status") in ("suspended", "suspending", "resuming"):
                continue
            resolved = device.resolve()
            address = resolved.name if _PCI_ADDR_RE.fullmatch(resolved.name) else card.name
            driver_path = device / "driver"
            driver = driver_path.resolve().name if driver_path.exists() else None
            self._sample_gpu_power(address, device, now)
            if driver == "i915":
                self._sample_i915_rc6(address, card, now)

    def _gpus(self, *, probe_clients=True, temp_cache: dict[Path, float | None] | None = None):
        now = self.clock()
        readings, seen, nvidia_paths, pci_readings = [], set(), [], {}
        client_devices, client_readings, nvidia_targets = {}, {}, []
        i915_rc6_readings = {}
        vendors = {"0x1002": "AMD", "0x8086": "Intel", "0x10de": "NVIDIA"}
        for card in sorted((self.sys / "class/drm").glob("card*")):
            if not _CARD_RE.fullmatch(card.name):
                continue
            device = card / "device"
            if not device.exists():
                continue
            resolved = device.resolve()
            if resolved in seen:
                continue
            seen.add(resolved)
            vendor_id = read_text(device / "vendor")
            device_id = read_text(device / "device")
            vendor = vendors.get(vendor_id, "GPU")
            if vendor == "NVIDIA":
                nvidia_paths.append(device)
            suspended_card = read_text(device / "power/runtime_status") in ("suspended", "suspending", "resuming")
            temperatures = []
            if not suspended_card:
                for path in device.glob("hwmon/hwmon*/temp*_input"):
                    val_mc = number(read_text(path), -50000, 200000)
                    if temp_cache is not None:
                        try:
                            temp_cache[path.resolve()] = val_mc
                        except OSError:
                            pass
                    if val_mc is not None:
                        temperatures.append(val_mc / 1000)
            driver_path = device / "driver"
            driver = driver_path.resolve().name if driver_path.exists() else None
            address = resolved.name if _PCI_ADDR_RE.fullmatch(resolved.name) else None
            hw_key = address or card.name
            freq_mhz, max_freq_mhz = (None, None)
            power_w = None
            fan_rpm = None
            if not suspended_card and self.detailed:
                freq_mhz, max_freq_mhz = self._read_gpu_clocks(card, device, driver)
                if probe_clients and self.gpu_read_allowed():
                    power_w = self._sample_gpu_power(hw_key, device, now)
                fan_rpm = self._read_gpu_fan_rpm(device)
            elif suspended_card:
                self._previous_i915_rc6.pop(hw_key, None)
                self._previous_gpu_energy.pop(hw_key, None)
            mem_total = None if suspended_card else number(read_text(device / "mem_info_vram_total"), 0)
            reading = {
                "card": card.name,
                "pci_address": address,
                "role": self._classify_gpu_role(vendor_id, driver, address, vram_bytes=mem_total),
                "name": read_text(device / "product_name") or
                        (self._pci_name(vendor_id, device_id) if self.detailed else None) or f"{vendor} · {card.name}",
                "percent": None if suspended_card else number(read_text(device / "gpu_busy_percent"), 0, 100),
                "temperature": max(temperatures) if temperatures else None,
                "memory_used": None if suspended_card else number(read_text(device / "mem_info_vram_used"), 0),
                "memory_total": mem_total,
                "freq_mhz": freq_mhz,
                "max_freq_mhz": max_freq_mhz,
                "power_w": power_w,
                "fan_rpm": fan_rpm,
                "source": vendor,
                "driver": driver,
                "pci_id": (vendor_id + ":" + device_id) if device_id else None,
                "status": "suspended" if suspended_card else "available",
            }
            reading['utilization_source'] = 'sysfs' if reading['percent'] is not None else None
            reading['coverage'] = 'whole-device' if reading['percent'] is not None else None
            readings.append(reading)
            if address is not None:
                pci_readings[tuple(int(part, 16) for part in _PCI_SPLIT_RE.split(address))] = reading
                if vendor == "NVIDIA":
                    nvidia_targets.append((address, device, reading))
                if probe_clients and self.detailed and reading['percent'] is None and reading['driver'] in ('i915', 'xe', 'amdgpu'):
                    client_devices[address] = device
                    client_readings[address] = reading
            if probe_clients and self.detailed and not suspended_card and reading['percent'] is None and driver == 'i915' and self.gpu_read_allowed():
                rc6 = self._sample_i915_rc6(hw_key, card, now)
                if rc6 is not None:
                    i915_rc6_readings[hw_key] = (reading, rc6)
        # Detailed System-page sampling only. Decorative bar/Quick sampling must
        # neither scan /proc clients nor wake a discrete GPU for telemetry.
        if client_devices and self.gpu_read_allowed():
            if self.gpu_sampler is None:
                from gpu_metrics import DrmClientSampler
                self.gpu_sampler = DrmClientSampler(proc_root=self.proc, sys_root=self.sys, clock=self.clock)
            for address, values in self.gpu_sampler.sample(client_devices).items():
                reading = client_readings[address]
                reading.update(percent=values.get('percent'), engine_percent=values.get('engine_percent', {}),
                               utilization_source=values.get('source'), coverage=values.get('coverage'),
                               status=values.get('status'), clients=values.get('clients'),
                               discovery_complete=values.get('discovery_complete'),
                               inaccessible_processes=values.get('inaccessible_processes'),
                               unreadable_descriptors=values.get('unreadable_descriptors'))
        # Apply whole-device i915 RC6 utilization (covers unprivileged containers/Waydroid too).
        for _hw_key, (reading, rc6) in i915_rc6_readings.items():
            reading["rc6_gt_percent"] = rc6["gt_percent"]
            if rc6["percent"] is not None:
                reading["percent"] = rc6["percent"]
                reading["utilization_source"] = "i915-rc6"
                reading["coverage"] = "whole-device"
                reading["status"] = "available"
            elif reading.get("percent") is None and reading.get("status") != "suspended":
                reading["status"] = "warmup"
                reading["utilization_source"] = "i915-rc6"
                reading["coverage"] = "whole-device"
        # A query without --id visits every NVIDIA card, including sleeping ones.
        # Keep that legacy fallback only when sysfs exposes no NVIDIA device.
        if not self.nvidia_command:
            return readings
        targets = nvidia_targets if nvidia_paths else [(None, None, None)]
        deadline = time.monotonic() + 0.8 if nvidia_paths else None
        for address, device, selected in targets:
            if not self.gpu_read_allowed():
                break
            if device is not None and read_text(device / "power/runtime_status") in ("suspended", "suspending", "resuming"):
                selected.update(percent=None, temperature=None, memory_used=None, memory_total=None,
                                status="suspended", utilization_source=None, coverage=None)
                continue
            timeout = deadline - time.monotonic() if deadline is not None else 0.8
            if timeout <= 0:
                break
            try:
                query = "name,utilization.gpu,temperature.gpu,memory.used,memory.total"
                if self.detailed or address is not None:
                    query += ",pci.bus_id,driver_version"
                command = [self.nvidia_command, "--query-gpu=" + query, "--format=csv,noheader,nounits"]
                if address is not None:
                    command.append("--id=" + address)
                result = self.run(command, capture_output=True, text=True, timeout=timeout, check=False)
                nvidia = []
                if result.returncode == 0:
                    for fields in csv.reader(result.stdout.splitlines()):
                        if len(fields) not in (5, 7):
                            continue
                        used, total = number(fields[3], 0), number(fields[4], 0)
                        original = {}
                        if len(fields) == 7:
                            reported = fields[5].strip()
                            if _PCI_ADDR_RE.fullmatch(reported):
                                original = pci_readings.get(tuple(int(part, 16) for part in _PCI_SPLIT_RE.split(reported)), {})
                        # Never merge an unexpected response into another card,
                        # or accept an identity-free result for a targeted query.
                        if selected is not None and original is not selected:
                            continue
                        nvidia.append({**original, "name": fields[0].strip(), "percent": number(fields[1], 0, 100),
                                       "temperature": number(fields[2], -50, 200),
                                       "memory_used": int(used * 1024 ** 2) if used is not None else None,
                                       "memory_total": int(total * 1024 ** 2) if total is not None else None,
                                       "source": "NVIDIA", "utilization_source": "nvidia-smi",
                                       "coverage": "whole-device", "driver": original.get("driver"),
                                       "pci_id": original.get("pci_id"),
                                       "driver_version": fields[6].strip() if len(fields) == 7 and fields[6].strip() not in ("", "N/A", "[N/A]") else None})
                if nvidia:
                    if selected is not None:
                        selected.update(nvidia[0])
                    else:
                        readings.extend(nvidia)
            except (OSError, subprocess.SubprocessError):
                pass
        return readings

    def prime(self):
        """Capture a baseline so the next sample can report a real CPU/network rate.

        The control center calls this when the System page becomes visible, then
        samples a fraction of a second later. It is a cheap one-shot read, not a
        polling loop, and leaves the public sample() warmup contract unchanged.
        """
        with self._lock:
            if self.gpu_sampler is not None:
                self.gpu_sampler.reset()
            self._previous_i915_rc6.clear()
            self._previous_gpu_energy.clear()
            self.previous_cpu = parse_cpu(read_text(self.proc / "stat"))
            self.previous_time = self.clock()
            self._network(self.previous_time)
            if self.detailed:
                self._prime_gpu_hw(self.previous_time)

    def inventory_sample(self) -> dict:
        """Static + coarse inventory for system_info without scanning /proc processes or DRM clients."""
        with self._lock:
            memory, swap = parse_memory(read_text(self.proc / "meminfo"))
            try:
                usage = self.disk_usage(self.disk_path)
                disk = {"total": usage.total, "used": usage.used, "free": usage.free,
                        "percent": 100 * usage.used / usage.total if usage.total else None}
            except OSError:
                disk = None
            uptime = read_text(self.proc / "uptime").split()
            return {
                "system": dict(self._cached_inventory("system", 300, self._system)),
                "cpu": self._cpu_info(),
                "gpus": self._gpus(probe_clients=False),
                "memory": memory,
                "swap": swap,
                "disk": disk,
                "uptime_seconds": number(uptime[0], 0) if uptime else None,
            }

    def sample(self) -> dict:
        with self._lock:
            now = self.clock()
            memory, swap = parse_memory(read_text(self.proc / "meminfo"))
            network = self._network(now)
            self.previous_time = now
            try:
                usage = self.disk_usage(self.disk_path)
                disk = {"total": usage.total, "used": usage.used, "free": usage.free,
                        "percent": 100 * usage.used / usage.total if usage.total else None}
            except OSError:
                disk = None
            uptime = read_text(self.proc / "uptime").split()
            load = [number(field, 0) for field in read_text(self.proc / "loadavg").split()[:3]]
            temp_cache: dict[Path, float | None] = {}
            result = {"cpu_percent": self._cpu(), "memory": memory, "swap": swap,
                    "network": network,
                    "gpus": self._gpus(temp_cache=temp_cache),
                    "temperatures": self._temperatures(now=now, temp_cache=temp_cache),
                    "disk": disk, "uptime_seconds": number(uptime[0], 0) if uptime else None,
                    "load_average": load if len(load) == 3 and None not in load else None}
            if self.detailed:
                result.update(system=dict(self._cached_inventory("system", 300, self._system)),
                              cpu=self._cpu_info(),
                              mounts=[dict(row) for row in self._cached_inventory("mounts", 10, self._mounts)],
                              processes=self._processes(now))
            return result


def detailed_sections(values):
    """Plain text inventories: missing values stay explicitly unavailable."""
    unavailable = tr("Unavailable", "不可用")
    show = lambda value: unavailable if value is None or value == "" else str(value)
    size = lambda value: unavailable if value is None else format_bytes(value)
    cpu, memory, swap = values.get("cpu") or {}, values.get("memory") or {}, values.get("swap") or {}
    frequency = cpu.get("frequency_mhz")
    cpu_text = "\n".join([show(cpu.get("model")),
        tr("Physical cores: ", "物理核心：") + show(cpu.get("physical_cores")),
        tr("Logical threads: ", "逻辑线程：") + show(cpu.get("logical_threads")),
        tr("Current average: ", "当前平均频率：") + (f"{frequency:.0f} MHz" if frequency is not None else unavailable)])
    memory_text = "\n".join(tr(english, chinese) + size(memory.get(key)) for key, english, chinese in
                    (("total", "Total: ", "总计："), ("used", "Used: ", "已用："), ("available", "Available: ", "可用："),
                     ("free", "Free: ", "空闲："), ("cached", "Cache: ", "缓存："), ("buffers", "Buffers: ", "缓冲：")))
    memory_text += "\n" + tr("Swap used / total: ", "交换已用／总计：") + size(swap.get("used")) + " / " + size(swap.get("total"))
    memory_text += "\n" + tr("Swap free: ", "交换空闲：") + size(swap["total"] - swap["used"] if swap.get("total") is not None and swap.get("used") is not None else None)
    mount_text = "\n\n".join(f"{row['mount']} · {row['device']} · {row['filesystem']}\n" +
        tr("Used / total: ", "已用／总计：") + size(row["used"]) + " / " + size(row["total"]) +
        " · " + tr("Free: ", "可用：") + size(row["free"]) for row in values.get("mounts", [])) or unavailable
    gpu_text = "\n\n".join(show(gpu.get("name")) + "\n" + tr("Driver: ", "驱动：") + show(gpu.get("driver")) +
                            (" · " + gpu["driver_version"] if gpu.get("driver_version") else "") +
                            "\nPCI " + show(gpu.get("pci_id")) +
                            "\n" + tr("Activity: ", "活动：") + gpu_activity_text(gpu) +
                            ''.join('\n' + name + ': ' + format_percent(percent)
                                    for name, percent in (gpu.get('engine_percent') or {}).items()) +
                            ('\n' + tr('Coverage: readable clients only; other users may be excluded.',
                                       '覆盖范围：仅可读客户端，可能不含其他用户。')
                             if gpu.get('coverage') == 'readable-clients' else '')
                            for gpu in values.get("gpus", [])) or unavailable
    process_text = "\n".join(f"{row['pid']}  {row['name']}\nCPU " +
        (f"{row['cpu_percent']:.1f}%" if row["cpu_percent"] is not None else unavailable) + " · " +
        tr("Resident: ", "驻留内存：") + size(row["memory"]) for row in values.get("processes", [])) or unavailable
    return [(tr("CPU details", "处理器详情"), cpu_text), (tr("Memory details", "内存与交换详情"), memory_text),
            (tr("Mounted partitions", "挂载分区"), mount_text), (tr("GPU details and activity", "显卡信息与活动"), gpu_text),
            (tr("Top processes · CPU%, then resident memory", "占用最高的进程 · 先按 CPU，再按驻留内存"), process_text)]


def waybar_payload(data: dict) -> dict:
    memory, disk, swap = data.get("memory"), data.get("disk"), data.get("swap")
    text = f"󰍛 {format_percent(data.get('cpu_percent'))}  󰘚 {format_percent(memory['percent'] if memory else None)}"
    gpus = data.get("gpus", [])
    gpu_loads = [gpu["percent"] for gpu in gpus if gpu.get("percent") is not None]
    if gpu_loads:
        text += f"  󰢮 {format_percent(max(gpu_loads))}"
    lines = [tr("System monitor", "系统监控"), "CPU  " + format_percent(data.get("cpu_percent"))]
    if data.get("load_average"):
        lines.append(tr("Load  ", "平均负载  ") + " / ".join(f"{value:.2f}" for value in data["load_average"]))
    lines.append(tr("Memory  ", "内存  ") + (f"{format_bytes(memory['used'])} / {format_bytes(memory['total'])} ({format_percent(memory['percent'])})" if memory else UNAVAILABLE))
    lines.append(tr("Swap  ", "交换空间  ") + (f"{format_bytes(swap['used'])} / {format_bytes(swap['total'])}" if swap else UNAVAILABLE))
    lines.append(tr("Root storage  ", "根分区  ") + (f"{format_bytes(disk['used'])} / {format_bytes(disk['total'])} ({format_percent(disk['percent'])})" if disk else UNAVAILABLE))
    network = data.get("network", {})
    lines.append(tr("Network", "网络") + f" ({network.get('interface') or UNAVAILABLE})  ↓ {format_rate(network.get('down_bps'))}  ↑ {format_rate(network.get('up_bps'))}")
    for gpu in gpus:
        detail = f"GPU · {gpu['name']}  {format_percent(gpu.get('percent'))}"
        if gpu.get("temperature") is not None:
            detail += f" · {gpu['temperature']:.0f}°C"
        if gpu.get("memory_total"):
            detail += f" · VRAM {format_bytes(gpu.get('memory_used'))}/{format_bytes(gpu['memory_total'])}"
        lines.append(detail)
    # One hottest reading per sensor chip keeps dozens of CPU/VRAM channels
    # from pushing CPU package, NVMe and board temperatures out of the tooltip.
    chips = {}
    for temperature in data.get("temperatures", []):
        chip = temperature["name"].split(" · ", 1)[0]
        value = temperature.get("celsius")
        if chip not in chips or (value is not None and
                                 (chips[chip].get("celsius") is None or value > chips[chip]["celsius"])):
            chips[chip] = temperature
    for _, temperature in sorted(chips.items())[:6]:
        value = temperature.get("celsius")
        lines.append(f"{temperature['name']}  " + (f"{value:.0f}°C" if value is not None else UNAVAILABLE))
    lines += [tr("Uptime  ", "已运行  ") + format_uptime(data.get("uptime_seconds")),
              tr("Click: system details", "点击：系统详情"), tr("— Unavailable / warming up", "— 不可用 / 采样中")]
    percentages = [value for value in [data.get("cpu_percent"), memory["percent"] if memory else None, *gpu_loads] if value is not None]
    level = "critical" if any(value >= 95 for value in percentages) else "warning" if any(value >= 85 for value in percentages) else "normal"
    return {"text": text, "tooltip": html.escape("\n".join(lines)), "class": level}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--waybar", action="store_true", help="Continuously emit Waybar JSON")
    parser.add_argument("--interval", type=float, default=2.0)
    args = parser.parse_args()
    if not math.isfinite(args.interval) or args.interval < 0.25:
        parser.error("interval must be at least 0.25 seconds")
    sampler = MetricsSampler()
    try:
        while True:
            started = time.monotonic()
            data = sampler.sample()
            print(json.dumps(waybar_payload(data) if args.waybar else data, ensure_ascii=False), flush=True)
            if not args.waybar:
                break
            time.sleep(max(0, args.interval - (time.monotonic() - started)))
    except (BrokenPipeError, KeyboardInterrupt):
        pass


if __name__ == "__main__":
    main()
